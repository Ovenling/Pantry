//! EGL thread bindings outlive deletion of a context that is still current.
//! Release them after eframe has destroyed its painter and context, on the same
//! event-loop thread. Calling this from App::on_exit would be too early: eframe
//! still needs a current context to delete its GL objects at that point.
use libloading::Library;
use std::{ffi::c_void, sync::OnceLock};

struct Egl {
    _library: Library,
    current: unsafe extern "C" fn() -> *mut c_void,
    release: unsafe extern "C" fn() -> u32,
}

impl Egl {
    fn load() -> Result<Self, String> {
        // SAFETY: Load the platform EGL library already used by glutin. The
        // documented EGL 1.2+ ABI supplies both no-argument functions below;
        // the library is retained for the lifetime of their function pointers.
        unsafe {
            let library = Library::new("libEGL.so.1").map_err(|e| e.to_string())?;
            let current = *library
                .get(b"eglGetCurrentContext\0")
                .map_err(|e| e.to_string())?;
            let release = *library
                .get(b"eglReleaseThread\0")
                .map_err(|e| e.to_string())?;
            Ok(Self {
                _library: library,
                current,
                release,
            })
        }
    }
}

pub(super) fn release() -> Result<bool, String> {
    static EGL: OnceLock<Result<Egl, String>> = OnceLock::new();
    let egl = EGL.get_or_init(Egl::load).as_ref().map_err(Clone::clone)?;
    // SAFETY: These functions operate on the calling thread's EGL state, do not
    // access caller-provided memory, and may be called even without a context.
    // The host invokes this only after all its GL rendering/destruction finishes.
    unsafe {
        let was_current = !(egl.current)().is_null();
        if (egl.release)() == 0 {
            return Err("eglReleaseThread failed".into());
        }
        Ok(was_current)
    }
}
