//! Popup and confirmation visuals shared by Settings.
use crate::settings_model::ShelfAction;
use egui::{Color32, RichText};

pub use ovenling_ui::Decision as UnsavedAction;
pub fn unsaved_form(
    ui: &mut egui::Ui,
    validation: Option<&str>,
    busy: bool,
    focus_keep_editing: bool,
) -> Option<UnsavedAction> {
    ovenling_ui::unsaved(ui, validation, busy, focus_keep_editing).choice
}

pub fn shelf_menu(
    ui: &mut egui::Ui,
    name: &str,
    enabled: bool,
    icons: [egui::TextureId; 3],
) -> Option<ShelfAction> {
    ui.set_width(202.0);
    ovenling_ui::menu_style(ui.style_mut());
    ui.add_space(10.0);
    ui.allocate_ui_with_layout(
        egui::vec2(202.0, 16.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(name)
                        .size(12.0)
                        .color(ui.visuals().weak_text_color()),
                )
                .truncate(),
            )
            .on_hover_text(name);
        },
    );
    ui.add_space(6.0);
    let mutable = enabled && name != "Main Shelf";
    if ovenling_ui::menu_icon(ui, icons[0], "Rename…", "", false, mutable)
        .on_disabled_hover_text("The main shelf cannot be renamed.")
        .clicked()
    {
        return Some(ShelfAction::Rename {
            name: name.into(),
            new_name: name.into(),
        });
    }
    if ovenling_ui::menu_icon(ui, icons[1], "Delete…", "", true, mutable)
        .on_disabled_hover_text("The main shelf cannot be deleted.")
        .clicked()
    {
        return Some(ShelfAction::Delete(name.into()));
    }
    ovenling_ui::menu_separator(ui);
    if ovenling_ui::menu_icon(ui, icons[2], "Add shelf…", "", false, enabled).clicked() {
        return Some(ShelfAction::Add(String::new()));
    }
    None
}

pub fn delete_form(ui: &mut egui::Ui, name: &str, unapplied: bool, busy: bool) -> (bool, bool) {
    ui.set_width(444.0_f32.min((ui.ctx().content_rect().width() - 96.0).max(220.0)));
    ui.spacing_mut().item_spacing.y = 6.0;
    ovenling_ui::dialog_heading(ui, "Delete shelf?", "");
    ui.add_space(ovenling_ui::GAP_MD);
    ui.label(
        RichText::new("You're about to delete")
            .size(ovenling_ui::BODY_SIZE)
            .color(ui.visuals().weak_text_color()),
    );
    ui.label(RichText::new(name).size(18.0).strong());
    ui.add_space(10.0);
    ui.label(
        RichText::new("The shelf and its saved contents will be permanently removed.")
            .size(ovenling_ui::BODY_SIZE),
    );
    ui.label(
        RichText::new("Your original files will stay where they are.")
            .size(ovenling_ui::BODY_SIZE)
            .color(ui.visuals().weak_text_color()),
    );
    if unapplied {
        ui.add_space(ovenling_ui::GAP_XS);
        ui.label(
            RichText::new("Its unapplied settings will also be discarded.")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    }
    ui.add_space(14.0);
    ui.add(egui::Separator::default().spacing(1.0));
    ui.add_space(ovenling_ui::GAP_SM);
    let mut cancel = false;
    let mut submit = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_space((ui.available_width() - 228.0).max(0.0));
        let response = ui.add_enabled(
            !busy,
            egui::Button::new("Cancel")
                .min_size(egui::vec2(92.0, ovenling_ui::DIALOG_BUTTON_HEIGHT)),
        );
        let focus = egui::Id::unique("delete-shelf-cancel-focused");
        if !ui.memory(|memory| memory.data.get_temp::<bool>(focus).unwrap_or(false)) {
            response.request_focus();
            ui.memory_mut(|memory| memory.data.insert_temp(focus, true));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                response.rect,
                4.0,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Outside,
            );
        }
        cancel = response.clicked();
        submit = ui
            .add_enabled(
                !busy,
                egui::Button::new(RichText::new("Delete shelf").color(Color32::WHITE))
                    .fill(Color32::from_rgb(185, 64, 64))
                    .min_size(egui::vec2(126.0, ovenling_ui::DIALOG_BUTTON_HEIGHT)),
            )
            .clicked();
    });
    (
        submit,
        cancel || ui.input(|input| input.key_pressed(egui::Key::Escape)),
    )
}
