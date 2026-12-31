//! Native transfers and renderer cleanup are isolated from the portable model.

use pantry_transfer::Offer;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use winit::{event_loop::OwnedDisplayHandle, window::Window};

#[cfg(target_os = "linux")]
mod incoming;

/// Representations in import order, from a single clipboard or drag offer.
#[derive(Debug)]
pub struct Incoming(pub Vec<(String, Vec<u8>)>);

type Repaint = Arc<dyn Fn() + Send + Sync>;
/// Must return promptly: invoked on the native worker even while no window is mapped.
pub type FailureHandler = Arc<dyn Fn(&str) + Send + Sync>;
pub const OVERFLOW_ERROR: &str = "Native event queue overflowed. Retry the last transfer.";

#[cfg(target_os = "linux")]
mod pipe;
#[cfg(target_os = "linux")]
mod render_cleanup;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod win;
#[cfg(target_os = "linux")]
mod x11;

/// End the resident's completed EGL rendering session on the event-loop thread.
/// Call only after the window, painter and GL context have been destroyed.
pub fn release_render_thread() -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        render_cleanup::release()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(false)
    }
}

/// Return freed allocator pages after a preview batch or renderer teardown.
/// Live jar contents, history and warm caches are unaffected.
pub fn release_unused_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: glibc's malloc_trim is thread-safe and only releases whole free
    // pages managed by its allocator. It accepts a byte count, not a pointer,
    // and cannot invalidate any live Rust allocations or other workers' data.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Capabilities {
    pub clipboard: bool,
    pub drag: bool,
}

impl Capabilities {
    pub const WAYLAND: Self = Self {
        clipboard: true,
        drag: true,
    };
    pub const X11: Self = Self {
        clipboard: true,
        drag: true,
    };
}

#[derive(Debug)]
pub enum Event {
    Ready(Capabilities),
    Hover(Option<[f64; 2]>),
    /// Surface-local logical coordinates at the time a native drop was accepted.
    DropStarted {
        id: u64,
        position: [f64; 2],
    },
    DropFinished {
        id: u64,
        result: Result<Incoming, String>,
    },
    Received(Incoming),
    /// The native clipboard source was published for this copy request.
    Copied {
        request: u64,
    },
    Status(String),
    Error(String),
    Unavailable(String),
    Overflow,
    /// The compositor now owns the pointer gesture.
    DragStarted(u64),
    /// The pointer gesture ended; the receiver may still be using its offer.
    DragReleased(u64),
    DragEnded {
        request: u64,
        cancelled: bool,
    },
    OwnDrag {
        request: u64,
        position: Option<[f64; 2]>,
    },
    TextReceived {
        request: u64,
        result: Result<String, String>,
    },
}

/// Pointer feedback is replaceable; it must not consume transfer result slots.
#[derive(Default)]
struct Feedback {
    hover: Option<Event>,
    own_drag: Option<Event>,
}

impl Feedback {
    fn take(&mut self) -> impl Iterator<Item = Event> + use<> {
        [self.hover.take(), self.own_drag.take()]
            .into_iter()
            .flatten()
    }
}

/// Drop before eframe tears down its event loop.
pub struct Transfers {
    pub backend: &'static str,
    events: mpsc::Receiver<Event>,
    feedback: Arc<Mutex<Feedback>>,
    overflow: Arc<AtomicBool>,
    repaint: Arc<OnceLock<Repaint>>,
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::Bridge>,
    #[cfg(target_os = "linux")]
    x11: Option<x11::Bridge>,
    #[cfg(windows)]
    windows: win::Bridge,
}

impl Transfers {
    /// Register the native receiver before eframe initializes its clipboard.
    pub fn prepare(display: OwnedDisplayHandle, _failure: FailureHandler) -> Result<Self, String> {
        let backend = match display
            .display_handle()
            .map_err(|e| e.to_string())?
            .as_raw()
        {
            RawDisplayHandle::Wayland(_) => "Wayland",
            RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => "X11",
            RawDisplayHandle::Windows(_) => "Windows",
            _ => "Other",
        };
        let (_tx, events) = mpsc::sync_channel(8);
        let feedback = Arc::new(Mutex::new(Feedback::default()));
        let overflow = Arc::new(AtomicBool::new(false));
        let repaint = Arc::new(OnceLock::new());
        #[cfg(any(target_os = "linux", windows))]
        let reporter = Reporter {
            tx: _tx,
            feedback: feedback.clone(),
            repaint: repaint.clone(),
            overflow: overflow.clone(),
            failure: _failure,
        };
        #[cfg(target_os = "linux")]
        let wayland = if backend == "Wayland" {
            Some(wayland::Bridge::prepare(display, reporter.clone())?)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let x11 = if backend == "X11" {
            Some(x11::Bridge::attach(reporter)?)
        } else {
            None
        };
        Ok(Self {
            backend,
            events,
            feedback,
            overflow,
            repaint,
            #[cfg(target_os = "linux")]
            wayland,
            #[cfg(target_os = "linux")]
            x11,
            #[cfg(windows)]
            windows: win::Bridge::new(reporter)?,
        })
    }

    pub fn attach_window(&mut self, _window: Arc<Window>, repaint: Repaint) -> Result<(), String> {
        let _ = self.repaint.set(repaint);
        #[cfg(windows)]
        self.windows.attach_window(_window)?;
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &mut self.wayland {
            bridge.attach_window(_window)?;
        } else if let Some(bridge) = &self.x11 {
            bridge.attach_window(&_window)?;
        }
        Ok(())
    }

    /// Release the window while keeping the display and clipboard sources alive.
    pub fn detach_window(&mut self) -> Result<(), String> {
        #[cfg(windows)]
        self.windows.detach_window();
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &mut self.wayland {
            bridge.detach_window()?;
        } else if let Some(bridge) = &self.x11 {
            bridge.detach_window()?;
        }
        Ok(())
    }

    pub fn paste_text(&self, _request: u64) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.wayland {
            return bridge.paste_text(_request);
        }
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.x11 {
            return bridge.paste_text(_request);
        }
        #[cfg(windows)]
        return self.windows.paste_text(_request);
        #[cfg(not(windows))]
        Err("Native text paste is unavailable on this backend.".into())
    }

    pub fn poll(&self) -> impl Iterator<Item = Event> + '_ {
        self.feedback
            .lock()
            .unwrap()
            .take()
            .chain(self.events.try_iter())
            .chain(
                self.overflow
                    .swap(false, Ordering::Relaxed)
                    .then_some(Event::Overflow),
            )
    }

    pub fn copy(&self, _offer: Arc<Offer>, _request: u64) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.wayland {
            return bridge.copy(_offer, _request);
        }
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.x11 {
            return bridge.copy(_offer, _request);
        }
        #[cfg(windows)]
        return self.windows.copy(_offer, _request);
        #[cfg(not(windows))]
        Err("Native file/image clipboard support is not implemented on this backend yet.".into())
    }

    pub fn paste(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.wayland {
            return bridge.paste();
        }
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.x11 {
            return bridge.paste();
        }
        #[cfg(windows)]
        return self.windows.paste();
        #[cfg(not(windows))]
        Err("Use Ctrl+V for text on this backend. Native file/image paste is pending.".into())
    }

    pub fn drag(&self, _offer: Arc<Offer>, _request: u64) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.wayland {
            return bridge.drag(_offer, _request);
        }
        #[cfg(target_os = "linux")]
        if let Some(bridge) = &self.x11 {
            return bridge.drag(_offer, _request);
        }
        #[cfg(windows)]
        return self.windows.drag(_offer, _request);
        #[cfg(not(windows))]
        Err("Outgoing native drag is not implemented on this backend yet.".into())
    }
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Clone)]
pub(crate) struct Reporter {
    tx: mpsc::SyncSender<Event>,
    feedback: Arc<Mutex<Feedback>>,
    repaint: Arc<OnceLock<Repaint>>,
    overflow: Arc<AtomicBool>,
    failure: FailureHandler,
}
#[cfg(any(target_os = "linux", windows))]
impl Reporter {
    pub fn emit(&self, event: Event) {
        match event {
            Event::Hover(_) => self.feedback.lock().unwrap().hover = Some(event),
            Event::OwnDrag { .. } => self.feedback.lock().unwrap().own_drag = Some(event),
            _ => {
                if let Event::Error(error)
                | Event::Unavailable(error)
                | Event::DropFinished {
                    result: Err(error), ..
                } = &event
                {
                    (self.failure)(error);
                }
                if self.tx.try_send(event).is_err() && !self.overflow.swap(true, Ordering::Relaxed)
                {
                    (self.failure)(OVERFLOW_ERROR);
                }
            }
        }
        if let Some(repaint) = self.repaint.get() {
            repaint();
        }
    }
    #[cfg(target_os = "linux")]
    pub fn error(&self, error: impl ToString) {
        self.emit(Event::Error(error.to_string()));
    }
    #[cfg(target_os = "linux")]
    pub fn write_result(&self, result: std::io::Result<()>) {
        if let Err(error) = result {
            if matches!(
                error.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::Interrupted
            ) {
                // A recipient may stop reading intentionally; shutdown also cancels IO.
                self.emit(Event::Status(error.to_string()));
            } else {
                self.error(error);
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn drag_feedback_does_not_displace_completion_events() {
        let (tx, rx) = mpsc::sync_channel(2);
        let failures = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = failures.clone();
        let reporter = Reporter {
            tx,
            feedback: Arc::default(),
            repaint: Arc::default(),
            overflow: Arc::default(),
            failure: Arc::new(move |error| seen.lock().unwrap().push(error.to_owned())),
        };
        for n in 0..100 {
            reporter.emit(Event::OwnDrag {
                request: 7,
                position: Some([f64::from(n), 0.0]),
            });
            reporter.emit(Event::Hover((n % 2 == 0).then_some([f64::from(n), 0.0])));
        }
        reporter.emit(Event::DragReleased(7));
        reporter.emit(Event::DragEnded {
            request: 7,
            cancelled: false,
        });
        assert!(failures.lock().unwrap().is_empty());
        assert!(matches!(rx.try_recv(), Ok(Event::DragReleased(7))));
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::DragEnded {
                request: 7,
                cancelled: false
            })
        ));
        let feedback: Vec<_> = reporter.feedback.lock().unwrap().take().collect();
        assert!(matches!(feedback[0], Event::Hover(None)));
        assert!(matches!(
            feedback[1],
            Event::OwnDrag {
                request: 7,
                position: Some([99.0, 0.0])
            }
        ));
        assert_eq!(feedback.len(), 2);
        assert_eq!(reporter.feedback.lock().unwrap().take().count(), 0);
    }

    #[test]
    fn failures_are_reported_without_polling_and_overflow_is_coalesced() {
        let (tx, rx) = mpsc::sync_channel(2);
        let failures = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = failures.clone();
        let reporter = Reporter {
            tx,
            feedback: Arc::default(),
            repaint: Arc::default(),
            overflow: Arc::default(),
            failure: Arc::new(move |error| seen.lock().unwrap().push(error.to_owned())),
        };
        reporter.emit(Event::DragEnded {
            request: 1,
            cancelled: true,
        });
        reporter.emit(Event::Status("successful copy".into()));
        assert!(failures.lock().unwrap().is_empty());
        reporter.error("missing file");
        reporter.emit(Event::Unavailable("worker stopped".into()));
        assert_eq!(
            *failures.lock().unwrap(),
            ["missing file", OVERFLOW_ERROR, "worker stopped"]
        );
        assert_eq!(rx.try_iter().count(), 2);
        reporter.overflow.store(false, Ordering::Relaxed);
        reporter.error("empty clipboard");
        assert!(matches!(rx.try_recv(), Ok(Event::Error(_))));
        assert_eq!(failures.lock().unwrap().last().unwrap(), "empty clipboard");
        let before = failures.lock().unwrap().len();
        reporter.write_result(Err(std::io::ErrorKind::BrokenPipe.into()));
        reporter.write_result(Err(std::io::ErrorKind::Interrupted.into()));
        assert_eq!(failures.lock().unwrap().len(), before);
        let _ = rx.try_iter().count();
        reporter.write_result(Err(std::io::Error::other("missing original")));
        assert_eq!(failures.lock().unwrap().last().unwrap(), "missing original");
    }
}
