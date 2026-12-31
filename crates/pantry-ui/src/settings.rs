//! Settings-only desktop visuals. Shelf themes use their own contexts.
pub(super) fn configure(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        ovenling_ui::settings_style(style, style.visuals.dark_mode);
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::new(
                ovenling_ui::PAGE_SIZE,
                egui::FontFamily::Name(super::fonts::SETTINGS_HEADING.into()),
            ),
        );
        style.spacing.combo_width = 148.;
        style.spacing.text_edit_width = 110.;
    });
}
