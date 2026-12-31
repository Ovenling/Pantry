use super::{Event, Incoming, MIME_TEXT, Offer, Reporter, limit_for, preferred_mimes};
use ovenling_x11::dnd::{DragEvent, DropEvent, Source, Target, Transfer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::{Arc, Weak},
    thread,
    time::Duration,
};
use winit::window::Window;

pub(super) struct Attached {
    target: Target,
    window: Weak<Window>,
}
impl Attached {
    pub(super) fn new(window: &Arc<Window>) -> Result<Self, String> {
        let id = match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
            RawWindowHandle::Xlib(w) => w.window as u32,
            RawWindowHandle::Xcb(w) => w.window.get(),
            _ => return Err("Expected an X11 window".into()),
        };
        let target = Target::attach(id).map_err(|e| e.to_string())?;
        Ok(Self {
            target,
            window: Arc::downgrade(window),
        })
    }
}
struct Drag {
    source: Source,
    request: u64,
    // Keep staged URI paths alive until the target sends XdndFinished.
    _offer: Offer,
}
pub(super) struct Transfers {
    pub(super) attached: Option<Attached>,
    source: Option<Drag>,
    reads: Vec<thread::JoinHandle<()>>,
    next: u64,
    marker: String,
}

impl Transfers {
    pub(super) fn new() -> Self {
        Self {
            attached: None,
            source: None,
            reads: vec![],
            next: 0,
            marker: format!("application/x-pantry-self-{}", uuid::Uuid::new_v4()),
        }
    }
    pub(super) fn active(&self) -> bool {
        self.source.is_some()
    }
    pub(super) fn target(&self) -> Option<&ovenling_x11::Desktop> {
        self.attached.as_ref().map(|a| a.target.display())
    }
    pub(super) fn start(
        &mut self,
        reporter: &Reporter,
        offer: Arc<Offer>,
        request: u64,
    ) -> super::Result<()> {
        if self.source.is_some() || self.attached.is_none() {
            return Err("No available X11 drag source".into());
        }
        offer.validate_reference()?;
        let directory = std::env::temp_dir().join(format!(
            "ing.ovenl.pantry.file_drag-{}",
            uuid::Uuid::new_v4()
        ));
        let offer = offer.for_file_drag(&directory)?;
        let mut types = offer.representations.clone();
        if let Some(text) = offer.bytes_for(MIME_TEXT) {
            types.push(("UTF8_STRING".into(), text));
        }
        types.push((self.marker.clone(), Arc::from(request.to_le_bytes())));
        let mut source = Source::start(types)?;
        // A small stack follows the pointer for grouped offers as well.
        let count = offer
            .bytes_for(pantry_transfer::MIME_URI)
            .map_or(1, |data| {
                data.split(|b| *b == b'\n')
                    .filter(|line| !line.is_empty())
                    .count()
            });
        let pixels = badge(count);
        let _ = source.preview(36, 36, &pixels);
        self.source = Some(Drag {
            source,
            request,
            _offer: offer,
        });
        reporter.emit(Event::DragStarted(request));
        Ok(())
    }
    pub(super) fn tick(&mut self, reporter: &Reporter) {
        if let Some(drag) = &mut self.source {
            let request = drag.request;
            match drag.source.tick() {
                Ok(DragEvent::Moving | DragEvent::Waiting) => {}
                Ok(DragEvent::Released) => reporter.emit(Event::DragReleased(request)),
                result => {
                    let cancelled = !matches!(result, Ok(DragEvent::Finished(true)));
                    self.source = None;
                    reporter.emit(Event::DragEnded { request, cancelled });
                    if let Err(error) = result {
                        reporter.error(error);
                    }
                }
            }
        }
        self.reads.retain(|t| !t.is_finished());
        let Some(attached) = &mut self.attached else {
            return;
        };
        let Some(window) = attached.window.upgrade() else {
            self.attached = None;
            return;
        };
        let point = |p: [i32; 2]| p.map(|v| f64::from(v) / window.scale_factor());
        for _ in 0..32 {
            let next = attached.target.poll(|mimes| {
                self.reads.len() < 4
                    && !mimes.contains(&self.marker)
                    && !preferred(mimes).is_empty()
            });
            match next {
                Ok(None) => break,
                Err(error) => {
                    reporter.error(error);
                    self.attached = None;
                    break;
                }
                Ok(Some(DropEvent::Hover(p))) => reporter.emit(Event::Hover(Some(point(p)))),
                Ok(Some(DropEvent::Leave)) => reporter.emit(Event::Hover(None)),
                Ok(Some(DropEvent::Drop(drop))) => {
                    self.next = self.next.wrapping_add(1);
                    let id = self.next;
                    reporter.emit(Event::DropStarted {
                        id,
                        position: point(drop.point),
                    });
                    reporter.emit(Event::Hover(None));
                    let out = reporter.clone();
                    match thread::Builder::new()
                        .name("pantry-x11-drop".into())
                        .spawn(move || {
                            let result = read(&drop);
                            let _ = drop.finish(result.is_ok());
                            out.emit(Event::DropFinished { id, result });
                        }) {
                        Ok(worker) => self.reads.push(worker),
                        Err(e) => reporter.emit(Event::DropFinished {
                            id,
                            result: Err(e.to_string()),
                        }),
                    }
                }
            }
        }
    }
}
fn preferred(formats: &[String]) -> Vec<String> {
    let mut preferred = preferred_mimes(formats, false, true);
    if preferred.is_empty() && formats.iter().any(|f| f == "UTF8_STRING") {
        preferred.push("UTF8_STRING".into());
    }
    preferred
}
fn read(drop: &Transfer) -> Result<Incoming, String> {
    let reader = drop.reader().map_err(|e| e.to_string())?;
    let mut incoming = Vec::new();
    let mut last = String::from("No supported X11 drop type");
    for mime in preferred(&drop.formats) {
        let kind = if mime == "UTF8_STRING" {
            MIME_TEXT
        } else {
            &mime
        };
        match reader.read(&mime, limit_for(kind), Duration::from_secs(6)) {
            Ok(bytes) if !bytes.is_empty() => incoming.push((kind.into(), bytes)),
            Ok(_) => {}
            Err(e) => last = e.to_string(),
        }
    }
    if incoming.is_empty() {
        Err(last)
    } else {
        Ok(Incoming(incoming))
    }
}
fn badge(count: usize) -> Vec<u8> {
    let mut pixels = vec![0; 36 * 36 * 4];
    for card in (0..count.clamp(1, 3)).rev() {
        let offset = card * 5;
        for y in 0..26 {
            for x in 0..22 {
                let i = ((y + offset) * 36 + x + offset) * 4;
                let color = if x == 0 || x == 21 || y == 0 || y == 25 {
                    [28, 38, 44, 255]
                } else if y < 7 {
                    [68, 145, 241, 255]
                } else {
                    [209, 232, 251, 255]
                };
                pixels[i..i + 4].copy_from_slice(&color);
            }
        }
    }
    pixels
}
