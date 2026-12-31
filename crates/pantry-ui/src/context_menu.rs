//! Mouse equivalents of the shelf's keyboard and modifier gestures.
use super::*;
use pantry_core::GroupColor;

/// Eligibility is cheap enough for menu rendering; file access stays on the worker.
pub fn can_pin_via_rolling_pin(content: &pantry_core::Content) -> bool {
    match content {
        pantry_core::Content::Png(_)
        | pantry_core::Content::Jpeg(_)
        | pantry_core::Content::Webp(_)
        | pantry_core::Content::Jxl(_)
        | pantry_core::Content::Avif(_)
        | pantry_core::Content::LinkedImage { .. } => true,
        pantry_core::Content::Reference {
            path,
            directory: false,
        } => path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                [
                    "png", "jpg", "jpeg", "jpe", "webp", "jxl", "gif", "bmp", "ico", "tif", "tiff",
                    "svg", "avif",
                ]
                .iter()
                .any(|image| extension.eq_ignore_ascii_case(image))
            }),
        _ => false,
    }
}

fn scroll_menu(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    // Small shelves still expose every command by scrolling the menu.
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().content_rect().height() - 24.0).max(80.0))
        .show(ui, contents);
}

fn submenu(ui: &mut egui::Ui, label: &str, contents: impl FnOnce(&mut egui::Ui)) {
    let (response, _) = egui::containers::menu::SubMenuButton::from_button(
        egui::Button::new(label).right_text("  "),
    )
    .ui(ui, |ui| scroll_menu(ui, contents));
    // Paint the chevron: the system text font need not contain egui's arrow glyph.
    let center = egui::pos2(
        response.rect.right() - ui.spacing().button_padding.x - 2.0,
        response.rect.center().y,
    );
    let ink = ui.style().interact(&response).text_color();
    ui.painter().add(egui::Shape::line(
        vec![
            center + egui::vec2(-2.0, -3.0),
            center + egui::vec2(1.0, 0.0),
            center + egui::vec2(-2.0, 3.0),
        ],
        egui::Stroke::new(1.2, ink),
    ));
}

fn command(ui: &mut egui::Ui, label: &str, shortcut: &str, enabled: bool) -> bool {
    if ui
        .add_enabled(enabled, egui::Button::new(label).shortcut_text(shortcut))
        .clicked()
    {
        ui.close();
        true
    } else {
        false
    }
}

fn group_color_choices(ui: &mut egui::Ui, items: &[Item], ids: &[Uuid], actions: &mut Vec<Action>) {
    let targets: HashSet<_> = ids.iter().copied().collect();
    let mut colors = items
        .iter()
        .filter(|item| targets.contains(&item.id))
        .map(|item| item.group_color);
    let current = colors
        .clone()
        .next()
        .flatten()
        .filter(|current| colors.clone().all(|color| color == Some(*current)));
    for row in GroupColor::ALL.chunks(4) {
        ui.horizontal(|ui| {
            for &color in row {
                if grouping::color_marker(ui, color, current == Some(color)).clicked() {
                    actions.push(Action::SetGroupColor(ids.to_vec(), Some(color)));
                    ui.close();
                }
            }
        });
    }
    ui.separator();
    if command(ui, "Clear color", "", colors.any(|color| color.is_some())) {
        actions.push(Action::SetGroupColor(ids.to_vec(), None));
    }
}

impl ShelfView {
    pub(super) fn delete_confirmation(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        item_count: usize,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.theme.palette();
        let dark = u16::from(palette.paper.r())
            + u16::from(palette.paper.g())
            + u16::from(palette.paper.b())
            < 384;
        let muted_ink = palette.lid;
        let danger = Color32::from_rgb(185, 64, 64);
        let icon_ink = if dark {
            Color32::from_rgb(255, 180, 180)
        } else {
            danger
        };
        let icon_backing = if dark {
            Color32::from_rgb(74, 48, 54)
        } else {
            Color32::from_rgb(250, 230, 230)
        };
        let icon = self
            .delete_icon
            .get_or_insert_with(|| {
                crate::lucide_icon(
                    ctx,
                    "delete-shelf-icon",
                    include_str!("../../../assets/lucide/trash.svg"),
                )
            })
            .clone();
        let modal_id = egui::Id::unique("delete-shelf");
        let modal = egui::Modal::new(modal_id)
            .area(egui::Modal::default_area(modal_id).anchor(
                egui::Align2::CENTER_CENTER,
                egui::vec2(
                    0.0,
                    if ctx.content_rect().height() >= 320.0 {
                        14.0
                    } else {
                        0.0
                    },
                ),
            ))
            .frame(
                egui::Frame::popup(&ctx.style_of(egui::Theme::Light))
                    .fill(palette.paper)
                    .stroke(egui::Stroke::new(1.0, palette.border))
                    .corner_radius(12)
                    .inner_margin(16),
            )
            .show(ctx, |ui| {
                let width = (ctx.content_rect().width() - 64.0).clamp(112.0, 288.0);
                ui.set_width(width);
                ui.visuals_mut().override_text_color = Some(palette.ink);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 2.0);
                // Keep cancellation and confirmation visible even on a 200px shelf.
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 94.0).max(32.0))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.vertical_centered(|ui| {
                            let (_, rect) = ui.allocate_space(Vec2::splat(48.0));
                            ui.painter()
                                .circle_filled(rect.center(), 24.0, icon_backing);
                            ui.painter().image(
                                icon.id(),
                                Rect::from_center_size(rect.center(), Vec2::splat(26.0)),
                                UV,
                                icon_ink,
                            );
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new("Delete this shelf?").font(
                                egui::FontId::new(20.0, egui::FontFamily::Name(fonts::LID.into())),
                            ));
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new(name).font(egui::FontId::new(
                                16.0,
                                egui::FontFamily::Name(fonts::LID.into()),
                            )));
                            ui.label(
                                egui::RichText::new(format!(
                                    "{item_count} saved {}",
                                    if item_count == 1 { "item" } else { "items" }
                                ))
                                .size(13.0)
                                .color(muted_ink),
                            );
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new("This cannot be undone.").size(13.0));
                            ui.label(
                                egui::RichText::new(
                                    "Your original files will stay where they are.",
                                )
                                .size(13.0)
                                .color(muted_ink),
                            );
                        });
                    });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let button_size = egui::vec2((width - 8.0) / 2.0, 34.0);
                    let cancel = ui.add_sized(
                        button_size,
                        egui::Button::new(
                            egui::RichText::new("Cancel")
                                .font(egui::FontId::new(
                                    14.0,
                                    egui::FontFamily::Name(fonts::LID.into()),
                                ))
                                .color(palette.ink),
                        )
                        .wrap()
                        .fill(palette.paper)
                        .stroke(egui::Stroke::new(1.0, palette.border))
                        .corner_radius(6),
                    );
                    if cancel.clicked() {
                        self.confirm_delete = false;
                    }
                    if ui
                        .add_sized(
                            button_size,
                            egui::Button::new(
                                egui::RichText::new("Delete shelf")
                                    .font(egui::FontId::new(
                                        14.0,
                                        egui::FontFamily::Name(fonts::LID.into()),
                                    ))
                                    .color(Color32::WHITE),
                            )
                            .wrap()
                            .fill(danger)
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(6),
                        )
                        .clicked()
                    {
                        self.confirm_delete = false;
                        actions.push(Action::DeletePantry);
                    }
                });
            });
        if modal.should_close() {
            self.confirm_delete = false;
        }
    }

    pub(super) fn context_menu(
        &mut self,
        response: &egui::Response,
        shelf_name: &str,
        items: &[Item],
        target: Option<Uuid>,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.theme.palette();
        let ctx = &response.ctx;
        let palette_menu_id = egui::Id::unique(("pantry-color-menu", ctx.viewport_id()));
        if response.secondary_clicked() {
            let color_menu = ctx
                .input(|input| input.modifiers.alt)
                .then(|| (response.id, self.selection_in_order(items)));
            ctx.data_mut(|data| data.insert_temp(palette_menu_id, color_menu));
        }
        egui::Popup::context_menu(response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(
                egui::Frame::popup(&response.ctx.style_of(egui::Theme::Light))
                    .fill(palette.paper)
                    .stroke(egui::Stroke::new(1.0, palette.border)),
            )
            // MenuConfig carries this style into every nested popup.
            .style(move |style: &mut egui::Style| {
                egui::containers::menu::menu_style(style);
                style.spacing.button_padding = egui::vec2(8.0, 2.0);
                let visuals = &mut style.visuals;
                visuals.override_text_color = Some(palette.ink);
                visuals.window_fill = palette.paper;
                visuals.window_stroke = egui::Stroke::new(1.0, palette.border);
                visuals.selection.bg_fill = palette.accent.gamma_multiply(0.3);
                visuals.selection.stroke = egui::Stroke::new(1.0, palette.ink);
                for widget in [
                    &mut visuals.widgets.noninteractive,
                    &mut visuals.widgets.inactive,
                    &mut visuals.widgets.hovered,
                    &mut visuals.widgets.active,
                    &mut visuals.widgets.open,
                ] {
                    widget.fg_stroke.color = palette.ink;
                }
                visuals.widgets.open.weak_bg_fill = palette.accent.gamma_multiply(0.25);
                visuals.widgets.hovered.weak_bg_fill = palette.accent.gamma_multiply(0.25);
                visuals.widgets.active.weak_bg_fill = palette.accent.gamma_multiply(0.4);
            })
            .show(|ui| {
                // Keep the palette and its original targets while the popup is open.
                let color_menu = ctx
                    .data(|data| data.get_temp::<Option<(egui::Id, Vec<Uuid>)>>(palette_menu_id))
                    .flatten()
                    .filter(|(opener, _)| *opener == response.id);
                scroll_menu(ui, |ui| {
                    if let Some((_, mut ids)) = color_menu {
                        let live: HashSet<_> = items.iter().map(|item| item.id).collect();
                        ids.retain(|id| live.contains(id));
                        ui.add_enabled_ui(!ids.is_empty(), |ui| {
                            group_color_choices(ui, items, &ids, actions);
                        });
                    } else {
                        self.menu_contents(ui, shelf_name, items, target, actions);
                    }
                });
            });
    }

    fn menu_contents(
        &mut self,
        ui: &mut egui::Ui,
        shelf_name: &str,
        items: &[Item],
        target: Option<Uuid>,
        actions: &mut Vec<Action>,
    ) {
        let ids = self.selection_in_order(items);
        let selected = target
            .or(self.selected)
            .filter(|id| items.iter().any(|item| item.id == *id));
        // Keep a clicked item's target if an asynchronous import changes the
        // selection while its menu is open. Otherwise operate on the full group.
        let transfer_ids = if target.is_some_and(|id| !ids.contains(&id)) {
            selected.into_iter().collect::<Vec<_>>()
        } else {
            ids.clone()
        };
        if command(
            ui,
            if transfer_ids.len() > 1 {
                "Copy selection"
            } else {
                "Copy item"
            },
            "Ctrl+C",
            !transfer_ids.is_empty(),
        ) {
            actions.push(if transfer_ids.len() == 1 {
                Action::Copy(transfer_ids[0])
            } else {
                Action::CopyMany(transfer_ids.clone())
            });
        }
        if target.is_some()
            && let Some(id) = selected
            && command(ui, "Quick Look", "Space", true)
        {
            actions.push(Action::QuickLook(id));
        }
        for (label, move_items) in [("Copy to shelf…", false), ("Move to shelf…", true)] {
            if command(ui, label, "", !transfer_ids.is_empty()) {
                actions.push(Action::TransferMany {
                    ids: transfer_ids.clone(),
                    move_items,
                });
            }
        }
        if let Some(item) = selected.and_then(|id| items.iter().find(|item| item.id == id))
            && matches!(item.content, pantry_core::Content::Reference { .. })
            && self.unavailable_references.contains(&item.id)
            && command(ui, "Locate replacement…", "", true)
        {
            actions.push(Action::LocateReplacement(item.id));
        }
        if let Some(item) = target.and_then(|id| items.iter().find(|item| item.id == id)) {
            use pantry_core::Content;
            match &item.content {
                Content::Text(_) | Content::TextFile { .. } => {
                    let file = matches!(item.content, Content::TextFile { .. });
                    let label = if file {
                        "Change extension…"
                    } else {
                        "Use as file…"
                    };
                    if command(ui, label, "", true) {
                        actions.push(Action::EditFileExtension(item.id));
                    }
                    if file && command(ui, "Use as text", "", true) {
                        actions.push(Action::UseAsText(item.id));
                    }
                }
                Content::Link(_) => {
                    let label = if self.downloading_image == Some(item.id) {
                        "Downloading image…"
                    } else {
                        "Download and use image"
                    };
                    if command(ui, label, "", self.downloading_image.is_none()) {
                        actions.push(Action::DownloadImage(item.id));
                    }
                }
                Content::LinkedImage { .. } if command(ui, "Use as link", "", true) => {
                    actions.push(Action::UseAsLink(item.id));
                }
                _ => {}
            }
        }
        if self.behavior.rolling_pin
            && let Some(image) = selected
                .and_then(|id| items.iter().find(|item| item.id == id))
                .filter(|item| can_pin_via_rolling_pin(&item.content))
            && command(ui, "Pin via Rolling Pin", "", true)
        {
            actions.push(Action::PinViaRollingPin(image.id));
        }
        if command(ui, "Paste", "Ctrl+V", true) {
            actions.push(Action::Paste);
        }
        if command(ui, "Paste as text", "Ctrl+Shift+V", true) {
            actions.push(Action::PastePlain);
        }
        if command(ui, "Remove from shelf", "Del", !ids.is_empty()) {
            actions.push(if ids.len() == 1 {
                Action::Remove(ids[0])
            } else {
                Action::RemoveMany(ids.clone())
            });
        }
        ui.separator();
        if command(ui, "Undo", "Ctrl+Z", self.can_undo) {
            actions.push(Action::Undo);
        }
        if command(ui, "Redo", "Ctrl+Shift+Z", self.can_redo) {
            actions.push(Action::Redo);
        }
        ui.separator();
        submenu(ui, "Selection", |ui| {
            if let Some(id) = target {
                let contains = self.selection.contains(&id);
                if command(
                    ui,
                    if contains {
                        "Deselect item"
                    } else {
                        "Select item"
                    },
                    "Ctrl+click",
                    true,
                ) {
                    if contains {
                        self.selection.remove(&id);
                    } else {
                        self.selection.insert(id);
                    }
                    self.selected = items
                        .iter()
                        .find(|item| self.selection.contains(&item.id))
                        .map(|item| item.id);
                }
                ui.separator();
            }
            if command(ui, "Select all", "Ctrl+A", !items.is_empty()) {
                self.select_all(items);
            }
            if command(ui, "Invert selection", "Ctrl+I", !items.is_empty()) {
                self.invert_selection(items);
            }
            if command(ui, "Clear selection", "", !ids.is_empty()) {
                self.selection.clear();
                self.selected = None;
            }
            ui.add_enabled_ui(!transfer_ids.is_empty(), |ui| {
                submenu(ui, "Group color", |ui| {
                    group_color_choices(ui, items, &transfer_ids, actions);
                });
            });
        });
        if self.grouping == ShelfGrouping::Flat {
            ui.add_enabled_ui(!ids.is_empty() && ids.len() < items.len(), |ui| {
                submenu(ui, "Reorder", |ui| {
                    let first = items
                        .iter()
                        .position(|item| self.selection.contains(&item.id))
                        .unwrap_or(0);
                    let last = items
                        .iter()
                        .rposition(|item| self.selection.contains(&item.id))
                        .unwrap_or(0);
                    let remaining = items.len() - ids.len();
                    let at_beginning = items
                        .iter()
                        .take(ids.len())
                        .all(|item| self.selection.contains(&item.id));
                    let at_end = items
                        .iter()
                        .rev()
                        .take(ids.len())
                        .all(|item| self.selection.contains(&item.id));
                    for (label, destination, enabled) in [
                        ("Move to beginning", 0, !at_beginning),
                        ("Move earlier", first.saturating_sub(1), first > 0),
                        (
                            "Move later",
                            (last + 2).saturating_sub(ids.len()),
                            last + 1 < items.len(),
                        ),
                        ("Move to end", remaining, !at_end),
                    ] {
                        if command(ui, label, "", enabled) {
                            actions.push(Action::ReorderMany(ids.clone(), destination));
                            self.reveal_selected = true;
                        }
                    }
                });
            });
        }
        submenu(ui, "View", |ui| {
            let mut settings = self.view_settings();
            for (label, mode, enabled) in [
                ("Squares", ViewMode::Squares, self.behavior.allow_squares),
                ("Rows", ViewMode::Rows, self.behavior.allow_rows),
            ] {
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(label).selected(settings.mode == mode),
                    )
                    .clicked()
                {
                    settings.mode = mode;
                    self.set_view_settings(settings);
                    ui.close();
                }
            }
            submenu(ui, "Group by", |ui| {
                for (label, grouping) in [
                    ("Flat", ShelfGrouping::Flat),
                    ("By type", ShelfGrouping::Type),
                    ("By color", ShelfGrouping::Color),
                ] {
                    if ui
                        .selectable_label(self.grouping == grouping, label)
                        .clicked()
                    {
                        self.set_grouping(grouping);
                        ui.close();
                    }
                }
            });
            ui.separator();
            let (size, min, max) = if self.compact {
                (
                    &mut settings.row_width,
                    plain::MIN_ROW_WIDTH,
                    plain::MAX_ROW_WIDTH,
                )
            } else {
                (
                    &mut settings.square_size,
                    plain::MIN_SQUARE_EDGE,
                    plain::MAX_SQUARE_EDGE,
                )
            };
            let mut changed = false;
            if command(ui, "Smaller items", "", *size > min) {
                *size = (*size - 16.0).max(min);
                changed = true;
            }
            if command(ui, "Larger items", "", *size < max) {
                *size = (*size + 16.0).min(max);
                changed = true;
            }
            if command(ui, "Reset size", "", true) {
                settings.square_size = plain::DEFAULT_SQUARE_EDGE;
                settings.row_width = plain::DEFAULT_ROW_WIDTH;
                changed = true;
            }
            ui.separator();
            let header_action = if settings.hide_shelf_name {
                "Show shelf header"
            } else {
                "Hide shelf header"
            };
            if command(ui, header_action, "", true) {
                settings.hide_shelf_name = !settings.hide_shelf_name;
                changed = true;
            }
            if changed {
                self.set_view_settings(settings);
                self.reveal_selected = true;
            }
            submenu(ui, "Close button", |ui| {
                let current = self.show_close_button.then_some(self.close_button_position);
                for (label, position) in [
                    ("Hidden", None),
                    ("Left", Some(CloseButtonPosition::Left)),
                    ("Right", Some(CloseButtonPosition::Right)),
                ] {
                    if ui.selectable_label(current == position, label).clicked() {
                        self.show_close_button = position.is_some();
                        self.close_button_position = position.unwrap_or(self.close_button_position);
                        ui.close();
                    }
                }
            });
        });
        ui.separator();
        if command(ui, "New shelf", "Ctrl+N", true) {
            actions.push(Action::NewPantry);
        }
        if shelf_name != "Main Shelf" && command(ui, "Delete this shelf", "", true) {
            self.confirm_delete = true;
        }
        if command(ui, "Hide shelf", "Esc", true) {
            actions.push(Action::Hide);
        }
    }
}
