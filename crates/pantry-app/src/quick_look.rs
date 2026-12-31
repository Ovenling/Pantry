//! Read-only inspection of the selected shelf item.
use crate::{preview, preview_cache::Loader};
use egui::{
    Align, Color32, Context, Frame, Key, Label, Layout, RichText, ScrollArea, Stroke,
    TextureHandle, Ui, Vec2, vec2,
};
use pantry_core::{Content, Item, ItemKind};
use pantry_ui::Palette;
use std::sync::{Arc, mpsc};

#[cfg(test)]
#[path = "quick_look_tests.rs"]
mod tests;

const HEADER: f32 = 48.0;
const PAGER: f32 = 42.0;

// Keep text layout bounded for multi-megabyte snippets. Every page ends on a
// UTF-8 boundary, and a normal snippet fits on one scrollable page.
const PAGE_BYTES: usize = 8192;

struct Pages {
    text: Arc<str>,
    offsets: Vec<usize>,
    current: usize,
}

impl Pages {
    fn new(text: Arc<str>) -> Self {
        let mut offsets = vec![0];
        let mut start = 0;
        while text.len() - start > PAGE_BYTES {
            start = text.floor_char_boundary(start + PAGE_BYTES);
            offsets.push(start);
        }
        offsets.push(text.len());
        Self {
            text,
            offsets,
            current: 0,
        }
    }

    fn current_text(&self) -> &str {
        &self.text[self.offsets[self.current]..self.offsets[self.current + 1]]
    }

    fn count(&self) -> usize {
        self.offsets.len() - 1
    }

    fn navigate(&mut self, ctx: &Context) {
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                self.current = self.current.saturating_sub(1);
            } else if input.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                self.current = (self.current + 1).min(self.count() - 1);
            }
        });
    }

    fn controls(&mut self, ui: &mut Ui, palette: Palette) {
        let count = self.count();
        let page = self.current;
        let width = ui.available_width();
        let top = ui.next_widget_position().y;
        ui.painter().hline(
            ui.max_rect().x_range(),
            top,
            Stroke::new(1.0, palette.border),
        );
        ui.allocate_ui_with_layout(
            vec2(width, PAGER),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_height(PAGER);
                ui.spacing_mut().item_spacing.x = 0.0;
                let room = 86.0;
                ui.add_space((width - room) / 2.0 - ovenling_ui::CONTROL_HEIGHT);
                if control(ui, Control::Previous, page > 0, palette).clicked() {
                    self.current -= 1;
                }
                ui.add_sized(
                    vec2(room, PAGER),
                    Label::new(
                        RichText::new(format!("{} / {count}", page + 1))
                            .size(13.0)
                            .color(palette.lid),
                    )
                    .truncate(),
                );
                if control(ui, Control::Next, page + 1 < count, palette).clicked() {
                    self.current += 1;
                }
            },
        );
        if page != self.current {
            ui.ctx().request_repaint();
        }
    }
}

enum Control {
    Close,
    Previous,
    Next,
}

fn control(ui: &mut Ui, action: Control, enabled: bool, palette: Palette) -> egui::Response {
    let label = match action {
        Control::Close => "Close Quick Look",
        Control::Previous => "Previous page",
        Control::Next => "Next page",
    };
    let button = egui::Button::new("")
        .frame(false)
        .min_size(Vec2::splat(ovenling_ui::CONTROL_HEIGHT));
    let response = ui.add_enabled(enabled, button).accessible_name(label);
    let r = response.rect.shrink(1.0);
    if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter().rect_filled(r, 8, palette.window);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            r,
            8,
            Stroke::new(1.5, palette.accent),
            egui::StrokeKind::Inside,
        );
    }
    let color = if enabled { palette.ink } else { palette.border };
    let stroke = Stroke::new(ovenling_ui::ICON_STROKE, color);
    match action {
        Control::Close => {
            let icon = r.shrink(9.5);
            ui.painter()
                .line_segment([icon.left_top(), icon.right_bottom()], stroke);
            ui.painter()
                .line_segment([icon.right_top(), icon.left_bottom()], stroke);
        }
        Control::Next | Control::Previous => {
            let c = r.center();
            let x = if matches!(action, Control::Next) {
                2.5
            } else {
                -2.5
            };
            ui.painter().add(egui::Shape::line(
                vec![c + vec2(-x, -5.0), c + vec2(x, 0.0), c + vec2(-x, 5.0)],
                stroke,
            ));
        }
    }
    ovenling_ui::tooltip(response, label)
}

enum Visual {
    Text,
    Swatch(Color32),
    Loading(mpsc::Receiver<preview::QuickLook>),
    Image(TextureHandle),
    File(Option<TextureHandle>),
    Missing,
}

pub struct Dialog {
    id: uuid::Uuid,
    kind: ItemKind,
    title: String,
    subtitle: String,
    icon: Option<TextureHandle>,
    details: Option<Pages>,
    visual: Visual,
    focus_close: bool,
    font_page: Option<usize>,
}

impl Dialog {
    pub fn new(item: &Item, previews: &Loader) -> Self {
        let kind = item.content.kind();
        let loading = || Visual::Loading(previews.request_quick_look(item.content.clone()));
        let mut title = item.title.clone();
        let mut subtitle = String::new();
        let mut details = None;
        let visual = match &item.content {
            Content::Text(text) | Content::TextFile { text, .. } => {
                details = Some(text.clone());
                if text.len() <= PAGE_BYTES
                    && let Some(color) = pantry_ui::swatch(&item.content)
                {
                    title = "Color".into();
                    Visual::Swatch(color)
                } else if text.len() <= PAGE_BYTES
                    && let Some(name) = pantry_ui::emoji_name(&item.content)
                {
                    title = "Emoji".into();
                    subtitle = name.into();
                    loading()
                } else {
                    title = match &item.content {
                        Content::TextFile { extension, .. } => extension.file_name(),
                        _ => "Text".into(),
                    };
                    let count = text.chars().count();
                    subtitle = if count == 1 {
                        "1 character".into()
                    } else {
                        format!("{count} characters")
                    };
                    Visual::Text
                }
            }
            Content::Link(link) => {
                // Never promote credentials to the heading or lay out a multi-MiB URL there.
                title = if link.len() <= PAGE_BYTES
                    && let Ok(url) = url::Url::parse(link.trim())
                {
                    url[url::Position::BeforeHost..url::Position::AfterPort].to_owned()
                } else {
                    "Link".into()
                };
                details = Some(link.clone());
                Visual::Text
            }
            Content::Reference { path, .. } => {
                details = Some(Arc::from(path.to_string_lossy().as_ref()));
                loading()
            }
            Content::LinkedImage { bytes, source, .. } => {
                details = Some(source.clone());
                subtitle = byte_size(bytes.len() as u64);
                loading()
            }
            _ => {
                subtitle = byte_size(item.content.resident_bytes() as u64);
                loading()
            }
        };
        Self {
            id: item.id,
            kind,
            title,
            subtitle,
            icon: None,
            details: details.map(Pages::new),
            visual,
            focus_close: true,
            font_page: None,
        }
    }

    fn resolve_preview(&mut self, ctx: &Context) {
        let Visual::Loading(receiver) = &self.visual else {
            return;
        };
        let preview = match receiver.try_recv() {
            Ok(preview) => preview,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => preview::QuickLook::default(),
        };
        if let Some(bytes) = preview.file_size {
            self.subtitle = byte_size(bytes);
        }
        if let Some([w, h]) = preview.dimensions {
            self.subtitle = format!("{w} × {h}  ·  {}", self.subtitle);
        }
        let texture = |image| {
            ctx.load_texture(
                "pantry-quick-look-image",
                image,
                egui::TextureOptions::LINEAR,
            )
        };
        self.visual = if let Some(image) = preview.image {
            Visual::Image(texture(image))
        } else if preview.missing_reference {
            Visual::Missing
        } else if self.kind == ItemKind::Text {
            Visual::Text
        } else {
            Visual::File(preview.file_icon.map(texture))
        };
    }

    pub fn show(&mut self, ctx: &Context, theme: pantry_ui::Theme) -> bool {
        self.resolve_preview(ctx);
        let close_key = pantry_ui::consume_quick_look_key(ctx);
        if let Some(pages) = &mut self.details
            && pages.count() > 1
        {
            pages.navigate(ctx);
        }
        let page = self.details.as_ref().map_or(0, |pages| pages.current);
        if self.font_page != Some(page) {
            if self.font_page.is_none() {
                pantry_ui::ensure_text_fonts(ctx, &self.title);
            }
            if let Some(pages) = &self.details {
                pantry_ui::ensure_text_fonts(ctx, pages.current_text());
            }
            self.font_page = Some(page);
        }

        let viewport = ctx.content_rect().size();
        let inset = (viewport.min_elem() * 0.04).clamp(8.0, 12.0);
        let available = viewport - Vec2::splat(2.0 * inset + 2.0);
        let paginated = self.details.as_ref().is_some_and(|pages| pages.count() > 1);
        let height = available.y.min(800.0);
        let body_height = height - HEADER - if paginated { PAGER } else { 0.0 };
        let max_width = match &self.visual {
            Visual::Text if self.kind == ItemKind::Text => {
                if self.details.as_ref().is_some_and(|p| p.text.len() <= 64) {
                    420.0
                } else {
                    680.0
                }
            }
            Visual::Swatch(_) => 380.0,
            Visual::Image(_) | Visual::Loading(_) if self.kind == ItemKind::Text => 320.0,
            Visual::Image(texture) => {
                let size = texture.size_vec2();
                (20.0 + (body_height - 20.0) * size.x / size.y).clamp(440.0, 1040.0)
            }
            Visual::Loading(_) => 1040.0,
            _ => 520.0,
        };
        let width = available.x.min(max_width);
        let palette = theme.palette();
        let id = egui::Id::unique("pantry-quick-look");
        let modal = egui::Modal::new(id)
            .area(
                egui::Modal::default_area(id)
                    .accessible_name("Quick Look")
                    .fade_in(false),
            )
            .backdrop_color(Color32::from_black_alpha(105))
            .frame(
                Frame::popup(&ctx.style_of(egui::Theme::Light))
                    .fill(palette.paper)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(14)
                    .inner_margin(0),
            )
            .show(ctx, |ui| {
                // A loading message or previous short snippet must not constrain the
                // next preview's height to the area remembered by egui.
                ui.set_width(width);
                ui.set_max_height(height);
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                let dark = palette.paper.intensity() < 0.5;
                *ui.visuals_mut() = if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                };
                ui.visuals_mut().override_text_color = Some(palette.ink);
                ui.visuals_mut().selection.stroke = Stroke::new(1.5, palette.accent);
                ovenling_ui::reduce_motion(ui.style_mut());
                let close = self.header(ui, palette);
                self.body(ui, palette, body_height);
                if let Some(pages) = &mut self.details
                    && paginated
                {
                    pages.controls(ui, palette);
                }
                close
            });
        // The area is anchored using its previous size. Recenter within this
        // frame when a decoded picture replaces the loading view or the shelf resizes.
        if modal
            .response
            .rect
            .center()
            .distance(ctx.content_rect().center())
            > 1.0
        {
            ctx.request_discard("Center the resized Quick Look dialog");
        }
        modal.inner || close_key || modal.should_close()
    }

    fn header(&mut self, ui: &mut Ui, palette: Palette) -> bool {
        let icon = self.icon.get_or_insert_with(|| {
            let svg = match self.kind {
                ItemKind::Text => match self.visual {
                    Visual::Text => include_str!("../../../assets/lucide/text-align-start.svg"),
                    Visual::Swatch(_) => include_str!("../../../assets/lucide/palette.svg"),
                    _ => include_str!("../../../assets/lucide/face-slightly-smiling.svg"),
                },
                ItemKind::File => include_str!("../../../assets/lucide/file.svg"),
                ItemKind::Folder => include_str!("../../../assets/lucide/folder.svg"),
                ItemKind::Image => include_str!("../../../assets/lucide/image.svg"),
                ItemKind::Link => include_str!("../../../assets/lucide/link-2.svg"),
            };
            pantry_ui::lucide_icon(ui.ctx(), "quick-look-kind", svg)
        });
        let width = ui.available_width();
        let header = ui.allocate_ui_with_layout(
            vec2(width, HEADER),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_height(HEADER);
                ui.add_space(if width < 260.0 { 10.0 } else { 16.0 });
                ui.add(
                    egui::Image::from_texture(&*icon)
                        .fit_to_exact_size(Vec2::splat(20.0))
                        .tint(palette.accent),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(8.0);
                    let close = control(ui, Control::Close, true, palette);
                    if std::mem::take(&mut self.focus_close) {
                        close.request_focus();
                    }
                    if !self.subtitle.is_empty() && width >= 300.0 {
                        let text = RichText::new(&self.subtitle).size(13.0).color(palette.lid);
                        ui.scope(|ui| {
                            ui.set_max_width((width - 184.0).min(width * 0.5));
                            ui.add(Label::new(text).truncate());
                        });
                        ui.add_space(8.0);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let title = if width < 240.0 && self.kind == ItemKind::Image {
                            "Image"
                        } else {
                            &self.title
                        };
                        let mut text = RichText::new(title).size(16.0).color(palette.ink);
                        // The system fallback faces are registered on the body family.
                        if title.is_ascii() {
                            text = text.family(egui::FontFamily::Name("system-sans-black".into()));
                        }
                        ui.add(Label::new(text).truncate());
                    });
                    close.clicked()
                })
                .inner
            },
        );
        let r = header.response.rect;
        ui.painter()
            .hline(r.x_range(), r.bottom(), Stroke::new(1.0, palette.border));
        header.inner
    }

    fn body(&self, ui: &mut Ui, palette: Palette, height: f32) {
        let width = ui.available_width();
        let details = self.details.as_ref().map(Pages::current_text);
        match &self.visual {
            Visual::Image(_) | Visual::Swatch(_) => self.picture(ui, palette, height, details),
            Visual::Loading(_) => {
                let space = (height - ovenling_ui::CONTROL_HEIGHT) / 2.0;
                ui.add_space(space);
                ui.horizontal(|ui| {
                    ui.set_height(ovenling_ui::CONTROL_HEIGHT);
                    ui.add_space(((width - 154.0) / 2.0).max(0.0));
                    ovenling_ui::loading(ui, "Preparing preview…");
                });
                ui.add_space(space);
            }
            Visual::Text | Visual::File(_) | Visual::Missing => {
                let pad = if width < 260.0 { 12 } else { 20 };
                Frame::new().inner_margin(pad).show(ui, |ui| {
                    self.scroll(ui, height - 2.0 * f32::from(pad), |ui| {
                        if matches!(self.visual, Visual::Text) {
                            let color = if self.kind == ItemKind::Link {
                                palette.link
                            } else {
                                palette.ink
                            };
                            let body = RichText::new(details.unwrap_or_default())
                                .size(16.0)
                                .line_height(Some(23.0))
                                .color(color);
                            ui.add(Label::new(body).wrap().selectable(false));
                        } else {
                            ui.vertical_centered(|ui| self.file_info(ui, palette, height, details));
                        }
                    });
                });
            }
        }
    }

    fn scroll(&self, ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) {
        let page = self.details.as_ref().map_or(0, |p| p.current);
        ScrollArea::vertical()
            .id_salt(("quick-look-body", self.id, page))
            .min_scrolled_height(0.0)
            .max_height(height)
            .show(ui, |ui| {
                let delta = ui.input_mut(|i| {
                    let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key) as i32;
                    let lines = pressed(Key::ArrowUp) - pressed(Key::ArrowDown);
                    let pages = pressed(Key::PageUp) - pressed(Key::PageDown);
                    lines as f32 * 23.0 + pages as f32 * (height - 23.0).max(16.0)
                });
                if delta != 0.0 {
                    ui.scroll_with_delta(vec2(0.0, delta));
                }
                contents(ui);
            });
    }

    fn picture(&self, ui: &mut Ui, palette: Palette, height: f32, details: Option<&str>) {
        let width = ui.available_width();
        // The picture always fits. Only the path or source URL can scroll.
        let emoji = self.kind == ItemKind::Text && matches!(self.visual, Visual::Image(_));
        let caption = details.filter(|_| !emoji).map(|text| {
            let color = if self.kind == ItemKind::Image {
                palette.link
            } else {
                palette.lid
            };
            let mut job = egui::text::LayoutJob::simple(
                text.into(),
                egui::FontId::proportional(14.0),
                color,
                width - 32.0,
            );
            job.halign = Align::Center;
            ui.painter().layout_job(job)
        });
        let footer = caption.as_ref().map_or(0.0, |galley| {
            (galley.size().y + 12.0).min(64.0).min(height * 0.38)
        });
        let max_height = match &self.visual {
            Visual::Image(texture) if !emoji => {
                let size = texture.size_vec2();
                (20.0 + (width - 20.0) * size.y / size.x).max(128.0)
            }
            _ => 220.0,
        };
        let (_, stage) = ui.allocate_space(vec2(width, (height - footer).min(max_height)));
        let stage = stage.shrink(10.0);
        ui.painter().rect_filled(stage, 7, palette.window);
        if let Visual::Image(texture) = &self.visual {
            let alt = match self.kind {
                ItemKind::Text => &self.subtitle,
                ItemKind::File => &self.title,
                _ => "Image preview",
            };
            let size = if emoji {
                stage.size() * 0.75
            } else {
                stage.size()
            };
            ui.place(
                stage,
                egui::Image::from_texture(texture)
                    .fit_to_exact_size(size)
                    .alt_text(alt),
            );
        } else if let Visual::Swatch(color) = self.visual {
            ui.painter().rect_filled(stage, 7, color);
        }
        if let Some(caption) = caption {
            self.scroll(ui, footer - 12.0, |ui| {
                ui.vertical_centered(|ui| ui.label(caption));
            });
            ui.add_space(12.0);
        }
    }

    fn file_info(&self, ui: &mut Ui, palette: Palette, height: f32, details: Option<&str>) {
        if let Visual::File(Some(icon)) = &self.visual {
            let edge = (height * 0.32).min(80.0);
            ui.add(egui::Image::from_texture(icon).fit_to_exact_size(Vec2::splat(edge)));
            ui.add_space(8.0);
        }
        let status = match (&self.visual, self.kind) {
            (Visual::Missing, ItemKind::Folder) => "Missing folder",
            (Visual::Missing, _) => "Missing file",
            (_, ItemKind::Folder) => "Folder",
            _ => "Preview unavailable",
        };
        ui.label(RichText::new(status).size(16.0).color(palette.ink));
        if let Some(text) = details {
            ui.add_space(6.0);
            ui.add(Label::new(RichText::new(text).size(14.0).color(palette.lid)).wrap());
        }
    }
}

fn byte_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = "KiB";
    for next in ["MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = next;
    }
    format!("{size:.1} {unit}")
}
