//! Native egui host for Linux shared memory and Windows D3D12 or CPU rendering. The resident model and native
//! transfers remain the same; only rasterization and presentation differ.
use crate::{Pantry, host::InputBridge, software_painter::SoftwarePainter};
use egui::{Color32, ColorImage, ViewportId, ViewportInfo};
use egui_winit::{ActionRequested, State};
use std::{
    cell::RefCell,
    num::NonZeroU32,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

pub(crate) trait SoftwareContents {
    fn attach(&mut self, context: &egui::Context, window: &Arc<Window>) -> Result<(), String>;
    fn ui(&mut self, ui: &mut egui::Ui);
    fn failed(&mut self, error: &str);
    fn exiting(&mut self);
}

struct ShelfContents {
    name: String,
    state: Rc<RefCell<Option<Pantry>>>,
    bridge: Rc<InputBridge>,
}

impl SoftwareContents for ShelfContents {
    fn attach(&mut self, context: &egui::Context, window: &Arc<Window>) -> Result<(), String> {
        pantry_ui::configure(context)?;
        if self.state.borrow().is_none() {
            *self.state.borrow_mut() = Some(Pantry::new_native(
                context,
                window,
                self.name.clone(),
                self.bridge.screenshot.take(),
                self.bridge.exit_after.take(),
                self.bridge.clone(),
            )?);
        } else if let Some(app) = self.state.borrow_mut().as_mut() {
            let selected = app.view.selected;
            let selection = app.view.selection_in_order(app.shelf.items());
            let settings = app.view.view_settings();
            app.view = pantry_ui::ShelfView::new(app.session.theme());
            app.view.set_behavior(app.behavior);
            app.view.set_view_settings(settings);
            app.view.restore(app.shelf.items());
            app.drag_pending = false;
            app.native_drag = None;
            app.copy_requests.clear();
            app.view.restore_selection(&selection, selected);
            self.bridge.attach(window, context.clone());
            if let Some(transfers) = &mut app.transfers {
                transfers.attach_window(window.clone(), self.bridge.repaint())?;
                self.bridge.native_clipboard.set(app.capabilities.clipboard);
            }
        }
        Ok(())
    }
    fn ui(&mut self, ui: &mut egui::Ui) {
        if let Some(app) = self.state.borrow_mut().as_mut() {
            app.logic_native(ui.ctx());
            app.ui_native(ui);
        }
    }
    fn failed(&mut self, _error: &str) {
        self.bridge.quit.set(true);
    }
    fn exiting(&mut self) {
        if let Some(app) = self.state.borrow_mut().as_mut() {
            app.on_exit_native();
        }
    }
}

struct WindowState {
    window: Arc<Window>,
    context: egui::Context,
    input: State,
    viewport: ViewportInfo,
    _display: softbuffer::Context<Arc<Window>>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    painter: SoftwarePainter,
    packed_pixels: Vec<u8>,
    #[cfg(windows)]
    layer: Option<pantry_windows::surface::Layer>,
    #[cfg(windows)]
    gpu: Option<crate::gpu::Gpu>,
    next_repaint: Option<Instant>,
    last_software_frame: Option<Instant>,
    frame_interval: Duration,
}

pub(crate) struct SoftwareApplication {
    options: eframe::NativeOptions,
    #[cfg(windows)]
    renderer: crate::config::RendererPreference,
    contents: Box<dyn SoftwareContents>,
    proxy: EventLoopProxy<eframe::UserEvent>,
    repaint_request: Arc<Mutex<Option<Instant>>>,
    window: Option<WindowState>,
}

impl SoftwareApplication {
    pub(crate) fn new(
        options: eframe::NativeOptions,
        #[cfg(windows)] renderer: crate::config::RendererPreference,
        name: String,
        state: Rc<RefCell<Option<Pantry>>>,
        bridge: Rc<InputBridge>,
        event_loop: &EventLoop<eframe::UserEvent>,
    ) -> Self {
        Self::with_contents(
            options,
            #[cfg(windows)]
            renderer,
            Box::new(ShelfContents {
                name,
                state,
                bridge,
            }),
            event_loop,
        )
    }

    pub(crate) fn with_contents(
        options: eframe::NativeOptions,
        #[cfg(windows)] renderer: crate::config::RendererPreference,
        contents: Box<dyn SoftwareContents>,
        event_loop: &EventLoop<eframe::UserEvent>,
    ) -> Self {
        Self {
            options,
            #[cfg(windows)]
            renderer,
            contents,
            proxy: event_loop.create_proxy(),
            repaint_request: Arc::new(Mutex::new(None)),
            window: None,
        }
    }

    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        if self.window.is_some() {
            return Ok(());
        }
        let context = egui::Context::default();
        let proxy = self.proxy.clone();
        let repaint_request = self.repaint_request.clone();
        context.set_request_repaint_callback(move |request| {
            let when = Instant::now() + request.delay;
            let mut pending = repaint_request.lock().unwrap();
            *pending = Some(pending.map_or(when, |old| old.min(when)));
            drop(pending);
            let _ = proxy.send_event(eframe::UserEvent::RequestRepaint {
                viewport_id: request.viewport_id,
                when,
                cumulative_pass_nr: request.current_cumulative_pass_nr,
            });
        });
        let viewport_options = &self.options.viewport;
        #[cfg(windows)]
        let layer = viewport_options
            .transparent
            .unwrap_or(false)
            .then(pantry_windows::surface::Layer::default);
        // Winit's transparency uses DWM blur. Layered shelves supply their own alpha instead.
        #[cfg(windows)]
        let viewport_options = &viewport_options
            .clone()
            .with_transparent(false)
            .with_visible(false);
        #[cfg(windows)]
        let (window, gpu) = crate::gpu::create_window(
            &context,
            event_loop,
            viewport_options,
            layer.is_some(),
            self.renderer,
        )?;
        #[cfg(not(windows))]
        let window = Arc::new(
            egui_winit::create_window(&context, event_loop, viewport_options)
                .map_err(|error| error.to_string())?,
        );
        let display = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface =
            softbuffer::Surface::new(&display, window.clone()).map_err(|e| e.to_string())?;
        let mut input = State::new(
            context.clone(),
            ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            event_loop.system_theme(),
            Some(8192),
        );
        input.init_accesskit(event_loop, &window, self.proxy.clone());
        let mut viewport = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut viewport, &context, &window, true);
        input
            .egui_input_mut()
            .viewports
            .insert(ViewportId::ROOT, viewport.clone());

        self.contents.attach(&context, &window)?;
        #[cfg(windows)]
        if std::env::var_os("PANTRY_RENDERER").is_some()
            || std::env::var_os("PANTRY_FRAME_PROFILE").is_some()
        {
            match &gpu {
                Some(gpu) => eprintln!("pantry: D3D12 ({})", gpu.adapter()),
                None => eprintln!("pantry: CPU renderer"),
            }
        }
        self.window = Some(WindowState {
            frame_interval: window
                .current_monitor()
                .and_then(|monitor| monitor.refresh_rate_millihertz())
                .filter(|rate| *rate > 0)
                .map_or(Duration::from_micros(16_667), |rate| {
                    Duration::from_secs_f64(1_000.0 / f64::from(rate))
                }),
            last_software_frame: None,
            window: window.clone(),
            context,
            input,
            viewport,
            _display: display,
            surface,
            painter: SoftwarePainter::default(),
            packed_pixels: Vec::new(),
            #[cfg(windows)]
            layer,
            #[cfg(windows)]
            gpu,
            next_repaint: None,
        });
        // The Windows accessibility adapter must own the window before it is first shown.
        #[cfg(windows)]
        window.set_visible(true);
        window.request_redraw();
        Ok(())
    }

    fn paint(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let profile = std::env::var_os("PANTRY_FRAME_PROFILE").is_some();
        let frame_start = Instant::now();
        let Some(window) = self.window.as_mut() else {
            return Ok(());
        };
        let size = window.window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        egui_winit::update_viewport_info(
            &mut window.viewport,
            &window.context,
            &window.window,
            false,
        );
        window
            .input
            .egui_input_mut()
            .viewports
            .insert(ViewportId::ROOT, window.viewport.clone());
        let raw_input = window.input.take_egui_input(&window.window);
        let mut output = window.context.run_ui(raw_input, |ui| {
            self.contents.ui(ui);
        });
        let ui_done = Instant::now();
        window.input.handle_platform_output_with_event_loop(
            &window.window,
            event_loop,
            output.platform_output,
        );
        let mut actions = Vec::new();
        if let Some(root) = output.viewport_output.get(&ViewportId::ROOT) {
            egui_winit::process_viewport_commands(
                &window.context,
                &mut window.viewport,
                root.commands.iter().cloned(),
                &window.window,
                &mut actions,
            );
        }
        let primitives = window
            .context
            .tessellate(output.shapes, output.pixels_per_point);
        let tess_done = Instant::now();
        #[cfg(windows)]
        if let Some(gpu) = &mut window.gpu {
            use crate::gpu::Frame;
            match gpu.paint(
                [size.width, size.height],
                output.pixels_per_point,
                &primitives,
                &output.textures_delta,
            ) {
                Frame::Fallback => {
                    window.gpu = None;
                    eprintln!("pantry: D3D12 unavailable during presentation, switching to CPU");
                }
                frame => {
                    if matches!(frame, Frame::Retry) {
                        window.window.request_redraw();
                    }
                    if !actions
                        .iter()
                        .any(|a| matches!(a, ActionRequested::Screenshot(_)))
                    {
                        // Retain only egui texture changes for a possible device loss.
                        window
                            .painter
                            .remember(&output.textures_delta)
                            .map_err(|e| e.to_string())?;
                        output.textures_delta.clear();
                        for action in actions {
                            handle_action(&mut window.input, action);
                        }
                        // The DXGI waitable swap chain already paces presentation.
                        // A second wait here adds a whole refresh after drawing.
                        window.last_software_frame = None;
                        if profile {
                            eprintln!(
                                "FRAME DX12 {}x{} ui={:.2} tess={:.2} present={:.2} total={:.2} ms",
                                size.width,
                                size.height,
                                (ui_done - frame_start).as_secs_f64() * 1000.,
                                (tess_done - ui_done).as_secs_f64() * 1000.,
                                tess_done.elapsed().as_secs_f64() * 1000.,
                                frame_start.elapsed().as_secs_f64() * 1000.
                            );
                        }
                        return Ok(());
                    }
                    // An explicit screenshot uses the CPU painter for this
                    // frame only. Never blit that copy over the swap chain.
                }
            }
        }
        let alpha = if cfg!(windows) {
            softbuffer::AlphaMode::Opaque
        } else if window
            .surface
            .supports_alpha_mode(softbuffer::AlphaMode::Premultiplied)
        {
            softbuffer::AlphaMode::Premultiplied
        } else {
            // X11 forwards the native visual's pixels unchanged.
            softbuffer::AlphaMode::Ignored
        };
        if let Err(error) = window.surface.configure(width, height, alpha) {
            output.textures_delta.clear();
            return Err(error.to_string());
        }
        let mut buffer = match window.surface.next_buffer() {
            Ok(buffer) => buffer,
            Err(error) => {
                output.textures_delta.clear();
                return Err(error.to_string());
            }
        };
        let buffer_done = Instant::now();
        // The painter writes tightly packed premultiplied BGRA; softbuffer can
        // pad native rows. Keep the direct path for the usual unpadded layout.
        let row_bytes = size.width as usize * 4;
        let byte_stride = buffer.byte_stride().get() as usize;
        if softbuffer::PixelFormat::default() != softbuffer::PixelFormat::Bgra8
            || byte_stride < row_bytes
            || buffer.width().get() != size.width
            || buffer.height().get() != size.height
        {
            output.textures_delta.clear();
            return Err("Unsupported software framebuffer layout".into());
        }
        let bytes = buffer.data_u8();
        bytes.fill(0);
        let canvas = if byte_stride == row_bytes {
            &mut *bytes
        } else {
            window
                .packed_pixels
                .resize(row_bytes * size.height as usize, 0);
            window.packed_pixels.fill(0);
            &mut window.packed_pixels
        };
        let clear_done = Instant::now();
        let paint_result = window.painter.paint(
            canvas,
            [size.width as usize, size.height as usize],
            output.pixels_per_point,
            &primitives,
            output.textures_delta,
        );
        paint_result.map_err(|error| error.to_string())?;
        if byte_stride != row_bytes {
            for (native, packed) in bytes
                .chunks_exact_mut(byte_stride)
                .zip(window.packed_pixels.chunks_exact(row_bytes))
            {
                native[..row_bytes].copy_from_slice(packed);
            }
        }
        let paint_done = Instant::now();
        for action in actions {
            match action {
                ActionRequested::Screenshot(callback) => {
                    let pixels = buffer
                        .pixels_iter()
                        .filter(|(x, _, _)| *x < size.width)
                        .map(|(_, _, pixel)| {
                            Color32::from_rgba_premultiplied(pixel.r, pixel.g, pixel.b, pixel.a)
                        })
                        .collect();
                    callback.complete(Arc::new(ColorImage::new(
                        [size.width as usize, size.height as usize],
                        pixels,
                    )));
                }
                action => handle_action(&mut window.input, action),
            }
        }
        #[cfg(windows)]
        if window.gpu.is_some() {
            window.last_software_frame = None;
            return Ok(());
        }
        #[cfg(windows)]
        let layered = if let Some(layer) = window.layer.as_mut() {
            use winit::raw_window_handle::HasWindowHandle;
            let pixels = if byte_stride == row_bytes {
                &buffer.data_u8()[..row_bytes * size.height as usize]
            } else {
                &window.packed_pixels
            };
            layer.present(
                window.window.window_handle().map_err(|e| e.to_string())?,
                size.width,
                size.height,
                pixels,
            )?;
            true
        } else {
            false
        };
        #[cfg(not(windows))]
        let layered = false;
        if !layered {
            buffer.present().map_err(|error| error.to_string())?;
        }
        // Count painting toward the refresh interval. Waiting a full interval
        // after presentation halves the frame rate when drawing takes one frame.
        window.last_software_frame = Some(frame_start);
        if profile {
            eprintln!(
                "FRAME {}x{} ui={:.2} tess={:.2} buffer={:.2} clear={:.2} paint={:.2} present={:.2} total={:.2} ms",
                size.width,
                size.height,
                (ui_done - frame_start).as_secs_f64() * 1000.0,
                (tess_done - ui_done).as_secs_f64() * 1000.0,
                (buffer_done - tess_done).as_secs_f64() * 1000.0,
                (clear_done - buffer_done).as_secs_f64() * 1000.0,
                (paint_done - clear_done).as_secs_f64() * 1000.0,
                (Instant::now() - paint_done).as_secs_f64() * 1000.0,
                frame_start.elapsed().as_secs_f64() * 1000.0,
            );
        }
        Ok(())
    }
}

impl ApplicationHandler<eframe::UserEvent> for SoftwareApplication {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(error) = self.open(event_loop) {
            eprintln!("pantry: software renderer unavailable: {error}");
            self.contents.failed(&error);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        if window.window.id() != id {
            return;
        }
        let redraw = matches!(event, WindowEvent::RedrawRequested);
        let response = window.input.on_window_event(&window.window, &event);
        if response.repaint && !redraw {
            window.window.request_redraw();
        }
        if redraw {
            let now = Instant::now();
            let earliest = window
                .last_software_frame
                .and_then(|last| last.checked_add(window.frame_interval));
            // Softbuffer waits for a released SHM buffer on the UI thread.
            // Coalesce excess redraws before that wait instead of rendering
            // frames the compositor has no chance to display.
            if earliest.is_some_and(|earliest| earliest > now) {
                window.next_repaint =
                    Some(window.next_repaint.map_or(now, |pending| pending.min(now)));
            } else if let Err(error) = self.paint(event_loop) {
                eprintln!("pantry: software paint failed: {error}");
                self.contents.failed(&error);
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: eframe::UserEvent) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        match event {
            eframe::UserEvent::RequestRepaint { .. } => {
                if let Some(when) = self.repaint_request.lock().unwrap().take() {
                    window.next_repaint =
                        Some(window.next_repaint.map_or(when, |old| old.min(when)));
                }
            }
            eframe::UserEvent::AccessKitActionRequest(event)
                if event.window_id == window.window.id() =>
            {
                match event.window_event {
                    egui_winit::accesskit_winit::WindowEvent::InitialTreeRequested => {
                        window.context.enable_accesskit();
                    }
                    egui_winit::accesskit_winit::WindowEvent::ActionRequested(request) => {
                        window.input.on_accesskit_action_request(request);
                    }
                    _ => {}
                }
                window.window.request_redraw();
            }
            _ => {}
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(window) = self.window.as_mut() {
            if let Some(when) = window.next_repaint {
                let earliest = window
                    .last_software_frame
                    .and_then(|last| last.checked_add(window.frame_interval))
                    .map_or(when, |frame| frame.max(when));
                if earliest <= Instant::now() {
                    window.next_repaint = None;
                    window.window.request_redraw();
                } else {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(earliest));
                }
            } else {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        if self.window.is_some() {
            self.contents.exiting();
            self.window.take();
        }
    }
}

fn handle_action(input: &mut State, action: ActionRequested) {
    match action {
        ActionRequested::Cut => input.egui_input_mut().events.push(egui::Event::Cut),
        ActionRequested::Copy => input.egui_input_mut().events.push(egui::Event::Copy),
        ActionRequested::Paste => {
            if let Some(text) = input.clipboard_text() {
                input.egui_input_mut().events.push(egui::Event::Paste(text));
            }
        }
        ActionRequested::PaintWhileHidden | ActionRequested::Screenshot(_) => {}
    }
}
