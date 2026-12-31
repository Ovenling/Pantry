//! Let Windows composite the shelf's premultiplied pixels. The ordinary
//! software framebuffer blit discards alpha and is reserved for Settings.
use ovenling_windows::layered::Surface;
use raw_window_handle::{RawWindowHandle, WindowHandle};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

/// Cached DIB. The caller supplies a borrowed window for every presentation.
#[derive(Default)]
pub struct Layer(Option<Surface>);
impl Layer {
    pub fn present(
        &mut self,
        window: WindowHandle<'_>,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<(), String> {
        let RawWindowHandle::Win32(handle) = window.as_raw() else {
            return Err("Expected Win32 window".into());
        };
        let hwnd = handle.hwnd.get() as HWND;
        if !(1..=32768).contains(&width)
            || !(1..=32768).contains(&height)
            || pixels.len() as u64 != 4 * u64::from(width) * u64::from(height)
        {
            return Err("Invalid shelf bitmap dimensions".into());
        }
        let size = SIZE {
            cx: width as i32,
            cy: height as i32,
        };
        if self.0.as_ref().is_none_or(|s| !s.matches(size)) {
            self.0 = Some(Surface::new(size)?);
        }
        // SAFETY: the borrowed window is live on its event loop thread.
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if style & WS_EX_LAYERED == 0 {
                SetWindowLongW(
                    hwnd,
                    GWL_EXSTYLE,
                    ((style & !WS_EX_NOREDIRECTIONBITMAP) | WS_EX_LAYERED) as i32,
                );
            }
        }
        let surface = self.0.as_mut().unwrap();
        surface.pixels().copy_from_slice(pixels);
        // SAFETY: the borrowed window is live on this event thread.
        unsafe { surface.submit(hwnd, None, 1.) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use raw_window_handle::Win32WindowHandle;
    use std::{
        num::NonZeroIsize,
        ptr::{null, null_mut},
    };

    struct TestWindow(HWND);
    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: this thread created and exclusively owns this test HWND.
            unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn software_shelf_updates_the_layered_window_after_a_resize() {
        // SAFETY: STATIC is a system class. The window stays hidden and is
        // owned by this thread for the duration of the test.
        let window = TestWindow(unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows_sys::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        });
        let raw = Win32WindowHandle::new(NonZeroIsize::new(window.0 as isize).unwrap());
        // SAFETY: the window outlives every presentation.
        let handle = unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) };
        let mut layer = Layer::default();
        for (width, height) in [(83, 57), (83, 57), (107, 61)] {
            let pixels = [45, 63, 98, 128].repeat(width * height);
            layer
                .present(handle, width as u32, height as u32, &pixels)
                .unwrap();
            let mut bounds = RECT::default();
            // SAFETY: the window is live and bounds is writable.
            unsafe {
                assert_ne!(
                    GetWindowLongW(window.0, GWL_EXSTYLE) as u32 & WS_EX_LAYERED,
                    0
                );
                assert_ne!(GetWindowRect(window.0, &mut bounds), 0);
            }
            assert_eq!(bounds.right - bounds.left, width as i32);
            assert_eq!(bounds.bottom - bounds.top, height as i32);
            assert_eq!(layer.0.as_mut().unwrap().pixels(), pixels);
        }
        assert!(layer.present(handle, 107, 61, &[0; 4]).is_err());
    }
}
