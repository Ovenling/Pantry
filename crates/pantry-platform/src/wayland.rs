//! A separate event queue on eframe's Wayland connection. Only this boundary uses raw handles.
//! The borrowed-display pattern follows libwayland's multi-queue model, also used by
//! smithay-clipboard. The owned display and attached window outlive the worker.
use crate::{Capabilities, Event, Incoming, Reporter, incoming::preferred_mimes, pipe};
use calloop::{EventLoop, channel};
use calloop_wayland_source::WaylandSource;
use pantry_transfer::Offer;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use smithay_client_toolkit::{
    data_device_manager::{
        DataDeviceManagerState, ReadPipe, WritePipe,
        data_device::{DataDevice, DataDeviceData, DataDeviceHandler},
        data_offer::{DataOfferData, DataOfferHandler, DragOffer},
        data_source::{CopyPasteSource, DataSourceData, DataSourceHandler, DragSource},
    },
    delegate_registry, delegate_seat,
    globals::GlobalData,
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{Capability, SeatHandler, SeatState},
};
use std::{
    collections::HashMap,
    fs::File,
    os::fd::OwnedFd,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_dispatch,
    globals::registry_queue_init,
    protocol::{
        wl_data_device::WlDataDevice,
        wl_data_device_manager::DndAction,
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::WlDataSource,
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};
use winit::{event_loop::OwnedDisplayHandle, window::Window};

mod clipboard;
mod drag;

use drag::DragLifecycle;

const MAX_IO: usize = 4;
const MAX_SOURCES: usize = 16;

pub struct Bridge {
    shared: Arc<Shared>,
    client: u64,
    window: Option<Arc<Window>>,
}

struct Shared {
    connection: Connection,
    commands: channel::SyncSender<Message>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    // Retain the borrowed display until the shared native worker has joined.
    _display: OwnedDisplayHandle,
}

struct Message {
    client: u64,
    command: Command,
}

enum Command {
    Register(Reporter, mpsc::SyncSender<()>),
    Unregister(mpsc::SyncSender<()>),
    Attach(
        WlSurface,
        Weak<Window>,
        mpsc::SyncSender<Result<(), String>>,
    ),
    Detach(mpsc::SyncSender<()>),
    Copy(Arc<Offer>, u64),
    Paste,
    PasteText(u64),
    Drag(Arc<Offer>, u64),
    ReadDone {
        id: u64,
        result: Result<Incoming, String>,
        text_request: Option<u64>,
    },
    WriteDone(std::io::Result<()>),
    ClipboardDone {
        text_request: Option<u64>,
        result: Result<Incoming, String>,
    },
}

impl Bridge {
    pub fn prepare(owner: OwnedDisplayHandle, reporter: Reporter) -> Result<Self, String> {
        let RawDisplayHandle::Wayland(display) =
            owner.display_handle().map_err(|e| e.to_string())?.as_raw()
        else {
            return Err("Not a Wayland display".into());
        };
        static CLIENT: AtomicU64 = AtomicU64::new(1);
        static DISPLAYS: OnceLock<Mutex<HashMap<usize, Weak<Shared>>>> = OnceLock::new();
        let client = CLIENT.fetch_add(1, Ordering::Relaxed);
        let mut displays = DISPLAYS
            .get_or_init(Mutex::default)
            .lock()
            .map_err(|_| "Native display registry is unavailable")?;
        displays.retain(|_, shared| shared.strong_count() > 0);
        let display_key = display.display.as_ptr() as usize;
        let (ready, initialized) = mpsc::sync_channel(1);
        let shared = if let Some(shared) = displays.get(&display_key).and_then(Weak::upgrade) {
            shared
                .commands
                .try_send(Message {
                    client,
                    command: Command::Register(reporter, ready),
                })
                .map_err(|_| "Native transfer adapter is busy or unavailable")?;
            shared
        } else {
            // SAFETY: winit owns this display. Shared's OwnedDisplayHandle keeps
            // it alive until the last shelf releases the joined native worker.
            let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
            let connection = Connection::from_backend(backend);
            let worker_connection = connection.clone();
            let (commands, rx) = channel::sync_channel(32);
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            let reply = commands.clone();
            let worker = thread::Builder::new()
                .name("pantry-wayland".into())
                .spawn(move || {
                    if let Err(error) = run(
                        worker_connection,
                        rx,
                        reply,
                        worker_stop,
                        client,
                        reporter.clone(),
                        ready,
                    ) {
                        reporter.emit(Event::Unavailable(format!(
                            "Wayland transfer adapter stopped: {error}"
                        )));
                    }
                })
                .map_err(|e| e.to_string())?;
            let shared = Arc::new(Shared {
                connection,
                commands,
                stop,
                worker: Mutex::new(Some(worker)),
                _display: owner,
            });
            displays.insert(display_key, Arc::downgrade(&shared));
            shared
        };
        drop(displays);
        initialized
            .recv_timeout(Duration::from_secs(10))
            .map_err(|e| format!("Native receiver initialization failed: {e}"))?;
        Ok(Self {
            shared,
            client,
            window: None,
        })
    }

    pub fn attach_window(&mut self, window: Arc<Window>) -> Result<(), String> {
        if window.display_handle().map_err(|e| e.to_string())?.as_raw()
            != self
                .shared
                ._display
                .display_handle()
                .map_err(|e| e.to_string())?
                .as_raw()
        {
            return Err("The window and transfer receiver use different displays.".into());
        }
        let RawWindowHandle::Wayland(handle) =
            window.window_handle().map_err(|e| e.to_string())?.as_raw()
        else {
            return Err("Not a Wayland window".into());
        };
        // SAFETY: this surface belongs to the retained window on the owned display.
        // It is never destroyed by the adapter; from_id only creates a proxy.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
                .map_err(|e| e.to_string())?;
        let surface = WlSurface::from_id(&self.shared.connection, id).map_err(|e| e.to_string())?;
        let weak = Arc::downgrade(&window);
        self.window = Some(window);
        let (done, attached) = mpsc::sync_channel(1);
        self.send(Command::Attach(surface, weak, done))?;
        attached
            .recv_timeout(Duration::from_secs(2))
            .map_err(|e| e.to_string())?
    }
    pub fn detach_window(&mut self) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(Command::Detach(tx))?;
        rx.recv_timeout(Duration::from_secs(2))
            .map_err(|e| e.to_string())?;
        self.window = None;
        Ok(())
    }
    fn send(&self, command: Command) -> Result<(), String> {
        self.shared
            .commands
            .try_send(Message {
                client: self.client,
                command,
            })
            .map_err(|_| "Native transfer adapter is busy or unavailable. Try again.".into())
    }
    pub fn copy(&self, offer: Arc<Offer>, request: u64) -> Result<(), String> {
        self.send(Command::Copy(offer, request))
    }
    pub fn paste(&self) -> Result<(), String> {
        self.send(Command::Paste)
    }
    pub fn paste_text(&self, request: u64) -> Result<(), String> {
        self.send(Command::PasteText(request))
    }
    pub fn drag(&self, offer: Arc<Offer>, request: u64) -> Result<(), String> {
        self.send(Command::Drag(offer, request))
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let (done, removed) = mpsc::sync_channel(1);
        if self.send(Command::Unregister(done)).is_ok() {
            let _ = removed.recv_timeout(Duration::from_secs(2));
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.get_mut().unwrap().take() {
            let _ = worker.join();
        }
    }
}

struct Seat {
    device: DataDevice,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    pointer_focus: bool,
    keyboard_focus: bool,
    pointer_surface: Option<WlSurface>,
    keyboard_surface: Option<WlSurface>,
    serial: Option<u32>,
    press: Option<u32>,
}
impl Drop for Seat {
    fn drop(&mut self) {
        if let Some(p) = &self.pointer
            && p.version() >= 3
        {
            p.release();
        }
        if let Some(k) = &self.keyboard
            && k.version() >= 3
        {
            k.release();
        }
    }
}

enum Source {
    Clipboard(CopyPasteSource),
    Drag {
        source: DragSource,
        lifecycle: DragLifecycle,
        request: u64,
    },
}
impl Source {
    fn inner(&self) -> &WlDataSource {
        match self {
            Self::Clipboard(s) => s.inner(),
            Self::Drag { source, .. } => source.inner(),
        }
    }
}
struct Published {
    client: u64,
    source: Source,
    offer: Arc<Offer>,
}

struct ClientState {
    surface: Option<WlSurface>,
    window: Weak<Window>,
    reporter: Reporter,
    self_drag_mime: String,
    own_hover: Option<u64>,
    drag_inside: bool,
    last_motion: Option<Instant>,
}

impl ClientState {
    fn new(reporter: Reporter) -> Self {
        Self {
            surface: None,
            window: Weak::new(),
            reporter,
            self_drag_mime: format!("application/x-pantry-drag-{}", uuid::Uuid::new_v4()),
            own_hover: None,
            drag_inside: false,
            last_motion: None,
        }
    }
}

struct State {
    client: u64,
    clients: HashMap<u64, ClientState>,
    connection: Connection,
    registry: RegistryState,
    seat_state: SeatState,
    manager: DataDeviceManagerState,
    seats: HashMap<u32, Seat>,
    active: Option<u32>,
    surface: Option<WlSurface>,
    window: Weak<Window>,
    qh: QueueHandle<Self>,
    reply: channel::SyncSender<Message>,
    reporter: Reporter,
    stop: Arc<AtomicBool>,
    jobs: Vec<JoinHandle<()>>,
    io_count: usize,
    next_id: u64,
    pending_drops: HashMap<u64, DragOffer>,
    drag_client: Option<u64>,
    offer_actions: HashMap<ObjectId, (WlDataOffer, DndAction)>,
    self_drag_mime: String,
    own_hover: Option<u64>,
    drag_inside: bool,
    last_motion: Option<Instant>,
    sources: Vec<Published>,
}

fn run(
    connection: Connection,
    rx: channel::Channel<Message>,
    reply: channel::SyncSender<Message>,
    stop: Arc<AtomicBool>,
    client: u64,
    reporter: Reporter,
    ready: mpsc::SyncSender<()>,
) -> Result<(), String> {
    let (globals, queue) = registry_queue_init::<State>(&connection).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let manager = DataDeviceManagerState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let mut state = State {
        client,
        clients: HashMap::new(),
        connection: connection.clone(),
        registry: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        manager,
        seats: HashMap::new(),
        active: None,
        surface: None,
        window: Weak::new(),
        qh,
        reply,
        reporter,
        stop,
        jobs: Vec::new(),
        io_count: 0,
        next_id: 0,
        pending_drops: HashMap::new(),
        drag_client: None,
        offer_actions: HashMap::new(),
        self_drag_mime: format!("application/x-pantry-drag-{}", uuid::Uuid::new_v4()),
        own_hover: None,
        drag_inside: false,
        last_motion: None,
        sources: Vec::new(),
    };
    for seat in state.seat_state.seats() {
        state.add_seat(seat);
    }
    // Flush registration before returning control to eframe. All requests share
    // this connection, so the compositor sees Pantry's data devices first.
    connection.flush().map_err(|e| e.to_string())?;
    ready.send(()).map_err(|e| e.to_string())?;
    let mut event_loop = EventLoop::<State>::try_new().map_err(|e| e.to_string())?;
    event_loop
        .handle()
        .insert_source(rx, |event, _, state| {
            if let channel::Event::Msg(message) = event
                && let Err(error) = state.message(message)
            {
                state.reporter.error(error);
            }
        })
        .map_err(|e| e.to_string())?;
    WaylandSource::new(connection, queue)
        .insert(event_loop.handle())
        .map_err(|e| e.to_string())?;
    let mut result = Ok(());
    while !state.stop.load(Ordering::Relaxed) {
        if let Err(error) = event_loop.dispatch(Duration::from_millis(100), &mut state) {
            result = Err(error.to_string());
            break;
        }
        state.jobs.retain(|job| !job.is_finished());
        state.offer_actions.retain(|_, (offer, _)| offer.is_alive());
        state.expire_drag_sources(Instant::now());
    }
    state.stop.store(true, Ordering::Relaxed);
    // Close the command receiver before joining pipe jobs, so replies cannot block shutdown.
    drop(event_loop);
    for job in state.jobs.drain(..) {
        let _ = job.join();
    }
    for (_, offer) in state.pending_drops.drain() {
        offer.destroy();
    }
    result
}

impl State {
    fn detach_client(&mut self) {
        let surface = self.surface.take();
        self.window = Weak::new();
        self.own_hover = None;
        self.drag_inside = false;
        self.active = None;
        for seat in self.seats.values_mut() {
            if seat.pointer_surface == surface {
                seat.pointer_surface = None;
                seat.press = None;
            }
            if seat.keyboard_surface == surface {
                seat.keyboard_surface = None;
            }
            seat.pointer_focus = false;
            seat.keyboard_focus = false;
        }
    }

    fn select_client(&mut self, client: u64) -> bool {
        if self.client == client {
            return true;
        }
        let Some(next) = self.clients.remove(&client) else {
            return false;
        };
        let previous = ClientState {
            surface: std::mem::replace(&mut self.surface, next.surface),
            window: std::mem::replace(&mut self.window, next.window),
            reporter: std::mem::replace(&mut self.reporter, next.reporter),
            self_drag_mime: std::mem::replace(&mut self.self_drag_mime, next.self_drag_mime),
            own_hover: std::mem::replace(&mut self.own_hover, next.own_hover),
            drag_inside: std::mem::replace(&mut self.drag_inside, next.drag_inside),
            last_motion: std::mem::replace(&mut self.last_motion, next.last_motion),
        };
        if self.client != 0 {
            self.clients.insert(self.client, previous);
        }
        self.client = client;
        self.active = None;
        for (id, seat) in &mut self.seats {
            seat.pointer_focus = seat.pointer_surface.as_ref().is_some()
                && seat.pointer_surface.as_ref() == self.surface.as_ref();
            seat.keyboard_focus = seat.keyboard_surface.as_ref().is_some()
                && seat.keyboard_surface.as_ref() == self.surface.as_ref();
            if seat.keyboard_focus || seat.pointer_focus {
                self.active = Some(*id);
            }
        }
        true
    }

    fn client_for_surface(&self, surface: &WlSurface) -> Option<u64> {
        if self.surface.as_ref() == Some(surface) {
            return Some(self.client);
        }
        self.clients
            .iter()
            .find_map(|(id, client)| (client.surface.as_ref() == Some(surface)).then_some(*id))
    }

    fn reporter_for(&self, client: u64) -> Option<&Reporter> {
        if self.client == client {
            Some(&self.reporter)
        } else {
            self.clients.get(&client).map(|client| &client.reporter)
        }
    }

    fn message(&mut self, message: Message) -> Result<(), String> {
        if let Command::Register(reporter, ready) = message.command {
            self.clients
                .insert(message.client, ClientState::new(reporter));
            let _ = ready.send(());
            return Ok(());
        }
        if !self.select_client(message.client) {
            match message.command {
                Command::ReadDone { id, .. } => {
                    self.io_count = self.io_count.saturating_sub(1);
                    if let Some(offer) = self.pending_drops.remove(&id) {
                        offer.destroy();
                    }
                }
                Command::ClipboardDone { .. } | Command::WriteDone(_) => {
                    self.io_count = self.io_count.saturating_sub(1);
                }
                _ => {}
            }
            return Ok(());
        }
        self.command(message.command)
    }

    fn inside_window(&self, x: f64, y: f64) -> bool {
        self.window.upgrade().is_some_and(|window| {
            let size = window.inner_size().to_logical::<f64>(window.scale_factor());
            x >= 0.0 && y >= 0.0 && x < size.width && y < size.height
        })
    }

    fn own_request(&self, offer: &DragOffer) -> Option<u64> {
        offer.with_mime_types(|formats| {
            formats.iter().find_map(|mime| {
                mime.strip_prefix(&self.self_drag_mime)?
                    .strip_prefix('-')?
                    .parse()
                    .ok()
            })
        })
    }

    fn incoming_action(&self, offer: &DragOffer) -> DndAction {
        self.offer_actions
            .get(&offer.inner().id())
            .map_or(offer.selected_action, |(_, action)| *action)
    }

    fn update_incoming(&self, offer: &DragOffer, negotiate: bool) {
        if Some(&offer.surface) != self.surface.as_ref() || offer.dropped || offer.left {
            return;
        }
        let action = self.incoming_action(offer);
        // MIME acceptance permits negotiation while no action has been chosen.
        // Reject a selected Move/Ask immediately; only Copy can reach import.
        let mime = if !self.inside_window(offer.x, offer.y) || self.own_request(offer).is_some() {
            // Reject stale focus outside the surface. Shift sorting stays
            // local; a native self-drop must not reorder or import a duplicate.
            None
        } else if action.is_empty() || action == DndAction::Copy {
            offer
                .with_mime_types(|formats| preferred_mimes(formats, false, true).into_iter().next())
        } else {
            // Negotiation/hover is not a completed drop; keep it diagnostic-only.
            if negotiate {
                self.reporter.emit(Event::Status(
                    "Copy is unavailable for this drag. Use Copy and Paste instead.".into(),
                ));
            }
            None
        };
        let accepted = mime.is_some() && (offer.inner().version() < 3 || action == DndAction::Copy);
        if negotiate {
            offer.accept_mime_type(offer.serial, mime);
        }
        self.reporter
            .emit(Event::Hover(accepted.then_some([offer.x, offer.y])));
    }

    fn expire_drag_sources(&mut self, now: Instant) {
        let mut expired = Vec::new();
        self.sources.retain(|s| {
            let keep = !matches!(&s.source,
                Source::Drag { lifecycle, .. } if lifecycle.expired(now));
            if !keep {
                expired.push(s.client);
            }
            keep
        });
        expired.sort_unstable();
        expired.dedup();
        for client in expired {
            // This must not reset input: another drag may already be in progress.
            if let Some(reporter) = self.reporter_for(client) {
                reporter.emit(Event::Status(
                    "A drop target did not finish within 10 seconds. The item remains in Pantry."
                        .into(),
                ));
            }
        }
    }

    fn end_source(&mut self, source: &WlDataSource, cancelled: bool) {
        let active = self.sources.iter().find_map(|s| match &s.source {
            Source::Drag {
                lifecycle, request, ..
            } if s.source.inner() == source => Some((lifecycle.is_active(), *request, s.client)),
            _ => None,
        });
        self.sources.retain(|s| s.source.inner() != source);
        if let Some((active, request, client)) = active {
            self.select_client(client);
            if active {
                self.reporter.emit(Event::DragReleased(request));
            }
            self.reporter.emit(Event::DragEnded { request, cancelled });
        }
    }

    fn add_seat(&mut self, seat: WlSeat) {
        self.seats
            .entry(seat.id().protocol_id())
            .or_insert_with(|| Seat {
                device: self.manager.get_data_device(&self.qh, &seat),
                pointer: None,
                keyboard: None,
                pointer_focus: false,
                keyboard_focus: false,
                pointer_surface: None,
                keyboard_surface: None,
                serial: None,
                press: None,
            });
    }
    fn focused_seat(&self) -> Result<&Seat, String> {
        self.active
            .and_then(|id| self.seats.get(&id))
            .filter(|seat| seat.keyboard_focus || seat.pointer_focus)
            .ok_or_else(|| {
                "Focus Pantry and try again; Wayland requires a user input serial.".into()
            })
    }
    fn command(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Register(..) => {
                unreachable!("registration is handled before selecting a shelf")
            }
            Command::Unregister(done) => {
                self.sources.retain(|source| source.client != self.client);
                self.detach_client();
                self.client = 0;
                if let Some(next) = self.clients.keys().next().copied() {
                    self.select_client(next);
                }
                let _ = done.send(());
            }
            Command::Detach(done) => {
                self.detach_client();
                let _ = done.send(());
            }
            Command::Attach(surface, window, done) => {
                for (id, seat) in &mut self.seats {
                    seat.pointer_focus = seat.pointer_surface.as_ref() == Some(&surface);
                    seat.keyboard_focus = seat.keyboard_surface.as_ref() == Some(&surface);
                    if seat.keyboard_focus || seat.pointer_focus {
                        self.active = Some(*id);
                    }
                }
                self.surface = Some(surface);
                self.window = window;
                let result = self.connection.flush().map_err(|error| error.to_string());
                let _ = done.send(result.clone());
                result?;
                self.reporter.emit(Event::Ready(Capabilities::WAYLAND));
            }
            Command::Copy(offer, request) => {
                let seat = self.focused_seat()?;
                let serial = seat.serial.ok_or("Click inside Pantry before copying.")?;
                if self.sources.len() >= MAX_SOURCES {
                    return Err(
                        "Too many pending native sources. Try again after the current transfer."
                            .into(),
                    );
                }
                let directory = std::env::temp_dir()
                    .join(format!("ing.ovenl.pantry.copy-{}", uuid::Uuid::new_v4()));
                let offer = Arc::new(offer.for_copy(&directory).map_err(|e| e.to_string())?);
                let source = self.manager.create_copy_paste_source(
                    &self.qh,
                    offer.representations.iter().map(|(mime, _)| mime),
                );
                source.set_selection(&seat.device, serial);
                self.sources.push(Published {
                    client: self.client,
                    source: Source::Clipboard(source),
                    offer,
                });
                self.reporter.emit(Event::Status(
                    "Clipboard offer published; keep Pantry running.".into(),
                ));
                self.reporter.emit(Event::Copied { request });
            }
            Command::Drag(offer, request) => {
                let seat = self.focused_seat()?;
                let serial = seat
                    .press
                    .ok_or("Start dragging with the left mouse button held.")?;
                if !seat.pointer_focus {
                    return Err("The drag must start inside Pantry.".into());
                }
                let seat_id = seat.device.data().seat().id().protocol_id();
                if self
                    .sources
                    .iter()
                    .any(|s| matches!(&s.source, Source::Drag { lifecycle, .. } if lifecycle.is_active()))
                {
                    return Err("A drag is already active.".into());
                }
                if self.sources.len() >= MAX_SOURCES {
                    return Err(
                        "Too many pending native sources. Try again after the current transfer."
                            .into(),
                    );
                }
                // A per-adapter marker avoids reimporting our own item. Other
                // processes have different markers and use the normal formats.
                // This is an optimization, not an authentication mechanism.
                // File inputs in Firefox require a local URI. Stage lazily on
                // this worker; the shared offer retains the file across drops.
                let directory = std::env::temp_dir().join(format!(
                    "ing.ovenl.pantry.file_drag-{}",
                    uuid::Uuid::new_v4()
                ));
                let mut tagged = offer.for_file_drag(&directory).map_err(|e| e.to_string())?;
                tagged.representations.push((
                    format!("{}-{request}", self.self_drag_mime),
                    Arc::from(request.to_le_bytes()),
                ));
                let offer = Arc::new(tagged);
                let source = self.manager.create_drag_and_drop_source(
                    &self.qh,
                    offer.representations.iter().map(|(mime, _)| mime),
                    DndAction::Copy,
                );
                let surface = self
                    .surface
                    .as_ref()
                    .ok_or("The native window is not attached.")?;
                source.start_drag(&seat.device, surface, None, serial);
                self.sources.push(Published {
                    client: self.client,
                    source: Source::Drag {
                        source,
                        lifecycle: DragLifecycle::new(seat_id, serial),
                        request,
                    },
                    offer,
                });
                self.reporter.emit(Event::DragStarted(request));
            }
            Command::Paste => self.paste(None)?,
            Command::PasteText(request) => {
                if let Err(error) = self.paste(Some(request)) {
                    self.reporter.emit(Event::TextReceived {
                        request,
                        result: Err(error),
                    });
                }
            }
            Command::ClipboardDone {
                text_request,
                result,
            } => {
                self.io_count = self.io_count.saturating_sub(1);
                self.receive_done(text_request, result);
            }
            Command::ReadDone {
                id,
                result,
                text_request,
            } => {
                self.io_count = self.io_count.saturating_sub(1);
                if let Some(offer) = self.pending_drops.remove(&id) {
                    if result.is_ok() {
                        offer.finish();
                    }
                    offer.destroy();
                    self.reporter.emit(Event::DropFinished { id, result });
                } else {
                    self.receive_done(text_request, result);
                }
            }
            Command::WriteDone(result) => {
                self.io_count = self.io_count.saturating_sub(1);
                self.reporter.write_result(result);
            }
        }
        Ok(())
    }

    fn receive_done(&self, text_request: Option<u64>, result: Result<Incoming, String>) {
        if let Some(request) = text_request {
            let result = result.and_then(|Incoming(representations)| {
                let (_, bytes) = representations
                    .into_iter()
                    .next()
                    .ok_or("No supported plain text on the clipboard.")?;
                String::from_utf8(bytes)
                    .map(|text| text.replace("\r\n", "\n"))
                    .map_err(|_| "The clipboard text is not valid UTF-8.".into())
            });
            self.reporter.emit(Event::TextReceived { request, result });
        } else {
            match result {
                Ok(incoming) => self.reporter.emit(Event::Received(incoming)),
                Err(error) => self.reporter.error(error),
            }
        }
    }

    fn paste(&mut self, text_request: Option<u64>) -> Result<(), String> {
        if self.io_count >= MAX_IO {
            return Err("Four transfers are already running; try again.".into());
        }
        let seat = self.focused_seat()?;
        if !seat.keyboard_focus {
            return Err("Focus Pantry before pasting from the clipboard.".into());
        }
        if let Some(offer) = seat.device.data().selection_offer() {
            let mimes = offer
                .with_mime_types(|formats| preferred_mimes(formats, text_request.is_some(), false));
            if mimes.is_empty() {
                return Err(if text_request.is_some() {
                    "No supported plain text on the clipboard."
                } else {
                    "No supported clipboard format (files, JPEG XL, AVIF, JPEG, WebP, PNG, or UTF-8 text)."
                }.into());
            }
            let pipes = pipe::receive(mimes, |mime| {
                offer
                    .receive(mime.to_owned())
                    .map(file_from_pipe)
                    .map_err(|e| e.to_string())
            })?;
            self.start_read(pipes, None, text_request)?;
        } else {
            // The normal receiver is registered first. Keep the explicit fallback
            // for compositors/seats where no core offer is available.
            let request = clipboard::Request::new(
                &self.connection,
                &self.registry,
                seat.device.data().seat(),
                text_request.is_some(),
            )?;
            let reply = self.reply.clone();
            let client = self.client;
            let stop = self.stop.clone();
            let job = thread::Builder::new()
                .name("pantry-clipboard-read".into())
                .spawn(move || {
                    let result = request.read(&stop);
                    let _ = reply.send(Message {
                        client,
                        command: Command::ClipboardDone {
                            text_request,
                            result,
                        },
                    });
                })
                .map_err(|e| e.to_string())?;
            self.jobs.push(job);
            self.io_count += 1;
        }
        Ok(())
    }

    fn start_read(
        &mut self,
        pipes: Vec<(String, File)>,
        drop_offer: Option<DragOffer>,
        text_request: Option<u64>,
    ) -> Result<(), String> {
        self.next_id += 1;
        let id = self.next_id;
        let reply = self.reply.clone();
        let client = self.client;
        let stop = self.stop.clone();
        let job = thread::Builder::new()
            .name("pantry-transfer-read".into())
            .spawn(move || {
                let result = pipe::read_transfer(pipes, &stop, Instant::now());
                let _ = reply.send(Message {
                    client,
                    command: Command::ReadDone {
                        id,
                        result,
                        text_request,
                    },
                });
            });
        let job = match job {
            Ok(job) => job,
            Err(error) => {
                if let Some(offer) = drop_offer {
                    offer.destroy();
                }
                return Err(error.to_string());
            }
        };
        self.io_count += 1;
        if let Some(offer) = drop_offer {
            self.reporter.emit(Event::DropStarted {
                id,
                position: [offer.x, offer.y],
            });
            self.pending_drops.insert(id, offer);
        }
        self.jobs.push(job);
        Ok(())
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        self.add_seat(seat);
    }
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        self.add_seat(seat.clone());
        let id = seat.id().protocol_id();
        let data = self.seats.get_mut(&id).unwrap();
        match capability {
            Capability::Pointer if data.pointer.is_none() => {
                data.pointer = Some(seat.get_pointer(qh, id))
            }
            Capability::Keyboard if data.keyboard.is_none() => {
                data.keyboard = Some(seat.get_keyboard(qh, id))
            }
            _ => {}
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if let Some(data) = self.seats.get_mut(&seat.id().protocol_id()) {
            match capability {
                Capability::Pointer => {
                    if let Some(p) = data.pointer.take()
                        && p.version() >= 3
                    {
                        p.release();
                    }
                    data.pointer_focus = false;
                    data.pointer_surface = None;
                    data.press = None;
                }
                Capability::Keyboard => {
                    if let Some(k) = data.keyboard.take()
                        && k.version() >= 3
                    {
                        k.release();
                    }
                    data.keyboard_focus = false;
                    data.keyboard_surface = None;
                }
                _ => {}
            }
            data.serial = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        let id = seat.id().protocol_id();
        self.seats.remove(&id);
        if self.active == Some(id) {
            self.active = None;
        }
    }
}

impl Dispatch<WlPointer, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let focus = if let wl_pointer::Event::Enter { surface, .. } = &event {
            Some(surface.clone())
        } else {
            state
                .seats
                .get(id)
                .and_then(|seat| seat.pointer_surface.clone())
        };
        if let Some(client) = focus
            .as_ref()
            .and_then(|surface| state.client_for_surface(surface))
        {
            state.select_client(client);
        }
        let mut events = Vec::new();
        let Some(seat) = state.seats.get_mut(id) else {
            return;
        };
        match event {
            wl_pointer::Event::Enter {
                surface, serial, ..
            } => {
                seat.pointer_focus = Some(&surface) == state.surface.as_ref();
                seat.pointer_surface = Some(surface);
                if seat.pointer_focus {
                    seat.serial = Some(serial);
                    state.active = Some(*id);
                }
                for published in &mut state.sources {
                    if let Source::Drag {
                        lifecycle, request, ..
                    } = &mut published.source
                        && lifecycle.pointer_resumed(*id, Instant::now())
                    {
                        events.push((published.client, Event::DragReleased(*request)));
                    }
                }
            }
            wl_pointer::Event::Leave { .. } => {
                seat.pointer_focus = false;
                seat.pointer_surface = None;
                seat.press = None;
                for published in &mut state.sources {
                    if let Source::Drag { lifecycle, .. } = &mut published.source {
                        lifecycle.pointer_left(*id);
                    }
                }
            }
            wl_pointer::Event::Motion { .. } => {
                for published in &mut state.sources {
                    if let Source::Drag {
                        lifecycle, request, ..
                    } = &mut published.source
                        && lifecycle.pointer_resumed(*id, Instant::now())
                    {
                        events.push((published.client, Event::DragReleased(*request)));
                    }
                }
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: button_state,
                ..
            } => {
                if seat.pointer_focus {
                    seat.serial = Some(serial);
                    state.active = Some(*id);
                }
                if button == 0x110 {
                    let pressed = button_state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                    seat.press = if pressed { Some(serial) } else { None };
                    let now = Instant::now();
                    for published in &mut state.sources {
                        if let Source::Drag {
                            lifecycle, request, ..
                        } = &mut published.source
                        {
                            if pressed {
                                let active = lifecycle.is_active();
                                lifecycle.fresh_press(*id, serial, now);
                                if active && !lifecycle.is_active() {
                                    events.push((published.client, Event::DragReleased(*request)));
                                }
                            } else if lifecycle.release_on_seat(*id, now) {
                                events.push((published.client, Event::DragReleased(*request)));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        for (client, event) in events {
            if let Some(reporter) = state.reporter_for(client) {
                reporter.emit(event);
            }
        }
    }
}

impl Dispatch<WlKeyboard, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let focus = if let wl_keyboard::Event::Enter { surface, .. } = &event {
            Some(surface.clone())
        } else {
            state
                .seats
                .get(id)
                .and_then(|seat| seat.keyboard_surface.clone())
        };
        if let Some(client) = focus
            .as_ref()
            .and_then(|surface| state.client_for_surface(surface))
        {
            state.select_client(client);
        }
        let Some(seat) = state.seats.get_mut(id) else {
            return;
        };
        match event {
            wl_keyboard::Event::Enter {
                surface, serial, ..
            } => {
                seat.keyboard_focus = Some(&surface) == state.surface.as_ref();
                seat.keyboard_surface = Some(surface);
                if seat.keyboard_focus {
                    seat.serial = Some(serial);
                    state.active = Some(*id);
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                seat.keyboard_focus = false;
                seat.keyboard_surface = None;
            }
            wl_keyboard::Event::Key { serial, .. } if seat.keyboard_focus => {
                seat.serial = Some(serial);
                state.active = Some(*id);
            }
            _ => {} // The host owns text input, keymap, composition, and shortcuts.
        }
    }
}

impl DataDeviceHandler for State {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        _: f64,
        _: f64,
        surface: &WlSurface,
    ) {
        let Some(client) = self.client_for_surface(surface) else {
            return;
        };
        self.select_client(client);
        self.drag_client = Some(client);
        if Some(surface) != self.surface.as_ref() {
            return;
        }
        if let Some(offer) = device
            .data::<DataDeviceData>()
            .and_then(|data| data.drag_offer())
        {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
            self.own_hover = self.own_request(&offer);
            self.drag_inside = self.inside_window(offer.x, offer.y);
            self.last_motion = None;
            self.update_incoming(&offer, true);
        }
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(client) = self.drag_client.take() {
            self.select_client(client);
        }
        self.drag_inside = false;
        self.reporter.emit(Event::Hover(None));
        if let Some(request) = self.own_hover.take() {
            self.reporter.emit(Event::OwnDrag {
                request,
                position: None,
            });
        }
    }
    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        x: f64,
        y: f64,
    ) {
        if let Some(client) = self.drag_client {
            self.select_client(client);
        }
        // Hyprland can retain the last drag focus over empty desktop while
        // reporting coordinates outside the surface. Withdraw acceptance for
        // incoming drops too, so an empty-desktop release cannot import data.
        let inside = self.inside_window(x, y);
        let crossed_edge = inside != self.drag_inside;
        self.drag_inside = inside;
        if (crossed_edge || self.own_hover.is_none())
            && let Some(offer) = device.data::<DataDeviceData>().and_then(|d| d.drag_offer())
        {
            // Replaceable feedback retains the latest position without queuing motion.
            self.update_incoming(&offer, crossed_edge);
        }
        if let Some(request) = self.own_hover {
            let now = Instant::now();
            if crossed_edge
                || self
                    .last_motion
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(16))
            {
                self.last_motion = Some(now);
                self.reporter.emit(Event::OwnDrag {
                    request,
                    position: inside.then_some([x, y]),
                });
            }
        }
    }
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {} // No clipboard monitoring.
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, device: &WlDataDevice) {
        if let Some(client) = self.drag_client {
            self.select_client(client);
        }
        self.reporter.emit(Event::Hover(None));
        let Some(offer) = device
            .data::<DataDeviceData>()
            .and_then(|data| data.drag_offer())
        else {
            return;
        };
        if Some(&offer.surface) != self.surface.as_ref() || !self.inside_window(offer.x, offer.y) {
            offer.destroy();
            return;
        }
        if let Some(request) = self.own_request(&offer) {
            offer.destroy();
            let source = self.sources.iter().find_map(|s| match &s.source {
                Source::Drag { request: id, .. } if s.client == self.client && *id == request => {
                    Some(s.source.inner().clone())
                }
                _ => None,
            });
            if let Some(source) = source {
                self.end_source(&source, true);
            }
            return;
        }
        if offer.inner().version() >= 3 && self.incoming_action(&offer) != DndAction::Copy {
            offer.destroy();
            self.reporter
                .error("This drop did not negotiate Copy. Use Copy and Paste instead.");
            return;
        }
        if self.io_count >= MAX_IO {
            offer.destroy();
            self.reporter
                .error("Four transfers are already running; try again.");
            return;
        }
        let mimes = offer.with_mime_types(|formats| preferred_mimes(formats, false, true));
        if mimes.is_empty() {
            offer.destroy();
            self.reporter.error(
                "This drop has no supported format. Try text, JPEG XL, AVIF, JPEG, WebP, PNG, or local files.",
            );
            return;
        }
        match pipe::receive(mimes, |mime| {
            offer
                .receive(mime.to_owned())
                .map(file_from_pipe)
                .map_err(|e| e.to_string())
        }) {
            Ok(pipes) => {
                if let Err(error) = self.start_read(pipes, Some(offer), None) {
                    self.reporter.error(error);
                }
            }
            Err(error) => {
                offer.destroy();
                self.reporter.error(error);
            }
        }
    }
}

fn file_from_pipe(pipe: ReadPipe) -> File {
    File::from(OwnedFd::from(pipe))
}

impl DataOfferHandler for State {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

impl DataSourceHandler for State {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }
    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        fd: WritePipe,
    ) {
        if let Some(client) = self
            .sources
            .iter()
            .find(|offer| offer.source.inner() == source)
            .map(|offer| offer.client)
        {
            self.select_client(client);
        }
        if self.io_count >= MAX_IO {
            self.reporter.error("Transfer concurrency limit reached.");
            return;
        }
        let Some(offer) = self
            .sources
            .iter()
            .find(|s| s.source.inner() == source)
            .map(|s| s.offer.clone())
        else {
            return;
        };
        let Some(bytes) = offer.bytes_for(&mime) else {
            return;
        };
        let stop = self.stop.clone();
        let reply = self.reply.clone();
        let client = self
            .sources
            .iter()
            .find(|source_offer| source_offer.source.inner() == source)
            .map(|source_offer| source_offer.client)
            .unwrap_or(self.client);
        let internal = mime.starts_with(&self.self_drag_mime);
        match thread::Builder::new()
            .name("pantry-transfer-write".into())
            .spawn(move || {
                let result = (if internal {
                    Ok(())
                } else {
                    offer.validate_reference()
                })
                .map_err(std::io::Error::other)
                .and_then(|()| pipe::write(File::from(OwnedFd::from(fd)), &bytes, &stop));
                let _ = reply.send(Message {
                    client,
                    command: Command::WriteDone(result),
                });
            }) {
            Ok(job) => {
                self.jobs.push(job);
                self.io_count += 1;
            }
            Err(error) => self.reporter.error(error),
        }
    }
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        self.end_source(source, true);
    }
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        let mut released = None;
        if let Some(published) = self.sources.iter_mut().find(|s| s.source.inner() == source)
            && let Source::Drag {
                lifecycle, request, ..
            } = &mut published.source
            && lifecycle.release(Instant::now())
        {
            released = Some((published.client, *request));
        }
        if let Some((client, request)) = released
            && let Some(reporter) = self.reporter_for(client)
        {
            reporter.emit(Event::DragReleased(request));
        }
    }
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        self.end_source(source, false);
    }
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![SeatState];
}
delegate_registry!(State);
delegate_seat!(State);
delegate_dispatch!(State: [WlDataDeviceManager: GlobalData] => DataDeviceManagerState);
delegate_dispatch!(State: [WlDataDevice: DataDeviceData] => DataDeviceManagerState);
delegate_dispatch!(State: [WlDataSource: DataSourceData] => DataDeviceManagerState);

impl Dispatch<WlDataOffer, DataOfferData> for State {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        data: &DataOfferData,
        connection: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        // SCTK 0.20 discards action events before wl_data_device.enter. Hyprland
        // sends its initial action that early. Preserve it without a toolkit fork.
        if let wl_data_offer::Event::Action { dnd_action } = &event {
            state.offer_actions.retain(|_, (offer, _)| offer.is_alive());
            if state.offer_actions.len() < 64 || state.offer_actions.contains_key(&offer.id()) {
                let action = match dnd_action {
                    WEnum::Value(action) => *action,
                    _ => DndAction::empty(),
                };
                state
                    .offer_actions
                    .insert(offer.id(), (offer.clone(), action));
            }
        }
        let changed = matches!(event, wl_data_offer::Event::Action { .. });
        <DataDeviceManagerState as Dispatch<WlDataOffer, DataOfferData, Self>>::event(
            state, offer, event, data, connection, qh,
        );
        // SCTK's callbacks run under its offer mutex. Inspect MIME data only
        // after dispatch has returned and released that lock.
        if changed
            && let Some(client) = state.drag_client
            && state.select_client(client)
        {
            for seat in state.seats.values() {
                if let Some(drag) = seat.device.data().drag_offer()
                    && drag.inner() == offer
                {
                    state.update_incoming(&drag, true);
                }
            }
        }
    }
}
