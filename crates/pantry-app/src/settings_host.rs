//! One ordinary daemon-owned window. Close requests never exit the shared event loop.
use crate::{settings_model::Scope, settings_ui::SettingsUi, software_host::SoftwareContents};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::ModifiersState,
    window::{Window, WindowId},
};

#[derive(Default)]
struct Shared {
    ui: SettingsUi,
    about: bool,
    desktop_caption: bool,
    shortcut_error: Option<String>,
    context: Option<egui::Context>,
    window: Option<Arc<Window>>,
    focused: bool,
    appearance: Option<crate::settings_appearance::AppearanceWatcher>,
    transfers: Option<pantry_platform::Transfers>,
    paste: Option<PendingPaste>,
    next_paste: u64,
    input_generation: u64,
    modifiers: ModifiersState,
}

struct PendingPaste {
    request: u64,
    editor: egui::Id,
    scope: Option<Scope>,
    generation: u64,
}

impl PendingPaste {
    fn accepts(
        &self,
        editor: Option<egui::Id>,
        scope: Option<&Scope>,
        generation: u64,
        focused: bool,
    ) -> bool {
        focused
            && editor == Some(self.editor)
            && scope == self.scope.as_ref()
            && generation == self.generation
    }
}

impl Shared {
    fn invalidate_paste(&mut self) {
        self.input_generation = self.input_generation.wrapping_add(1);
        self.paste = None;
    }
    fn attach(&mut self, context: &egui::Context, window: Arc<Window>) -> Result<(), String> {
        pantry_ui::configure_settings(context)?;
        self.appearance = crate::settings_appearance::AppearanceWatcher::start(context, None).ok();
        self.context = Some(context.clone());
        if let Some(transfers) = self.transfers.as_mut() {
            let repaint_context = context.clone();
            transfers.attach_window(
                window.clone(),
                Arc::new(move || repaint_context.request_repaint()),
            )?;
        }
        #[cfg(target_os = "linux")]
        {
            self.desktop_caption = crate::desktop::desktop_has_title_bar();
        }
        self.window = Some(window);
        match crate::config::config_home().and_then(|config| {
            crate::storage::data_home().map(|data| (config.join(crate::APP_DIRECTORY), data))
        }) {
            Ok((config, data)) => self.ui = SettingsUi::loading(config, data, context),
            Err(error) => self.ui.status = vec![error],
        }
        Ok(())
    }
    fn show(&mut self, ui: &mut egui::Ui) {
        if std::mem::take(&mut self.about) {
            self.ui.about_open = true;
        }
        if let Some(transfers) = &self.transfers {
            for event in transfers.poll() {
                match event {
                    pantry_platform::Event::TextReceived { request, result } => {
                        if self
                            .paste
                            .as_ref()
                            .is_some_and(|pending| pending.request == request)
                        {
                            let pending = self.paste.take().unwrap();
                            match result {
                                Ok(text)
                                    if pending.accepts(
                                        ui.ctx().memory(|memory| memory.focused()),
                                        self.ui.model.as_ref().map(|model| &model.selected),
                                        self.input_generation,
                                        self.focused,
                                    ) =>
                                {
                                    ui.ctx().input_mut(|input| {
                                        input.events.push(egui::Event::Paste(text))
                                    });
                                }
                                Ok(_) => {}
                                Err(error) => self.ui.status.push(error),
                            }
                        }
                    }
                    pantry_platform::Event::Error(error)
                    | pantry_platform::Event::Unavailable(error) => self.ui.status.push(error),
                    _ => {}
                }
            }
        }
        if let Some(appearance) = &self.appearance {
            appearance.apply(ui.ctx());
        }
        self.ui.shortcut_error.clone_from(&self.shortcut_error);
        self.ui.has_caption = self.window.as_ref().is_some_and(|window| {
            // Wayland client decorations can include a full title bar. Ignore thin borders.
            let extra = window
                .outer_size()
                .height
                .saturating_sub(window.inner_size().height);
            window.is_decorated()
                && (self.desktop_caption || f64::from(extra) >= 12. * window.scale_factor())
        });
        self.ui.ui(ui);
        #[cfg(target_os = "linux")]
        if let Some(window) = self.window.as_ref() {
            self.ui
                .shortcuts
                .recording_window(window.clone(), window.as_ref());
        }
        if let Err(error) = crate::host::publish_text_clipboard(ui.ctx(), self.transfers.as_ref()) {
            self.ui.status.push(error);
        }
    }
    fn refresh_appearance(&mut self) {
        if self
            .appearance
            .as_ref()
            .is_none_or(|appearance| appearance.finished())
            && let Some(context) = &self.context
        {
            self.appearance =
                crate::settings_appearance::AppearanceWatcher::start(context, None).ok();
        }
    }
}

struct Contents(Rc<RefCell<Shared>>);

impl SoftwareContents for Contents {
    fn attach(&mut self, context: &egui::Context, window: &Arc<Window>) -> Result<(), String> {
        self.0.borrow_mut().attach(context, window.clone())
    }
    fn ui(&mut self, ui: &mut egui::Ui) {
        self.0.borrow_mut().show(ui);
    }
    fn failed(&mut self, error: &str) {
        eprintln!("pantry: Settings window unavailable: {error}");
        self.0.borrow_mut().ui.closed = true;
    }
    fn exiting(&mut self) {
        self.0.borrow_mut().window = None;
    }
}

struct App(Rc<RefCell<Shared>>);
impl eframe::App for App {
    fn logic(&mut self, _context: &egui::Context, _frame: &mut eframe::Frame) {
        self.0.borrow_mut().ui.poll();
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.borrow_mut().show(ui);
    }
}

pub struct SettingsWindow {
    shared: Rc<RefCell<Shared>>,
    inner: Box<dyn ApplicationHandler<eframe::UserEvent>>,
    initialized: bool,
    exited: bool,
    native_host: bool,
    repaint_flow: ControlFlow,
}

impl SettingsWindow {
    pub fn new(
        event_loop: &EventLoop<eframe::UserEvent>,
        daemon_renderer: crate::config::RendererPreference,
    ) -> Self {
        let transfers = pantry_platform::Transfers::prepare(
            event_loop.owned_display_handle(),
            Arc::new(|error| eprintln!("pantry: Settings clipboard: {error}")),
        )
        .ok()
        .filter(|transfers| matches!(transfers.backend, "Wayland" | "Windows" | "X11"));
        let shared = Rc::new(RefCell::new(Shared {
            transfers,
            ..Shared::default()
        }));
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_drag_and_drop(!cfg!(windows))
                .with_app_id("ing.ovenl.pantry.settings")
                .with_title("Pantry Settings")
                .with_icon(
                    eframe::icon_data::from_png_bytes(include_bytes!(
                        "../../../assets/icons/64x64/ing.ovenl.pantry.png"
                    ))
                    .expect("bundled Pantry icon"),
                )
                .with_inner_size(
                    ovenling_ui::saved_size("Pantry").unwrap_or(egui::vec2(1024., 768.)),
                )
                .with_min_inner_size([560.0, 400.0])
                .with_decorations(true)
                .with_resizable(true)
                .with_transparent(false),
            renderer: Default::default(),
            ..Default::default()
        };
        let native_host = crate::host::use_native_host(daemon_renderer);
        let inner: Box<dyn ApplicationHandler<eframe::UserEvent>> = if native_host {
            Box::new(crate::software_host::SoftwareApplication::with_contents(
                options,
                #[cfg(windows)]
                daemon_renderer,
                Box::new(Contents(shared.clone())),
                event_loop,
            ))
        } else {
            let state = shared.clone();
            Box::new(eframe::create_native(
                "Pantry Settings",
                options,
                Box::new(move |cc| {
                    let window = cc
                        .winit_window()
                        .ok_or("Settings window handle is unavailable")?
                        .clone();
                    state.borrow_mut().attach(&cc.egui_ctx, window)?;
                    Ok(Box::new(App(state)))
                }),
                event_loop,
            ))
        };
        Self {
            shared,
            inner,
            initialized: false,
            exited: false,
            native_host,
            repaint_flow: ControlFlow::Wait,
        }
    }

    fn initialize(&mut self, event_loop: &ActiveEventLoop) {
        if !self.initialized {
            self.initialized = true;
            self.inner.resumed(event_loop);
            self.repaint_flow = event_loop.control_flow();
        }
    }

    pub fn window_id(&self) -> Option<WindowId> {
        self.shared
            .borrow()
            .window
            .as_ref()
            .map(|window| window.id())
    }
    pub fn focused(&self) -> bool {
        self.shared.borrow().focused
    }
    pub fn closed(&self) -> bool {
        self.shared.borrow().ui.closed
    }

    pub fn about(&mut self) {
        self.shared.borrow_mut().about = true;
    }
    pub fn focus(&mut self) {
        let mut shared = self.shared.borrow_mut();
        if let Some(window) = &shared.window {
            window.focus_window();
            window.request_redraw();
        }
        if let Some(context) = shared.context.clone() {
            shared.ui.refresh(&context);
            context.request_repaint();
        }
    }

    pub fn refresh(&mut self) {
        let mut shared = self.shared.borrow_mut();
        shared.refresh_appearance();
        if let Some(context) = shared.context.clone() {
            shared.ui.refresh(&context);
        }
    }

    pub fn take_updates(&mut self) -> Vec<Scope> {
        let mut shared = self.shared.borrow_mut();
        shared.ui.poll();
        std::mem::take(&mut shared.ui.reload_scopes)
    }

    pub fn shortcut_error(&mut self, error: Option<String>) {
        let mut shared = self.shared.borrow_mut();
        shared.shortcut_error = error;
        if let Some(context) = &shared.context {
            context.request_repaint();
        }
    }

    pub fn next_start_notice(&mut self, label: &str) {
        let mut shared = self.shared.borrow_mut();
        shared.ui.status.push(format!(
            "{label}: saved settings apply when the shelf next starts."
        ));
        if let Some(context) = &shared.context {
            context.request_repaint();
        }
    }
}

impl ApplicationHandler<eframe::UserEvent> for SettingsWindow {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.initialize(event_loop);
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.initialize(event_loop);
        if self.window_id() != Some(id) {
            return;
        }
        if matches!(event, WindowEvent::CloseRequested) {
            let mut shared = self.shared.borrow_mut();
            shared.ui.request_close();
            if let Some(context) = &shared.context {
                context.request_repaint();
            }
            return;
        }
        if let WindowEvent::Focused(focused) = &event {
            self.shared.borrow_mut().focused = *focused;
            if !focused {
                self.shared.borrow_mut().invalidate_paste();
                self.shared.borrow_mut().modifiers = ModifiersState::empty();
            }
            if *focused {
                self.refresh();
            }
        }
        if let WindowEvent::ModifiersChanged(modifiers) = &event {
            self.shared.borrow_mut().modifiers = modifiers.state();
        }
        if changes_paste_target(&event) {
            self.shared.borrow_mut().invalidate_paste();
        }
        if let WindowEvent::KeyboardInput {
            event: key,
            is_synthetic: false,
            ..
        } = &event
        {
            let mut shared = self.shared.borrow_mut();
            if shared.ui.shortcuts.recording()
                && shared.focused
                && key.state == ElementState::Pressed
            {
                use winit::{
                    keyboard::Key, platform::modifier_supplement::KeyEventExtModifierSupplement,
                };
                if !key.repeat {
                    let name = match key.key_without_modifiers() {
                        Key::Named(k) => format!("{k:?}"),
                        Key::Character(text) => text.to_string(),
                        _ => String::new(),
                    };
                    let m = shared.modifiers;
                    shared.ui.shortcuts.record_name(
                        &name,
                        egui::Modifiers {
                            ctrl: m.control_key(),
                            command: m.control_key(),
                            alt: m.alt_key(),
                            shift: m.shift_key(),
                            mac_cmd: m.super_key(),
                        },
                    );
                    if let Some(ctx) = &shared.context {
                        ctx.request_repaint();
                    }
                }
                return;
            }
            let command = crate::host::clipboard_shortcut(
                &key.logical_key,
                key.physical_key,
                shared.modifiers,
            );
            if key.state == ElementState::Pressed
                && !matches!(
                    command,
                    Some(crate::host::Shortcut::Paste | crate::host::Shortcut::PastePlain)
                )
            {
                shared.invalidate_paste();
            }
            if shared.focused
                && key.state == ElementState::Pressed
                && !key.repeat
                && matches!(
                    command,
                    Some(crate::host::Shortcut::Paste | crate::host::Shortcut::PastePlain)
                )
                && let Some(transfers) = shared.transfers.as_ref()
                && let Some(editor) = shared
                    .context
                    .as_ref()
                    .filter(|context| context.text_edit_focused())
                    .and_then(|context| context.memory(|memory| memory.focused()))
            {
                let request = shared.next_paste.wrapping_add(1);
                let result = transfers.paste_text(request);
                shared.next_paste = request;
                match result {
                    Ok(()) => {
                        shared.paste = Some(PendingPaste {
                            request,
                            editor,
                            generation: shared.input_generation,
                            scope: shared.ui.model.as_ref().map(|model| model.selected.clone()),
                        })
                    }
                    Err(error) => shared.ui.status.push(error),
                }
                return;
            }
        }
        self.inner.window_event(event_loop, id, event);
        self.repaint_flow = event_loop.control_flow();
    }
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.initialize(event_loop);
        self.inner.new_events(event_loop, cause);
        self.repaint_flow = event_loop.control_flow();
    }
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.initialize(event_loop);
        self.inner.user_event(event_loop, event);
        self.repaint_flow = event_loop.control_flow();
    }
    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.inner.device_event(event_loop, id, event);
        self.repaint_flow = event_loop.control_flow();
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.initialize(event_loop);
        if !self.closed() {
            // MultiHost resets the shared loop before polling each window. Glow
            // schedules its next repaint during event dispatch, while the native
            // renderer computes its deadline here in about_to_wait.
            if !self.native_host {
                event_loop.set_control_flow(self.repaint_flow);
            }
            self.inner.about_to_wait(event_loop);
        } else {
            self.exiting(event_loop);
        }
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.suspended(event_loop);
    }
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        if self.initialized && !self.exited {
            self.exited = true;
            self.inner.exiting(event_loop);
            self.shared.borrow_mut().window = None;
            if !self.native_host {
                let _ = pantry_platform::release_render_thread();
            }
        }
    }
    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.memory_warning(event_loop);
    }
}

fn changes_paste_target(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::MouseInput { .. } | WindowEvent::Touch(_) => true,
        WindowEvent::Ime(winit::event::Ime::Preedit(text, _) | winit::event::Ime::Commit(text)) => {
            !text.is_empty()
        }
        _ => false,
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;
    #[test]
    fn empty_ime_state_updates_do_not_cancel_pending_settings_paste() {
        use winit::event::Ime;
        assert!(!changes_paste_target(&WindowEvent::Ime(Ime::Enabled)));
        assert!(!changes_paste_target(&WindowEvent::Ime(Ime::Disabled)));
        assert!(!changes_paste_target(&WindowEvent::Ime(Ime::Preedit(
            String::new(),
            None
        ))));
        assert!(changes_paste_target(&WindowEvent::Ime(Ime::Preedit(
            "new".into(),
            Some((0, 3))
        ))));
        assert!(changes_paste_target(&WindowEvent::Ime(Ime::Commit(
            "new".into()
        ))));
    }
    #[test]
    fn delayed_settings_paste_is_fenced_by_editor_scope_and_intervening_input() {
        let editor = egui::Id::unique("shared-shelf-name");
        let scope = Scope::Shelf("A".into());
        let pending = PendingPaste {
            request: 7,
            editor,
            scope: Some(scope.clone()),
            generation: 4,
        };
        assert!(pending.accepts(Some(editor), Some(&scope), 4, true));
        assert!(!pending.accepts(Some(editor), Some(&Scope::Shelf("B".into())), 4, true));
        assert!(!pending.accepts(Some(editor), Some(&scope), 5, true));
        assert!(!pending.accepts(Some(editor), Some(&scope), 4, false));
        assert!(!pending.accepts(Some(egui::Id::unique("other")), Some(&scope), 4, true));
    }
}
