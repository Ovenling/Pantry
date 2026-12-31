//! Single-item shell picker. COM interfaces stay on the dialog's own STA.
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::null_mut,
    sync::{Arc, Mutex},
};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
            FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
        },
    },
    core::{Error, HRESULT, Result, w},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, PostMessageW, WM_APP},
    },
};

const CANCEL: u32 = WM_APP + 1;
const CANCELLED: HRESULT = HRESULT::from_win32(ERROR_CANCELLED.0);

#[derive(Default)]
struct State {
    cancelled: bool,
    window: Option<usize>,
}

/// Dropping this handle closes the picker without blocking the UI.
pub struct Cancel(Arc<Mutex<State>>);

impl Drop for Cancel {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap();
        state.cancelled = true;
        if let Some(window) = state.window {
            // SAFETY: The mutex prevents destruction until the message is queued.
            unsafe { PostMessageW(window as HWND, CANCEL, 0, 0) };
        }
    }
}

pub fn start(
    directory: bool,
    complete: impl FnOnce(std::result::Result<Option<PathBuf>, String>) + Send + 'static,
) -> std::result::Result<Cancel, String> {
    let cancel = Cancel(Arc::default());
    let state = cancel.0.clone();
    std::thread::Builder::new()
        .name("pantry-file-chooser".into())
        .spawn(move || {
            // SAFETY: This thread owns its apartment, and choose drops every COM
            // interface before the matching uninitialization on the same thread.
            let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .and_then(|()| {
                    let result = choose(directory, &state);
                    // SAFETY: The initialization above succeeded on this thread.
                    unsafe { CoUninitialize() };
                    result
                });
            complete(result.map_err(|error| format!("Native file chooser: {error}")));
        })
        .map_err(|error| error.to_string())?;
    Ok(cancel)
}

fn choose(directory: bool, state: &Mutex<State>) -> Result<Option<PathBuf>> {
    // SAFETY: Called on the initialized dialog STA. All option strings are
    // static, NUL-terminated UTF-16. No shell pointers are sent to the UI thread.
    let dialog: IFileOpenDialog = unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let options = dialog.GetOptions()?
            | FOS_NOCHANGEDIR
            | FOS_FORCEFILESYSTEM
            | FOS_PATHMUSTEXIST
            | FOS_DONTADDTORECENT;
        if directory {
            dialog.SetOptions(options | FOS_PICKFOLDERS)?;
            dialog.SetTitle(w!("Choose a replacement folder"))?;
        } else {
            dialog.SetOptions(options | FOS_FILEMUSTEXIST)?;
            dialog.SetTitle(w!("Choose a replacement file"))?;
        }
        dialog
    };
    if !show(&dialog, state)? {
        return Ok(None);
    }
    // SAFETY: The shell returns a task-allocated, NUL-terminated filesystem
    // path. Copy its original UTF-16 units before freeing it exactly once.
    unsafe {
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let file = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(file.into()))
    }
}

// The dialog's modal loop dispatches messages for this private window. This
// allows cancellation without polling or calling a COM object across apartments.
fn show(dialog: &IFileOpenDialog, state: &Mutex<State>) -> Result<bool> {
    let mut pending = state.lock().unwrap();
    if pending.cancelled {
        return Ok(false);
    }
    // SAFETY: The built-in STATIC class creates a message-only window. Its
    // subclass has exclusive access on this thread and is detached before
    // returning, while the borrowed dialog is still live.
    unsafe {
        let window = CreateWindowExW(
            0,
            w!("STATIC").0,
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            std::ptr::null(),
        );
        if window.is_null() {
            return Err(Error::from_thread());
        }
        if SetWindowSubclass(
            window,
            Some(cancel_proc),
            1,
            std::ptr::from_ref(dialog) as usize,
        ) == 0
        {
            let error = Error::from_thread();
            DestroyWindow(window);
            return Err(error);
        }
        pending.window = Some(window as usize);
        drop(pending);
        let result = dialog.Show(None);
        state.lock().unwrap().window = None;
        RemoveWindowSubclass(window, Some(cancel_proc), 1);
        DestroyWindow(window);
        match result {
            Ok(()) => Ok(true),
            Err(error) if error.code() == CANCELLED => Ok(false),
            Err(error) => Err(error),
        }
    }
}

unsafe extern "system" fn cancel_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    if message == CANCEL {
        // SAFETY: show keeps the IFileOpenDialog alive during dispatch and
        // attaches this callback only to its own STA's message window.
        let _ = unsafe { (&*(data as *const IFileOpenDialog)).Close(CANCELLED) };
        return 0;
    }
    // SAFETY: Forward unhandled messages unchanged along this subclass chain.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}
