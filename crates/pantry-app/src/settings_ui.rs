//! Ordinary Settings interface; filesystem work runs outside the event loop.

use crate::settings_model::{ApplyReport, Scope, SettingsModel, ShelfAction};
use std::{path::PathBuf, sync::mpsc};

enum Job {
    Refresh,
    Apply,
    Discard,
    DiscardScope(Scope),
    Recreate(Scope),
    Shelf(ShelfAction),
}
struct Finished {
    model: SettingsModel,
    report: Option<ApplyReport>,
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Default)]
pub struct SettingsUi {
    pub(crate) about_open: bool,
    scroll: f32,
    feedback: Option<(String, ovenling_ui::Severity)>,

    history: ovenling_ui::History<crate::config::Changes>,
    history_base: Option<(Scope, crate::config::Fields)>,
    pub model: Option<SettingsModel>,
    pub closed: bool,
    pub close_prompt: bool,
    pub reload_scopes: Vec<Scope>,
    pub status: Vec<String>,
    receiver: Option<mpsc::Receiver<Finished>>,
    close_after_apply: bool,
    close_prompt_focused: bool,
    refresh_pending: bool,
    refreshing: bool,
    recreate_prompt: Option<Scope>,
    conflict_dialog: Option<(Scope, String)>,
    pub(crate) has_caption: bool,
    icons: Vec<egui::TextureHandle>,
    shelf_prompt: Option<ShelfAction>,
    managing_shelf: bool,
    pub(crate) shortcuts: ovenling_shortcut_editor::Recorder,
    shortcut_scope: Option<Scope>,
    pub(crate) shortcut_error: Option<String>,
}

impl SettingsUi {
    pub fn loading(config_directory: PathBuf, data_home: PathBuf, ctx: &egui::Context) -> Self {
        let mut window = Self::default();
        if std::env::var_os("OVENLING_SHOW_ABOUT").as_deref() == Some(std::ffi::OsStr::new("1")) {
            window.about_open = true;
        }
        let (tx, rx) = mpsc::channel();
        let context = ctx.clone();
        match std::thread::Builder::new()
            .name("pantry-settings".into())
            .spawn(move || {
                let model = SettingsModel::new(config_directory, data_home);
                let _ = tx.send(Finished {
                    model,
                    report: None,
                    error: None,
                    notice: None,
                });
                context.request_repaint();
            }) {
            Ok(_) => window.receiver = Some(rx),
            Err(error) => window.status.push(format!("Cannot load settings: {error}")),
        }
        window
    }

    #[cfg(test)]
    fn from_model(model: SettingsModel) -> Self {
        Self {
            model: Some(model),
            ..Default::default()
        }
    }

    pub fn busy(&self) -> bool {
        self.receiver.is_some()
    }

    pub fn request_close(&mut self) {
        self.close_prompt_focused = false;
        if self.model.as_ref().is_some_and(SettingsModel::dirty) {
            self.close_prompt = true;
        } else {
            self.closed = true;
        }
    }

    pub fn cancel_close(&mut self) {
        self.close_prompt = false;
        self.close_prompt_focused = false;
        self.close_after_apply = false;
    }

    pub fn discard_and_close(&mut self) {
        if !self.busy() {
            self.closed = true;
            self.close_prompt = false;
            self.model = None;
        }
    }

    pub fn refresh(&mut self, ctx: &egui::Context) {
        if self.busy() {
            self.refresh_pending = true;
        } else {
            self.job(Job::Refresh, ctx);
        }
    }

    pub fn apply(&mut self, close: bool, ctx: &egui::Context) {
        self.close_after_apply |= close;
        self.close_prompt = false;
        self.job(Job::Apply, ctx);
    }

    fn job(&mut self, job: Job, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let Some(mut model) = self.model.clone() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let context = ctx.clone();
        self.refreshing = matches!(job, Job::Refresh);
        self.managing_shelf = matches!(job, Job::Shelf(_));
        match std::thread::Builder::new().name("pantry-settings".into()).spawn(move || {
            let mut result = Finished { model: model.clone(), report: None, error: None, notice: None };
            match job {
                Job::Shelf(action) => {
                    let notice = match &action {
                        ShelfAction::Add(name) => format!("Shelf \"{name}\" added."),
                        ShelfAction::Rename { new_name, .. } => format!("Shelf renamed to \"{new_name}\"."),
                        ShelfAction::Delete(name) => format!("Shelf \"{name}\" deleted."),
                    };
                    match model.manage_shelf(action) {
                        Ok(()) => result.notice = Some(notice),
                        Err(error) => result.error = Some(error),
                    }
                },
                Job::Refresh => model.refresh(),
                Job::Discard => model.discard(),
                Job::DiscardScope(scope) => model.discard_scope(&scope),
                Job::Recreate(scope) => match model.recreate(&scope) {
                    Ok(()) => result.notice = Some(format!("{}: re-created an empty hidden shelf. Deleted contents were not recovered.", scope.label())),
                    Err(error) => result.error = Some(error),
                },
                Job::Apply => match model.apply() {
                    Ok(report) => result.report = Some(report),
                    Err(error) => result.error = Some(error),
                },
            }
            result.model = model;
            let _ = tx.send(result);
            context.request_repaint();
        }) {
            Ok(_) => self.receiver = Some(rx),
            Err(error) => { self.refreshing = false; self.status = vec![format!("Cannot start settings operation: {error}")]; }
        }
    }

    pub fn poll(&mut self) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(mut result) => {
                self.receiver = None;
                if self.refreshing
                    && let Some(current) = &self.model
                {
                    result.model.retain_current_drafts(current);
                }
                self.refreshing = false;
                if !self.managing_shelf
                    && let Some(previous) = &self.model
                    && result.model.scopes.contains_key(&previous.selected)
                {
                    result.model.selected = previous.selected.clone();
                }
                self.managing_shelf = false;
                self.model = Some(result.model);
                if let Some(error) = result.error {
                    self.feedback = Some((error.clone(), ovenling_ui::Severity::Error));
                    self.status = vec![error];
                }
                if let Some(notice) = result.notice {
                    self.feedback = Some((notice.clone(), ovenling_ui::Severity::Success));
                    self.status = vec![notice];
                }
                if let Some(report) = result.report {
                    self.status = report
                        .saved
                        .iter()
                        .map(|scope| format!("{}: saved", scope.label()))
                        .collect();
                    self.status.extend(
                        report
                            .failures
                            .iter()
                            .map(|(scope, error)| format!("{}: {error}", scope.label())),
                    );
                    if report.restart_required {
                        self.status.push("Applies after Pantry restarts".into());
                    }
                    self.feedback = Some(if report.failures.is_empty() {
                        (
                            if report.restart_required {
                                "Settings saved. Restart Pantry to apply all changes."
                            } else {
                                "Settings applied"
                            }
                            .into(),
                            ovenling_ui::Severity::Success,
                        )
                    } else {
                        (self.status.join("\n"), ovenling_ui::Severity::Error)
                    });
                    self.reload_scopes.extend(report.saved);
                    self.conflict_dialog = self.model.as_ref().and_then(|model| {
                        model.scopes.iter().find_map(|(scope, draft)| {
                            draft
                                .conflicts
                                .keys()
                                .next()
                                .map(|key| (scope.clone(), key.clone()))
                        })
                    });
                }
                if self.close_after_apply && !self.model.as_ref().is_some_and(SettingsModel::dirty)
                {
                    self.closed = true;
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.receiver = None;
                self.refreshing = false;
                self.status =
                    vec!["The settings worker stopped. Drafts are retained; try again.".into()];
                self.close_after_apply = false;
            }
        }
    }

    fn prepare_icons(&mut self, ctx: &egui::Context) {
        if !self.icons.is_empty() {
            return;
        }
        for (name, svg) in [
            (
                "settings-reset",
                include_str!("../../../assets/lucide/rotate-ccw.svg"),
            ),
            (
                "settings-controls",
                include_str!("../../../assets/lucide/settings.svg"),
            ),
        ] {
            let svg = svg.replace("currentColor", "white");
            let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())
                .expect("bundled Lucide icon");
            let mut pixels = resvg::tiny_skia::Pixmap::new(96, 96).unwrap();
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(4.0, 4.0),
                &mut pixels.as_mut(),
            );
            self.icons.push(ctx.load_texture(
                name,
                egui::ColorImage::from_rgba_premultiplied([96, 96], pixels.data()),
                egui::TextureOptions::LINEAR,
            ));
        }
        let icon = image::load_from_memory(include_bytes!(
            "../../../assets/icons/64x64/ing.ovenl.pantry.png"
        ))
        .expect("bundled Pantry icon")
        .to_rgba8();
        self.icons.push(ctx.load_texture(
            "settings-pantry",
            egui::ColorImage::from_rgba_unmultiplied([64, 64], &icon),
            egui::TextureOptions::LINEAR,
        ));
        let svg = include_str!("../../../assets/lucide/plus.svg").replace("currentColor", "white");
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())
            .expect("bundled Lucide plus");
        let mut pixels = resvg::tiny_skia::Pixmap::new(96, 96).unwrap();
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(4.0, 4.0),
            &mut pixels.as_mut(),
        );
        self.icons.push(ctx.load_texture(
            "settings-add-shelf",
            egui::ColorImage::from_rgba_premultiplied([96, 96], pixels.data()),
            egui::TextureOptions::LINEAR,
        ));
        for (name, svg) in [
            (
                "settings-rename-shelf",
                include_str!("../../../assets/lucide/pencil.svg"),
            ),
            (
                "settings-delete-shelf",
                include_str!("../../../assets/lucide/trash.svg"),
            ),
            (
                "settings-shelf-defaults",
                include_str!("../../../assets/lucide/sliders-horizontal.svg"),
            ),
        ] {
            let svg = svg.replace("currentColor", "white");
            let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())
                .expect("bundled Lucide icon");
            let mut pixels = resvg::tiny_skia::Pixmap::new(96, 96).unwrap();
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(4.0, 4.0),
                &mut pixels.as_mut(),
            );
            self.icons.push(ctx.load_texture(
                name,
                egui::ColorImage::from_rgba_premultiplied([96, 96], pixels.data()),
                egui::TextureOptions::LINEAR,
            ));
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll();
        let mut offset = None;
        if let Some((message, kind)) = self.feedback.take() {
            ovenling_ui::toast(ui.ctx(), &message, kind);
        }
        if !cfg!(test)
            && let Some(model) = &mut self.model
        {
            let ctx = ui.ctx();
            ovenling_ui::remember_size(ctx, "Pantry", ctx.content_rect().size());
            if let Some((name, y)) =
                ovenling_ui::remember(ctx, "Pantry", &scope_id(&model.selected), self.scroll)
                && let Some(scope) = model.scopes.keys().find(|s| scope_id(s) == name)
            {
                model.selected = scope.clone();
                offset = Some(y);
            }
        }
        let selected = self.model.as_ref().map(|m| m.selected.clone());
        if self.close_prompt || selected != self.shortcut_scope {
            self.shortcut_scope = selected;
            self.shortcuts.close();
        }
        let modal_open = self.close_prompt
            || self.recreate_prompt.is_some()
            || self.conflict_dialog.is_some()
            || self.shelf_prompt.is_some()
            || self.shortcuts.is_open();
        let blocked = self.busy() || modal_open;
        let keys_blocked = blocked || self.about_open;
        let step = ovenling_ui::category_step(ui.ctx(), keys_blocked);
        if step != 0
            && let Some(model) = &mut self.model
            && let Some(idx) = model.scopes.keys().position(|s| *s == model.selected)
        {
            let next = (idx as i32 + step).rem_euclid(model.scopes.len() as i32) as usize;
            if let Some(scope) = model.scopes.keys().nth(next) {
                model.selected = scope.clone();
                offset = Some(0.);
            }
        }
        let command = ovenling_ui::command(ui.ctx(), keys_blocked);
        if command == Some(ovenling_ui::Command::Close) {
            self.request_close();
        }
        let before = self.model.as_mut().and_then(|m| {
            let scope = m.selected.clone();
            let draft = m.scopes.get_mut(&scope)?;
            if !draft.conflicts.is_empty() || draft.deleted || draft.error.is_some() {
                self.history_base = None;
                return None;
            }
            if self
                .history_base
                .as_ref()
                .is_none_or(|(old, base)| old != &scope || base != &draft.baseline)
            {
                self.history_base = Some((scope.clone(), draft.baseline.clone()));
                self.history = ovenling_ui::History::default();
            }
            if let Some(cmd @ (ovenling_ui::Command::Undo | ovenling_ui::Command::Redo)) = command {
                self.history
                    .step(&mut draft.edits, cmd == ovenling_ui::Command::Redo);
            }
            Some((scope, draft.edits.clone()))
        });
        self.shortcuts.input(ui.ctx());
        let ctx = ui.ctx().clone();
        if self.refresh_pending && !self.busy() {
            self.refresh_pending = false;
            self.refresh(&ctx);
        }
        self.prepare_icons(&ctx);

        let busy = self.busy();
        let fields_busy = busy && !self.refreshing;
        let mut history_step = false;
        let mut apply = false;
        let mut discard = false;
        let mut retry = false;
        let mut recreate = None;
        let mut discard_scope = None;
        let mut review = None;
        let mut shelf_prompt = None;
        if !self.has_caption && ovenling_ui::show_identity(&ctx, true) {
            egui::Panel::top("settings-title")
                .exact_size(ovenling_ui::TITLE_HEIGHT)
                .frame(ovenling_ui::title_frame(ui.visuals().dark_mode))
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ovenling_ui::identity(ui, self.icons[2].id(), "Pantry");
                    });
                });
        }
        egui::Panel::bottom("settings-footer")
            .exact_size(ovenling_ui::FOOTER_HEIGHT)
            .frame(ovenling_ui::footer_frame(ui))
            .show(ui, |ui| {
                let dirty_count = self.model.as_ref().map_or(0, |model| {
                    model
                        .scopes
                        .values()
                        .map(|draft| draft.edits.len())
                        .sum::<usize>()
                });
                let validation = self
                    .model
                    .as_ref()
                    .and_then(SettingsModel::validation_error);
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    if let Some(redo) = ovenling_ui::history_buttons(
                        ui,
                        !blocked && self.history.can_undo(),
                        !blocked && self.history.can_redo(),
                    ) && let Some(model) = &mut self.model
                        && let Some(draft) = model.scopes.get_mut(&model.selected)
                    {
                        self.history.step(&mut draft.edits, redo);
                        history_step = true;
                    }
                    self.about_open |= ovenling_ui::about_button(ui).clicked();
                    ovenling_ui::change_count(ui, dirty_count);
                    let buttons = ovenling_ui::actions(
                        ui,
                        dirty_count > 0 && validation.is_none(),
                        dirty_count > 0,
                        busy,
                    );
                    apply = buttons.apply.clicked()
                        || (command == Some(ovenling_ui::Command::Apply)
                            && dirty_count > 0
                            && validation.is_none());
                    discard = buttons.discard.clicked();
                });
            });
        if let Some(model) = &mut self.model {
            egui::Panel::left("settings-sidebar")
                .exact_size(ovenling_ui::sidebar_width(ui.available_width()))
                .resizable(false)
                .frame(egui::Frame::new().fill(ovenling_ui::surface(ui, ovenling_ui::SIDEBAR)))
                .show(ui, |ui| {
                    let inset = egui::Margin::symmetric(14, 0);
                    egui::ScrollArea::vertical()
                        .id_salt("settings-scopes")
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_space(ovenling_ui::NAV_TOP);
                            for (scope, draft) in &model.scopes {
                                let selected = model.selected == *scope;
                                let label = scope.label();
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), ovenling_ui::ROW_HEIGHT),
                                    egui::Sense::click(),
                                );
                                if selected && step != 0 {
                                    response.request_focus();
                                    response.scroll_to_me(None);
                                }
                                let color =
                                    ovenling_ui::navigation_background(ui, &response, selected);
                                if selected {
                                    ovenling_ui::marker(
                                        ui,
                                        ui.scope_id().with("active-scope"),
                                        rect,
                                    );
                                }
                                // The row and its hit target span the sidebar. Only its contents are inset.
                                let content = rect - inset;
                                let mut x = content.left() + 4.0;
                                if matches!(scope, Scope::Application | Scope::Global) {
                                    ui.place(
                                        egui::Rect::from_center_size(
                                            egui::pos2(x + 10.0, rect.center().y),
                                            egui::vec2(19.0, 19.0),
                                        ),
                                        egui::Image::from_texture((
                                            self.icons
                                                [if *scope == Scope::Application { 1 } else { 6 }]
                                            .id(),
                                            egui::vec2(19.0, 19.0),
                                        ))
                                        .tint(color),
                                    );
                                    x += 33.0;
                                }
                                let attention = draft.deleted
                                    || draft.error.is_some()
                                    || !draft.conflicts.is_empty();
                                let marked = draft.dirty() || attention;
                                let label_right = content.right() - if marked { 14. } else { 0. };
                                let mut job = egui::text::LayoutJob::simple(
                                    label.into(),
                                    egui::FontId::proportional(15.0),
                                    color,
                                    (label_right - x).max(20.0),
                                );
                                job.wrap.max_rows = 1;
                                job.wrap.break_anywhere = true;
                                let galley = ui.fonts_mut(|fonts| {
                                    let full = fonts.layout_job(job);
                                    if !full.elided {
                                        return full;
                                    }
                                    let compact = match scope {
                                        Scope::Application => "Application",
                                        Scope::Global => "Defaults",
                                        Scope::Shelf(_) => return full,
                                    };
                                    fonts.layout_no_wrap(
                                        compact.into(),
                                        egui::FontId::proportional(15.),
                                        color,
                                    )
                                });
                                let text_pos =
                                    egui::pos2(x, rect.center().y - galley.size().y / 2.0);
                                ui.painter().galley(text_pos, galley, color);
                                reveal_focus(&response);
                                if marked {
                                    ui.painter().circle_filled(
                                        egui::pos2(content.right() - 4.0, rect.center().y),
                                        3.5,
                                        if attention {
                                            ui.visuals().warn_fg_color
                                        } else {
                                            ovenling_ui::surface(ui, ovenling_ui::ACCENT)
                                        },
                                    );
                                }
                                let state = if draft.deleted {
                                    "Shelf deleted"
                                } else if attention {
                                    "Needs attention"
                                } else if draft.dirty() {
                                    "Unsaved"
                                } else {
                                    ""
                                };
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::Role::Button,
                                        ui.is_enabled(),
                                        selected,
                                        if state.is_empty() {
                                            label.into()
                                        } else {
                                            format!("{label} · {state}")
                                        },
                                    )
                                });
                                if let Scope::Shelf(name) = scope {
                                    egui::Popup::context_menu(&response)
                                        .frame(
                                            egui::Frame::popup(&ctx.style_of(ctx.theme()))
                                                .inner_margin(6)
                                                .corner_radius(7),
                                        )
                                        .show(|ui| {
                                            if let Some(action) =
                                                crate::settings_actions::shelf_menu(
                                                    ui,
                                                    name,
                                                    !busy && !draft.deleted,
                                                    [
                                                        self.icons[4].id(),
                                                        self.icons[5].id(),
                                                        self.icons[3].id(),
                                                    ],
                                                )
                                            {
                                                shelf_prompt = Some(action);
                                                ui.close();
                                            }
                                        });
                                }
                                if response
                                    .on_hover_text(if state.is_empty() { label } else { state })
                                    .clicked()
                                {
                                    model.selected = scope.clone();
                                }
                                if *scope == Scope::Global {
                                    ui.add_space(ovenling_ui::GAP_MD);
                                    egui::Frame::new().inner_margin(inset).show(ui, |ui| {
                                        // Wide fallback fonts must not expand subsequent shelf rows.
                                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                        ovenling_ui::heading(ui, "Saved shelves");
                                    });
                                    ui.add_space(ovenling_ui::GAP_XS);
                                }
                            }
                            if model.scopes.len() == 2 {
                                egui::Frame::new().inner_margin(inset).show(ui, |ui| {
                                    ovenling_ui::empty(
                                        ui,
                                        "No saved shelves",
                                        "Use Add shelf to create one.",
                                        None,
                                    );
                                });
                            }
                            ui.add_space(ovenling_ui::GAP_SM);
                            egui::Frame::new().inner_margin(inset).show(ui, |ui| {
                                if add_shelf_button(ui, self.icons[3].id(), !busy).clicked() {
                                    shelf_prompt = Some(ShelfAction::Add(String::new()));
                                }
                            });
                            ui.add_space(ovenling_ui::GAP_MD);
                        });
                    if let Some(error) = &model.discovery_error {
                        egui::Frame::new().inner_margin(inset).show(ui, |ui| {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        });
                    }
                });
            egui::CentralPanel::default().frame(egui::Frame::new().fill(ovenling_ui::surface(ui,ovenling_ui::BODY))
                .inner_margin(egui::Margin { top: 12, ..Default::default() })).show(ui, |ui| {
                let inset = egui::Margin::symmetric(ovenling_ui::INSET, 0);
                let scope = model.selected.clone();
                let show_form = egui::Frame::NONE.inner_margin(inset).show(ui, |ui| {
                    ui.heading(if matches!(scope, Scope::Application | Scope::Global) { scope.label().to_owned() } else { format!("Settings for shelf \"{}\"", scope.label()) });
                    if let Scope::Shelf(name) = &scope {
                        ui.horizontal(|ui| {
                            if let Some(action) = shelf_buttons(ui, name, !busy && !model.scopes[&scope].deleted) { shelf_prompt = Some(action); }
                        });
                    }
                    ui.add(egui::Separator::default().spacing(1.0));
                    let draft = &model.scopes[&scope];
                    if draft.deleted {
                        ui.label("Shelf deleted. Its unapplied settings draft is retained.");
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!busy, egui::Button::new("Re-create…")).clicked() { recreate = Some(scope.clone()); }
                            if ui.add_enabled(!busy, egui::Button::new("Discard this draft")).clicked() { discard_scope = Some(scope.clone()); }
                        });
                        return false;
                    }
                    if let Some(error) = &draft.error {
                        ovenling_ui::banner(ui,ovenling_ui::Severity::Error,error);
                        ui.label("Repair this file externally. Pantry will not overwrite it automatically.");
                        retry = ovenling_ui::error_actions(ui,error,!busy);
                        return false;
                    }
                    if !draft.conflicts.is_empty() {
                        ovenling_ui::banner(ui,ovenling_ui::Severity::Warning, "Some fields changed elsewhere. Resolve conflicts before replacing them.");
                        if ui.button("Review conflicts…").clicked() { review = draft.conflicts.keys().next().map(|key| (scope.clone(), key.clone())); }
                    }
                    true
                }).inner;
                if !show_form { return; }
                // Pad the field contents, leaving the scrollbar at the window edge.
                let mut area=egui::ScrollArea::vertical().id_salt(("settings-form",scope_id(&scope)));
                if let Some(y)=offset{area=area.vertical_scroll_offset(y);}
                self.scroll=area
                    .content_margin(inset)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                    ui.add_enabled_ui(!fields_busy, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (group, keys) in [
                            ("", &["integrations.rolling_pin"][..]),
                            ("Appearance", &["theme"][..]),
                            ("View", &[
                                "view.mode", "view.grouping", "view.square_size", "view.row_width", "view.allow_squares", "view.allow_rows",
                                "view.hide_shelf_name", "view.show_close_button", "view.close_button_position",
                            ][..]),
                            ("Imports", &["imports.avoid_duplicates"][..]),
                            ("Motion", &["animation.shelf", "animation.items"][..]),
                            ("Advanced", &["renderer"][..]),
                        ] {
                            let mut visible = keys.iter().filter(|key| scope.keys().contains(key)).peekable();
                            if visible.peek().is_none() { continue; }
                            if !group.is_empty() && group != "Appearance" { ui.add_space(20.); }
                            if !group.is_empty() { ovenling_ui::heading(ui,group); }
                            for (index, key) in visible.enumerate() {
                                if index > 0 { field_separator(ui); }
                                field(ui, model, &scope, key, self.icons[0].id());
                            }
                        }
                        if matches!(scope, Scope::Shelf(_))
                            && (crate::config::shortcuts_supported() || crate::desktop_controls::shake_supported())
                        {
                            ui.add_space(20.);
                            ovenling_ui::heading(ui,"Global shortcuts");
                            if let Some(error) = &self.shortcut_error {
                                ui.colored_label(ui.visuals().warn_fg_color, error);
                            }
                            let key = crate::config::SHELF_TOGGLE;
                            let overridden = model.scopes[&scope].desired().contains_key(key);
                            ui.add_space(2.0);
                            let row=ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = RESET_GAP;
                                let width = ui.available_width() - RESET_GAP - RESET_SIZE;
                                ui.allocate_ui_with_layout(egui::vec2(width,RESET_SIZE),egui::Layout::top_down(egui::Align::Min), |ui| {
                                    ui.set_min_width(width);
                                    if let Err(error) = shortcut_field(ui, model, &mut self.shortcuts) {
                                        ui.colored_label(ui.visuals().error_fg_color, error);
                                    }
                                });
                                let default = model.inherited(&scope, key).map(|f| f.value).unwrap_or_default();
                                if reset_button(ui, key, self.icons[0].id(), overridden, &default) {
                                    self.shortcuts.close();
                                    self.shortcut_error = model.edit(&scope,key,None).err();
                                }
                            });
                            if model.scopes[&scope].edits.contains_key(key){ovenling_ui::dirty_dot(ui,row.response.rect.left_center()-egui::vec2(8.,0.));}
                        }

                    });
                }).state.clamped_offset().y;
            });
        } else {
            egui::CentralPanel::default().show(ui, |ui| {
                if busy {
                    ovenling_ui::loading(ui, "Loading settings…");
                } else {
                    ovenling_ui::empty(
                        ui,
                        "Settings unavailable",
                        "Close and retry after fixing the reported error.",
                        None,
                    );
                }
            });
        }
        if !history_step
            && let Some((scope, old)) = before
            && let Some(model) = &self.model
            && model.selected == scope
            && model.scopes[&scope].edits != old
        {
            self.history.record(
                old,
                ctx.memory(|m| m.focused())
                    .filter(|id| egui::TextEdit::load_state(&ctx, *id).is_some()),
            );
        }
        if apply || discard {
            self.history_base = None;
        }
        if apply {
            self.apply(false, &ctx);
        }
        if discard {
            self.job(Job::Discard, &ctx);
        }
        if retry {
            self.refresh(&ctx);
        }
        if let Some(scope) = recreate {
            self.recreate_prompt = Some(scope);
        }
        if let Some(scope) = discard_scope {
            self.job(Job::DiscardScope(scope), &ctx);
        }
        if review.is_some() {
            self.conflict_dialog = review;
        }
        if shelf_prompt.is_some() {
            self.shelf_prompt = shelf_prompt;
        }
        self.dialogs(&ctx);
        ovenling_ui::show_toast(&ctx);
        // Refocusing starts a background refresh. Keep the existing About modal
        // mounted throughout it so egui doesn't replay its opening animation.
        if self.about_open
            && self.model.is_some()
            && !modal_open
            && !fields_busy
            && ovenling_ui::about_dialog(
                &ctx,
                "Pantry",
                env!("CARGO_PKG_VERSION"),
                option_env!("OVENLING_REVISION")
                    .or(option_env!("GITHUB_SHA"))
                    .unwrap_or("Local build"),
                Some(self.icons[2].id()),
                true,
            )
        {
            self.about_open = false;
            ctx.request_repaint();
        }
    }

    fn add_shelf_form(&self, ui: &mut egui::Ui, name: &mut String, busy: bool) -> (bool, bool) {
        ui.set_width(424.0_f32.min(ui.ctx().content_rect().width() - 112.0));
        ui.spacing_mut().item_spacing.y = 0.0;
        ovenling_ui::dialog_heading(ui, "Add shelf", "");
        ui.add_space(ovenling_ui::GAP_SM);
        ui.label(
            egui::RichText::new("Starts with your global defaults. New shelves stay hidden.")
                .size(15.0)
                .color(ui.visuals().weak_text_color()),
        );
        ui.add_space(18.0);
        let label = ui.label(egui::RichText::new("Shelf name").size(15.0));
        ui.add_space(5.0);
        let response = ui
            .add_sized(
                [ui.available_width(), 34.0],
                ovenling_ui::text(name, "")
                    .id_salt("shelf-name")
                    .margin(egui::vec2(10.0, 7.0))
                    .hint_text("e.g. Projects")
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        let focus_id = egui::Id::unique("shelf-name-focused");
        if ui.memory_mut(|memory| !memory.data.get_temp::<bool>(focus_id).unwrap_or(false)) {
            response.request_focus();
            ui.memory_mut(|memory| memory.data.insert_temp(focus_id, true));
        }
        let validation = crate::resident::validate_name(name).err().or_else(|| {
            self.model.as_ref().and_then(|model| {
                model
                    .scopes
                    .contains_key(&Scope::Shelf(name.clone()))
                    .then(|| format!("A shelf named ‘{name}’ already exists."))
            })
        });
        // All states occupy the same line, including an untouched empty field.
        ui.add_space(3.0);
        let error_text = if name.is_empty() {
            ""
        } else {
            validation.as_deref().unwrap_or("")
        };
        let error_size = egui::vec2(ui.available_width(), 18.0);
        ui.allocate_ui_with_layout(
            error_size,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_size(error_size);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(error_text)
                            .size(ovenling_ui::SMALL_SIZE)
                            .color(ui.visuals().error_fg_color),
                    )
                    .truncate(),
                )
            },
        )
        .inner
        .on_hover_text(error_text);
        ui.add_space(1.0);
        ui.add(egui::Separator::default().spacing(1.0));
        ui.add_space(14.0);
        let mut submit = false;
        let mut cancel = false;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            submit = ui
                .add_enabled(
                    !busy && validation.is_none(),
                    egui::Button::new(egui::RichText::new("Add shelf").color(egui::Color32::BLACK))
                        .fill(ovenling_ui::ACCENT)
                        .min_size(egui::vec2(98.0, ovenling_ui::DIALOG_BUTTON_HEIGHT)),
                )
                .clicked();
            cancel = ui
                .add_enabled(
                    !busy,
                    egui::Button::new("Cancel")
                        .min_size(egui::vec2(90.0, ovenling_ui::DIALOG_BUTTON_HEIGHT)),
                )
                .clicked();
        });
        cancel |= ui.input(|input| input.key_pressed(egui::Key::Escape));
        (submit, cancel)
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let busy = self.busy();
        if let Some(mut action) = self.shelf_prompt.clone() {
            let mut submit = false;
            let mut cancel = false;
            let adding = matches!(action, ShelfAction::Add(_));
            let mut modal = egui::Modal::new(egui::Id::unique("settings-shelf-action"));
            if adding || matches!(action, ShelfAction::Delete(_)) {
                modal = modal
                    .backdrop_color(egui::Color32::from_black_alpha(32))
                    .area(
                        egui::Modal::default_area(egui::Id::unique("settings-shelf-action"))
                            .anchor(
                                egui::Align2::CENTER_CENTER,
                                egui::vec2(0.0, (ctx.content_rect().height() * 0.07).min(54.0)),
                            ),
                    )
                    .frame(
                        egui::Frame::popup(&ctx.style_of(ctx.theme()))
                            .inner_margin(egui::Margin {
                                left: if adding { 34 } else { 28 },
                                right: if adding { 34 } else { 28 },
                                top: 26,
                                bottom: 20,
                            })
                            .corner_radius(10),
                    );
            }
            modal.show(ctx, |ui| {
                if let ShelfAction::Add(name) = &mut action {
                    (submit, cancel) = self.add_shelf_form(ui, name, busy);
                    return;
                }
                if let ShelfAction::Delete(name) = &action {
                    let unapplied = self.model.as_ref().is_some_and(|model| model.scopes.get(&Scope::Shelf(name.clone())).is_some_and(|draft| draft.dirty()));
                    (submit, cancel) = crate::settings_actions::delete_form(ui, name, unapplied, busy);
                    return;
                }
                ui.set_width(380.0_f32.min(ctx.content_rect().width() - 64.0));
                let (title, button, name) = match &mut action {
                    ShelfAction::Add(name) => ("Add shelf", "Add", Some(name)),
                    ShelfAction::Rename { new_name, .. } => ("Rename shelf", "Rename", Some(new_name)),
                    ShelfAction::Delete(_) => ("Delete shelf?", "Delete", None),
                };
                ovenling_ui::dialog_heading(ui,title,"");
                let valid = if let Some(name) = name {
                    let label = ui.label("Shelf name");
                    let response = ui.add(ovenling_ui::text(name,"").id_salt("shelf-name").desired_width(f32::INFINITY)).labelled_by(label.id);
                    if ui.memory_mut(|memory| !memory.data.get_temp::<bool>(egui::Id::unique("shelf-name-focused")).unwrap_or(false)) {
                        response.request_focus();
                        ui.memory_mut(|memory| memory.data.insert_temp(egui::Id::unique("shelf-name-focused"), true));
                    }
                    let validation = crate::resident::validate_name(name).err().or_else(|| {
                        let original = match &self.shelf_prompt { Some(ShelfAction::Rename { name, .. }) => Some(name.as_str()), _ => None };
                        if original == Some(name.as_str()) { Some("Choose a different shelf name.".to_owned()) }
                        else { self.model.as_ref().and_then(|model| model.scopes.contains_key(&Scope::Shelf(name.clone())).then(|| "A shelf with this name already exists.".to_owned())) }
                    });
                    if let Some(error) = &validation { ui.colored_label(ui.visuals().error_fg_color, error); }
                    validation.is_none()
                } else {
                    if let ShelfAction::Delete(name) = &action {
                        ui.label(format!("Delete shelf \"{name}\" and all its saved contents? This cannot be undone."));
                        if self.model.as_ref().is_some_and(|model| model.scopes.get(&Scope::Shelf(name.clone())).is_some_and(|draft| draft.dirty())) {
                            ui.label("Its unapplied settings will also be discarded.");
                        }
                    }
                    true
                };
                ui.horizontal(|ui| {
                    cancel = ui.add_enabled(!busy, egui::Button::new("Cancel")).clicked();
                    let button = if matches!(action, ShelfAction::Delete(_)) { egui::Button::new(button).fill(ui.visuals().error_fg_color).selected(false) } else { egui::Button::new(button) };
                    submit = ui.add_enabled(!busy && valid, button).clicked();
                });
                if ui.input(|input| input.key_pressed(egui::Key::Escape)) { cancel = true; }
            });
            self.shelf_prompt = if cancel || submit {
                None
            } else {
                Some(action.clone())
            };
            if cancel || submit {
                ctx.memory_mut(|memory| {
                    memory
                        .data
                        .remove::<bool>(egui::Id::unique("shelf-name-focused"))
                });
                ctx.memory_mut(|memory| {
                    memory
                        .data
                        .remove::<bool>(egui::Id::unique("delete-shelf-cancel-focused"))
                });
            }
            if submit {
                self.job(Job::Shelf(action), ctx);
            }
        }
        if self.close_prompt {
            let validation = self
                .model
                .as_ref()
                .and_then(SettingsModel::validation_error);
            let modal = egui::Modal::new(egui::Id::unique("settings-close"))
                .backdrop_color(egui::Color32::from_black_alpha(32))
                .frame(
                    egui::Frame::popup(&ctx.style_of(ctx.theme()))
                        .inner_margin(egui::Margin {
                            left: 28,
                            right: 28,
                            top: 28,
                            bottom: 20,
                        })
                        .corner_radius(7),
                )
                .show(ctx, |ui| {
                    crate::settings_actions::unsaved_form(
                        ui,
                        validation.as_deref(),
                        busy,
                        !self.close_prompt_focused,
                    )
                });
            self.close_prompt_focused = !busy;
            if modal.should_close() {
                self.cancel_close();
            } else {
                use crate::settings_actions::UnsavedAction;
                match modal.inner {
                    Some(UnsavedAction::Apply) => self.apply(true, ctx),
                    Some(UnsavedAction::Discard) => self.discard_and_close(),
                    Some(UnsavedAction::KeepEditing) => self.cancel_close(),
                    None => {}
                }
            }
        } else if let Some(scope) = self.recreate_prompt.clone() {
            egui::Modal::new(egui::Id::unique("settings-recreate")).show(ctx, |ui| {
                ovenling_ui::dialog_heading(ui,"Re-create empty shelf?","");
                ui.label(format!("Create an empty, hidden shelf named “{}” with this settings draft? Deleted contents and history will not be recovered. Creation will be refused if the name has been reused.", scope.label()));
                ui.horizontal(|ui| {
                    if ui.button("Re-create empty shelf").clicked() { self.recreate_prompt = None; self.job(Job::Recreate(scope), ctx); }
                    if ui.button("Cancel").clicked() { self.recreate_prompt = None; }
                });
            });
        } else if let Some((scope, key)) = self.conflict_dialog.clone() {
            let conflict = self
                .model
                .as_ref()
                .and_then(|model| model.scopes.get(&scope))
                .and_then(|draft| draft.conflicts.get(&key))
                .cloned();
            if let Some(conflict) = conflict {
                egui::Modal::new(egui::Id::unique("settings-conflict")).show(ctx, |ui| {
                    ui.heading("Setting changed elsewhere");
                    ui.label(format!("{} · {}", scope.label(), field_label(&key)));
                    ui.label(format!(
                        "Current: {}",
                        conflict.current.as_deref().unwrap_or("Inherit")
                    ));
                    ui.label(format!(
                        "Your change: {}",
                        conflict.proposed.as_deref().unwrap_or("Inherit")
                    ));
                    ui.horizontal(|ui| {
                        for (label, mine) in
                            [("Keep my change", true), ("Use current value", false)]
                        {
                            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                                if let Some(model) = &mut self.model {
                                    let _ = model.resolve_conflict(&scope, &key, mine);
                                }
                                self.conflict_dialog = None;
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.conflict_dialog = None;
                            self.close_after_apply = false;
                        }
                    });
                });
            } else {
                self.conflict_dialog = None;
            }
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.cancel_close();
            self.recreate_prompt = None;
            self.conflict_dialog = None;
        }
    }
}

fn add_shelf_button(ui: &mut egui::Ui, plus: egui::TextureId, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::image_and_text(
            egui::Image::from_texture((plus, egui::Vec2::splat(ovenling_ui::ICON_SIZE))),
            egui::RichText::new("Add shelf…").size(ovenling_ui::BODY_SIZE),
        )
        .image_tint_follows_text_color(true)
        .min_size(egui::vec2(112.0, ovenling_ui::CONTROL_HEIGHT)),
    )
}

fn shelf_buttons(ui: &mut egui::Ui, name: &str, enabled: bool) -> Option<ShelfAction> {
    let mut action = None;
    if ui
        .add_enabled(enabled, egui::Button::new("Add shelf…"))
        .clicked()
    {
        action = Some(ShelfAction::Add(String::new()));
    }
    let mutable = enabled && name != "Main Shelf";
    if ui
        .add_enabled(mutable, egui::Button::new("Rename…"))
        .on_disabled_hover_text("The main shelf cannot be renamed.")
        .clicked()
    {
        action = Some(ShelfAction::Rename {
            name: name.into(),
            new_name: name.into(),
        });
    }
    if ui
        .add_enabled(mutable, egui::Button::new("Delete…"))
        .on_disabled_hover_text("The main shelf cannot be deleted.")
        .clicked()
    {
        action = Some(ShelfAction::Delete(name.into()));
    }
    action
}

const RESET_SIZE: f32 = ovenling_ui::RESET_SIZE;
use ovenling_ui::RESET_GAP;

fn reset_button(
    ui: &mut egui::Ui,
    key: &str,
    icon: egui::TextureId,
    enabled: bool,
    default: &str,
) -> bool {
    let label = format!("Reset {} to default", field_label(key));
    let response = ovenling_ui::reset_button(
        ui,
        enabled,
        egui::Button::image(egui::Image::from_texture((
            icon,
            egui::Vec2::splat(ovenling_ui::ICON_SIZE),
        )))
        .image_tint_follows_text_color(true)
        .frame(false)
        .min_size(egui::Vec2::splat(RESET_SIZE)),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), &label));
    reveal_focus(&response);
    ovenling_ui::tooltip(response, format!("{label} ({default})")).clicked()
}

fn field_separator(ui: &mut egui::Ui) {
    ui.add(egui::Separator::default().spacing(5.0));
}

fn toggle_method(ui: &mut egui::Ui, current: Option<u8>, keyboard: bool) -> Option<u8> {
    let mut chosen = current;
    let label = |gesture: Option<u8>| match gesture {
        None => {
            if keyboard {
                "Keyboard shortcut".to_owned()
            } else {
                "Unbound".to_owned()
            }
        }
        Some(mask) => format!(
            "{} + shake mouse",
            [(1, "Ctrl"), (2, "Alt"), (4, "Shift")]
                .into_iter()
                .filter_map(|(bit, n)| (mask & bit != 0).then_some(n))
                .collect::<Vec<_>>()
                .join(" + ")
        ),
    };
    let selected = label(current);
    let width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                selected.clone(),
                egui::TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x
    }) + 42.0;
    let dropdown = |ui: &mut egui::Ui| {
        egui::ComboBox::from_id_salt("toggle-method")
            .icon(ovenling_ui::chevron)
            .width(width.min(ui.available_width()))
            .truncate()
            .selected_text(selected)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut chosen, None, label(None));
                for mask in [1, 2, 4, 3, 5, 6, 7] {
                    ui.selectable_value(&mut chosen, Some(mask), label(Some(mask)));
                }
            });
    };
    if ui.available_width() < width + 150.0 {
        ui.label("Toggle this shelf");
        ui.with_layout(egui::Layout::top_down(egui::Align::Max), dropdown);
    } else {
        ui.horizontal(|ui| {
            ui.label("Toggle this shelf");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), dropdown);
        });
    }
    chosen
}

fn shortcut_field(
    ui: &mut egui::Ui,
    model: &mut SettingsModel,
    recorder: &mut ovenling_shortcut_editor::Recorder,
) -> Result<(), String> {
    use crate::config::{SHELF_TOGGLE, TOGGLE, decode_keys, encode_keys};
    use ovenling_shortcut_editor::Edit;
    let scope = model.selected.clone();
    let name = SHELF_TOGGLE;
    let field = model.effective(&scope, name)?;
    let action = ovenling_hotkeys::settings::Action {
        name: "shelf_toggle",
        label: "Toggle this shelf",
        default: &[],
    };
    if crate::desktop_controls::shake_supported() {
        let current = crate::config::shake_mask(&field.value);
        let keyboard = crate::config::shortcuts_supported();
        let chosen = toggle_method(ui, current, keyboard);
        if chosen != current {
            recorder.close();
            let value = chosen
                .map(|mask| {
                    serde_json::to_string(&[crate::config::SHAKES[[1, 2, 4, 3, 5, 6, 7]
                        .iter()
                        .position(|&b| b == mask)
                        .unwrap()]])
                    .unwrap()
                })
                .unwrap_or_else(|| "[]".into());
            model.edit(&scope, name, Some(value))?;
            return Ok(());
        }
        if current.is_some() || !keyboard {
            return Ok(());
        }
        field_separator(ui);
    } else if crate::config::shake_mask(&field.value).is_some() {
        ui.weak("Unbound on this desktop");
        return Ok(());
    }
    let keys = decode_keys(&field.value)?;
    if let Some(edit) = recorder.row(ui, action, &keys, |key| {
        if model.registered_shortcuts()?.contains(key) {
            return Ok(ovenling_hotkeys::ShortcutCheck::owned());
        }
        ovenling_hotkeys::ShortcutCheck::start(crate::APP_DIRECTORY, TOGGLE.label, key)
    }) {
        let value = match edit {
            Edit::Set(keys) => Some(encode_keys(&keys)),
            Edit::Restore => None,
        };
        model.edit(&scope, name, value)?;
    }
    Ok(())
}

fn scope_id(scope: &Scope) -> String {
    match scope {
        Scope::Application => "app".into(),
        Scope::Global => "defaults".into(),
        Scope::Shelf(name) => format!("shelf-{name}"),
    }
}

fn field_label(key: &str) -> &str {
    match key {
        "theme" => "Theme",
        "view.mode" => "Preferred view",
        "view.grouping" => "Grouping",
        "view.square_size" => "Square size",
        "view.row_width" => "Row width",
        "view.hide_shelf_name" => "Hide shelf names",
        "view.show_close_button" => "Show close button",
        "view.close_button_position" => "Close button position",
        "imports.avoid_duplicates" => "Avoid duplicate items",
        "view.allow_rows" => "Allow rows",
        "view.allow_squares" => "Allow squares",
        "animation.shelf" => "Animate shelf",
        "animation.items" => "Animate items",
        "renderer" => "Renderer",
        "integrations.rolling_pin" => "Rolling Pin integration",
        crate::config::SHELF_TOGGLE => "Toggle this shelf",
        _ => key,
    }
}

fn field(
    ui: &mut egui::Ui,
    model: &mut SettingsModel,
    scope: &Scope,
    key: &str,

    reset_icon: egui::TextureId,
) {
    ui.scope_builder(
        egui::UiBuilder::new().scope_id(egui::Id::unique((
            "pantry-settings-field",
            scope.label(),
            key,
        ))),
        |ui| {
            let resolved = model.effective(scope, key);
            let inherited = !model.scopes[scope].desired().contains_key(key);
            let mut value = resolved
                .as_ref()
                .map(|field| field.value.clone())
                .unwrap_or_default();
            // Resolve the hint before controls mutate the draft so both use the same mode.
            let hint = match &resolved {
                Err(error) => Some(error.clone()),
                Ok(preferred) if key == "view.mode" => model
                    .constrained_mode(scope)
                    .ok()
                    .filter(|mode| *mode != preferred.value)
                    .map(|mode| {
                        format!(
                            "Using {mode} while {} are disabled. Your preference is retained.",
                            preferred.value
                        )
                    }),
                Ok(_) if key == "renderer" => Some("Applies after Pantry restarts".into()),
                Ok(_) if key == "imports.avoid_duplicates" => {
                    Some("Exact matches highlight the existing item".into())
                }
                _ => None,
            };
            let control_width = if key == "theme" {
                ui.fonts_mut(|fonts| {
                    pantry_ui::Theme::ALL
                        .iter()
                        .map(|theme| {
                            fonts
                                .layout_no_wrap(
                                    theme.name().into(),
                                    egui::TextStyle::Button.resolve(ui.style()),
                                    ui.visuals().text_color(),
                                )
                                .size()
                                .x
                        })
                        .fold(0.0_f32, f32::max)
                }) + 42.0
            } else {
                148.0
            };
            let compact = ui.available_width() < control_width + 236.0;
            let mut changed = false;
            let label_width = if compact {
                ui.available_width()
            } else {
                (ui.available_width() - control_width - RESET_SIZE - RESET_GAP - 10.0).max(100.0)
            };
            let label_height = ovenling_ui::SUMMARY_HEIGHT;
            let height = label_height + if compact { 38.0 } else { 0.0 };
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), height),
                egui::Sense::hover(),
            );
            // Keep the preferred-view label stationary when its constraint hint appears.
            let inline = key == "view.mode" || hint.is_none();
            let mut text_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(egui::Rect::from_min_size(
                        rect.min,
                        egui::vec2(label_width, label_height),
                    ))
                    .layout(if inline {
                        egui::Layout::left_to_right(egui::Align::Center)
                    } else {
                        egui::Layout::top_down(egui::Align::Min)
                    }),
            );
            text_ui.spacing_mut().item_spacing = egui::vec2(16., 3.);
            let title = text_ui.label(field_label(key));
            if resolved.as_ref().is_ok_and(|field| field.unsaved) {
                ovenling_ui::dirty_dot(ui, title.rect.right_center() + egui::vec2(8., 0.));
            }
            if let Some(hint) = &hint {
                let color = if resolved.is_ok() {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().error_fg_color
                };
                text_ui
                    .add(
                        egui::Label::new(egui::RichText::new(hint).small().color(color)).truncate(),
                    )
                    .on_hover_text(hint);
            }
            let controls_rect = if compact {
                egui::Rect::from_min_max(
                    egui::pos2(rect.left(), rect.top() + label_height),
                    rect.max,
                )
            } else {
                egui::Rect::from_min_max(
                    egui::pos2(rect.left() + label_width + 10.0, rect.top()),
                    rect.max,
                )
            };
            let mut controls = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(controls_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let width = control_width;
            controls.spacing_mut().item_spacing.x = RESET_GAP;
            controls
                .add_space((controls.available_width() - width - RESET_SIZE - RESET_GAP).max(0.));
            controls.allocate_ui_with_layout(
                egui::vec2(width, ovenling_ui::CONTROL_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(width);
                    ui.add_enabled_ui(resolved.is_ok(), |ui| {
                        changed = field_value(ui, scope, key, &mut value, title.id, width);
                    });
                },
            );
            if reset_button(
                &mut controls,
                key,
                reset_icon,
                !inherited,
                &model
                    .inherited(scope, key)
                    .map(|f| f.value)
                    .unwrap_or_default(),
            ) {
                let _ = model.edit(scope, key, None);
            } else if changed {
                let _ = model.edit(scope, key, Some(value));
            }
        },
    );
}

fn field_value(
    ui: &mut egui::Ui,
    scope: &Scope,
    key: &str,
    value: &mut String,
    label: egui::Id,
    width: f32,
) -> bool {
    let mut changed = false;
    let choices: &[(&str, &str)] = match key {
        "view.mode" => &[("squares", "Squares"), ("rows", "Rows")],
        "view.grouping" => &[("flat", "Flat"), ("type", "By type"), ("color", "By color")],
        "view.close_button_position" => &[("left", "Left"), ("right", "Right")],
        "renderer" => &[("cpu", "CPU"), ("gpu", "GPU")],
        _ => &[],
    };
    if key == "theme" {
        let response = egui::ComboBox::from_id_salt("value")
            .icon(ovenling_ui::chevron)
            .width(width)
            .selected_text(
                pantry_ui::Theme::ALL
                    .iter()
                    .find(|theme| theme.id() == value)
                    .map_or(value.as_str(), |theme| theme.name()),
            )
            .show_ui(ui, |ui| {
                for theme in pantry_ui::Theme::ALL {
                    changed |= ui
                        .selectable_value(value, theme.id().into(), theme.name())
                        .changed();
                }
            })
            .response
            .labelled_by(label);
        reveal_focus(&response);
    } else if !choices.is_empty() {
        let selected = choices
            .iter()
            .find(|(id, _)| *id == value)
            .map_or(value.as_str(), |(_, name)| *name);
        let response = egui::ComboBox::from_id_salt("value")
            .icon(ovenling_ui::chevron)
            .width(width)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for &(id, name) in choices {
                    changed |= ui.selectable_value(value, id.into(), name).changed();
                }
            })
            .response
            .labelled_by(label);
        reveal_focus(&response);
    } else if key.starts_with("integrations.")
        || key == "imports.avoid_duplicates"
        || key.starts_with("animation.")
        || key.starts_with("view.allow_")
        || key == "view.hide_shelf_name"
        || key == "view.show_close_button"
    {
        let mut enabled = value == "true";
        ui.add_space((width - 44.0).max(0.0));
        let response = toggle(ui, &mut enabled).labelled_by(label);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::CheckBox,
                ui.is_enabled(),
                enabled,
                field_label(key),
            )
        });
        if response.changed() {
            *value = enabled.to_string();
            changed = true;
        }
    } else {
        changed = numeric_control(ui, scope, key, value, label);
    }
    changed
}

fn reveal_focus(response: &egui::Response) {
    if response.gained_focus() {
        response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
}

fn numeric_control(
    ui: &mut egui::Ui,
    scope: &Scope,
    key: &str,
    value: &mut String,
    label: egui::Id,
) -> bool {
    let (range, hint) = if key == "view.square_size" {
        (64.0..=256.0, "64–256")
    } else {
        (160.0..=320.0, "160–320")
    };
    let result = ovenling_ui::number_text(
        ui,
        88.,
        field_label(key),
        value,
        range,
        |ui, size, value| {
            ui.add_sized(
                size,
                ovenling_ui::text(value, hint)
                    .id(egui::Id::unique((
                        "pantry-settings-value",
                        scope.label(),
                        key,
                    )))
                    .frame(egui::Frame::NONE)
                    .align(egui::Align2::CENTER_CENTER),
            )
            .labelled_by(label)
        },
    );
    let rect = result.rect;
    reveal_focus(&result.field);
    for response in [result.increase, result.decrease] {
        reveal_focus(&response);
    }
    let changed = result.field.changed();
    ui.put(
        egui::Rect::from_min_size(
            egui::pos2(rect.right() + 8.0, rect.top()),
            egui::vec2(22.0, ovenling_ui::CONTROL_HEIGHT),
        ),
        egui::Label::new(egui::RichText::new("px").color(ui.visuals().weak_text_color())),
    );
    changed
}

fn toggle(ui: &mut egui::Ui, value: &mut bool) -> egui::Response {
    let (rect, mut response) =
        ui.allocate_exact_size(ovenling_ui::SWITCH_SIZE, egui::Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        ovenling_ui::paint_switch(ui, &response, rect, *value);
        reveal_focus(&response);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(all(feature = "visual-tests", target_os = "linux"))]
    #[test]
    fn settings_visual_regression() {
        for dark in [false, true] {
            for (dimensions, scale, layout) in
                [([640., 480.], 1.5, "compact"), ([1120., 760.], 1.0, "wide")]
            {
                let (_root, mut app) = window();
                let ctx = egui::Context::default();
                pantry_ui::configure_settings(&ctx).unwrap();
                ctx.set_theme(if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                });
                ctx.all_styles_mut(|s| s.animation_time = 0.);

                app.model.as_mut().unwrap().selected = Scope::Global;
                app.model
                    .as_mut()
                    .unwrap()
                    .edit(&Scope::Global, "view.square_size", Some("180".to_string()))
                    .unwrap();
                let mut renderer = ovenling_ui::visual::Renderer::default();
                for pass in 0..4 {
                    let mut raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            dimensions.into(),
                        )),
                        time: Some(pass as f64 * 0.25),
                        ..Default::default()
                    };
                    let viewport = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                    viewport.native_pixels_per_point = Some(scale);
                    viewport.inner_rect = raw.screen_rect;
                    viewport.outer_rect = raw.screen_rect;
                    let mut frame = ctx.run_ui(raw, |ui| app.ui(ui));
                    renderer.update(&mut frame);
                    if pass == 3 {
                        let mode = if dark { "dark" } else { "light" };
                        renderer.render(&ctx, frame, dimensions).assert_golden(
                            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                                .join(format!("tests/visual/settings-{layout}-{mode}.png")),
                        );
                    }
                }
            }
        }
    }

    use crate::{
        settings_model::{Scope, SettingsModel},
        storage::{Store, tests::Directory},
    };
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn window() -> (Directory, SettingsUi) {
        let root = Directory::new();
        let config = root.0.join("config");
        fs::create_dir(&config).unwrap();
        let (store, _) = Store::open(&root.0, "work").unwrap();
        drop(store);
        let model = SettingsModel::new(config, root.0.clone());
        (root, SettingsUi::from_model(model))
    }

    #[test]
    fn category_navigation_updates_accessible_settings() {
        let (_root, mut app) = window();
        let ctx = egui::Context::default();
        pantry_ui::configure_settings(&ctx).unwrap();
        app.model.as_mut().unwrap().selected = Scope::Application;
        ctx.enable_accesskit();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120., 760.),
            )),
            events: vec![egui::Event::Key {
                key: egui::Key::PageDown,
                modifiers: egui::Modifiers::CTRL,
                pressed: true,
                physical_key: None,
                repeat: false,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| app.ui(ui));
        out.textures_delta.clear();
        assert_eq!(app.model.as_ref().unwrap().selected, Scope::Global);
        let tree = out.platform_output.accesskit_update.expect("settings tree");
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Shelf Defaults"))
        );
    }

    fn finish(window: &mut SettingsUi) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while window.busy() {
            window.poll();
            assert!(Instant::now() < deadline, "settings worker stalled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn undecorated_settings_header_has_no_close_button() {
        for width in [560., 1024.] {
            let (_root, mut window) = window();
            let ctx = egui::Context::default();
            pantry_ui::configure_settings(&ctx).unwrap();
            ctx.enable_accesskit();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 748.));
            let corner = egui::pos2(width - 24., ovenling_ui::TITLE_HEIGHT / 2.);
            let mut frame = |events| {
                let mut input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                viewport.inner_rect = Some(screen);
                viewport.outer_rect = Some(screen);
                let mut output = ctx.run_ui(input, |ui| window.ui(ui));
                output.textures_delta.clear();
                output.platform_output.accesskit_update.unwrap()
            };
            frame(vec![]);
            let tree = frame(vec![egui::Event::PointerMoved(corner)]);
            assert!(tree.nodes.iter().any(|(_, node)| {
                node.value().or_else(|| node.label()) == Some("Pantry Settings")
            }));
            assert!(!tree.nodes.iter().any(|(_, node)| {
                node.role() == egui::accesskit::Role::Button
                    && node.bounds().is_some_and(|r| {
                        r.y0 < f64::from(ovenling_ui::TITLE_HEIGHT)
                            && r.x1 > f64::from(width - ovenling_ui::CONTROL_HEIGHT)
                    })
            }));
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerButton {
                    pos: corner,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            assert!(!window.closed && !window.close_prompt);
        }
    }

    #[test]
    fn sidebar_scope_rows_keep_separate_hit_areas() {
        for width in [1024.0, 560.0] {
            let (_root, mut window) = window();
            let context = egui::Context::default();
            pantry_ui::configure_settings(&context).unwrap();
            context.enable_accesskit();
            let frame = |window: &mut SettingsUi, events| {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 748.0));
                let mut input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                viewport.inner_rect = Some(screen);
                viewport.outer_rect = Some(screen.with_min_y(-30.));
                let mut output = context.run_ui(input, |ui| window.ui(ui));
                output.textures_delta.clear();
                output.platform_output.accesskit_update.unwrap()
            };
            frame(&mut window, vec![]);
            let tree = frame(&mut window, vec![]);
            let bounds = |label| {
                tree.nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::accesskit::Role::Button && node.label() == Some(label)
                    })
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap()
            };
            let application = bounds("Application Settings");
            let defaults = bounds("Shelf Defaults");
            let shelf = bounds("work");
            assert!(shelf.y1 <= bounds("Add shelf…").y0);
            assert!(
                application.y1 <= defaults.y0 && defaults.y1 <= shelf.y0,
                "sidebar hit areas overlap at {width}: {application:?}, {defaults:?}, {shelf:?}"
            );
            assert!(
                (application.y0 - f64::from(ovenling_ui::NAV_TOP)).abs() < 0.5,
                "unexpected space above the top row: {application:?}"
            );
            for row in [application, defaults, shelf] {
                // The panel reserves one point for its divider.
                let right = f64::from(ovenling_ui::sidebar_width(width).round() - 1.0);
                assert!(
                    row.x0.abs() < 0.5 && (row.x1 - right).abs() <= 1.0,
                    "sidebar row should reach both edges at {width}: {row:?}"
                );
            }
            let point = egui::pos2(2.0, application.y1 as f32 - 2.0);
            frame(&mut window, vec![egui::Event::PointerMoved(point)]);
            for pressed in [true, false] {
                frame(
                    &mut window,
                    vec![egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    }],
                );
            }
            assert_eq!(window.model.as_ref().unwrap().selected, Scope::Application);
        }
    }

    #[test]
    fn settings_form_scrollbar_sits_outside_the_reset_controls_at_the_window_edge() {
        for width in [1024.0, 560.0] {
            let (_root, mut window) = window();
            window.model.as_mut().unwrap().selected = Scope::Global;
            let context = egui::Context::default();
            pantry_ui::configure_settings(&context).unwrap();
            context.enable_accesskit();
            let mut frame = || {
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 480.),
                        )),
                        events: vec![egui::Event::PointerMoved(egui::pos2(width - 1., 140.))],
                        ..Default::default()
                    },
                    |ui| window.ui(ui),
                );
                output.textures_delta.clear();
                output.platform_output.accesskit_update.unwrap()
            };
            for _ in 0..3 {
                frame();
            }
            let tree = frame();
            let bar = tree
                .nodes
                .iter()
                .filter(|(_, n)| n.role() == egui::accesskit::Role::ScrollBar)
                .filter_map(|(_, n)| n.bounds())
                .max_by(|a, b| a.x1.total_cmp(&b.x1))
                .expect("scrollable form");
            let reset = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some("Reset Square size to default"))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            assert!(
                (bar.x1 - f64::from(width)).abs() < 0.5,
                "scrollbar at {width}: {bar:?}"
            );
            assert!(reset.x1 < bar.x0, "reset {reset:?} overlaps {bar:?}");
        }
    }

    #[test]
    fn duplicate_preference_checkbox_saves_and_requests_a_live_shelf_reload() {
        let (root, mut window) = window();
        let scope = Scope::Shelf("work".into());
        window.model.as_mut().unwrap().selected = scope.clone();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        let frame = |window: &mut SettingsUi, events| {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 768.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        frame(&mut window, vec![]);
        let tree = frame(&mut window, vec![]);
        let label = "Avoid duplicate items";
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::CheckBox && node.label() == Some(label)
            })
            .unwrap_or_else(|| panic!("missing control: {label}"))
            .0;
        frame(
            &mut window,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: target,
                    data: None,
                },
            )],
        );
        assert_eq!(
            window
                .model
                .as_ref()
                .unwrap()
                .effective(&scope, "imports.avoid_duplicates")
                .unwrap()
                .value,
            "true"
        );
        window.apply(false, &context);
        finish(&mut window);
        assert_eq!(
            crate::settings_data::load(&root.0.join("ing.ovenl.pantry/work"))
                .unwrap()
                .get("imports.avoid_duplicates")
                .as_deref(),
            Some("true")
        );
        assert_eq!(window.reload_scopes, [scope]);
    }

    #[test]
    fn application_integration_control_edits_and_saves_its_own_scope() {
        let (root, mut window) = window();
        window.model.as_mut().unwrap().selected = Scope::Application;
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        let frame = |window: &mut SettingsUi, events| {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 768.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        frame(&mut window, vec![]);
        let tree = frame(&mut window, vec![]);
        let control = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::CheckBox
                    && node.label() == Some("Rolling Pin integration")
            })
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(
            control.y0 <= 140.0,
            "integration control should sit directly below the page title: {control:?}"
        );
        let label = "Rolling Pin integration";
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::CheckBox && node.label() == Some(label)
            })
            .unwrap_or_else(|| panic!("missing control: {label}"))
            .0;
        frame(
            &mut window,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: target,
                    data: None,
                },
            )],
        );
        assert!(window.model.as_ref().unwrap().scopes[&Scope::Application].dirty());
        assert!(!window.model.as_ref().unwrap().scopes[&Scope::Global].dirty());
        window.apply(false, &context);
        finish(&mut window);
        assert_eq!(
            crate::config::load_from(&root.0.join("config"))
                .unwrap()
                .field("integrations.rolling_pin"),
            "true"
        );
    }

    #[test]
    fn delete_dialog_initially_focuses_cancel_and_enter_keeps_the_shelf() {
        let (root, mut window) = window();
        window.shelf_prompt = Some(ShelfAction::Delete("work".into()));
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        let frame = |window: &mut SettingsUi, events| {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 425.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        frame(&mut window, vec![]);
        let tree = frame(&mut window, vec![]);
        let cancel = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::Button && node.label() == Some("Cancel")
            })
            .unwrap()
            .0;
        assert_eq!(tree.focus, cancel);
        frame(
            &mut window,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        assert!(window.shelf_prompt.is_none());
        assert!(!window.busy());
        assert!(root.0.join("ing.ovenl.pantry/work").is_dir());
    }

    fn visit_shapes(shapes: &[egui::epaint::ClippedShape], mut visit: impl FnMut(&egui::Shape)) {
        fn walk(shape: &egui::Shape, visit: &mut impl FnMut(&egui::Shape)) {
            visit(shape);
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    walk(shape, visit);
                }
            }
        }
        for shape in shapes {
            walk(&shape.shape, &mut visit);
        }
    }

    #[test]
    fn inactive_reset_icons_render_at_half_opacity() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let icon = egui::TextureId::User(123);
            for enabled in [false, true] {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.visuals_mut().disabled_alpha = 0.2;
                    reset_button(ui, "view.square_size", icon, enabled, "128");
                });
                output.textures_delta.clear();
                let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
                let alpha = primitives
                    .iter()
                    .find_map(|primitive| match &primitive.primitive {
                        egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == icon => {
                            mesh.vertices.iter().map(|vertex| vertex.color.a()).max()
                        }
                        _ => None,
                    })
                    .expect("painted reset icon");
                assert!(
                    alpha.abs_diff(if enabled { 255 } else { 128 }) <= 1,
                    "enabled={enabled}, dark={dark}, alpha={alpha}"
                );
            }
        }
    }

    #[test]
    fn inherited_numeric_values_are_editable_and_only_overrides_can_be_reset() {
        for dark in [false, true] {
            let (_root, mut window) = window();
            let context = egui::Context::default();
            context.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            pantry_ui::configure_settings(&context).unwrap();
            context.enable_accesskit();
            let mut opacities = Vec::new();
            for explicit in [false, true] {
                if explicit {
                    window
                        .model
                        .as_mut()
                        .unwrap()
                        .edit(&Scope::Global, "view.square_size", Some("128".into()))
                        .unwrap();
                }
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1024.0, 768.0),
                        )),
                        ..Default::default()
                    },
                    |ui| window.ui(ui),
                );
                output.textures_delta.clear();
                let tree = output.platform_output.accesskit_update.as_ref().unwrap();
                let numeric = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::accesskit::Role::TextInput
                            && node.value() == Some("128")
                    })
                    .unwrap();
                assert!(!numeric.1.is_disabled());
                let reset = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some("Reset Square size to default"))
                    .unwrap();
                assert_eq!(reset.1.is_disabled(), !explicit);
                assert!(reset.1.bounds().unwrap().x0 > numeric.1.bounds().unwrap().x1);
                let mut opacity = None;
                visit_shapes(&output.shapes, |shape| {
                    if let egui::Shape::Text(text) = shape
                        && text.galley.text() == "128"
                    {
                        let alpha = text
                            .galley
                            .rows
                            .iter()
                            .flat_map(|row| row.visuals.mesh.vertices.iter())
                            .map(|vertex| vertex.color.a())
                            .max()
                            .unwrap_or(255);
                        opacity = Some(text.opacity_factor * f32::from(alpha) / 255.0);
                    }
                });
                opacities.push(opacity.expect("numeric value painted"));
            }
            assert!(
                (opacities[0] - opacities[1]).abs() < 0.01,
                "inherited input looks muted: {opacities:?}"
            );
        }
    }

    #[test]
    fn shelf_settings_hide_value_sources() {
        let (root, mut window) = window();
        fs::write(
            root.0.join("config/config.nix.toml"),
            "theme = 'nord'\n[pantries.work]\ntheme = 'Dracula'\n",
        )
        .unwrap();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        for overlay in ["", "[pantries.work]\ntheme = 'darcula'\n"] {
            fs::write(root.0.join("config/config.toml"), overlay).unwrap();
            let model = window.model.as_mut().unwrap();
            model.refresh();
            model.selected = Scope::Shelf("work".into());
            let mut labels = Vec::new();
            for _ in 0..2 {
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1024.0, 768.0),
                        )),
                        ..Default::default()
                    },
                    |ui| window.ui(ui),
                );
                output.textures_delta.clear();
                visit_shapes(&output.shapes, |shape| {
                    if let egui::Shape::Text(text) = shape {
                        labels.push(text.galley.text().to_owned());
                    }
                });
            }
            assert!(labels.iter().any(|label| label == "Theme"));
            assert!(
                !labels
                    .iter()
                    .any(|label| label.starts_with("From ") || label.starts_with("Explicit value")),
                "{labels:?}"
            );
        }
    }

    #[test]
    fn reset_removes_only_the_selected_override_and_follows_future_defaults() {
        let (_root, mut window) = window();
        let model = window.model.as_mut().unwrap();
        let scope = Scope::Shelf("work".into());
        model
            .edit(&scope, "view.square_size", Some("160".into()))
            .unwrap();
        model
            .edit(&scope, "view.row_width", Some("220".into()))
            .unwrap();
        model.edit(&scope, "view.square_size", None).unwrap();
        model
            .edit(&Scope::Global, "view.square_size", Some("180".into()))
            .unwrap();
        assert_eq!(
            model.effective(&scope, "view.square_size").unwrap().value,
            "180"
        );
        assert_eq!(
            model.effective(&scope, "view.row_width").unwrap().value,
            "220"
        );
    }

    #[test]
    fn editing_controls_never_inserts_transient_rows() {
        for width in [1024.0, 560.0] {
            let (_root, mut window) = window();
            let model = window.model.as_mut().unwrap();
            model
                .edit(&Scope::Global, "view.square_size", Some("128".into()))
                .unwrap();
            model
                .edit(&Scope::Global, "view.mode", Some("squares".into()))
                .unwrap();
            model.apply().unwrap();
            let context = egui::Context::default();
            pantry_ui::configure_settings(&context).unwrap();
            context.enable_accesskit();
            let mut time = 0.0;
            let mut frame = |window: &mut SettingsUi, events| {
                time += 0.02;
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 900.0),
                        )),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| window.ui(ui),
                );
                output.textures_delta.clear();
                let tree = output.platform_output.accesskit_update.unwrap();
                let mut positions = std::collections::BTreeMap::new();
                for (_, node) in &tree.nodes {
                    if node.role() != egui::accesskit::Role::Label {
                        continue;
                    }
                    let text = node.label().or_else(|| node.value()).unwrap_or("");
                    if [
                        "Theme",
                        "Preferred view",
                        "Square size",
                        "Row width",
                        "Allow squares",
                        "Allow rows",
                        "Hide shelf names",
                        "Show close button",
                        "Close button position",
                        "Animate shelf",
                        "Animate items",
                        "Renderer",
                    ]
                    .contains(&text)
                    {
                        positions.insert(text.to_owned(), node.bounds().unwrap());
                    }
                }
                (tree, positions)
            };
            frame(&mut window, vec![]);
            frame(&mut window, vec![]);
            let (tree, baseline) = frame(&mut window, vec![]);
            assert!(baseline.len() >= 8, "missing field labels: {baseline:?}");
            assert!(baseline.contains_key("Show close button"));
            assert!(baseline.contains_key("Close button position"));
            let click = |target| {
                vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Click,
                        target_tree: egui::accesskit::TreeId::ROOT,
                        target_node: target,
                        data: None,
                    },
                )]
            };
            let label = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == egui::accesskit::Role::Label
                        && node.value().or_else(|| node.label()) == Some("Preferred view")
                })
                .unwrap()
                .0;
            let combo = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == egui::accesskit::Role::ComboBox
                        && node.labelled_by().contains(&label)
                })
                .unwrap()
                .0;
            frame(&mut window, click(combo));
            let (popup, _) = frame(&mut window, vec![]);
            let rows = popup
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Rows"))
                .unwrap()
                .0;
            let (_, edited) = frame(&mut window, click(rows));
            assert_eq!(
                window
                    .model
                    .as_ref()
                    .unwrap()
                    .effective(&Scope::Global, "view.mode")
                    .unwrap()
                    .value,
                "rows",
                "combo action did not edit the draft"
            );
            assert_eq!(
                edited, baseline,
                "{width}px: changing view mode inserted a temporary row"
            );
            let escape = vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }];
            let (_, positions) = frame(&mut window, escape);
            assert_eq!(positions, baseline);
            for _ in 0..3 {
                let (_, positions) = frame(&mut window, vec![]);
                assert_eq!(positions, baseline);
            }
            // A genuine mode constraint must not grow the form either. Invalid
            // numeric prefixes temporarily prevent global resolution; that must
            // not make its explanatory hint remove and reinsert a layout row.
            window
                .model
                .as_mut()
                .unwrap()
                .edit(&Scope::Global, "view.allow_rows", Some("false".into()))
                .unwrap();
            let (constrained, positions) = frame(&mut window, vec![]);
            assert_eq!(positions, baseline, "a real mode constraint moved the form");
            assert!(
                constrained.nodes.iter().any(|(_, node)| node
                    .label()
                    .or_else(|| node.value())
                    .is_some_and(|text| text.contains("Using squares while rows are disabled"))),
                "real mode constraint hint was lost"
            );
            let numeric = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == egui::accesskit::Role::TextInput && node.value() == Some("128")
                })
                .unwrap()
                .0;
            let focus = vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Focus,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: numeric,
                    data: None,
                },
            )];
            let select_all = || {
                vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        ctrl: true,
                        command: true,
                        ..Default::default()
                    },
                }]
            };
            for events in [
                focus,
                select_all(),
                vec![egui::Event::Text("2".into())],
                vec![egui::Event::Text("2".into())],
                vec![egui::Event::Text("4".into())],
                select_all(),
                vec![egui::Event::Text("128".into())],
            ] {
                let (_, positions) = frame(&mut window, events);
                assert_eq!(positions, baseline, "typing or validation moved the form");
            }
            assert_eq!(
                window
                    .model
                    .as_ref()
                    .unwrap()
                    .effective(&Scope::Global, "view.square_size")
                    .unwrap()
                    .value,
                "128",
                "keyboard events did not reach the input"
            );
            for name in ["Increase Square size", "Reset Square size to default"] {
                let bounds = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(name))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                let point = egui::pos2(
                    (bounds.x0 + bounds.x1) as f32 / 2.0,
                    (bounds.y0 + bounds.y1) as f32 / 2.0,
                );
                for events in [
                    vec![egui::Event::PointerMoved(point)],
                    vec![egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    }],
                    vec![egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::default(),
                    }],
                    vec![],
                    vec![],
                    vec![],
                ] {
                    let (_, positions) = frame(&mut window, events);
                    assert_eq!(
                        positions, baseline,
                        "{width}px: {name} moved settings rows on an edit frame"
                    );
                }
                let expected = if name == "Increase Square size" {
                    "129"
                } else {
                    "128"
                };
                assert_eq!(
                    window
                        .model
                        .as_ref()
                        .unwrap()
                        .effective(&Scope::Global, "view.square_size")
                        .unwrap()
                        .value,
                    expected,
                    "pointer action did not change the draft"
                );
            }
        }
    }

    #[test]
    fn footer_keeps_form_position_stable_during_validation_and_status_changes() {
        let (_root, mut window) = window();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        let frame = |window: &mut SettingsUi| {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 768.0),
                    )),
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        frame(&mut window);
        let clean = frame(&mut window);
        let bounds = |tree: &egui::accesskit::TreeUpdate, label: &str| {
            tree.nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                .unwrap_or_else(|| panic!("missing {label}"))
                .1
                .bounds()
                .unwrap()
        };
        assert!(
            !clean
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("All changes saved")
                    || node.value() == Some("All changes saved")),
            "footer still renders a status row"
        );
        let form = bounds(&clean, "Theme");
        assert!(
            form.y0 < 150.0,
            "removed status row still reserves vertical space"
        );
        let apply = bounds(&clean, "Apply");
        assert!(apply.y0 > form.y1, "Apply belongs in the bottom bar");
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Global, "view.row_width", Some("224".into()))
            .unwrap();
        window.model.as_mut().unwrap().apply().unwrap();
        let saved = frame(&mut window);
        assert_eq!(
            bounds(&saved, "Theme"),
            form,
            "saved scope notice moved the form"
        );
        for value in ["2", "224"] {
            window
                .model
                .as_mut()
                .unwrap()
                .edit(&Scope::Global, "view.row_width", Some(value.into()))
                .unwrap();
            window.status = vec!["Saved settings apply when the shelf next starts. ".repeat(8); 3];
            let changed = frame(&mut window);
            assert_eq!(
                bounds(&changed, "Theme"),
                form,
                "validation/status moved the form"
            );
            assert_eq!(
                bounds(&changed, "Apply"),
                apply,
                "validation/status moved Apply"
            );
        }
    }

    #[test]
    fn resizing_keeps_footer_and_theme_controls_inside_the_window() {
        let (_root, mut window) = window();
        window.status = vec!["Saved settings".into()];
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        for width in [1280.0, 640.0, 1024.0, 560.0] {
            for _ in 0..3 {
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 748.0),
                        )),
                        ..Default::default()
                    },
                    |ui| window.ui(ui),
                );
                output.textures_delta.clear();
                let tree = output.platform_output.accesskit_update.unwrap();
                for (_, node) in tree.nodes.iter().filter(|(_, node)| {
                    node.label() == Some("Apply") || node.role() == egui::accesskit::Role::ComboBox
                }) {
                    let bounds = node.bounds().unwrap();
                    assert!(
                        bounds.x0 >= 0.0 && bounds.x1 <= f64::from(width),
                        "control outside {width}: {:?}: {bounds:?}",
                        node.label()
                    );
                }
            }
        }
    }

    #[test]
    fn about_stays_visible_during_focus_refresh() {
        let (_root, mut window) = window();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        window.about_open = true;
        let (sender, receiver) = mpsc::channel();
        let frame = |window: &mut SettingsUi, focused, events| {
            let mut output = context.run_ui(
                egui::RawInput {
                    focused,
                    events,
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            let mut visible = false;
            visit_shapes(&output.shapes, |shape| {
                if let egui::Shape::Text(text) = shape {
                    visible |= text.galley.text() == "ovenl.ing/pantry";
                }
            });
            visible
        };
        frame(&mut window, true, vec![]);
        assert!(frame(&mut window, false, vec![]));
        window.refreshing = true;
        window.receiver = Some(receiver);
        assert!(frame(&mut window, true, vec![]));
        sender
            .send(Finished {
                model: window.model.clone().unwrap(),
                report: None,
                error: None,
                notice: None,
            })
            .unwrap();
        assert!(frame(&mut window, true, vec![]));
        frame(
            &mut window,
            true,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!frame(&mut window, true, vec![]));
    }

    #[test]
    fn toggle_method_ends_at_the_control_edge() {
        for width in [260., 800.] {
            for mask in [None, Some(1), Some(7)] {
                let context = egui::Context::default();
                pantry_ui::configure_settings(&context).unwrap();
                context.enable_accesskit();
                let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(width);
                    assert_eq!(toggle_method(ui, mask, true), mask);
                });
                output.textures_delta.clear();
                let tree = output.platform_output.accesskit_update.unwrap();
                let combo = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == egui::accesskit::Role::ComboBox)
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                assert!((combo.x1 - f64::from(width)).abs() < 1., "{combo:?}");
            }
        }
    }

    #[test]
    fn theme_control_fits_the_longest_name_at_normal_and_minimum_sizes() {
        for width in [1024.0, 560.0] {
            let (_root, mut window) = window();
            let context = egui::Context::default();
            pantry_ui::configure_settings(&context).unwrap();
            context.enable_accesskit();
            window
                .model
                .as_mut()
                .unwrap()
                .edit(&Scope::Global, "theme", Some("catppuccin".into()))
                .unwrap();
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 768.0),
                    )),
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            let tree = output.platform_output.accesskit_update.unwrap();
            let (label, _) = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == egui::accesskit::Role::Label
                        && node.value().or_else(|| node.label()) == Some("Theme")
                })
                .expect("Theme field label");
            let combo = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == egui::accesskit::Role::ComboBox
                        && node.labelled_by().contains(label)
                })
                .expect("Combo box labelled Theme")
                .1
                .bounds()
                .unwrap();
            let name_width = context.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(
                        "Catppuccin Mocha".into(),
                        egui::FontId::proportional(ovenling_ui::BODY_SIZE),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
            });
            assert!(
                combo.x1 - combo.x0 >= f64::from(name_width + 35.0),
                "theme name is clipped at {width}: {combo:?}"
            );
            assert!(
                combo.x0 >= 0.0
                    && combo.x1 <= f64::from(width)
                    && combo.y0 >= 0.0
                    && combo.y1 <= 768.0,
                "theme control exceeds viewport at {width}: {combo:?}"
            );
        }
    }

    #[test]
    fn keyboard_focus_reveals_a_stepper_above_the_fixed_footer() {
        let (_root, mut window) = window();
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Global, "view.square_size", Some("128".into()))
            .unwrap();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        let frame = |window: &mut SettingsUi, time, events| {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| window.ui(ui),
            );
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        let tree = frame(&mut window, 0.0, vec![]);
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Increase Square size"))
            .unwrap()
            .0;
        frame(
            &mut window,
            0.1,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Focus,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: target,
                    data: None,
                },
            )],
        );
        frame(&mut window, 0.4, vec![]);
        let tree = frame(&mut window, 0.8, vec![]);
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Increase Square size"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let footer = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Apply"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(
            bounds.y0 >= 0.0 && bounds.y1 <= footer.y0,
            "focused stepper is offscreen or behind the footer: {bounds:?}; footer: {footer:?}"
        );
    }

    #[test]
    fn numeric_steppers_edit_the_draft_and_respect_the_field_bounds() {
        let (_root, mut window) = window();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        for (key, initial, button, expected) in [
            ("view.square_size", "127", "Increase Square size", "128"),
            ("view.square_size", "128", "Decrease Square size", "127"),
            ("view.square_size", "256", "Increase Square size", "256"),
            ("view.square_size", "64", "Decrease Square size", "64"),
            ("view.row_width", "239", "Increase Row width", "240"),
            ("view.row_width", "240", "Decrease Row width", "239"),
            ("view.row_width", "320", "Increase Row width", "320"),
            ("view.row_width", "160", "Decrease Row width", "160"),
        ] {
            window
                .model
                .as_mut()
                .unwrap()
                .edit(&Scope::Global, key, Some(initial.into()))
                .unwrap();
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1024.0, 768.0),
                )),
                ..Default::default()
            };
            let mut output = context.run_ui(input(), |ui| window.ui(ui));
            output.textures_delta.clear();
            let tree = output.platform_output.accesskit_update.unwrap();
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == egui::accesskit::Role::Button && node.label() == Some(button)
                })
                .unwrap_or_else(|| panic!("Missing accessible numeric stepper: {button}"))
                .0;
            let mut click = input();
            click.events.push(egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: target,
                    data: None,
                },
            ));
            let mut output = context.run_ui(click, |ui| window.ui(ui));
            output.textures_delta.clear();
            assert_eq!(
                window
                    .model
                    .as_ref()
                    .unwrap()
                    .effective(&Scope::Global, key)
                    .unwrap()
                    .value,
                expected
            );
        }
    }

    #[test]
    fn typing_through_an_invalid_numeric_prefix_retains_focus_and_all_characters() {
        fn frame(
            window: &mut SettingsUi,
            context: &egui::Context,
            events: Vec<egui::Event>,
        ) -> egui::accesskit::TreeUpdate {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = context.run_ui(input, |ui| window.ui(ui));
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        }
        let (_root, mut window) = window();
        window.status = vec!["Shelf Defaults: saved".into()];
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Global, "view.row_width", Some("240".into()))
            .unwrap();
        window.model.as_mut().unwrap().apply().unwrap();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        frame(&mut window, &context, vec![]);
        let tree = frame(&mut window, &context, vec![]);
        let label = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.value() == Some("Row width") || node.label() == Some("Row width")
            })
            .unwrap()
            .0;
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::TextInput
                    && node.labelled_by().contains(&label)
            })
            .unwrap()
            .0;
        frame(
            &mut window,
            &context,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Focus,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: target,
                    data: None,
                },
            )],
        );
        frame(
            &mut window,
            &context,
            vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    ctrl: true,
                    command: true,
                    ..Default::default()
                },
            }],
        );
        for text in ["2", "2", "4"] {
            frame(&mut window, &context, vec![egui::Event::Text(text.into())]);
        }
        assert_eq!(
            window
                .model
                .as_ref()
                .unwrap()
                .effective(&Scope::Global, "view.row_width")
                .unwrap()
                .value,
            "224"
        );
    }

    #[test]
    fn close_dialog_keeps_drafts_on_enter_and_escape_at_minimum_width() {
        for width in [1024.0, 560.0] {
            for key in [egui::Key::Enter, egui::Key::Escape] {
                let (_root, mut window) = window();
                window
                    .model
                    .as_mut()
                    .unwrap()
                    .edit(&Scope::Global, "theme", Some("nord".into()))
                    .unwrap();
                window.request_close();
                let context = egui::Context::default();
                pantry_ui::configure_settings(&context).unwrap();
                context.enable_accesskit();
                let frame = |window: &mut SettingsUi, events| {
                    let mut output = context.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 400.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| window.ui(ui),
                    );
                    output.textures_delta.clear();
                    output.platform_output.accesskit_update.unwrap()
                };
                frame(&mut window, vec![]);
                let tree = frame(&mut window, vec![]);
                let mut bounds = Vec::new();
                for label in ["Discard changes", "Keep editing", "Apply changes"] {
                    let (id, node) = tree
                        .nodes
                        .iter()
                        .find(|(_, node)| {
                            node.role() == egui::accesskit::Role::Button
                                && node.label() == Some(label)
                        })
                        .unwrap_or_else(|| panic!("missing dialog action: {label}"));
                    let rect = node.bounds().unwrap();
                    assert!(
                        rect.x0 >= 0.0
                            && rect.x1 <= f64::from(width)
                            && rect.y0 >= 0.0
                            && rect.y1 <= 400.0,
                        "{label} outside {width}px window: {rect:?}"
                    );
                    if label == "Keep editing" {
                        assert_eq!(tree.focus, *id);
                    }
                    bounds.push(rect);
                }
                assert!(bounds[0].x1 <= bounds[1].x0 && bounds[1].x1 <= bounds[2].x0);
                frame(
                    &mut window,
                    vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Default::default(),
                    }],
                );
                assert!(!window.close_prompt && !window.closed);
                assert!(window.model.as_ref().unwrap().dirty());
                window.request_close();
                frame(&mut window, vec![]);
                let tree = frame(&mut window, vec![]);
                let keep = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some("Keep editing"))
                    .unwrap()
                    .0;
                assert_eq!(tree.focus, keep, "reopened prompt lost its safe focus");
            }
        }
    }

    #[test]
    fn close_dialog_restores_safe_focus_after_a_busy_operation() {
        for busy_at_open in [false, true] {
            let (_root, mut window) = window();
            window
                .model
                .as_mut()
                .unwrap()
                .edit(&Scope::Global, "theme", Some("nord".into()))
                .unwrap();
            window.request_close();
            let context = egui::Context::default();
            pantry_ui::configure_settings(&context).unwrap();
            context.enable_accesskit();
            let frame = |window: &mut SettingsUi, events| {
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(560.0, 400.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| window.ui(ui),
                );
                output.textures_delta.clear();
                output.platform_output.accesskit_update.unwrap()
            };
            let (_sender, receiver) = mpsc::channel();
            let mut receiver = Some(receiver);
            if busy_at_open {
                window.receiver = receiver.take();
            }
            frame(&mut window, vec![]);
            frame(&mut window, vec![]);
            if !busy_at_open {
                window.receiver = receiver.take();
            }
            frame(&mut window, vec![]);
            let busy = frame(&mut window, vec![]);
            assert!(
                busy.nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some("Keep editing"))
                    .unwrap()
                    .1
                    .is_disabled()
            );
            window.receiver = None;
            frame(&mut window, vec![]);
            let ready = frame(&mut window, vec![]);
            let keep = ready
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Keep editing"))
                .unwrap()
                .0;
            assert_eq!(
                ready.focus, keep,
                "safe focus was not restored; busy at open: {busy_at_open}"
            );
            frame(
                &mut window,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
            );
            assert!(
                !window.close_prompt && !window.closed && window.model.as_ref().unwrap().dirty()
            );
        }
    }

    #[test]
    fn invalid_close_dialog_disables_apply_and_exposes_the_validation_reason() {
        let (_root, mut window) = window();
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Global, "view.square_size", Some("999".into()))
            .unwrap();
        window.request_close();
        let context = egui::Context::default();
        context.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(860.0, 760.0),
            )),
            ..Default::default()
        };
        let mut output = context.run_ui(input.clone(), |ui| window.ui(ui));
        output.textures_delta.clear();
        let mut output = context.run_ui(input, |ui| window.ui(ui));
        output.textures_delta.clear();
        let tree = output.platform_output.accesskit_update.unwrap();
        let apply: Vec<_> = tree
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.role() == egui::accesskit::Role::Button
                    && matches!(node.label(), Some("Apply" | "Apply changes"))
            })
            .collect();
        assert!(
            apply.len() >= 2,
            "both footer and close-dialog Apply must be covered"
        );
        assert!(
            apply.iter().all(|(_, node)| node.is_disabled()),
            "invalid close-dialog Apply remains enabled"
        );
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.value()
                .is_some_and(|text| text.contains("between 64 and 256"))
                || node
                    .label()
                    .is_some_and(|text| text.contains("between 64 and 256"))
        }));
    }

    #[test]
    fn numeric_controls_have_accessible_field_labels() {
        let (_root, mut window) = window();
        let context = egui::Context::default();
        pantry_ui::configure_settings(&context).unwrap();
        context.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(860.0, 760.0),
            )),
            ..Default::default()
        };
        let mut output = context.run_ui(input, |ui| window.ui(ui));
        output.textures_delta.clear();
        let tree = output.platform_output.accesskit_update.unwrap();
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.role() == egui::accesskit::Role::Button
                    && node.label() == Some("Reset Square size to default")),
            "reset button lacks field context"
        );
        let numeric: Vec<_> = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::TextInput)
            .collect();
        assert_eq!(numeric.len(), 2);
        for (_, node) in numeric {
            assert!(
                !node.labelled_by().is_empty(),
                "numeric setting lacks its field label"
            );
        }
    }

    #[test]
    fn close_protects_all_scope_drafts_and_cancel_keeps_them() {
        let (_root, mut window) = window();
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Shelf("work".into()), "theme", Some("nord".into()))
            .unwrap();
        window.request_close();
        assert!(window.close_prompt);
        assert!(!window.closed);
        window.cancel_close();
        assert!(!window.close_prompt);
        assert!(window.model.as_ref().unwrap().dirty());
        window.request_close();
        window.discard_and_close();
        assert!(window.closed);
    }

    #[test]
    fn apply_during_close_keeps_window_open_after_partial_failure() {
        let (root, mut window) = window();
        let model = window.model.as_mut().unwrap();
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        model
            .edit(
                &Scope::Shelf("work".into()),
                "theme",
                Some("dracula".into()),
            )
            .unwrap();
        fs::create_dir_all(root.0.join("config/shelves/work.toml")).unwrap();
        window.request_close();
        window.apply(true, &egui::Context::default());
        finish(&mut window);
        assert!(!window.closed);
        assert!(window.model.as_ref().unwrap().dirty());
        assert!(window.status.iter().any(|message| message.contains("work")));
        assert_eq!(window.reload_scopes, [Scope::Global]);
    }

    #[test]
    fn focus_refresh_retains_edits_made_while_its_read_is_in_flight() {
        let (_root, mut window) = window();
        window.refresh(&egui::Context::default());
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Global, "view.row_width", Some("224".into()))
            .unwrap();
        finish(&mut window);
        assert_eq!(
            window
                .model
                .as_ref()
                .unwrap()
                .effective(&Scope::Global, "view.row_width")
                .unwrap()
                .value,
            "224"
        );
        assert!(window.model.as_ref().unwrap().dirty());
    }

    #[test]
    fn refreshing_does_not_reset_navigation_changed_while_loading() {
        let (_root, mut window) = window();
        window.refresh(&egui::Context::default());
        window.model.as_mut().unwrap().selected = Scope::Shelf("work".into());
        finish(&mut window);
        assert_eq!(
            window.model.as_ref().unwrap().selected,
            Scope::Shelf("work".into())
        );
    }

    #[test]
    fn successful_apply_during_close_saves_every_draft_before_closing() {
        let (root, mut window) = window();
        window
            .model
            .as_mut()
            .unwrap()
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        window.request_close();
        window.apply(true, &egui::Context::default());
        finish(&mut window);
        assert!(window.closed);
        assert_eq!(
            crate::config::load_from(&root.0.join("config"))
                .unwrap()
                .theme,
            pantry_ui::Theme::Nord
        );
    }
}
