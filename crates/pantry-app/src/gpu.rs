//! Select the GPU before creating a shelf's HWND, so DWM sees the correct
//! backing style. The shared presenter owns graphics and fallback detection.
use crate::config::RendererPreference;
use ovenling_windows::dx12_30::Graphics;
pub(crate) use ovenling_windows::dx12_30::{Frame, Gpu};
use std::{rc::Rc, sync::Arc};
use winit::window::Window;

pub fn create_window(
    context: &egui::Context,
    event_loop: &winit::event_loop::ActiveEventLoop,
    viewport: &egui::ViewportBuilder,
    transparent: bool,
    preference: RendererPreference,
) -> Result<(Arc<Window>, Option<Gpu>), String> {
    use winit::platform::windows::WindowAttributesExtWindows;
    let graphics = select(preference);
    // DWM must know at HWND creation that the shelf does not have an opaque
    // backing bitmap. Changing the style after creation leaves white corners.
    let attributes = egui_winit::create_winit_window_attributes(context, viewport.clone())
        .with_no_redirection_bitmap(transparent && graphics.is_some());
    let attributes =
        egui_winit::apply_monitor_to_window_attributes(attributes, viewport, event_loop);
    let window = Arc::new(
        event_loop
            .create_window(attributes)
            .map_err(|e| e.to_string())?,
    );
    egui_winit::apply_viewport_builder_to_window(context, &window, viewport);
    let gpu = graphics.and_then(|g| {
        // A second in-flight WARP frame is useful in explicit VM tests.
        if transparent {
            Gpu::composed(g, window.clone(), 2)
        } else {
            Gpu::opaque(g, 2, window.clone())
        }
    });
    Ok((window, gpu))
}

fn select(preference: RendererPreference) -> Option<Rc<Graphics>> {
    let forced = std::env::var("PANTRY_RENDERER").unwrap_or_default();
    // Explicit dx12 permits the Windows software adapter for VM validation.
    if forced == "cpu"
        || (preference == RendererPreference::Cpu && !matches!(forced.as_str(), "gpu" | "dx12"))
    {
        return None;
    }
    Graphics::acquire("pantry", forced == "dx12")
}
