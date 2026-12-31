//! OLE owns a delayed-rendering data object in this thread's apartment.
//! Keep pumping its messages even while every shelf window is hidden.
use super::{Apartment, data};
use crate::{Event, Reporter};
use pantry_transfer::Offer;
use std::{
    os::windows::io::AsRawHandle,
    sync::{Arc, Mutex, Weak, mpsc},
    thread,
};
use uuid::Uuid;
use windows::Win32::{
    Foundation::{HANDLE, LPARAM, WPARAM},
    System::{
        Ole::{OleFlushClipboard, OleGetClipboard, OleSetClipboard},
        Threading::{GetCurrentThreadId, WaitForSingleObject},
    },
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
        TranslateMessage, WM_APP, WM_QUIT,
    },
};

pub enum Task {
    Copy(Arc<Offer>, u64),
    Paste,
    Text(u64),
}

pub struct Worker {
    id: u32,
    tx: mpsc::SyncSender<(Reporter, Task)>,
    handle: thread::JoinHandle<()>,
}

impl Worker {
    pub fn shared() -> Result<Arc<Self>, String> {
        static INSTANCE: Mutex<Weak<Worker>> = Mutex::new(Weak::new());
        let mut slot = INSTANCE.lock().unwrap();
        if let Some(worker) = slot.upgrade() {
            return Ok(worker);
        }
        let (tx, rx) = mpsc::sync_channel(16);
        let (ready, wait) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("pantry-ole-clipboard".into())
            .spawn(move || run(ready, rx))
            .map_err(|e| e.to_string())?;
        let id = wait.recv().map_err(|e| e.to_string())??;
        let worker = Arc::new(Self { id, tx, handle });
        *slot = Arc::downgrade(&worker);
        Ok(worker)
    }

    pub fn send(&self, reporter: Reporter, task: Task) -> Result<(), String> {
        self.tx
            .try_send((reporter, task))
            .map_err(|_| "The Windows clipboard is busy or unavailable.".to_owned())?;
        // SAFETY: the worker created its message queue before reporting its ID.
        // No pointers cross the thread boundary in the wake-up message.
        unsafe { PostThreadMessageW(self.id, WM_APP, WPARAM(0), LPARAM(0)) }
            .map_err(|e| format!("Cannot wake the clipboard worker: {e}"))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !self.handle.is_finished() {
            // SAFETY: the worker owns its message queue and its JoinHandle stays
            // live throughout the wait. Allow it to flush delayed clipboard data
            // before process exit, but don't hang on an unresponsive peer.
            unsafe {
                let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
                let _ = WaitForSingleObject(HANDLE(self.handle.as_raw_handle()), 250);
            }
        }
    }
}

fn run(ready: mpsc::SyncSender<Result<u32, String>>, rx: mpsc::Receiver<(Reporter, Task)>) {
    let _ole = match Apartment::init() {
        Ok(guard) => guard,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let mut msg = MSG::default();
    // SAFETY: msg is writable and PeekMessage creates this thread's queue.
    let id = unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        GetCurrentThreadId()
    };
    if ready.send(Ok(id)).is_err() {
        return;
    }
    // SAFETY: GetMessage writes msg on this STA; negative return is an error.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if !msg.hwnd.is_invalid() {
            // SAFETY: dispatch only messages retrieved from this thread's queue.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // OLE can run nested message loops, so drain all pending commands.
        for (reporter, task) in rx.try_iter() {
            let event = match task {
                Task::Copy(offer, request) => publish(&offer).map(|()| Event::Copied { request }),
                Task::Paste => read()
                    .and_then(|object| data::incoming(&object))
                    .map(Event::Received),
                Task::Text(request) => Ok(Event::TextReceived {
                    request,
                    result: read().and_then(|object| data::text(&object)),
                }),
            };
            reporter.emit(event.unwrap_or_else(Event::Error));
        }
    }
    // SAFETY: release any remaining delayed formats owned by this OLE STA.
    let _ = unsafe { OleFlushClipboard() };
}

fn publish(offer: &Offer) -> Result<(), String> {
    let directory = std::env::temp_dir().join(format!("ing.ovenl.pantry.copy-{}", Uuid::new_v4()));
    let offer = offer.for_copy(&directory).map_err(|e| e.to_string())?;
    let object = data::outgoing(offer)?;
    // SAFETY: OLE retains the provider (and any staged files) until replacement.
    unsafe { OleSetClipboard(&object) }.map_err(|e| format!("Cannot copy to the clipboard: {e}"))
}

fn read() -> Result<windows::Win32::System::Com::IDataObject, String> {
    // SAFETY: called on the initialized clipboard STA. The object stays here.
    unsafe { OleGetClipboard() }.map_err(|e| format!("Cannot read the clipboard: {e}"))
}
