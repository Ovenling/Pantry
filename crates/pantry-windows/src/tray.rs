//! Session tray and cursor sampling. No mouse or keyboard hooks.
use std::{
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const TRAY: u32 = WM_APP + 42;
const ACTION: u32 = TRAY + 1;
const NEW_TASKBAR: u32 = TRAY + 2;

pub enum Event {
    Toggle,
    Settings,
    About,
    Quit,
    Shake(u8),
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: the OS provides a live window and message arguments. Popup
    // strings are static, and this thread owns the popup and its destruction.
    unsafe {
        if msg == TRAY {
            let command = match lp as u32 {
                WM_LBUTTONUP => 1,
                WM_RBUTTONUP => {
                    let menu = CreatePopupMenu();
                    if menu.is_null() {
                        return 0;
                    }
                    AppendMenuW(menu, MF_STRING, 1, w!("Toggle Main Shelf"));
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(menu, MF_STRING, 2, w!("Settings…"));
                    AppendMenuW(menu, MF_STRING, 4, w!("About Pantry"));
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(menu, MF_STRING, 3, w!("Quit Pantry"));
                    let mut p = POINT::default();
                    GetCursorPos(&mut p);
                    SetForegroundWindow(hwnd);
                    let id = TrackPopupMenu(
                        menu,
                        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                        p.x,
                        p.y,
                        0,
                        hwnd,
                        std::ptr::null(),
                    );
                    DestroyMenu(menu);
                    id
                }
                _ => 0,
            };
            PostMessageW(hwnd, ACTION, command as usize, 0);
            return 0;
        }
        if msg >= 0xc000 && msg == RegisterWindowMessageW(w!("TaskbarCreated")) {
            PostMessageW(hwnd, NEW_TASKBAR, 0, 0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

pub struct Tray {
    id: u32,
    active: Arc<AtomicBool>,
}
impl Tray {
    pub fn start(send: impl Fn(Event) + Send + 'static) -> Self {
        let active = Arc::new(AtomicBool::new(false));
        let flag = active.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: one thread owns a hidden window, its tray registration
            // and message loop. Resources are released on WM_QUIT.
            unsafe {
                let module = GetModuleHandleW(std::ptr::null());
                let class = WNDCLASSW {
                    hInstance: module,
                    lpfnWndProc: Some(procedure),
                    lpszClassName: w!("OvenlingPantryTray"),
                    ..Default::default()
                };
                RegisterClassW(&class);
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    class.lpszClassName,
                    w!("Pantry tray"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    module,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return;
                }
                let mut icon = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                    uCallbackMessage: TRAY,
                    hIcon: LoadIconW(module, 1usize as _),
                    ..Default::default()
                };
                for (cell, c) in icon.szTip.iter_mut().zip("Pantry".encode_utf16()) {
                    *cell = c;
                }
                Shell_NotifyIconW(NIM_ADD, &icon);
                let _ = tx.send(GetCurrentThreadId());
                let mut msg = MSG::default();
                let mut detector = Shake::default();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    match msg.message {
                        ACTION => match msg.wParam {
                            1 => send(Event::Toggle),
                            2 => send(Event::Settings),
                            3 => send(Event::Quit),
                            4 => send(Event::About),
                            _ => {}
                        },
                        NEW_TASKBAR => {
                            Shell_NotifyIconW(NIM_ADD, &icon);
                        }
                        WM_APP => {
                            if flag.load(Ordering::Acquire) {
                                SetTimer(hwnd, 1, 25, None);
                            } else {
                                KillTimer(hwnd, 1);
                            }
                            detector = Shake::default();
                        }
                        WM_TIMER if msg.hwnd == hwnd => {
                            let mut mask = 0;
                            for (key, bit) in [(VK_CONTROL, 1), (VK_MENU, 2), (VK_SHIFT, 4)] {
                                if GetAsyncKeyState(key as i32) < 0 {
                                    mask |= bit;
                                }
                            }
                            let mut pos = POINT::default();
                            if mask == 0 || GetCursorPos(&mut pos) == 0 {
                                detector = Shake::default();
                            } else if detector.sample(mask, pos) {
                                send(Event::Shake(mask));
                            }
                        }
                        _ => {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                }
                Shell_NotifyIconW(NIM_DELETE, &icon);
                DestroyWindow(hwnd);
            }
        });
        Self {
            id: rx.recv().unwrap_or(0),
            active,
        }
    }
    pub fn enable(&self, enabled: bool) {
        if self.id != 0 && self.active.swap(enabled, Ordering::AcqRel) != enabled {
            // SAFETY: this private thread message carries no pointers.
            unsafe {
                PostThreadMessageW(self.id, WM_APP, 0, 0);
            }
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        if self.id != 0 {
            // SAFETY: requesting shutdown on our own message queue.
            unsafe {
                PostThreadMessageW(self.id, WM_QUIT, 0, 0);
            }
        }
    }
}

#[derive(Default)]
struct Shake {
    mask: u8,
    anchor: POINT,
    last: Option<Instant>,
    direction: (i64, i64),
    turns: u8,
    triggered: bool,
}
impl Shake {
    fn sample(&mut self, mask: u8, p: POINT) -> bool {
        if self.mask != mask {
            *self = Self {
                mask,
                anchor: p,
                ..Default::default()
            };
            return false;
        }
        if self.triggered {
            return false;
        }
        let dx = p.x as i64 - self.anchor.x as i64;
        let dy = p.y as i64 - self.anchor.y as i64;
        if dx * dx + dy * dy < 36 * 36 {
            return false;
        }
        if self.last.is_none_or(|t| t.elapsed().as_millis() > 220) {
            self.turns = 0;
        } else if dx * self.direction.0 + dy * self.direction.1 < 0 {
            self.turns += 1;
        }
        self.last = Some(Instant::now());
        self.direction = (dx, dy);
        self.anchor = p;
        self.triggered = self.turns >= 3;
        self.triggered
    }
}
