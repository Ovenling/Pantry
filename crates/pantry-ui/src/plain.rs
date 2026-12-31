//! A resizable, untextured grid using the shelf's existing item state and gestures.
use super::{
    CloseButtonPosition, Drawing, INK, Jar, Preview, UV, fonts, labels, mesh, theme, tile_paint,
};
use egui::{Color32, Pos2, Rect, Vec2};
use mesh::Pose;
use std::sync::Arc;
use uuid::Uuid;

pub const WINDOW_SIZE: [f32; 2] = [640.0, 400.0];
pub const MIN_SIZE: [f32; 2] = [200.0, 200.0];
const PADDING: f32 = 18.0;
const GAP: f32 = 16.0;

/// Bound blur work independently of preview density, and filter premultiplied
/// pixels to keep transparent image edges free of dark/color fringes.
pub(crate) fn blur_preview(source: &egui::ColorImage) -> egui::ColorImage {
    let small = super::filter_preview(source.clone(), 64);
    let rgba = image::RgbaImage::from_raw(
        small.size[0] as u32,
        small.size[1] as u32,
        small.pixels.iter().flat_map(|p| p.to_array()).collect(),
    )
    .expect("valid preview dimensions");
    let blurred = image::imageops::blur(&rgba, 2.5);
    egui::ColorImage::new(
        small.size,
        blurred
            .pixels()
            .map(|p| {
                let [r, g, b, a] = p.0;
                Color32::from_rgba_premultiplied(r.min(a), g.min(a), b.min(a), a)
            })
            .collect(),
    )
}

pub(crate) const HEADER: f32 = 40.0;
pub(crate) const MIN_SQUARE_EDGE: f32 = 64.0;
pub(crate) const MAX_SQUARE_EDGE: f32 = 256.0;
pub(crate) const DEFAULT_SQUARE_EDGE: f32 = 128.0;
pub(crate) const MIN_ROW_WIDTH: f32 = 160.0;
pub(crate) const DEFAULT_ROW_WIDTH: f32 = 320.0;
pub(crate) const MAX_ROW_WIDTH: f32 = DEFAULT_ROW_WIDTH;

pub(crate) fn header_content(
    ui: &egui::Ui,
    header: Rect,
    name: &str,
    close_position: Option<CloseButtonPosition>,
    palette: theme::Palette,
) -> Option<egui::Response> {
    const BUTTON_EDGE: f32 = 28.0;
    const TITLE_GAP: f32 = 6.0;
    let center = header.center() - egui::vec2(0.0, 1.0);
    // Reserve the same width on both sides so the title stays centered.
    let title_area = if close_position.is_some() {
        header.shrink2(egui::vec2(BUTTON_EDGE + TITLE_GAP, 0.0))
    } else {
        header
    };
    let painter = ui.painter();
    let mut title = egui::text::LayoutJob::simple_singleline(
        name.to_owned(),
        egui::FontId::proportional(15.0),
        palette.ink,
    );
    title.wrap.max_width = title_area.width().max(0.0);
    title.wrap.max_rows = 1;
    title.wrap.break_anywhere = true;
    let title = painter.layout_job(title);
    painter
        .with_clip_rect(title_area)
        .galley(center - title.size() / 2.0, title, palette.ink);

    close_position.map(|position| {
        let x = match position {
            CloseButtonPosition::Left => header.left() + BUTTON_EDGE / 2.0,
            CloseButtonPosition::Right => header.right() - BUTTON_EDGE / 2.0,
        };
        let center = egui::pos2(x, center.y);
        let rect = Rect::from_center_size(center, Vec2::splat(BUTTON_EDGE));
        // Capture drags on the button before they reach the window drag area.
        let response = ui
            .interact(
                rect,
                ui.make_persistent_id("shelf-close"),
                egui::Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Hide shelf");
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), "Hide shelf")
        });
        if response.is_pointer_button_down_on() {
            painter.rect_filled(rect, 5.0, palette.accent.gamma_multiply(0.35));
        } else if response.hovered() {
            painter.rect_filled(rect, 5.0, palette.accent.gamma_multiply(0.18));
        }
        if response.has_focus() {
            painter.rect_stroke(
                rect,
                5.0,
                egui::Stroke::new(1.0, palette.accent),
                egui::StrokeKind::Inside,
            );
        }
        let stroke = egui::Stroke::new(1.8, palette.ink);
        for x in [-5.0, 5.0] {
            painter.line_segment(
                [center + egui::vec2(x, -5.0), center + egui::vec2(-x, 5.0)],
                stroke,
            );
        }
        response
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Grid {
    pub columns: usize,
    pub rows: usize,
    pub edge: f32,
    pub compact: bool,
    pub header: f32,
}
impl Grid {
    pub fn new(width: f32) -> Self {
        Self::with_layout(
            width,
            400.0,
            DEFAULT_SQUARE_EDGE,
            DEFAULT_ROW_WIDTH,
            false,
            0,
            false,
        )
    }
    pub fn with_layout(
        width: f32,
        height: f32,
        square_edge: f32,
        row_width: f32,
        compact: bool,
        count: usize,
        hide_shelf_name: bool,
    ) -> Self {
        let header = if hide_shelf_name { 0.0 } else { HEADER };
        if compact {
            let rows = ((height - header - 2.0 * PADDING + 8.0) / 50.0)
                .floor()
                .max(1.0) as usize;
            return Self {
                columns: count.div_ceil(rows).max(1),
                rows,
                edge: row_width.clamp(MIN_ROW_WIDTH, MAX_ROW_WIDTH),
                compact: true,
                header,
            };
        }
        let available = (width - 2.0 * PADDING).max(1.0);
        let requested = square_edge.clamp(MIN_SQUARE_EDGE, MAX_SQUARE_EDGE);
        let columns = ((available + GAP) / (requested + GAP)).floor().max(1.0) as usize;
        let edge = requested.min((available - (columns - 1) as f32 * GAP) / columns as f32);
        Self {
            columns,
            rows: count.div_ceil(columns).max(1),
            edge,
            compact: false,
            header,
        }
    }
    pub fn pitch(self) -> f32 {
        self.edge + GAP
    }
    pub fn row_pitch(self) -> f32 {
        if self.compact { 50.0 } else { self.pitch() }
    }
    pub fn column_pitch(self) -> f32 {
        if self.compact {
            self.edge + 8.0
        } else {
            self.pitch()
        }
    }
    pub fn position(self, index: usize) -> (usize, usize) {
        if self.compact {
            (index / self.rows, index % self.rows)
        } else {
            (index % self.columns, index / self.columns)
        }
    }
    pub fn height(self, rows: usize) -> f32 {
        if self.compact {
            self.header + 2.0 * PADDING + self.rows as f32 * 50.0 - 8.0
        } else {
            self.header + 2.0 * PADDING + rows as f32 * self.pitch() - GAP
        }
    }
    pub fn width(self) -> f32 {
        2.0 * PADDING + self.columns as f32 * self.column_pitch()
            - if self.compact { 8.0 } else { GAP }
    }
    pub fn rect(self, column: f32, row: f32) -> Rect {
        Rect::from_min_size(
            egui::pos2(
                PADDING + column * self.column_pitch(),
                self.header + PADDING + row * self.row_pitch(),
            ),
            if self.compact {
                egui::vec2(self.edge, 42.0)
            } else {
                Vec2::splat(self.edge)
            },
        )
    }
    pub fn index_at(self, position: Pos2) -> usize {
        let row = ((position.y - self.header - PADDING + 4.0) / self.row_pitch())
            .floor()
            .max(0.0) as usize;
        let column = ((position.x - PADDING + GAP / 2.0) / self.column_pitch())
            .floor()
            .max(0.0) as usize;
        if self.compact {
            column
                .saturating_mul(self.rows)
                .saturating_add(row.min(self.rows - 1))
        } else {
            row.saturating_mul(self.columns)
                .saturating_add(column.min(self.columns - 1))
        }
    }
}

/// A slim scrollbar in the grid padding, vertical for squares and horizontal for rows.
pub(crate) fn scrollbar(
    ui: &mut egui::Ui,
    window: Rect,
    max_scroll: f32,
    offset: f32,
    layout: (bool, f32),
    palette: theme::Palette,
) -> Option<f32> {
    let (horizontal, header) = layout;
    if max_scroll <= 0.0 {
        return None;
    }
    let track = if horizontal {
        Rect::from_min_max(
            egui::pos2(window.left() + PADDING, window.bottom() - 12.0),
            egui::pos2(window.right() - PADDING, window.bottom() - 7.0),
        )
    } else {
        Rect::from_min_max(
            egui::pos2(window.right() - 12.0, window.top() + header + 8.0),
            egui::pos2(window.right() - 7.0, window.bottom() - 8.0),
        )
    };
    let response = ui.interact(
        track.expand(4.0),
        egui::Id::unique("plain-scrollbar"),
        egui::Sense::click_and_drag(),
    );
    let span = if horizontal {
        track.width()
    } else {
        track.height()
    };
    let viewport = if horizontal {
        window.width()
    } else {
        window.height() - header
    };
    let thumb_span = (span * viewport / (viewport + max_scroll)).clamp(24.0, span);
    let travel = span - thumb_span;
    let ratio = (offset / max_scroll).clamp(0.0, 1.0);
    let thumb = if horizontal {
        Rect::from_min_size(
            egui::pos2(track.left() + ratio * travel, track.top()),
            egui::vec2(thumb_span, track.height()),
        )
    } else {
        Rect::from_min_size(
            egui::pos2(track.left(), track.top() + ratio * travel),
            egui::vec2(track.width(), thumb_span),
        )
    };
    ui.painter()
        .rect_filled(track, 3.0, palette.border.gamma_multiply(0.35));
    ui.painter().rect_filled(
        thumb,
        3.0,
        if response.hovered() || response.dragged() {
            palette.accent
        } else {
            palette.border
        },
    );
    if travel > 0.0 && (response.clicked() || response.dragged()) {
        let pointer = ui.input(|input| input.pointer.interact_pos())?;
        let position = if horizontal { pointer.x } else { pointer.y };
        let start = if horizontal {
            track.left()
        } else {
            track.top()
        };
        return Some(((position - start - thumb_span / 2.0) / travel).clamp(0.0, 1.0) * max_scroll);
    }
    None
}

/// Undecorated windows still have direct mouse resize handles on every edge.
pub(crate) fn resize_edges(ui: &mut egui::Ui, rect: Rect) {
    use egui::{CursorIcon as C, ResizeDirection as D};
    let e = 6.0;
    for (i, (min, max, direction, cursor)) in [
        (
            rect.min,
            rect.min + Vec2::splat(e),
            D::NorthWest,
            C::ResizeNwSe,
        ),
        (
            egui::pos2(rect.right() - e, rect.top()),
            egui::pos2(rect.right(), rect.top() + e),
            D::NorthEast,
            C::ResizeNeSw,
        ),
        (
            egui::pos2(rect.left(), rect.bottom() - e),
            egui::pos2(rect.left() + e, rect.bottom()),
            D::SouthWest,
            C::ResizeNeSw,
        ),
        (
            rect.max - Vec2::splat(e),
            rect.max,
            D::SouthEast,
            C::ResizeNwSe,
        ),
        (
            rect.min + egui::vec2(e, 0.0),
            egui::pos2(rect.right() - e, rect.top() + e),
            D::North,
            C::ResizeVertical,
        ),
        (
            egui::pos2(rect.left() + e, rect.bottom() - e),
            rect.max - egui::vec2(e, 0.0),
            D::South,
            C::ResizeVertical,
        ),
        (
            rect.min + egui::vec2(0.0, e),
            egui::pos2(rect.left() + e, rect.bottom() - e),
            D::West,
            C::ResizeHorizontal,
        ),
        (
            egui::pos2(rect.right() - e, rect.top() + e),
            rect.max - egui::vec2(0.0, e),
            D::East,
            C::ResizeHorizontal,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let response = ui
            .interact(
                Rect::from_min_max(min, max),
                egui::Id::unique(("plain-resize", i)),
                egui::Sense::drag(),
            )
            .on_hover_cursor(cursor);
        if response.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

pub(super) struct Badge {
    label: Arc<egui::Galley>,
    rect: Rect,
    fill: Color32,
    ink: Color32,
}

impl Drawing {
    pub(super) fn layout(
        ui: &egui::Ui,
        id: Uuid,
        jar: &Jar,
        rect: Rect,
        pose: Pose,
        (compact, unavailable, downloading_image, preview, palette): (
            bool,
            bool,
            bool,
            Option<&Preview>,
            theme::Palette,
        ),
    ) -> Self {
        let unavailable = unavailable
            && matches!(
                jar.kind,
                pantry_core::ItemKind::File | pantry_core::ItemKind::Folder
            );
        let preview = preview.filter(|_| !unavailable);
        let audio = !unavailable && jar.label.lid == "Audio";
        let link = jar.label.style == labels::Style::Link;
        let has_side_preview = if audio {
            preview.is_some_and(|preview| preview.audio_cover)
        } else {
            (jar.kind != pantry_core::ItemKind::Text && !link)
                || jar.swatch.is_some()
                || jar.label.style == labels::Style::Emoji
        };
        let small_square = !compact && rect.width() <= 80.0;
        let linked_image = jar.label.style == labels::Style::LinkedImage;
        let show_lid = !(unavailable || linked_image || downloading_image || small_square && link);
        let badge = (unavailable || linked_image || downloading_image).then(|| {
            let short = compact || small_square;
            let text = if downloading_image {
                if short { "…" } else { "Downloading…" }
            } else if linked_image {
                if short { "URL" } else { jar.kind_label() }
            } else if short {
                // The tooltip and accessibility name retain the complete
                // status; a narrow preview must not split or elide "Missing".
                "!"
            } else if jar.kind == pantry_core::ItemKind::Folder {
                "Missing folder"
            } else {
                "Missing file"
            };
            let mut job = egui::text::LayoutJob::simple(
                text.into(),
                egui::FontId::new(
                    (if unavailable && short { 14.0 } else { 10.5 }) * mesh::TEXT_RASTER_SCALE,
                    egui::FontFamily::Name(fonts::LID.into()),
                ),
                INK,
                (if compact { 38.0 } else { rect.width() - 10.0 }) * mesh::TEXT_RASTER_SCALE,
            );
            job.halign = egui::Align::Center;
            job.wrap.max_rows = 1;
            let label = ui.painter().layout_job(job);
            let size = label.size() / mesh::TEXT_RASTER_SCALE + egui::vec2(6.0, 4.0);
            let badge_rect = if downloading_image && compact {
                let right = rect.right() - if jar.group_color.is_some() { 24.0 } else { 3.0 };
                Rect::from_min_size(egui::pos2(right - size.x, rect.top() + 3.0), size)
            } else if linked_image || downloading_image {
                Rect::from_min_size(rect.min + Vec2::splat(3.0), size)
            } else if compact {
                Rect::from_min_size(
                    rect.min + Vec2::splat(1.0),
                    egui::vec2(43.0, rect.height() - 2.0),
                )
            } else {
                Rect::from_center_size(
                    egui::pos2(rect.center().x, rect.top() + 3.0 + size.y * 0.5),
                    size,
                )
            };
            let (fill, ink) = if unavailable {
                (
                    Color32::from_rgb(255, 226, 218),
                    Color32::from_rgb(128, 38, 29),
                )
            } else {
                (palette.paper, palette.ink)
            };
            Badge {
                label,
                rect: badge_rect,
                fill,
                ink,
            }
        });
        let lid = ui.painter().layout_no_wrap(
            if compact {
                jar.kind_label()
                    .chars()
                    .take(3)
                    .collect::<String>()
                    .to_uppercase()
            } else {
                jar.kind_label().to_uppercase()
            },
            egui::FontId::new(
                10.5 * mesh::TEXT_RASTER_SCALE,
                egui::FontFamily::Name(fonts::LID.into()),
            ),
            INK,
        );
        let lid_pos = rect.min
            + if compact {
                egui::vec2(7.0, 15.0)
            } else {
                egui::vec2(7.0, 5.0)
            };
        let link_icon = preview
            .filter(|_| link)
            .and_then(|preview| preview.texture.as_ref())
            .map(|texture| texture.id());
        let mut content = if compact && audio {
            Rect::from_min_max(
                rect.min + egui::vec2(if has_side_preview { 48.0 } else { 7.0 }, 25.0),
                rect.max - egui::vec2(7.0, 2.0),
            )
        } else if compact && link && link_icon.is_some() {
            Rect::from_min_max(
                rect.min + egui::vec2(30.0, 5.0),
                rect.max - egui::vec2(7.0, 5.0),
            )
        } else if compact && !has_side_preview {
            rect.shrink2(egui::vec2(7.0, 5.0))
        } else if compact {
            Rect::from_min_max(
                rect.min + egui::vec2(48.0, 5.0),
                rect.max - egui::vec2(7.0, 5.0),
            )
        } else if link {
            Rect::from_min_max(
                egui::pos2(rect.left() + 6.0, rect.bottom() - 42.0),
                egui::pos2(rect.right() - 6.0, rect.bottom() - 4.0),
            )
        } else {
            Rect::from_min_max(
                rect.min + egui::vec2(12.0, 34.0),
                rect.max - Vec2::splat(12.0),
            )
        };
        if compact && jar.group_color.is_some() {
            content.max.x -= 19.0;
        }
        if compact
            && downloading_image
            && let Some(badge) = &badge
        {
            content.max.x = content.max.x.min(badge.rect.left() - 3.0);
        }
        let blurred = preview.and_then(|p| p.blurred.as_ref()).map(|t| t.id());
        let texture = preview.and_then(|p| p.texture.as_ref());
        let audio_cover_u = if compact && audio && has_side_preview {
            texture.map_or(0.0, |texture| 84.0 / texture.size_vec2().x)
        } else {
            0.0
        };
        let emoji = texture
            .filter(|_| jar.label.style == labels::Style::Emoji)
            .map(|texture| {
                let size = texture.size_vec2();
                let factor = if compact {
                    (32.0 / size.x).min(32.0 / size.y)
                } else if small_square {
                    ((rect.width() - 12.0) / size.x).min((rect.height() - 12.0) / size.y)
                } else {
                    (content.width() / size.x).min(content.height() / size.y) * 0.85
                };
                (
                    texture.id(),
                    Rect::from_center_size(
                        if compact {
                            rect.min + egui::vec2(21.0, 21.0)
                        } else if small_square {
                            rect.center()
                        } else {
                            content.center()
                        },
                        size * factor,
                    ),
                )
            });
        let preview = texture.filter(|_| emoji.is_none() && !link).map(|texture| {
            (
                texture.id(),
                if compact && audio {
                    UV
                } else {
                    tile_paint::cover_uv(
                        texture.size_vec2(),
                        if compact {
                            Vec2::splat(rect.height())
                        } else {
                            rect.size()
                        },
                    )
                },
            )
        });
        let label_rect = if unavailable && small_square {
            Rect::from_min_max(
                egui::pos2(
                    rect.left() + 5.0,
                    badge.as_ref().unwrap().rect.bottom() + 3.0,
                ),
                rect.max - Vec2::splat(5.0),
            )
        } else if !compact && link {
            rect.shrink(if small_square { 5.0 } else { 6.0 })
        } else if compact {
            content
        } else if small_square {
            rect.shrink(7.0)
        } else if preview.is_some() {
            Rect::from_min_max(
                egui::pos2(rect.left() + 6.0, rect.bottom() - 42.0),
                egui::pos2(rect.right() - 6.0, rect.bottom() - 4.0),
            )
        } else {
            content
        };
        let label = if compact && link {
            jar.label.row_layout(ui, label_rect, true)
        } else if small_square {
            jar.label.small_square(ui, label_rect.width())
        } else {
            jar.label
                .layout(ui, label_rect, preview.is_some() || compact)
        };
        let link_square = !compact && link;
        let link_rest = link_square
            .then(|| jar.label.link_rest(ui, label_rect.width(), small_square))
            .flatten();
        let bottom_label = !compact && preview.is_some() && !small_square;
        let mut label_pos = egui::pos2(
            label_rect.center().x,
            if bottom_label {
                rect.bottom() - 5.0 - label.size().y / mesh::TEXT_RASTER_SCALE
            } else {
                label_rect.center().y - label.size().y / (2.0 * mesh::TEXT_RASTER_SCALE)
            },
        );
        let mut link_rest_pos = None;
        let mut link_icon_center_y = None;
        if link_square {
            let icon_side = if small_square { 13.0 } else { 17.0 };
            let icon_height = if link_icon.is_some() { icon_side } else { 0.0 };
            let icon_gap = if link_icon.is_some() {
                if small_square { 2.0 } else { 5.0 }
            } else {
                0.0
            };
            let rest_gap = if link_rest.is_some() {
                if small_square { 2.0 } else { 4.0 }
            } else {
                0.0
            };
            let label_height = label.size().y / mesh::TEXT_RASTER_SCALE;
            let rest_height = link_rest
                .as_ref()
                .map_or(0.0, |galley| galley.size().y / mesh::TEXT_RASTER_SCALE);
            let total = icon_height + icon_gap + label_height + rest_gap + rest_height;
            let body_top = rect.top()
                + if show_lid {
                    lid.size().y / mesh::TEXT_RASTER_SCALE + 9.0
                } else {
                    2.0
                };
            let start = (rect.center().y - total * 0.5)
                .max(if small_square {
                    body_top
                } else {
                    rect.top() + 2.0
                })
                .min(rect.bottom() - total - 2.0);
            if link_icon.is_some() {
                link_icon_center_y = Some(start + icon_side * 0.5);
            }
            label_pos.y = start + icon_height + icon_gap;
            if link_rest.is_some() {
                link_rest_pos = Some(egui::pos2(
                    rect.center().x,
                    label_pos.y + label_height + rest_gap,
                ));
            }
        }
        let favicon = link_icon.map(|texture| {
            let side = if small_square { 13.0 } else { 17.0 };
            let center = if compact {
                let glyph_left = label_pos.x + label.mesh_bounds.min.x / mesh::TEXT_RASTER_SCALE;
                egui::pos2(
                    (glyph_left - side * 0.5 - 6.0).max(rect.left() + 4.0 + side * 0.5),
                    label_rect.center().y,
                )
            } else {
                egui::pos2(
                    rect.center().x,
                    link_icon_center_y.unwrap_or(rect.center().y),
                )
            };
            (texture, Rect::from_center_size(center, Vec2::splat(side)))
        });
        let label_ink = if jar.label.style == labels::Style::Link {
            palette.link
        } else if preview.is_some() && !audio && !compact {
            Color32::WHITE
        } else {
            palette.ink
        };
        Self {
            badge,
            compact,
            audio,
            audio_cover_u,
            has_side_preview,
            selected: jar.active.value(ui.input(|i| i.time)),
            blurred,
            palette,
            id,
            rect,
            pose,
            lid,
            show_lid,
            lid_pos,
            bottom_label,
            link_square,
            link_rest: link_rest.zip(link_rest_pos),
            label,
            label_pos,
            label_ink,
            label_halo: (preview.is_some()).then_some(Color32::from_black_alpha(230)),
            swatch: jar.swatch,
            group_color: jar.group_color,
            preview,
            favicon,
            emoji,
        }
    }

    pub(super) fn paint_plain(&self, painter: &egui::Painter, atlas: Vec2) {
        let solid = |rect: Rect, color: Color32, radius| {
            painter.add(mesh::image(
                egui::TextureId::default(),
                mesh::ImageRegion {
                    rect,
                    uv: tile_paint::solid_uv(),
                    corner_radius: radius,
                    corners: mesh::Corners::Rounded,
                },
                color,
                self.pose,
                painter.ctx().pixels_per_point(),
            ));
        };
        let paint_badge = || {
            if let Some(Badge {
                label,
                rect,
                fill,
                ink,
            }) = &self.badge
            {
                solid(*rect, *fill, 4.0);
                painter.add(mesh::text(
                    label,
                    egui::pos2(
                        rect.center().x,
                        rect.center().y - label.size().y / (2.0 * mesh::TEXT_RASTER_SCALE),
                    ),
                    atlas,
                    *ink,
                    self.pose,
                ));
            }
        };
        if self.compact {
            if self.selected > 0.001 {
                solid(
                    self.rect.expand(2.0),
                    self.palette.accent.gamma_multiply(self.selected),
                    8.0,
                );
            }
            solid(self.rect, self.palette.border, 6.0);
            solid(self.rect.shrink(1.0), self.palette.paper, 5.0);
            let preview_rect = if self.audio {
                self.rect.shrink(1.0)
            } else {
                Rect::from_min_size(
                    self.rect.min + Vec2::splat(1.0),
                    Vec2::splat(self.rect.height() - 2.0),
                )
            };
            if self.audio && self.preview.is_none() {
                solid(
                    Rect::from_min_size(self.rect.min, egui::vec2(self.rect.width(), 24.0)),
                    self.palette.window,
                    5.0,
                );
            }
            if let Some((texture, uv)) = self.preview {
                let cover_size = self.rect.height() - 2.0;
                let bars_rect = if self.audio_cover_u > 0.0 {
                    Rect::from_min_max(
                        egui::pos2(preview_rect.left() + cover_size, preview_rect.top()),
                        preview_rect.max,
                    )
                } else {
                    preview_rect
                };
                let bars_uv = if self.audio_cover_u > 0.0 {
                    Rect::from_min_max(egui::pos2(self.audio_cover_u, 0.0), egui::pos2(1.0, 1.0))
                } else {
                    uv
                };
                painter.add(mesh::image(
                    texture,
                    mesh::ImageRegion {
                        rect: bars_rect,
                        uv: bars_uv,
                        corner_radius: if self.audio { 0.0 } else { 5.0 },
                        corners: if self.audio {
                            mesh::Corners::Rounded
                        } else {
                            mesh::Corners::SquareRight
                        },
                    },
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
                if self.audio_cover_u > 0.0 {
                    painter.add(mesh::image(
                        texture,
                        mesh::ImageRegion {
                            rect: Rect::from_min_size(preview_rect.min, Vec2::splat(cover_size)),
                            uv: Rect::from_min_max(
                                egui::pos2(0.0, 0.0),
                                egui::pos2(self.audio_cover_u, 1.0),
                            ),
                            corner_radius: 5.0,
                            corners: mesh::Corners::SquareRight,
                        },
                        Color32::WHITE,
                        self.pose,
                        painter.ctx().pixels_per_point(),
                    ));
                }
            } else if let Some((texture, rect)) = self.emoji {
                painter.add(mesh::image(
                    texture,
                    rect,
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
            } else if self.has_side_preview && !self.audio {
                painter.add(mesh::image(
                    egui::TextureId::default(),
                    mesh::ImageRegion {
                        rect: preview_rect,
                        uv: tile_paint::solid_uv(),
                        corner_radius: 5.0,
                        corners: mesh::Corners::SquareRight,
                    },
                    self.swatch.unwrap_or(self.palette.window),
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
            }
            if let Some((texture, rect)) = self.favicon {
                painter.add(mesh::image(
                    texture,
                    mesh::ImageRegion {
                        rect,
                        uv: UV,
                        corner_radius: 0.0,
                        corners: mesh::Corners::Rounded,
                    },
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
            }
            painter.add(mesh::text(
                &self.label,
                self.label_pos,
                atlas,
                self.label_ink,
                self.pose,
            ));
            paint_badge();
            return;
        }
        // The same pose moves the square, contents and soft shadow as one object.
        for (spread, alpha) in [(4.0, 5), (2.0, 8), (0.5, 14)] {
            solid(
                self.rect.translate(egui::vec2(0.0, 2.0)).expand(spread),
                Color32::from_black_alpha(alpha),
                7.0,
            );
        }
        if self.selected > 0.001 {
            solid(
                self.rect.expand(3.0),
                self.palette.accent.gamma_multiply(self.selected),
                9.0,
            );
        }
        solid(
            self.rect,
            self.palette
                .border
                .lerp_to_gamma(self.palette.accent, self.selected),
            6.0,
        );
        solid(self.rect.shrink(1.0), self.palette.paper, 5.0);
        if let Some(fill) = self.swatch {
            solid(self.rect.shrink(1.0), fill, 5.0);
        }
        if let Some((texture, uv)) = self.preview {
            painter.add(mesh::image(
                texture,
                mesh::ImageRegion {
                    rect: self.rect.shrink(1.0),
                    uv,
                    corner_radius: 5.0,
                    corners: mesh::Corners::Rounded,
                },
                Color32::WHITE,
                self.pose,
                painter.ctx().pixels_per_point(),
            ));
        }
        if self.rect.width() <= 80.0 && !self.link_square {
            if let Some((texture, rect)) = self.favicon {
                solid(
                    Rect::from_min_max(
                        egui::pos2(self.rect.left() + 1.0, self.label_pos.y - 3.0),
                        self.rect.max - Vec2::splat(1.0),
                    ),
                    self.palette.paper.gamma_multiply(0.78),
                    4.0,
                );
                painter.add(mesh::image(
                    texture,
                    rect,
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
                painter.add(mesh::text(
                    &self.label,
                    self.label_pos,
                    atlas,
                    self.label_ink,
                    self.pose,
                ));
            } else if let Some((texture, rect)) = self.emoji {
                painter.add(mesh::image(
                    texture,
                    rect,
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
            } else if self.preview.is_none() && self.swatch.is_none() {
                painter.add(mesh::text(
                    &self.label,
                    self.label_pos,
                    atlas,
                    self.label_ink,
                    self.pose,
                ));
            }
            paint_badge();
            return;
        }
        // Frosted panels sample the very same image coordinates beneath each label.
        // Constant-color cards need only the translucent tint (blur is identical).
        let panel = |panel: Rect, corners: mesh::Corners| {
            let radius = if matches!(corners, mesh::Corners::Badge) {
                5.0
            } else {
                4.0
            };
            if let (Some(texture), Some((_, uv))) = (self.blurred, self.preview) {
                let image_rect = self.rect.shrink(1.0);
                let relative = |p: Pos2| (p - image_rect.min) / image_rect.size();
                let panel_uv = Rect::from_min_max(
                    uv.min + uv.size() * relative(panel.min),
                    uv.min + uv.size() * relative(panel.max),
                );
                painter.add(mesh::image(
                    texture,
                    mesh::ImageRegion {
                        rect: panel,
                        uv: panel_uv,
                        corner_radius: radius,
                        corners,
                    },
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
            }
            let tint = if self.preview.is_some() {
                Color32::from_black_alpha(145)
            } else {
                self.palette.paper.gamma_multiply(0.78)
            };
            painter.add(mesh::image(
                egui::TextureId::default(),
                mesh::ImageRegion {
                    rect: panel,
                    uv: tile_paint::solid_uv(),
                    corner_radius: radius,
                    corners,
                },
                tint,
                self.pose,
                painter.ctx().pixels_per_point(),
            ));
        };
        let lid_size = self.lid.size() / mesh::TEXT_RASTER_SCALE;
        paint_badge();
        if self.show_lid {
            panel(
                Rect::from_min_size(
                    self.rect.min + Vec2::splat(2.0),
                    lid_size + egui::vec2(12.0, 6.0),
                ),
                mesh::Corners::Badge,
            );
        }
        if self.emoji.is_none() && !self.link_square {
            let label_size = self.label.size() / mesh::TEXT_RASTER_SCALE;
            panel(
                if self.bottom_label {
                    Rect::from_min_max(
                        egui::pos2(self.rect.left() + 2.0, self.label_pos.y - 4.0),
                        self.rect.max - Vec2::splat(2.0),
                    )
                } else {
                    Rect::from_min_size(
                        self.label_pos - egui::vec2(label_size.x / 2.0, 0.0),
                        label_size,
                    )
                    .expand2(egui::vec2(6.0, 4.0))
                    .intersect(self.rect.shrink(5.0))
                },
                if self.bottom_label {
                    mesh::Corners::SquareTop
                } else {
                    mesh::Corners::Rounded
                },
            );
        }
        let text =
            |galley: &egui::Galley, pos, color| mesh::text(galley, pos, atlas, color, self.pose);
        let ink = if self.preview.is_some() || self.swatch.is_some() {
            self.label_ink
        } else {
            self.palette.lid
        };
        if self.show_lid && self.preview.is_some() {
            painter.add(text(
                &self.lid,
                self.lid_pos + egui::vec2(0.0, 0.8),
                Color32::BLACK,
            ));
        }
        if self.show_lid {
            painter.add(text(&self.lid, self.lid_pos, ink));
        }
        if let Some((texture, rect)) = self.emoji {
            painter.add(mesh::image(
                texture,
                rect,
                Color32::WHITE,
                self.pose,
                painter.ctx().pixels_per_point(),
            ));
        } else {
            if let Some((texture, rect)) = self.favicon {
                painter.add(mesh::image(
                    texture,
                    rect,
                    Color32::WHITE,
                    self.pose,
                    painter.ctx().pixels_per_point(),
                ));
            }
            if let Some(halo) = self.label_halo {
                for offset in [
                    egui::vec2(-0.7, 0.0),
                    egui::vec2(0.7, 0.0),
                    egui::vec2(0.0, -0.7),
                    egui::vec2(0.0, 0.7),
                ] {
                    painter.add(text(&self.label, self.label_pos + offset, halo));
                }
            }
            painter.add(text(&self.label, self.label_pos, self.label_ink));
            if let Some((rest, pos)) = &self.link_rest {
                painter.add(text(rest, *pos, self.label_ink));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_reference_badges_fit_small_squares_and_rows_without_hiding_the_filename() {
        let ctx = egui::Context::default();
        crate::configure(&ctx).unwrap();
        for directory in [false, true] {
            let item = pantry_core::Item::new(pantry_core::Content::Reference {
                path: "/missing/important-file.txt".into(),
                directory,
            });
            let jar = Jar::new(&item, 0, 0.0, false);
            for (compact, size) in [
                (false, Vec2::splat(64.0)),
                (false, Vec2::splat(140.0)),
                (true, egui::vec2(160.0, 42.0)),
            ] {
                let rect = Rect::from_min_size(egui::pos2(20.0, 20.0), size);
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    let drawing = Drawing::layout(
                        ui,
                        item.id,
                        &jar,
                        rect,
                        Pose {
                            center: rect.center(),
                            scale: 1.0,
                            angle: 0.0,
                            lift: 0.0,
                            opacity: 1.0,
                            offset: Vec2::ZERO,
                        },
                        (compact, true, false, None, theme::Theme::Plain.palette()),
                    );
                    let Badge {
                        label, rect: badge, ..
                    } = drawing.badge.as_ref().expect("missing reference badge");
                    assert!(
                        !label.elided,
                        "missing indicator must remain legible without ellipsis"
                    );
                    assert_eq!(
                        label.text().replace('\n', " "),
                        if compact || size.x <= 80.0 {
                            "!"
                        } else if directory {
                            "Missing folder"
                        } else {
                            "Missing file"
                        }
                    );
                    assert!(rect.contains_rect(*badge));
                    assert!(label.size().x / mesh::TEXT_RASTER_SCALE <= badge.width());
                    assert!(label.size().y / mesh::TEXT_RASTER_SCALE <= badge.height());
                    let filename = Rect::from_min_size(
                        drawing.label_pos
                            + drawing.label.rect.min.to_vec2() / mesh::TEXT_RASTER_SCALE,
                        drawing.label.size() / mesh::TEXT_RASTER_SCALE,
                    );
                    assert!(
                        !badge.intersects(filename),
                        "badge must leave the filename readable: {compact}, {size:?}"
                    );
                });
                output.textures_delta.clear();
            }
        }
    }

    #[test]
    fn label_blur_softens_detail_and_preserves_premultiplied_alpha() {
        let mut source = egui::ColorImage::filled([64, 64], Color32::TRANSPARENT);
        for y in 0..64 {
            for x in 32..64 {
                source[(x, y)] = Color32::from_rgba_premultiplied(128, 0, 0, 128);
            }
        }
        let blurred = blur_preview(&source);
        assert!(blurred[(30, 32)].a() > 0);
        assert!(blurred[(34, 32)].a() < 128);
        for pixel in &blurred.pixels {
            assert_eq!(pixel.r(), pixel.a());
            assert_eq!((pixel.g(), pixel.b()), (0, 0));
        }
        let large = egui::ColorImage::filled([512, 256], Color32::WHITE);
        assert_eq!(blur_preview(&large).size, [64, 32]);
    }
}
