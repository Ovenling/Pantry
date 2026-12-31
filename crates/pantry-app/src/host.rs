//! Resident lifecycle around eframe's public winit integration. On Hyprland,
//! a shown shelf can park its mapped window and renderer for a fast reopen.
use crate::resident::{BrowserCompletion, Operation, Owner};
use pantry_browser::Code;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    io::Write,
    rc::Rc,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, Ime, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey, PhysicalKey},
    window::WindowId,
};

use crate::{Pantry, PantryWindow, notifications, session, storage};

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Egui's Wayland clipboard receiver is disabled: Pantry owns the single core
/// data device for all windows. Keep native Copy/Cut from text editors intact.
pub(crate) fn publish_text_clipboard(
    context: &egui::Context,
    transfers: Option<&pantry_platform::Transfers>,
) -> Result<(), String> {
    let Some(transfers) =
        transfers.filter(|transfers| matches!(transfers.backend, "Wayland" | "Windows" | "X11"))
    else {
        return Ok(());
    };
    let mut copied = Vec::new();
    context.output_mut(|output| {
        output.commands.retain(|command| {
            if let egui::OutputCommand::CopyText(text) = command {
                copied.push(text.clone());
                false
            } else {
                true
            }
        })
    });
    for text in copied {
        let offer = pantry_transfer::Offer::from_content(&pantry_core::Content::Text(text.into()))
            .map_err(|error| error.to_string())?;
        transfers.copy(Arc::new(offer), u64::MAX)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Paste,
    PastePlain,
    PasteText(egui::Id, u64),
}

#[derive(Default)]
pub struct InputBridge {
    shelf_title: String,
    pub screenshot: RefCell<Option<std::path::PathBuf>>,
    pub exit_after: Cell<Option<u64>>,
    pub notifications: crate::notifications::Notifier,
    pub topmost: RefCell<crate::topmost::Topmost>,
    window: Cell<Option<WindowId>>,
    native_window: RefCell<Option<Weak<winit::window::Window>>>,
    window_size: Cell<egui::Vec2>,
    context: RefCell<Option<egui::Context>>,
    event_loop_wake: RefCell<Option<Wake>>,
    pub native_clipboard: Cell<bool>,
    pub native_text_paste: Cell<bool>,
    pub paste_generation: Cell<u64>,
    prepared: RefCell<Option<Result<pantry_platform::Transfers, String>>>,
    pending: RefCell<Vec<Shortcut>>,
    pub hide: Cell<bool>,
    pub quit: Cell<bool>,
    pub visible: Cell<bool>,
    pub faded_out: Cell<bool>,
    repaint_context: Arc<Mutex<Option<egui::Context>>>,
    pub session: RefCell<Option<crate::session::Client>>,
    shared_daemon: Cell<bool>,
    shelf_transfers: RefCell<Vec<crate::shelf_transfer::Request>>,
}
impl InputBridge {
    pub fn new(notifications: crate::notifications::Notifier, shelf_name: &str) -> Self {
        Self {
            notifications,
            shelf_title: format!("Pantry · {shelf_name}"),
            window_size: Cell::new(pantry_ui::PLAIN_WINDOW_SIZE.into()),
            ..Default::default()
        }
    }
    pub fn repaint(&self) -> Wake {
        let context = self.repaint_context.clone();
        Arc::new(move || {
            if let Some(ctx) = context.lock().unwrap().as_ref() {
                ctx.request_repaint();
            }
        })
    }
    pub fn task_wake(&self) -> Wake {
        let repaint = self.repaint();
        let event_loop = self.event_loop_wake.borrow().clone();
        Arc::new(move || {
            repaint();
            if let Some(wake) = &event_loop {
                wake();
            }
        })
    }
    pub fn take_prepared(&self) -> Result<pantry_platform::Transfers, String> {
        self.prepared
            .borrow_mut()
            .take()
            .ok_or("The native receiver was not prepared.")?
    }
    pub fn attach(&self, window: &Arc<winit::window::Window>, context: egui::Context) {
        self.faded_out.set(false);
        self.window.set(Some(window.id()));
        *self.native_window.borrow_mut() = Some(Arc::downgrade(window));
        *self.repaint_context.lock().unwrap() = Some(context.clone());
        *self.context.borrow_mut() = Some(context);
        if let Some(session) = self.session.borrow().as_ref() {
            let requested_size = self.window_size.get();
            let repaint = self.repaint();
            let wake = self
                .event_loop_wake
                .borrow()
                .as_ref()
                .expect("window event loop wake is installed")
                .clone();
            *self.topmost.borrow_mut() = crate::topmost::Topmost::attach(
                window,
                &self.shelf_title,
                session.clone(),
                Arc::new(move || {
                    repaint();
                    // Parking suspends egui passes. Its coalesced repaint
                    // request cannot reliably wake us when the worker finishes.
                    wake();
                }),
                [
                    requested_size.x.round() as i32,
                    requested_size.y.round() as i32,
                ],
            );
        }
    }
    pub fn drain(&self) -> Vec<Shortcut> {
        std::mem::take(&mut *self.pending.borrow_mut())
    }
    pub fn transfer_to_shelf(&self, request: crate::shelf_transfer::Request) -> Result<(), String> {
        if !self.shared_daemon.get() {
            return Err(
                "Open this shelf through the shared Pantry daemon to transfer between shelves."
                    .into(),
            );
        }
        let mut pending = self.shelf_transfers.borrow_mut();
        if pending.len() >= 4 {
            return Err("A shelf transfer is already queued; try again shortly.".into());
        }
        pending.push(request);
        if let Some(wake) = self.event_loop_wake.borrow().as_ref() {
            wake();
        }
        Ok(())
    }
    fn push(&self, shortcut: Shortcut) {
        let mut pending = self.pending.borrow_mut();
        if !pending.contains(&shortcut) {
            pending.push(shortcut);
        }
        if let Some(ctx) = self.context.borrow().as_ref() {
            ctx.request_repaint();
        }
    }
}

// On Windows our native host owns both D3D12 and CPU presentation.
// X11 and Wayland use eframe for Glow and the native host for CPU rendering.
pub(crate) fn use_native_host(preference: crate::config::RendererPreference) -> bool {
    use crate::config::RendererPreference::{Cpu, Gpu};
    let renderer = match std::env::var("PANTRY_RENDERER").as_deref() {
        Ok("glow" | "gpu") => Gpu,
        Ok("cpu") => Cpu,
        _ => preference,
    };
    cfg!(windows) || renderer == Cpu
}

pub fn run(
    options: eframe::NativeOptions,
    mut creator: impl FnMut() -> eframe::AppCreator<'static>,
    input: Rc<InputBridge>,
    owner: &mut Owner,
    visible: bool,
    ready_signal: bool,
    software_shelf: (String, Rc<RefCell<Option<Pantry>>>),
) -> eframe::Result {
    use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
    let mut event_loop = EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let wake: Wake = Arc::new(move || {
        let _ = proxy.send_event(eframe::UserEvent::RequestRepaint {
            viewport_id: egui::ViewportId::ROOT,
            when: Instant::now(),
            cumulative_pass_nr: 0,
        });
    });
    *input.event_loop_wake.borrow_mut() = Some(wake.clone());
    owner.start(wake);
    let prepared = pantry_platform::Transfers::prepare(
        event_loop.owned_display_handle(),
        input.notifications.native_failure(),
    );
    if let Err(error) = &prepared {
        input
            .notifications
            .report(crate::notifications::Problem::Transfer, error);
    }
    *input.prepared.borrow_mut() = Some(prepared);
    input.visible.set(visible);
    if ready_signal {
        println!("READY");
        let _ = std::io::stdout().flush();
    }
    let renderer = crate::config::load()
        .map(|c| c.renderer)
        .unwrap_or_default();
    while !input.quit.get() {
        let mut current_options = options.clone();
        current_options.viewport.inner_size = Some(input.window_size.get());
        let native_host = use_native_host(renderer);
        let inner: Box<dyn ApplicationHandler<eframe::UserEvent>> = if native_host {
            Box::new(crate::software_host::SoftwareApplication::new(
                current_options,
                #[cfg(windows)]
                renderer,
                software_shelf.0.clone(),
                software_shelf.1.clone(),
                input.clone(),
                &event_loop,
            ))
        } else {
            Box::new(eframe::create_native(
                "Pantry",
                current_options,
                creator(),
                &event_loop,
            ))
        };
        let mut host = Host {
            inner,
            native_host,
            input: input.clone(),
            modifiers: ModifiersState::empty(),
            focused: false,
            composing: false,
            pointer_pending: false,
            suppressed: HashSet::new(),
            owner: None,
            requests: Some(&owner.requests),
            initialized: false,
            resume_redraw: false,
            recreate: false,
            closed: false,
            exit_on_close: true,
        };
        event_loop.run_app_on_demand(&mut host)?;
        // A failed renderer can end the loop before the app creator runs.
        // Retrying the same backend indefinitely would spin without a window.
        if host.initialized && software_shelf.1.borrow().is_none() && !input.quit.get() {
            return Err(eframe::Error::AppCreation(
                "Could not initialize the shelf window.".into(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn clipboard_shortcut(
    key: &Key,
    physical: PhysicalKey,
    modifiers: ModifiersState,
) -> Option<Shortcut> {
    let key = if matches!(key, Key::Character(text) if egui::Key::from_name(text).is_none()) {
        match physical {
            PhysicalKey::Code(winit::keyboard::KeyCode::KeyV) => Key::Character("v".into()),
            PhysicalKey::Code(winit::keyboard::KeyCode::KeyC) => Key::Character("c".into()),
            _ => key.clone(),
        }
    } else {
        key.clone()
    };
    shortcut(&key, modifiers)
}

fn shortcut(key: &Key, modifiers: ModifiersState) -> Option<Shortcut> {
    if modifiers.alt_key() || modifiers.super_key() {
        return None;
    }
    match key {
        Key::Named(NamedKey::Copy) if modifiers.is_empty() => Some(Shortcut::Copy),
        Key::Named(NamedKey::Paste) if modifiers.is_empty() => Some(Shortcut::Paste),
        Key::Character(c)
            if modifiers == ModifiersState::CONTROL && c.eq_ignore_ascii_case("c") =>
        {
            Some(Shortcut::Copy)
        }
        Key::Character(c)
            if modifiers == ModifiersState::CONTROL && c.eq_ignore_ascii_case("v") =>
        {
            Some(Shortcut::Paste)
        }
        Key::Character(c)
            if modifiers == ModifiersState::CONTROL | ModifiersState::SHIFT
                && c.eq_ignore_ascii_case("v") =>
        {
            Some(Shortcut::PastePlain)
        }
        Key::Named(NamedKey::Insert) if modifiers == ModifiersState::SHIFT => Some(Shortcut::Paste),
        Key::Named(NamedKey::Insert) if modifiers == ModifiersState::CONTROL => {
            Some(Shortcut::Copy)
        }
        _ => None,
    }
}

struct Host<'a> {
    inner: Box<dyn ApplicationHandler<eframe::UserEvent>>,
    native_host: bool,
    input: Rc<InputBridge>,
    modifiers: ModifiersState,
    focused: bool,
    composing: bool,
    pointer_pending: bool,
    suppressed: HashSet<PhysicalKey>,
    owner: Option<Rc<Owner>>,
    requests: Option<&'a std::sync::mpsc::Receiver<crate::resident::Request>>,
    initialized: bool,
    resume_redraw: bool,
    recreate: bool,
    closed: bool,
    exit_on_close: bool,
}
impl Host<'_> {
    fn rendering_suspended(&self) -> bool {
        matches!(
            self.input.topmost.borrow().parking(),
            crate::topmost::Parking::Pending | crate::topmost::Parking::Parked
        )
    }

    fn controls(&mut self, el: &ActiveEventLoop) {
        let was_visible = self.input.visible.get();
        let window = self
            .input
            .native_window
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);

        let requests = self
            .owner
            .as_ref()
            .map(|owner| &owner.requests)
            .or(self.requests);
        if let Some(requests) = requests {
            apply_requests(&self.input, requests.try_iter());
        }
        if self.input.hide.replace(false) {
            self.input.visible.set(false);
        }
        if self.input.visible.get() {
            let parking = self.input.topmost.borrow_mut().reveal();
            if parking == crate::topmost::Parking::Failed {
                self.recreate = true;
            } else if parking == crate::topmost::Parking::Visible && self.resume_redraw {
                self.resume_redraw = false;
                if let Some(window) = &window {
                    window.request_redraw();
                }
                if let Some(ctx) = self.input.context.borrow().as_ref() {
                    ctx.request_repaint();
                }
            }
        }
        let closing = self.recreate
            || self.input.quit.get()
            || (self.initialized && !self.input.visible.get());
        let position_captured = if closing {
            let ready = self.input.topmost.borrow_mut().ready_to_close();
            if !ready && let Some(ctx) = self.input.context.borrow().as_ref() {
                // Keep processing frames/input while the worker captures placement.
                // A stalled compositor cannot extend this phase beyond 1.2 seconds.
                ctx.request_repaint_after(Duration::from_millis(25));
            }
            ready
        } else {
            self.input.topmost.borrow_mut().cancel_close();
            true
        };
        if position_captured
            && (self.recreate
                || self.input.quit.get()
                || (self.initialized && !self.input.visible.get() && self.input.faded_out.get()))
        {
            let parked = if !self.recreate && !self.input.quit.get() {
                matches!(
                    self.input.topmost.borrow_mut().park(),
                    crate::topmost::Parking::Pending | crate::topmost::Parking::Parked
                )
            } else {
                false
            };
            if parked {
                self.resume_redraw = true;
            }
            if !parked {
                if self.exit_on_close {
                    el.exit();
                } else {
                    self.closed = true;
                    self.exiting(el);
                }
            }
        } else if self.input.visible.get() && !self.initialized {
            self.initialized = true;
            self.inner.resumed(el);
        }
        if was_visible != self.input.visible.get()
            && let Some(ctx) = self.input.context.borrow().as_ref()
        {
            ctx.request_repaint();
        }
    }
}

fn apply_requests(input: &InputBridge, requests: impl Iterator<Item = crate::resident::Request>) {
    let was_visible = input.visible.get();
    for request in requests {
        match request.operation {
            Operation::Quit => input.quit.set(true),
            Operation::Hide => input.visible.set(false),
            Operation::Show => input.visible.set(true),
            Operation::Toggle => input.visible.set(!input.visible.get()),
            Operation::Background
            | Operation::Settings
            | Operation::Reload
            | Operation::BrowserImport => {}
        }
        if (request.theme.is_some()
            || request.view.is_some()
            || !request.paths.is_empty()
            || !request.text.is_empty()
            || request.image_png.is_some()
            || request.browser_import.is_some())
            && let Some(session) = input.session.borrow().as_ref()
        {
            session.import_request(request);
        }
    }
    // Global toggles are drained by MultiHost before the shelf sees its
    // next event. Request a frame here so an idle window starts fading out.
    if was_visible != input.visible.get()
        && let Some(ctx) = input.context.borrow().as_ref()
    {
        ctx.request_repaint();
    }
}
impl ApplicationHandler<eframe::UserEvent> for Host<'_> {
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !self.initialized {
            return;
        }
        if matches!(event, WindowEvent::CloseRequested) {
            self.input.visible.set(false);
            if let Some(ctx) = self.input.context.borrow().as_ref() {
                ctx.request_repaint();
            }
            return;
        }
        if self.input.window.get() == Some(id) {
            match &event {
                WindowEvent::Moved(_) => self.input.topmost.borrow().remember(),
                WindowEvent::Resized(size) if self.input.topmost.borrow().ready() => {
                    if let Some(window) = self
                        .input
                        .native_window
                        .borrow()
                        .as_ref()
                        .and_then(Weak::upgrade)
                    {
                        let logical = size.to_logical::<f32>(window.scale_factor());
                        if logical.width >= pantry_ui::PLAIN_MIN_SIZE[0]
                            && logical.height >= pantry_ui::PLAIN_MIN_SIZE[1]
                        {
                            self.input
                                .window_size
                                .set(egui::vec2(logical.width, logical.height));
                        }
                    }
                }
                WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
                WindowEvent::Focused(focused) => {
                    self.focused = *focused;
                    if !focused {
                        self.input
                            .paste_generation
                            .set(self.input.paste_generation.get().wrapping_add(1));
                        self.modifiers = ModifiersState::empty();
                        self.composing = false;
                        self.suppressed.clear();
                    }
                }
                WindowEvent::Ime(Ime::Preedit(text, _)) => self.composing = !text.is_empty(),
                WindowEvent::Ime(Ime::Commit(_) | Ime::Disabled) => self.composing = false,
                WindowEvent::MouseInput { .. } | WindowEvent::Touch(_) => {
                    self.pointer_pending = true;
                    self.input
                        .paste_generation
                        .set(self.input.paste_generation.get().wrapping_add(1));
                }
                WindowEvent::KeyboardInput {
                    event,
                    is_synthetic,
                    ..
                } => {
                    if event.state == ElementState::Pressed
                        && matches!(
                            event.logical_key,
                            Key::Named(NamedKey::Tab | NamedKey::Escape)
                        )
                    {
                        self.input
                            .paste_generation
                            .set(self.input.paste_generation.get().wrapping_add(1));
                    }
                    if self.suppressed.contains(&event.physical_key) {
                        if event.state == ElementState::Released {
                            self.suppressed.remove(&event.physical_key);
                        }
                        return;
                    }
                    // A pointer event can change text focus in the next UI pass. Let the host
                    // handle keys until that pass has resolved focus, rather than stealing paste.
                    let context = self.input.context.borrow();
                    let editing = context
                        .as_ref()
                        .is_none_or(egui::Context::text_edit_focused);
                    if self.focused
                        && !self.composing
                        && !self.pointer_pending
                        && self.input.native_clipboard.get()
                        && !is_synthetic
                        && event.state == ElementState::Pressed
                        && let Some(command) = clipboard_shortcut(
                            &event.logical_key,
                            event.physical_key,
                            self.modifiers,
                        )
                    {
                        let command = if editing {
                            if matches!(command, Shortcut::Paste | Shortcut::PastePlain)
                                && self.input.native_text_paste.get()
                                && let Some(id) =
                                    context.as_ref().and_then(|ctx| ctx.memory(|m| m.focused()))
                            {
                                Some(Shortcut::PasteText(id, self.input.paste_generation.get()))
                            } else {
                                None
                            }
                        } else {
                            Some(command)
                        };
                        if let Some(command) = command {
                            self.suppressed.insert(event.physical_key);
                            if !event.repeat {
                                self.input.push(command);
                            }
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
        let painted = matches!(event, WindowEvent::RedrawRequested);
        if painted && self.rendering_suspended() {
            self.controls(event_loop);
            return;
        }
        self.inner.window_event(event_loop, id, event);
        if painted && self.input.window.get() == Some(id) {
            self.pointer_pending = false;
        }
        self.controls(event_loop);
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.controls(el);
    }
    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        if self.initialized && !self.rendering_suspended() {
            self.inner.new_events(el, cause);
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: eframe::UserEvent) {
        self.controls(el);
        if self.initialized && !self.rendering_suspended() {
            self.inner.user_event(el, event);
        }
    }
    fn device_event(&mut self, el: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if self.initialized {
            self.inner.device_event(el, id, event);
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.controls(el);
        if self.initialized {
            if self.rendering_suspended() {
                // Do not ask eframe to present to the hidden workspace. The
                // resident socket's event-loop proxy wakes us for the next show.
                el.set_control_flow(winit::event_loop::ControlFlow::Wait);
                return;
            }
            self.inner.about_to_wait(el);
            if self.recreate || self.input.quit.get() || !self.input.visible.get() {
                // Egui repaint events can be deferred for an occluded window.
                // Capture completion/deadlines must also advance without frames.
                let deadline = Instant::now() + Duration::from_millis(25);
                match el.control_flow() {
                    winit::event_loop::ControlFlow::Wait => {
                        el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(deadline));
                    }
                    winit::event_loop::ControlFlow::WaitUntil(when) if when > deadline => {
                        el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(deadline));
                    }
                    _ => {}
                }
            }
        } else {
            el.set_control_flow(winit::event_loop::ControlFlow::Wait);
        }
    }
    fn suspended(&mut self, el: &ActiveEventLoop) {
        if self.initialized {
            self.inner.suspended(el);
        }
    }
    fn exiting(&mut self, el: &ActiveEventLoop) {
        if self.initialized {
            self.inner.exiting(el);
            if !self.native_host {
                match pantry_platform::release_render_thread() {
                    Ok(true) => eprintln!("pantry: Released remaining EGL render-thread binding."),
                    Ok(false) => {}
                    Err(error) => eprintln!("pantry: Render-thread cleanup unavailable: {error}"),
                }
            }
        }
        self.input.window.set(None);
        *self.input.native_window.borrow_mut() = None;
        *self.input.context.borrow_mut() = None;
        *self.input.repaint_context.lock().unwrap() = None;
        if self.initialized {
            pantry_platform::release_unused_memory();
        }
        if self.recreate {
            eprintln!(
                "pantry: Recreating window after a failed reveal; resident contents retained."
            );
        } else {
            eprintln!("pantry: Window hidden; resident contents retained.");
        }
    }
    fn memory_warning(&mut self, el: &ActiveEventLoop) {
        if self.initialized {
            self.inner.memory_warning(el);
        }
    }
}

struct ShelfSlot {
    name: String,
    owner: Rc<Owner>,
    session: Option<session::Session>,
    notifications: notifications::Notifications,
    input: Rc<InputBridge>,
    state: Rc<RefCell<Option<Pantry>>>,
    options: eframe::NativeOptions,
    renderer: crate::config::RendererPreference,
    host: Option<Host<'static>>,
}

impl ShelfSlot {
    fn new(
        name: String,
        request: crate::resident::Request,
        replace: bool,
        event_loop: &EventLoop<eframe::UserEvent>,
        wake: Wake,
    ) -> Result<Option<Self>, String> {
        crate::resident::validate_name(&name)?;
        let Some(mut owner) = crate::resident::connect(&name, request.clone(), replace)? else {
            return Ok(None);
        };
        let notifications = notifications::Notifications::start(&name);
        let input = Rc::new(InputBridge::new(notifications.notifier.clone(), &name));
        input.shared_daemon.set(true);
        *input.event_loop_wake.borrow_mut() = Some(wake.clone());
        let prepared = pantry_platform::Transfers::prepare(
            event_loop.owned_display_handle(),
            input.notifications.native_failure(),
        );
        if let Err(error) = &prepared {
            input
                .notifications
                .report(crate::notifications::Problem::Transfer, error);
        }
        *input.prepared.borrow_mut() = Some(prepared);
        let data_home = storage::data_home()?;
        let identity = request
            .browser_import
            .as_ref()
            .and_then(|import| import.shelf_identity);
        let (store, history) = match identity {
            Some(identity) => storage::Store::open_existing(&data_home, &name, identity)?,
            None => storage::Store::open(&data_home, &name)?,
        };
        let defaults = crate::config::load_pantry(&name)?;
        let session = session::Session::start(
            store,
            history,
            input.repaint(),
            notifications.notifier.clone(),
            defaults,
        )?;
        *input.session.borrow_mut() = Some(session.client.clone());
        let visible = matches!(request.operation, Operation::Show | Operation::Toggle);
        session.client.import_request(request);
        input.visible.set(visible);
        owner.start(wake);
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_drag_and_drop(!cfg!(windows))
                .with_app_id("ing.ovenl.pantry")
                .with_icon(
                    eframe::icon_data::from_png_bytes(include_bytes!(
                        "../../../assets/icons/64x64/ing.ovenl.pantry.png"
                    ))
                    .expect("bundled Pantry icon is a valid PNG"),
                )
                .with_title(format!("Pantry · {name}"))
                .with_inner_size(pantry_ui::PLAIN_WINDOW_SIZE)
                .with_min_inner_size(pantry_ui::PLAIN_MIN_SIZE)
                .with_resizable(true)
                .with_decorations(false)
                .with_transparent(true)
                .with_maximize_button(false)
                .with_window_level(egui::WindowLevel::AlwaysOnTop),
            renderer: Default::default(),
            ..Default::default()
        };
        Ok(Some(Self {
            name,
            owner: Rc::new(owner),
            session: Some(session),
            notifications,
            input,
            state: Rc::new(RefCell::new(None)),
            options,
            renderer: defaults.renderer,
            host: None,
        }))
    }

    fn open(&mut self, event_loop: &EventLoop<eframe::UserEvent>) -> bool {
        if !self.input.visible.get() || self.host.is_some() {
            return false;
        }
        let mut options = self.options.clone();
        options.viewport.inner_size = Some(self.input.window_size.get());
        let state = self.state.clone();
        let input = self.input.clone();
        let name = self.name.clone();
        let creator: eframe::AppCreator<'static> = Box::new(move |cc| {
            pantry_ui::configure(&cc.egui_ctx)?;
            if state.borrow().is_none() {
                *state.borrow_mut() = Some(Pantry::new(cc, name, None, None, input.clone())?);
            } else if let Some(app) = state.borrow_mut().as_mut() {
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
                if let Some(window) = cc.winit_window() {
                    input.attach(window, cc.egui_ctx.clone());
                    if let Some(transfers) = &mut app.transfers {
                        transfers.attach_window(window.clone(), input.repaint())?;
                        input.native_clipboard.set(app.capabilities.clipboard);
                    }
                }
            }
            Ok(Box::new(PantryWindow { state }))
        });
        let native_host = crate::host::use_native_host(self.renderer);
        let inner: Box<dyn ApplicationHandler<eframe::UserEvent>> = if native_host {
            Box::new(crate::software_host::SoftwareApplication::new(
                options,
                #[cfg(windows)]
                self.renderer,
                self.name.clone(),
                self.state.clone(),
                self.input.clone(),
                event_loop,
            ))
        } else {
            Box::new(eframe::create_native(
                "Pantry", options, creator, event_loop,
            ))
        };
        self.host = Some(Host {
            inner,
            native_host,
            input: self.input.clone(),
            modifiers: ModifiersState::empty(),
            focused: false,
            composing: false,
            pointer_pending: false,
            suppressed: HashSet::new(),
            owner: Some(self.owner.clone()),
            requests: None,
            initialized: false,
            resume_redraw: false,
            recreate: false,
            closed: false,
            exit_on_close: false,
        });
        true
    }

    fn finish(&mut self) {
        self.host = None;
        if self.input.quit.get() {
            self.input.session.borrow_mut().take();
            self.session.take();
            self.notifications.flush();
        }
    }
}

struct LiveReload {
    pending: Vec<(String, std::sync::mpsc::Receiver<Result<(), String>>)>,
    failures: Vec<String>,
    completion: Option<std::sync::mpsc::Sender<Result<(), String>>>,
}

struct ShelfPause {
    name: String,
    visible: bool,
    completion: std::sync::mpsc::Sender<Result<Option<bool>, String>>,
}

struct MultiHost {
    shortcuts: ovenling_hotkeys::Session<Vec<String>>,
    desktop_controls: crate::desktop_controls::Controls,
    shake_targets: std::collections::BTreeMap<u8, Vec<String>>,
    shortcut_error: Option<String>,
    slots: HashMap<String, ShelfSlot>,
    daemon: Owner,
    pending: Vec<(String, crate::resident::Request)>,
    stopping: bool,
    renderer: crate::config::RendererPreference,
    settings_requested: bool,
    about_requested: bool,
    settings: Option<crate::settings_host::SettingsWindow>,
    live_results: Vec<LiveReload>,
    shelf_management: crate::settings_shelves::DaemonBridge,
    shelf_pauses: Vec<ShelfPause>,
    reserved_shelves: HashSet<String>,
    pending_transfers: Vec<(String, crate::shelf_transfer::Request)>,
    active_transfers: Vec<crate::shelf_transfer::Running>,
    wake: Wake,
}

fn check_browser_destination(
    name: &str,
    identity: Option<storage::ShelfIdentity>,
) -> Result<(), Code> {
    if let Some(identity) = identity {
        let current = storage::data_home()
            .and_then(|home| storage::shelf_identity(&home, name))
            .map_err(|_| Code::Unavailable)?;
        if current != Some(identity) {
            return Err(Code::MissingShelf);
        }
    }
    Ok(())
}

impl MultiHost {
    fn register_shortcuts(&mut self) -> Result<(), String> {
        let wake = self.wake.clone();
        let result = crate::config::shortcuts().and_then(|keys| {
            self.shortcuts
                .set(crate::APP_DIRECTORY, keys.keyboard, move || wake())?;
            self.shake_targets = keys.shakes;
            self.desktop_controls
                .enable_shake(!self.shake_targets.is_empty());
            Ok::<_, String>(())
        });
        self.shortcut_error = result.as_ref().err().cloned();
        if let Some(error) = &self.shortcut_error {
            eprintln!("pantry: Global shortcut not applied: {error}");
        }
        if let Some(window) = &mut self.settings {
            window.shortcut_error(self.shortcut_error.clone());
        }
        result
    }

    fn toggle_shelf(&mut self, name: String) {
        if self.reserved_shelves.contains(&name) {
            return;
        }
        let toggle = crate::control_request(Operation::Toggle, None);
        if let Some(slot) = self.slots.get(&name) {
            apply_requests(&slot.input, std::iter::once(toggle));
        } else {
            self.pending.push((name, toggle));
        }
    }

    fn shortcut_events(&mut self) {
        use crate::desktop_controls::Action;
        while let Ok(event) = self.desktop_controls.events.try_recv() {
            if self.stopping {
                continue;
            }
            match event {
                Action::Toggle => self.toggle_shelf("Main Shelf".into()),
                Action::Settings => self.settings_requested = true,
                Action::Shake(mask) => {
                    for name in self.shake_targets.get(&mask).cloned().unwrap_or_default() {
                        self.toggle_shelf(name);
                    }
                }
                Action::About => {
                    self.settings_requested = true;
                    self.about_requested = true;
                }
                Action::Quit => {
                    self.daemon.close_browser_imports();
                    self.stopping = true;
                }
            }
        }
        use ovenling_hotkeys::Activation;
        while let Some(event) = self.shortcuts.poll() {
            match event {
                Activation::Pressed(_, names) if !self.stopping => {
                    for name in names {
                        self.toggle_shelf(name);
                    }
                }
                Activation::Revoked(_, e) | Activation::Disconnected(e) => {
                    eprintln!("pantry: Global shortcut unavailable: {e}");
                    self.shortcut_error = Some(e);
                    if let Some(window) = &mut self.settings {
                        window.shortcut_error(self.shortcut_error.clone());
                    }
                }
                _ => {}
            }
        }
    }

    fn browser_failure(
        &mut self,
        completion: Option<&BrowserCompletion>,
        code: Code,
        message: &str,
    ) {
        eprintln!("pantry: {message}");
        if let Some(completion) = completion {
            completion.finish(Err(code));
        }
    }

    fn route_browser_import(&mut self, request: crate::resident::Request) {
        let completion = request.browser_completion();
        let name = request.shelf.as_deref().unwrap_or("Main Shelf");
        let Some(import) = &request.browser_import else {
            self.browser_failure(
                completion,
                Code::InvalidRequest,
                "The browser sent an invalid import request.",
            );
            return;
        };
        if crate::resident::validate_name(name).is_err()
            || request.shelf.is_some() != import.shelf_identity.is_some()
        {
            self.browser_failure(
                completion,
                Code::InvalidRequest,
                "The browser sent an invalid import request.",
            );
            return;
        }
        if self.stopping || self.reserved_shelves.contains(name) {
            let code = if self.stopping {
                Code::Cancelled
            } else {
                Code::Busy
            };
            self.browser_failure(
                completion,
                code,
                "The destination shelf is closing or being changed.",
            );
            return;
        }
        if let Some(slot) = self.slots.get(name) {
            if slot.input.quit.get() {
                self.browser_failure(completion, Code::Busy, "The destination shelf is closing.");
            } else if let Err(code) = check_browser_destination(name, import.shelf_identity) {
                self.browser_failure(
                    completion,
                    code,
                    "The destination shelf was removed or replaced.",
                );
            } else if let Some(session) = &slot.session {
                session.client.import_request(request);
            } else {
                self.browser_failure(
                    completion,
                    Code::Unavailable,
                    "The destination shelf is unavailable.",
                );
            }
        } else {
            self.pending.push((name.to_owned(), request));
        }
    }

    fn controls(&mut self) {
        self.shortcut_events();
        self.active_transfers
            .retain(|transfer| !transfer.finished());
        for slot in self.slots.values() {
            if !slot.input.visible.get()
                && let Some(context) = slot.input.context.borrow().as_ref()
                && let Some(app) = slot.state.borrow_mut().as_mut()
            {
                app.poll_copy(context);
            }
            for request in std::mem::take(&mut *slot.input.shelf_transfers.borrow_mut()) {
                self.pending_transfers.push((slot.name.clone(), request));
            }
        }
        let mut shelves_changed = false;
        for request in self.shelf_management.requests.try_iter() {
            shelves_changed = true;
            use crate::settings_shelves::Request;
            match request {
                Request::Pause { name, completion } => {
                    if self
                        .active_transfers
                        .iter()
                        .any(|transfer| transfer.contains(&name))
                    {
                        let _ = completion.send(Err(
                            "A transfer is using this shelf; retry after it finishes.".into(),
                        ));
                        continue;
                    }
                    self.reserved_shelves.insert(name.clone());
                    if let Some(slot) = self.slots.get(&name) {
                        let visible = slot.input.visible.get();
                        slot.input.quit.set(true);
                        if let Some(context) = slot.input.context.borrow().as_ref() {
                            context.request_repaint();
                        }
                        self.shelf_pauses.push(ShelfPause {
                            name,
                            visible,
                            completion,
                        });
                    } else if completion.send(Ok(None)).is_err() {
                        self.reserved_shelves.remove(&name);
                    }
                }
                Request::Resume {
                    source,
                    name,
                    visible,
                } => {
                    self.reserved_shelves.remove(&source);
                    self.pending.push((
                        name,
                        crate::settings_shelves::control(
                            if visible {
                                Operation::Show
                            } else {
                                Operation::Background
                            },
                            None,
                        ),
                    ));
                }
                Request::Release { name } => {
                    self.reserved_shelves.remove(&name);
                }
            }
        }
        if shelves_changed {
            let _ = self.register_shortcuts();
        }
        let settings = &mut self.settings;
        self.live_results.retain_mut(|batch| {
            batch.pending.retain(|(name, receiver)| {
                let result = match receiver.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => return true,
                    Ok(result) => result,
                    Err(error) => Err(error.to_string()),
                };
                if let Err(error) = result {
                    eprintln!("pantry: Live settings update unavailable for '{name}': {error}");
                    batch.failures.push(format!("{name}: {error}"));
                    if let Some(settings) = settings {
                        settings.next_start_notice(name);
                    }
                }
                false
            });
            if !batch.pending.is_empty() {
                return true;
            }
            if let Some(completion) = batch.completion.take() {
                let result = if batch.failures.is_empty() {
                    Ok(())
                } else {
                    Err(batch.failures.join("; "))
                };
                let _ = completion.send(result);
            }
            false
        });
        let updates = self
            .settings
            .as_mut()
            .map_or_else(Vec::new, |settings| settings.take_updates());
        if !updates.is_empty() {
            self.reload_settings(&updates, None);
        }
        for mut request in self.daemon.requests.try_iter().collect::<Vec<_>>() {
            if request.operation == Operation::BrowserImport {
                self.route_browser_import(request);
                continue;
            }
            if request.operation == Operation::Settings {
                self.settings_requested = true;
                continue;
            }
            if request.operation == Operation::Reload {
                let scopes = request.shelf.map_or_else(
                    || vec![crate::settings_model::Scope::Global],
                    |name| vec![crate::settings_model::Scope::Shelf(name)],
                );
                self.reload_settings(&scopes, request.completion.take());
                if let Some(settings) = &mut self.settings {
                    settings.refresh();
                }
                continue;
            }
            let Some(name) = request.shelf.take() else {
                if request.operation == Operation::Quit {
                    self.daemon.close_browser_imports();
                    self.stopping = true;
                }
                continue;
            };
            if crate::resident::validate_name(&name).is_err() {
                continue;
            }
            if let Some(slot) = self.slots.get(&name) {
                apply_requests(&slot.input, std::iter::once(request));
            } else {
                self.pending.push((name, request));
            }
        }
        for slot in self.slots.values() {
            if slot.host.is_none() {
                apply_requests(&slot.input, slot.owner.requests.try_iter());
            }
        }
    }

    fn reload_settings(
        &mut self,
        scopes: &[crate::settings_model::Scope],
        completion: Option<std::sync::mpsc::Sender<Result<(), String>>>,
    ) {
        let mut batch = LiveReload {
            pending: Vec::new(),
            failures: Vec::new(),
            completion,
        };
        let defaults = match crate::config::load() {
            Ok(defaults) => defaults,
            Err(error) => {
                eprintln!("pantry: Saved settings apply when the shelf next starts: {error}");
                if let Some(settings) = &mut self.settings {
                    settings.next_start_notice("Saved settings");
                }
                if let Some(completion) = batch.completion {
                    let _ = completion.send(Err(error));
                }
                return;
            }
        };
        let all = scopes.contains(&crate::settings_model::Scope::Global)
            || scopes.contains(&crate::settings_model::Scope::Application);
        if let Err(error) = self.register_shortcuts() {
            batch.failures.push(error);
        }
        for (name, slot) in &self.slots {
            if (all || scopes.contains(&crate::settings_model::Scope::Shelf(name.clone())))
                && let Some(session) = slot.input.session.borrow().as_ref()
            {
                match crate::config::for_pantry(name, defaults)
                    .and_then(|defaults| session.reload(defaults, self.wake.clone()))
                {
                    Ok(completion) => batch.pending.push((name.clone(), completion)),
                    Err(error) => {
                        eprintln!(
                            "pantry: Saved settings apply when shelf '{name}' next starts: {error}"
                        );
                        if let Some(settings) = &mut self.settings {
                            settings.next_start_notice(name);
                        }
                        batch.failures.push(format!("{name}: {error}"));
                    }
                }
            }
        }
        match crate::resident::list() {
            Ok(running) => {
                for name in running {
                    if !self.slots.contains_key(&name)
                        && (all
                            || scopes.contains(&crate::settings_model::Scope::Shelf(name.clone())))
                    {
                        batch.failures.push(format!("{name}: this resident is outside the shared daemon; saved settings apply on its next start"));
                        if let Some(settings) = &mut self.settings {
                            settings.next_start_notice(&name);
                        }
                    }
                }
            }
            Err(error) => batch.failures.push(error),
        }
        self.live_results.push(batch);
        (self.wake)();
    }

    fn open_visible(&mut self, event_loop: &EventLoop<eframe::UserEvent>) -> bool {
        let mut opened = false;
        if self.settings_requested {
            self.settings_requested = false;
            if let Some(settings) = &mut self.settings {
                settings.focus();
            } else {
                let mut settings =
                    crate::settings_host::SettingsWindow::new(event_loop, self.renderer);
                settings.shortcut_error(self.shortcut_error.clone());
                self.settings = Some(settings);
                opened = true;
            }
            if std::mem::take(&mut self.about_requested)
                && let Some(window) = &mut self.settings
            {
                window.about();
            }
        }
        for slot in self.slots.values_mut() {
            opened |= slot.open(event_loop);
        }
        opened
    }

    fn finish_closed(&mut self) {
        if self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.closed())
        {
            self.settings = None;
        }
        self.slots.retain(|_, slot| {
            if self
                .active_transfers
                .iter()
                .any(|transfer| transfer.contains(&slot.name))
            {
                return true;
            }
            if slot.host.as_ref().is_some_and(|host| host.closed)
                || (slot.host.is_none() && slot.input.quit.get())
            {
                slot.finish();
            }
            !slot.input.quit.get()
        });
        self.shelf_pauses.retain(|pause| {
            if self.slots.contains_key(&pause.name) {
                return true;
            }
            if pause.completion.send(Ok(Some(pause.visible))).is_err() {
                self.reserved_shelves.remove(&pause.name);
                self.pending.push((
                    pause.name.clone(),
                    crate::settings_shelves::control(
                        if pause.visible {
                            Operation::Show
                        } else {
                            Operation::Background
                        },
                        None,
                    ),
                ));
            }
            false
        });
    }
}

impl ApplicationHandler<eframe::UserEvent> for MultiHost {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.controls();
        if let Some(settings) = &mut self.settings {
            settings.resumed(el);
        }
        for slot in self.slots.values_mut() {
            if let Some(host) = slot.host.as_mut() {
                host.resumed(el);
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(settings) = &mut self.settings
            && settings.window_id() == Some(id)
        {
            settings.window_event(el, id, event);
            return;
        }
        for slot in self.slots.values_mut() {
            if slot.input.window.get() == Some(id) {
                if let Some(host) = slot.host.as_mut() {
                    host.window_event(el, id, event);
                }
                return;
            }
        }
    }

    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        self.controls();
        if let Some(settings) = &mut self.settings {
            settings.new_events(el, cause);
        }
        for slot in self.slots.values_mut() {
            if let Some(host) = slot.host.as_mut()
                && !host.closed
            {
                host.new_events(el, cause);
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: eframe::UserEvent) {
        self.controls();
        match event {
            eframe::UserEvent::RequestRepaint {
                viewport_id,
                when,
                cumulative_pass_nr,
            } => {
                if let Some(settings) = &mut self.settings {
                    settings.user_event(
                        el,
                        eframe::UserEvent::RequestRepaint {
                            viewport_id,
                            when,
                            cumulative_pass_nr,
                        },
                    );
                }
                for slot in self.slots.values_mut() {
                    if let Some(host) = slot.host.as_mut()
                        && !host.closed
                    {
                        host.user_event(
                            el,
                            eframe::UserEvent::RequestRepaint {
                                viewport_id,
                                when,
                                cumulative_pass_nr,
                            },
                        );
                    }
                }
            }
            eframe::UserEvent::AccessKitActionRequest(action) => {
                if let Some(settings) = &mut self.settings
                    && settings.window_id() == Some(action.window_id)
                {
                    settings.user_event(el, eframe::UserEvent::AccessKitActionRequest(action));
                    return;
                }
                if let Some(host) = self
                    .slots
                    .values_mut()
                    .find(|slot| slot.input.window.get() == Some(action.window_id))
                    .and_then(|slot| slot.host.as_mut())
                    .filter(|host| !host.closed)
                {
                    host.user_event(el, eframe::UserEvent::AccessKitActionRequest(action));
                }
            }
        }
    }

    fn device_event(&mut self, el: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if let Some(settings) = &mut self.settings
            && settings.focused()
        {
            settings.device_event(el, id, event);
            return;
        }
        if let Some(host) = self
            .slots
            .values_mut()
            .filter_map(|slot| slot.host.as_mut())
            .find(|host| host.focused && !host.closed)
        {
            host.device_event(el, id, event);
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.controls();
        let mut flow = winit::event_loop::ControlFlow::Wait;
        for slot in self.slots.values_mut() {
            if let Some(host) = slot.host.as_mut()
                && !host.closed
            {
                el.set_control_flow(winit::event_loop::ControlFlow::Wait);
                host.about_to_wait(el);
                flow = earlier_flow(flow, el.control_flow());
            }
        }
        if let Some(settings) = &mut self.settings {
            el.set_control_flow(winit::event_loop::ControlFlow::Wait);
            settings.about_to_wait(el);
            flow = earlier_flow(flow, el.control_flow());
        }
        el.set_control_flow(flow);
        if self.stopping {
            el.exit();
        }
    }

    fn suspended(&mut self, el: &ActiveEventLoop) {
        if let Some(settings) = &mut self.settings {
            settings.suspended(el);
        }
        for slot in self.slots.values_mut() {
            if let Some(host) = slot.host.as_mut()
                && !host.closed
            {
                host.suspended(el);
            }
        }
    }

    fn exiting(&mut self, el: &ActiveEventLoop) {
        if let Some(settings) = &mut self.settings {
            settings.exiting(el);
        }
        for slot in self.slots.values_mut() {
            if let Some(host) = slot.host.as_mut()
                && !host.closed
            {
                host.exiting(el);
                host.closed = true;
            }
        }
    }

    fn memory_warning(&mut self, el: &ActiveEventLoop) {
        if let Some(settings) = &mut self.settings {
            settings.memory_warning(el);
        }
        for slot in self.slots.values_mut() {
            if let Some(host) = slot.host.as_mut()
                && !host.closed
            {
                host.memory_warning(el);
            }
        }
    }
}

fn earlier_flow(
    a: winit::event_loop::ControlFlow,
    b: winit::event_loop::ControlFlow,
) -> winit::event_loop::ControlFlow {
    use winit::event_loop::ControlFlow;
    match (a, b) {
        (ControlFlow::Poll, _) | (_, ControlFlow::Poll) => ControlFlow::Poll,
        (ControlFlow::Wait, other) | (other, ControlFlow::Wait) => other,
        (ControlFlow::WaitUntil(a), ControlFlow::WaitUntil(b)) => ControlFlow::WaitUntil(a.min(b)),
    }
}

pub fn run_many(managed: Vec<String>, replace: bool, ready_signal: bool) -> eframe::Result {
    use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
    let mut event_loop = EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    pantry_ui::prepare_fonts().map_err(|error| eframe::Error::AppCreation(error.into()))?;
    let daemon_request = crate::resident::Request {
        completion: None,
        operation: Operation::Background,
        shelf: None,
        theme: None,
        view: None,
        paths: Vec::new(),
        text: Vec::new(),
        browser_import: None,
        image_png: None,
    };
    let Some(mut daemon) = crate::resident::connect_daemon(daemon_request.clone(), replace)
        .map_err(|error| eframe::Error::AppCreation(error.into()))?
    else {
        return Ok(());
    };
    let proxy = event_loop.create_proxy();
    let wake: Wake = Arc::new(move || {
        let _ = proxy.send_event(eframe::UserEvent::RequestRepaint {
            viewport_id: egui::ViewportId::ROOT,
            when: Instant::now(),
            cumulative_pass_nr: 0,
        });
    });
    daemon.start(wake.clone());
    let mut host = MultiHost {
        shortcuts: Default::default(),
        desktop_controls: crate::desktop_controls::Controls::start(wake.clone()),
        shake_targets: Default::default(),
        shortcut_error: None,
        slots: HashMap::new(),
        daemon,
        pending: Vec::new(),
        stopping: false,
        renderer: crate::config::load()
            .map(|config| config.renderer)
            .unwrap_or_default(),
        settings_requested: false,
        about_requested: false,
        settings: None,
        live_results: Vec::new(),
        shelf_management: crate::settings_shelves::DaemonBridge::install(
            storage::data_home().map_err(|error| eframe::Error::AppCreation(error.into()))?,
            wake.clone(),
        ),
        shelf_pauses: Vec::new(),
        reserved_shelves: HashSet::new(),
        pending_transfers: Vec::new(),
        active_transfers: Vec::new(),
        wake: wake.clone(),
    };
    let _ = host.register_shortcuts();
    let mut managed_names = HashSet::new();
    for name in managed {
        if !managed_names.insert(name.clone()) {
            continue;
        }
        let mut slot = match ShelfSlot::new(
            name.clone(),
            daemon_request.clone(),
            true,
            &event_loop,
            wake.clone(),
        ) {
            Ok(Some(slot)) => slot,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("pantry: Could not load managed shelf '{name}': {error}");
                continue;
            }
        };
        slot.renderer = host.renderer;
        host.slots.insert(name, slot);
    }
    if ready_signal {
        println!("READY");
        let _ = std::io::stdout().flush();
    }
    loop {
        if host.open_visible(&event_loop) {
            wake();
        }
        if let PumpStatus::Exit(_) = event_loop.pump_app_events(None, &mut host) {
            break;
        }
        host.finish_closed();
        for (name, request) in std::mem::take(&mut host.pending) {
            let browser_import = request.operation == Operation::BrowserImport;
            let completion = request.browser_completion().cloned();
            let identity = request
                .browser_import
                .as_ref()
                .and_then(|import| import.shelf_identity);
            if browser_import {
                if host.stopping || host.reserved_shelves.contains(&name) {
                    let code = if host.stopping {
                        Code::Cancelled
                    } else {
                        Code::Busy
                    };
                    host.browser_failure(
                        completion.as_ref(),
                        code,
                        "The destination shelf is closing or being changed.",
                    );
                    continue;
                }
                if let Some(completion) = &completion
                    && completion.expired()
                {
                    completion.finish(Err(Code::Cancelled));
                    continue;
                }
                if host.slots.contains_key(&name) {
                    host.route_browser_import(request);
                    continue;
                }
            }
            if host.reserved_shelves.contains(&name) {
                host.pending.push((name, request));
                continue;
            }
            match ShelfSlot::new(name.clone(), request, false, &event_loop, wake.clone()) {
                Ok(Some(mut slot)) => {
                    slot.renderer = host.renderer;
                    host.slots.insert(name, slot);
                }
                Ok(None) if completion.is_some() => host.browser_failure(
                    completion.as_ref(),
                    Code::Busy,
                    "The destination shelf is open outside the shared daemon.",
                ),
                Ok(None) => {}
                Err(error) if browser_import => {
                    let code = check_browser_destination(&name, identity)
                        .err()
                        .unwrap_or(Code::Unavailable);
                    host.browser_failure(
                        completion.as_ref(),
                        code,
                        &format!("Could not open destination shelf '{name}': {error}"),
                    );
                }
                Err(error) => eprintln!("pantry: Could not open shelf '{name}': {error}"),
            }
        }
        for (source, request) in std::mem::take(&mut host.pending_transfers) {
            let destination = request.destination.clone();
            let result = (|| {
                crate::resident::validate_name(&destination)?;
                if source == destination {
                    return Err("Choose a different shelf.".into());
                }
                if host.reserved_shelves.contains(&source)
                    || host.reserved_shelves.contains(&destination)
                    || host.active_transfers.iter().any(|transfer| {
                        transfer.contains(&source) || transfer.contains(&destination)
                    })
                {
                    return Err("A shelf is busy with another action; try again shortly.".into());
                }
                let source_slot = host
                    .slots
                    .get(&source)
                    .filter(|slot| !slot.input.quit.get())
                    .ok_or("The source shelf closed. No items were moved.")?;
                let source_client = source_slot
                    .session
                    .as_ref()
                    .ok_or("The source shelf is stopping.")?
                    .client
                    .clone();
                let notifications = source_slot.input.notifications.clone();
                if !host.slots.contains_key(&destination) {
                    if !storage::saved_names(&storage::data_home()?)?.contains(&destination) {
                        return Err(
                            "The destination shelf was deleted. Choose another shelf.".into()
                        );
                    }
                    let mut slot = ShelfSlot::new(
                        destination.clone(),
                        daemon_request.clone(),
                        false,
                        &event_loop,
                        wake.clone(),
                    )?
                    .ok_or("The destination runs outside this daemon. Close it and retry.")?;
                    slot.renderer = host.renderer;
                    host.slots.insert(destination.clone(), slot);
                }
                let destination_slot = &host.slots[&destination];
                if destination_slot.input.quit.get() {
                    return Err("The destination shelf is stopping.".into());
                }
                let destination_client = destination_slot
                    .session
                    .as_ref()
                    .ok_or("The destination shelf is stopping.")?
                    .client
                    .clone();
                Ok((source_client, destination_client, notifications))
            })();
            match result {
                Ok((from, to, notifications)) => {
                    host.active_transfers.push(crate::shelf_transfer::start(
                        source,
                        from,
                        to,
                        request,
                        notifications,
                        wake.clone(),
                    ))
                }
                Err(error) => {
                    if let Some(slot) = host.slots.get(&source) {
                        slot.input
                            .notifications
                            .report(crate::notifications::Problem::Transfer, &error);
                    }
                    let _ = request.completion.send(Err(error));
                    wake();
                }
            }
        }
    }
    host.daemon.close_browser_imports();
    for request in std::mem::take(&mut host.pending)
        .into_iter()
        .map(|(_, request)| request)
        .chain(host.daemon.requests.try_iter())
        .filter(|request| request.operation == Operation::BrowserImport)
    {
        if let Some(completion) = request.browser_completion() {
            completion.finish(Err(Code::Cancelled));
        }
    }
    for slot in host.slots.values_mut() {
        slot.host = None;
        slot.input.session.borrow_mut().take();
        slot.session.take();
        slot.notifications.flush();
    }
    host.slots.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn global_toggle_repaints_an_idle_shelf_to_begin_hiding() {
        let input = InputBridge::new(crate::notifications::Notifier::default(), "Main Shelf");
        input.visible.set(true);
        let ctx = egui::Context::default();
        for _ in 0..4 {
            ctx.run_ui(egui::RawInput::default(), |_| {})
                .textures_delta
                .clear();
        }
        assert!(!ctx.has_requested_repaint());
        input.context.replace(Some(ctx.clone()));
        apply_requests(
            &input,
            std::iter::once(crate::control_request(Operation::Toggle, None)),
        );
        assert!(!input.visible.get());
        assert!(ctx.has_requested_repaint());
    }

    #[test]
    fn native_clipboard_uses_physical_fallback_only_for_unmapped_layout_keys() {
        use winit::keyboard::KeyCode;
        let v = PhysicalKey::Code(KeyCode::KeyV);
        assert_eq!(
            clipboard_shortcut(&Key::Character("м".into()), v, ModifiersState::CONTROL),
            Some(Shortcut::Paste)
        );
        assert_eq!(
            clipboard_shortcut(&Key::Character("f".into()), v, ModifiersState::CONTROL),
            None
        );
        assert_eq!(
            clipboard_shortcut(
                &Key::Character("м".into()),
                v,
                ModifiersState::CONTROL | ModifiersState::ALT
            ),
            None
        );
        assert_eq!(
            clipboard_shortcut(&Key::Named(NamedKey::Paste), v, ModifiersState::empty()),
            Some(Shortcut::Paste)
        );
        assert_eq!(
            clipboard_shortcut(&Key::Named(NamedKey::Insert), v, ModifiersState::SHIFT),
            Some(Shortcut::Paste)
        );
    }
    #[test]
    fn clipboard_shortcuts_use_logical_keys_and_standard_alternatives() {
        assert_eq!(
            shortcut(&Key::Character("v".into()), ModifiersState::CONTROL),
            Some(Shortcut::Paste)
        );
        assert_eq!(
            shortcut(
                &Key::Character("V".into()),
                ModifiersState::CONTROL | ModifiersState::SHIFT,
            ),
            Some(Shortcut::PastePlain)
        );
        assert_eq!(
            shortcut(&Key::Character("C".into()), ModifiersState::CONTROL),
            Some(Shortcut::Copy)
        );
        assert_eq!(
            shortcut(&Key::Named(NamedKey::Insert), ModifiersState::SHIFT),
            Some(Shortcut::Paste)
        );
        assert_eq!(
            shortcut(&Key::Named(NamedKey::Copy), ModifiersState::empty()),
            Some(Shortcut::Copy)
        );
        assert_eq!(
            shortcut(&Key::Character("м".into()), ModifiersState::CONTROL),
            None
        );
    }
    #[test]
    fn altgr_and_unrelated_shortcuts_are_not_intercepted() {
        for modifiers in [
            ModifiersState::empty(),
            ModifiersState::CONTROL | ModifiersState::ALT,
            ModifiersState::SUPER,
        ] {
            assert_eq!(shortcut(&Key::Character("v".into()), modifiers), None);
        }
    }
}
