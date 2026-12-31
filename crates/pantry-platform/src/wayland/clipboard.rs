//! A single explicit clipboard query when the window's core offer is unavailable.
//! Uses the existing display and exact seat, with no separate surface or clipboard
//! watcher. Only a focused Paste can construct a request. The temporary device is
//! destroyed before reading payload bytes, and all resources are released afterward.
#![forbid(unsafe_code)]

use crate::{
    Incoming,
    incoming::{preferred_mimes, remember_clipboard_mime},
    pipe,
};
use smithay_client_toolkit::registry::RegistryState;
use std::{
    collections::HashMap,
    fs::File,
    os::fd::AsFd,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
    protocol::{wl_callback, wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as ext_device, ext_data_control_manager_v1 as ext_manager,
    ext_data_control_offer_v1 as ext_offer,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1 as wlr_device, zwlr_data_control_manager_v1 as wlr_manager,
    zwlr_data_control_offer_v1 as wlr_offer,
};

type Result<T> = std::result::Result<T, String>;
const DEADLINE: Duration = Duration::from_secs(10);

enum Protocol {
    Ext(u32),
    Wlr(u32, u32),
}

pub(super) struct Request {
    connection: Connection,
    registry: WlRegistry,
    seat: WlSeat,
    protocol: Protocol,
    text_only: bool,
}

impl Request {
    pub fn new(
        connection: &Connection,
        registry: &RegistryState,
        seat: &WlSeat,
        text_only: bool,
    ) -> Result<Self> {
        let protocol = registry
            .globals_by_interface("ext_data_control_manager_v1")
            .next()
            .map(|g| Protocol::Ext(g.name))
            .or_else(|| {
                registry.globals_by_interface("zwlr_data_control_manager_v1")
                    .next().map(|g| Protocol::Wlr(g.name, g.version.min(2)))
            })
            .ok_or("The window has no clipboard offer and this compositor has no clipboard fallback. Refocus Pantry and try again.")?;
        Ok(Self {
            connection: connection.clone(),
            registry: registry.registry().clone(),
            seat: seat.clone(),
            protocol,
            text_only,
        })
    }

    pub fn read(self, stop: &AtomicBool) -> Result<Incoming> {
        let start = Instant::now();
        let mut queue = self.connection.new_event_queue::<Reader>();
        let qh = queue.handle();
        let device = match self.protocol {
            Protocol::Ext(name) => {
                let manager: ext_manager::ExtDataControlManagerV1 =
                    self.registry.bind(name, 1, &qh, ());
                let device = manager.get_data_device(&self.seat, &qh, ());
                manager.destroy();
                Device::Ext(device)
            }
            Protocol::Wlr(name, version) => {
                let manager: wlr_manager::ZwlrDataControlManagerV1 =
                    self.registry.bind(name, version, &qh, ());
                let device = manager.get_data_device(&self.seat, &qh, ());
                manager.destroy();
                Device::Wlr(device)
            }
        };
        let mut reader = Reader {
            device,
            offers: HashMap::new(),
            selection: None,
            closed: false,
            synced: false,
            text_only: self.text_only,
        };
        let result = (|| {
            loop {
                if stop.load(Ordering::Relaxed) {
                    return Err("Clipboard read cancelled during shutdown.".into());
                }
                if start.elapsed() >= DEADLINE {
                    return Err("Clipboard read timed out after 10 seconds.".into());
                }
                queue
                    .dispatch_pending(&mut reader)
                    .map_err(|e| e.to_string())?;
                if reader.selection.is_some() && !reader.closed {
                    // A sync after destroy drains any offers queued before the server
                    // stopped sending updates, so none leak on the shared connection.
                    reader.device.destroy();
                    reader.closed = true;
                    self.connection.display().sync(&qh, ());
                }
                if reader.synced {
                    break;
                }
                let remaining = DEADLINE.saturating_sub(start.elapsed());
                ovenling_wayland::read_once(
                    &self.connection,
                    &queue,
                    remaining.min(Duration::from_millis(100)),
                )?;
            }
            let pipes = reader
                .selection
                .take()
                .ok_or("Clipboard response was incomplete.")??;
            pipe::read_transfer(pipes, stop, start)
        })();
        drop(reader);
        // Flush destructors even when an empty, unsupported, or oversized offer fails.
        let _ = self.connection.flush();
        result
    }
}

enum Device {
    Ext(ext_device::ExtDataControlDeviceV1),
    Wlr(wlr_device::ZwlrDataControlDeviceV1),
}
impl Device {
    fn destroy(&self) {
        match self {
            Self::Ext(d) if d.is_alive() => d.destroy(),
            Self::Wlr(d) if d.is_alive() => d.destroy(),
            _ => {}
        }
    }
}

enum Offer {
    Ext(ext_offer::ExtDataControlOfferV1),
    Wlr(wlr_offer::ZwlrDataControlOfferV1),
}
impl Offer {
    fn receive(&self, mime: &str) -> Result<File> {
        let (reader, writer) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(|e| e.to_string())?;
        match self {
            Self::Ext(offer) => offer.receive(mime.to_owned(), writer.as_fd()),
            Self::Wlr(offer) => offer.receive(mime.to_owned(), writer.as_fd()),
        }
        Ok(reader.into())
    }
}
impl Drop for Offer {
    fn drop(&mut self) {
        match self {
            Self::Ext(o) if o.is_alive() => o.destroy(),
            Self::Wlr(o) if o.is_alive() => o.destroy(),
            _ => {}
        }
    }
}

struct Reader {
    device: Device,
    offers: HashMap<wayland_client::backend::ObjectId, (Offer, Vec<String>)>,
    selection: Option<Result<Vec<(String, File)>>>,
    closed: bool,
    synced: bool,
    text_only: bool,
}
impl Reader {
    fn mime(&mut self, id: wayland_client::backend::ObjectId, mime: String) {
        if let Some((_, formats)) = self.offers.get_mut(&id) {
            remember_clipboard_mime(formats, mime);
        }
    }
    fn select(&mut self, id: Option<wayland_client::backend::ObjectId>) {
        if self.selection.is_some() || self.closed {
            return;
        }
        self.selection = Some((|| {
            let id = id.ok_or("The clipboard is empty.")?;
            let (offer, formats) = self
                .offers
                .get(&id)
                .ok_or("Clipboard offer is unavailable.")?;
            let mimes = preferred_mimes(formats, self.text_only, false);
            if mimes.is_empty() {
                return Err(if self.text_only {
                    "No supported plain text on the clipboard."
                } else {
                    "No supported clipboard format (files, JPEG XL, AVIF, JPEG, WebP, PNG, or UTF-8 text)."
                }.into());
            }
            pipe::receive(mimes, |mime| offer.receive(mime))
        })());
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.offers.clear();
        self.device.destroy();
    }
}

macro_rules! control_dispatch {
    ($device:ident, $device_type:ident, $offer:ident, $offer_type:ident, $variant:ident) => {
        impl Dispatch<$device::$device_type, ()> for Reader {
            fn event(state: &mut Self, _: &$device::$device_type, event: $device::Event,
                     _: &(), _: &Connection, _: &QueueHandle<Self>) {
                match event {
                    $device::Event::DataOffer { id } => {
                        state.offers.insert(id.id(), (Offer::$variant(id), Vec::new()));
                    }
                    $device::Event::Selection { id } => state.select(id.map(|o| o.id())),
                    $device::Event::PrimarySelection { id: Some(id) } => {
                        state.offers.remove(&id.id()); // Never read the primary selection.
                    }
                    $device::Event::Finished if state.selection.is_none() => {
                        state.selection = Some(Err("Clipboard access is unavailable for this seat.".into()));
                    }
                    _ => {}
                }
            }
            event_created_child!(Reader, $device::$device_type, [
                0 => ($offer::$offer_type, ())
            ]);
        }
        impl Dispatch<$offer::$offer_type, ()> for Reader {
            fn event(state: &mut Self, offer: &$offer::$offer_type, event: $offer::Event,
                     _: &(), _: &Connection, _: &QueueHandle<Self>) {
                if let $offer::Event::Offer { mime_type } = event { state.mime(offer.id(), mime_type); }
            }
        }
    };
}
control_dispatch!(
    ext_device,
    ExtDataControlDeviceV1,
    ext_offer,
    ExtDataControlOfferV1,
    Ext
);
control_dispatch!(
    wlr_device,
    ZwlrDataControlDeviceV1,
    wlr_offer,
    ZwlrDataControlOfferV1,
    Wlr
);
delegate_noop!(Reader: ignore ext_manager::ExtDataControlManagerV1);
delegate_noop!(Reader: ignore wlr_manager::ZwlrDataControlManagerV1);
impl Dispatch<wl_callback::WlCallback, ()> for Reader {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = true;
    }
}
