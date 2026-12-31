//! OLE requires the drop target and drag source to run on the window's STA.
//! Clipboard work uses a separate shared STA so a shelf can release its window.
mod clipboard;
mod data;
mod dib;
mod target;

use crate::{Capabilities, Event, Reporter};
use pantry_transfer::Offer;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, marker::PhantomData, rc::Rc, sync::Arc};
use uuid::Uuid;
use windows::Win32::{
    Foundation::HWND,
    System::Ole::{
        DROPEFFECT_COPY, DROPEFFECT_NONE, OleInitialize, OleUninitialize, RegisterDragDrop,
        RevokeDragDrop,
    },
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        Shell::SHDoDragDrop,
    },
};
use winit::window::Window;

struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn init() -> Result<Self, String> {
        // SAFETY: reserved argument is null. The non-Send guard balances the
        // successful call (including S_FALSE) on this thread.
        unsafe { OleInitialize(None) }.map_err(|error| error.to_string())?;
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: paired with successful OleInitialize on this thread.
        unsafe { OleUninitialize() };
    }
}

struct Registration {
    hwnd: HWND,
    _window: Arc<Window>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: the registration holds the winit window and belongs to this
        // STA. WM_DESTROY may already have revoked our registration.
        let _ = unsafe { RevokeDragDrop(self.hwnd) };
    }
}

pub struct Bridge {
    reporter: Reporter,
    clipboard: Arc<clipboard::Worker>,
    registration: Option<Registration>,
    dragging: Rc<Cell<bool>>,
    // Must outlive the registration and all of the window's OLE calls.
    _apartment: Apartment,
}

impl Bridge {
    pub fn new(reporter: Reporter) -> Result<Self, String> {
        let apartment = Apartment::init()?;
        let clipboard = clipboard::Worker::shared()?;
        reporter.emit(Event::Ready(Capabilities {
            clipboard: true,
            drag: true,
        }));
        Ok(Self {
            reporter,
            clipboard,
            registration: None,
            dragging: Rc::default(),
            _apartment: apartment,
        })
    }

    pub fn attach_window(&mut self, window: Arc<Window>) -> Result<(), String> {
        let RawWindowHandle::Win32(raw) =
            window.window_handle().map_err(|e| e.to_string())?.as_raw()
        else {
            return Err("Expected a Win32 shelf window.".into());
        };
        let hwnd = HWND(raw.hwnd.get() as *mut _);
        if self.registration.as_ref().is_some_and(|r| r.hwnd == hwnd) {
            return Ok(());
        }
        let target = target::create(hwnd, self.reporter.clone(), self.dragging.clone());
        // SAFETY: the window is live on this STA, and OLE retains its own
        // reference until the matching RevokeDragDrop.
        unsafe { RegisterDragDrop(hwnd, &target) }
            .map_err(|e| format!("Could not register Pantry's drop target: {e}"))?;
        self.registration = Some(Registration {
            hwnd,
            _window: window,
        });
        Ok(())
    }

    pub fn detach_window(&mut self) {
        self.registration = None;
    }

    pub fn copy(&self, offer: Arc<Offer>, request: u64) -> Result<(), String> {
        self.clipboard
            .send(self.reporter.clone(), clipboard::Task::Copy(offer, request))
    }

    pub fn paste_text(&self, request: u64) -> Result<(), String> {
        self.clipboard
            .send(self.reporter.clone(), clipboard::Task::Text(request))
    }

    pub fn paste(&self) -> Result<(), String> {
        self.clipboard
            .send(self.reporter.clone(), clipboard::Task::Paste)
    }

    pub fn drag(&self, offer: Arc<Offer>, request: u64) -> Result<(), String> {
        let window = self
            .registration
            .as_ref()
            .ok_or("The shelf window is not attached.")?;
        if self.dragging.get() {
            return Err("A drag is already active.".into());
        }
        // The original offer caches the staged file for asynchronous receivers.
        let directory =
            std::env::temp_dir().join(format!("ing.ovenl.pantry.drag-{}", Uuid::new_v4()));
        let offer = offer.for_file_drag(&directory).map_err(|e| e.to_string())?;
        let object = data::outgoing(offer)?;
        // SAFETY: this call only queries the physical left button.
        if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
            return Err("Hold the left mouse button to drag an item.".into());
        }
        self.dragging.set(true);
        self.reporter.emit(Event::DragStarted(request));
        // SAFETY: SHDoDragDrop runs a nested message loop. The STA owns the
        // live window and data object. The default source handles Esc and
        // button release. No mutable borrows are held during OLE callbacks.
        let result = unsafe { SHDoDragDrop(Some(window.hwnd), &object, None, DROPEFFECT_COPY) };
        self.dragging.set(false);
        self.reporter.emit(Event::DragReleased(request));
        self.reporter.emit(Event::DragEnded {
            request,
            cancelled: result
                .as_ref()
                .map_or(true, |effect| *effect == DROPEFFECT_NONE),
        });
        result
            .map(|_| ())
            .map_err(|e| format!("Could not drag this selection: {e}"))
    }
}
