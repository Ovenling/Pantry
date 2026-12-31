use crate::{Palette, plain::Grid};
use egui::{
    Align2, Color32, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2, pos2, vec2,
};
use pantry_core::{GroupColor, Item, ItemKind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShelfGrouping {
    #[default]
    Flat,
    Type,
    Color,
}

impl ShelfGrouping {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Type => "type",
            Self::Color => "color",
        }
    }
}

const HEADER_HEIGHT: f32 = 26.0;
pub(super) const COMPACT_HEADER_SPACE: f32 = HEADER_HEIGHT + 18.0;
const TYPES: [ItemKind; 5] = [
    ItemKind::Image,
    ItemKind::File,
    ItemKind::Folder,
    ItemKind::Link,
    ItemKind::Text,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupOrder {
    pub colors: [GroupColor; 7],
    pub types: [ItemKind; 5],
    #[serde(default = "default_uncolored_index")]
    pub uncolored_index: usize,
}

fn default_uncolored_index() -> usize {
    GroupColor::ALL.len()
}

impl Default for GroupOrder {
    fn default() -> Self {
        Self {
            colors: GroupColor::ALL,
            types: TYPES,
            uncolored_index: default_uncolored_index(),
        }
    }
}

impl GroupOrder {
    pub fn validate(self) -> Result<Self, String> {
        if !GroupColor::ALL
            .iter()
            .all(|color| self.colors.contains(color))
            || !TYPES.iter().all(|kind| self.types.contains(kind))
        {
            return Err("Group order must contain each group exactly once.".into());
        }
        if self.uncolored_index > self.colors.len() {
            return Err("The uncolored group position is out of range.".into());
        }
        Ok(self)
    }

    fn color_sections(self) -> Vec<SectionKind> {
        let mut sections = Vec::with_capacity(self.colors.len() + 1);
        sections.extend(self.colors.into_iter().map(SectionKind::Color));
        sections.insert(self.uncolored_index, SectionKind::Ungrouped);
        sections
    }

    pub(super) fn reorder(&mut self, source: SectionKind, target: SectionKind) {
        match (source, target) {
            (SectionKind::Type(from), SectionKind::Type(to)) => reorder(&mut self.types, from, to),
            (SectionKind::Type(_), _) | (_, SectionKind::Type(_)) => {}
            _ => {
                let mut sections = self.color_sections();
                reorder(&mut sections, source, target);
                self.uncolored_index = sections
                    .iter()
                    .position(|section| *section == SectionKind::Ungrouped)
                    .unwrap();
                let mut colors = sections.into_iter().filter_map(|section| match section {
                    SectionKind::Color(color) => Some(color),
                    _ => None,
                });
                self.colors = std::array::from_fn(|_| colors.next().unwrap());
            }
        }
    }
}

fn reorder<T: Eq>(order: &mut [T], from: T, to: T) {
    let Some(source) = order.iter().position(|group| *group == from) else {
        return;
    };
    let Some(target) = order.iter().position(|group| *group == to) else {
        return;
    };
    if source < target {
        order[source..=target].rotate_left(1);
    } else {
        order[target..=source].rotate_right(1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum SectionKind {
    Type(ItemKind),
    Color(GroupColor),
    Ungrouped,
}

pub(super) struct Section {
    pub first: usize,
    pub kind: SectionKind,
    rect: Rect,
    bounds: Rect,
}

pub(super) struct ColorDrop {
    pub color: Option<GroupColor>,
    pub bounds: Rect,
}

pub(super) struct SectionDrop {
    pub kind: SectionKind,
    pub marker: [Pos2; 2],
}

pub(super) struct Layout {
    pub order: Vec<usize>,
    pub extent: f32,
    cells: Vec<Rect>,
    pub sections: Vec<Section>,
    compact: bool,
}

impl Layout {
    pub fn new(
        grouping: ShelfGrouping,
        order: GroupOrder,
        items: &[Item],
        grid: Grid,
    ) -> Option<Self> {
        let sections: Vec<_> = match grouping {
            ShelfGrouping::Flat => return None,
            ShelfGrouping::Type => order.types.into_iter().map(SectionKind::Type).collect(),
            ShelfGrouping::Color => order.color_sections(),
        };
        let mut buckets = vec![Vec::new(); sections.len()];
        for (index, item) in items.iter().enumerate() {
            let kind = if grouping == ShelfGrouping::Type {
                SectionKind::Type(item.content.kind())
            } else {
                item.group_color
                    .map_or(SectionKind::Ungrouped, SectionKind::Color)
            };
            let section = sections
                .iter()
                .position(|&section| section == kind)
                .unwrap();
            buckets[section].push(index);
        }
        let mut layout = Self {
            order: Vec::with_capacity(items.len()),
            cells: vec![Rect::NOTHING; items.len()],
            sections: Vec::new(),
            extent: 0.0,
            compact: grid.compact,
        };
        // The first row rises into this gap when cards lift, scale, or tilt.
        // The scale and tilt can move larger squares farther above their cell.
        let header_space = if grid.compact {
            COMPACT_HEADER_SPACE
        } else {
            HEADER_HEIGHT + (10.0 + grid.edge * 0.06).ceil()
        };
        let (mut tracks, mut headers) = (0, 0.0);
        for (kind, bucket) in sections
            .into_iter()
            .zip(buckets)
            .filter(|(_, b)| !b.is_empty())
        {
            let capacity = if grid.compact {
                grid.rows
            } else {
                grid.columns
            };
            let span = bucket.len().div_ceil(capacity);
            let first = if grid.compact {
                grid.rect(tracks as f32, 0.0)
            } else {
                grid.rect(0.0, tracks as f32).translate(vec2(0.0, headers))
            };
            let right = if grid.compact {
                grid.rect((tracks + span - 1) as f32, 0.0).right()
            } else {
                grid.rect((grid.columns - 1) as f32, 0.0).right()
            };
            let header = Rect::from_min_max(first.min, pos2(right, first.top() + HEADER_HEIGHT));
            let body_bottom = if grid.compact {
                grid.rect(0.0, (grid.rows - 1) as f32).bottom() + header_space
            } else {
                grid.rect(0.0, (tracks + span - 1) as f32).bottom() + headers + header_space
            };
            layout.sections.push(Section {
                first: bucket[0],
                kind,
                rect: header,
                bounds: Rect::from_min_max(first.min, pos2(right, body_bottom)),
            });
            for (local, index) in bucket.into_iter().enumerate() {
                let (column, row) = if grid.compact {
                    (tracks + local / capacity, local % capacity)
                } else {
                    (local % capacity, tracks + local / capacity)
                };
                let offset = if grid.compact {
                    header_space
                } else {
                    headers + header_space
                };
                layout.cells[index] = grid
                    .rect(column as f32, row as f32)
                    .translate(vec2(0.0, offset));
                layout.order.push(index);
            }
            tracks += span;
            headers += header_space;
        }
        layout.extent = if grid.compact {
            Grid {
                columns: tracks.max(1),
                ..grid
            }
            .width()
        } else {
            grid.height(tracks.max(1)) + headers
        };
        Some(layout)
    }

    pub fn rect(&self, index: usize) -> Rect {
        self.cells[index]
    }

    pub fn get(&self, index: usize) -> Option<Rect> {
        self.cells.get(index).copied()
    }

    pub fn color_drop(&self, position: Pos2) -> Option<ColorDrop> {
        let section = self
            .sections
            .iter()
            .find(|section| section.bounds.contains(position))?;
        let color = match section.kind {
            SectionKind::Type(_) => return None,
            SectionKind::Color(color) => Some(color),
            SectionKind::Ungrouped => None,
        };
        Some(ColorDrop {
            color,
            bounds: section.bounds,
        })
    }

    pub fn section_drop(&self, source: SectionKind, position: Pos2) -> Option<SectionDrop> {
        let from = self
            .sections
            .iter()
            .position(|section| section.kind == source)?;
        let axis = if self.compact { position.x } else { position.y };
        let edges = |rect: Rect| {
            if self.compact {
                (rect.left(), rect.right())
            } else {
                (rect.top(), rect.bottom())
            }
        };
        let distance = |section: &Section| {
            let (start, end) = edges(section.bounds);
            (start - axis).max(axis - end).max(0.0)
        };
        let (to, section) = self
            .sections
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))?;
        if from == to {
            return None;
        }
        let (start, end) = edges(section.bounds);
        let axis = if from < to { end + 4.0 } else { start - 4.0 };
        let bounds = section.bounds;
        let marker = if self.compact {
            [pos2(axis, bounds.top()), pos2(axis, bounds.bottom())]
        } else {
            [pos2(bounds.left(), axis), pos2(bounds.right(), axis)]
        };
        Some(SectionDrop {
            kind: section.kind,
            marker,
        })
    }

    pub fn navigate(&self, index: usize, horizontal: i32, vertical: i32) -> usize {
        let (across, along) = if self.compact {
            (horizontal, vertical)
        } else {
            (vertical, horizontal)
        };
        if across == 0 {
            let order_index = self.order.iter().position(|&i| i == index).unwrap();
            let next = order_index.saturating_add_signed(along as isize);
            return self.order[next.min(self.order.len() - 1)];
        }
        let center = self.rect(index).center();
        self.order
            .iter()
            .copied()
            .filter_map(|candidate| {
                let delta = self.rect(candidate).center() - center;
                let (step, offset) = if self.compact {
                    (delta.x, delta.y)
                } else {
                    (delta.y, delta.x)
                };
                (step * across as f32 > 0.0).then_some((candidate, step.abs(), offset.abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)))
            .map_or(index, |(candidate, _, _)| candidate)
    }
}

impl Section {
    #[cfg(test)]
    pub fn header_rect(&self) -> Rect {
        self.rect
    }

    pub fn paint(&self, ui: &Ui, offset: Vec2, clip: Rect, palette: Palette) -> Option<Response> {
        let header = self.rect.translate(offset);
        let rect = header.intersect(clip);
        if rect.width() < 14.0 || rect.height() < 12.0 {
            return None;
        }
        let painter = ui.painter().with_clip_rect(rect);
        let left = rect.left() + 3.0;
        let center = header.center().y - 1.0;
        let (line_start, label, color) = match self.kind {
            SectionKind::Type(kind) => {
                let label = match kind {
                    ItemKind::Image => "Images",
                    ItemKind::File => "Files",
                    ItemKind::Folder => "Folders",
                    ItemKind::Link => "Links",
                    ItemKind::Text => "Text",
                };
                let bounds = painter.text(
                    pos2(left, center),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(13.0),
                    palette.ink,
                );
                (bounds.right() + 10.0, label, palette.border)
            }
            SectionKind::Color(color) => {
                paint_marker(&painter, pos2(left + 7.0, center), color, palette.ink);
                (left + 22.0, color_label(color), swatch(color))
            }
            SectionKind::Ungrouped => (left, "Ungrouped", palette.border),
        };
        if line_start < rect.right() {
            painter.hline(line_start..=rect.right(), center, Stroke::new(1.0, color));
        }
        let response = ui
            .interact(
                rect,
                ui.scope_id().with(("shelf-group-heading", self.kind)),
                Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text("Drag to reorder groups");
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, ui.is_enabled(), label));
        Some(response)
    }
}

fn swatch(color: GroupColor) -> Color32 {
    let (r, g, b) = match color {
        GroupColor::Red => (222, 71, 70),
        GroupColor::Orange => (235, 135, 46),
        GroupColor::Yellow => (230, 185, 37),
        GroupColor::Green => (61, 165, 109),
        GroupColor::Blue => (67, 144, 226),
        GroupColor::Violet => (142, 104, 216),
        GroupColor::Pink => (219, 100, 166),
    };
    Color32::from_rgb(r, g, b)
}

pub(super) fn color_label(color: GroupColor) -> &'static str {
    match color {
        GroupColor::Red => "Red swatch",
        GroupColor::Orange => "Orange swatch",
        GroupColor::Yellow => "Yellow swatch",
        GroupColor::Green => "Green swatch",
        GroupColor::Blue => "Blue swatch",
        GroupColor::Violet => "Violet swatch",
        GroupColor::Pink => "Pink swatch",
    }
}

pub(super) fn paint_marker(painter: &Painter, center: Pos2, color: GroupColor, outline: Color32) {
    let fill = swatch(color);
    let stroke = Stroke::new(1.0, outline);
    let polygon = |sides: u8, radius: f32, start: f32| {
        let points = (0..sides)
            .map(|i| {
                let angle = start + f32::from(i) * std::f32::consts::TAU / f32::from(sides);
                center + radius * vec2(angle.cos(), angle.sin())
            })
            .collect();
        painter.add(Shape::convex_polygon(points, fill, stroke));
    };
    let top = -std::f32::consts::FRAC_PI_2;
    match color {
        GroupColor::Red => {
            painter.circle(center, 5.5, fill, stroke);
        }
        GroupColor::Orange => polygon(3, 7.0, top),
        GroupColor::Yellow => polygon(4, 7.0, top),
        GroupColor::Green => {
            painter.rect(
                Rect::from_center_size(center, Vec2::splat(10.0)),
                1.0,
                fill,
                stroke,
                StrokeKind::Inside,
            );
        }
        GroupColor::Blue => polygon(6, 6.5, 0.0),
        GroupColor::Violet => polygon(5, 6.5, top),
        GroupColor::Pink => {
            for direction in [Vec2::X, Vec2::Y] {
                let segment = [center - 4.5 * direction, center + 4.5 * direction];
                painter.line_segment(segment, Stroke::new(5.0, outline));
            }
            for direction in [Vec2::X, Vec2::Y] {
                let segment = [center - 4.0 * direction, center + 4.0 * direction];
                painter.line_segment(segment, Stroke::new(3.0, fill));
            }
        }
    }
}

pub(super) fn color_marker(ui: &mut Ui, color: GroupColor, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let style = ui.style().interact_selectable(&response, selected);
    ui.painter().rect(
        rect.shrink(1.0),
        style.corner_radius,
        style.bg_fill,
        style.bg_stroke,
        StrokeKind::Inside,
    );
    paint_marker(ui.painter(), rect.center(), color, style.fg_stroke.color);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            color_label(color),
        )
    });
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use pantry_core::Content;

    fn items() -> [Item; 4] {
        let mut items = [
            Item::new(Content::text("https://example.com").unwrap()),
            Item::new(Content::plain_text("red note").unwrap()),
            Item::new(Content::plain_text("blue note").unwrap()),
            Item::new(Content::plain_text("second red note").unwrap()),
        ];
        items[0].group_color = Some(GroupColor::Blue);
        items[1].group_color = Some(GroupColor::Red);
        items[2].group_color = Some(GroupColor::Blue);
        items[3].group_color = Some(GroupColor::Red);
        items
    }

    #[test]
    fn color_sections_follow_palette_order_and_keep_shelf_order_within_each_section() {
        let items = items();
        let grid = Grid::new(480.0);
        let layout =
            Layout::new(ShelfGrouping::Color, GroupOrder::default(), &items, grid).unwrap();
        assert_eq!(layout.order, [1, 3, 0, 2]);
        assert_eq!(layout.sections.len(), 2);
        assert_eq!(layout.rect(1).min.y, layout.rect(3).min.y);
        assert!(layout.rect(0).top() > layout.rect(1).bottom());
        assert_eq!(layout.navigate(3, 1, 0), 0);
        assert_eq!(layout.navigate(1, 0, 1), 0);
        assert!(Layout::new(ShelfGrouping::Flat, GroupOrder::default(), &items, grid).is_none());
    }

    #[test]
    fn compact_type_sections_use_separate_columns_with_headers_above_their_items() {
        let items = items();
        let grid = Grid::with_layout(480.0, 200.0, 128.0, 160.0, true, items.len(), false);
        let layout = Layout::new(ShelfGrouping::Type, GroupOrder::default(), &items, grid).unwrap();
        assert_eq!(layout.order, [0, 1, 2, 3]);
        assert_eq!(layout.sections.len(), 2);
        assert!(layout.rect(1).min.x > layout.rect(0).max.x);
        assert!(layout.sections[1].rect.bottom() <= layout.rect(1).top());
        assert!(layout.extent >= layout.rect(3).right());
    }

    #[test]
    fn uncolored_section_can_move_and_receive_other_sections() {
        let mut items = items();
        items[3].group_color = None;
        let grid = Grid::new(480.0);
        let mut order = GroupOrder::default();
        let layout = Layout::new(ShelfGrouping::Color, order, &items, grid).unwrap();
        let uncolored = &layout.sections[2];
        assert_eq!(uncolored.kind, SectionKind::Ungrouped);
        let drop = layout
            .section_drop(
                SectionKind::Color(GroupColor::Red),
                uncolored.header_rect().center(),
            )
            .unwrap();
        assert_eq!(drop.kind, SectionKind::Ungrouped);
        order.reorder(SectionKind::Color(GroupColor::Red), drop.kind);
        let layout = Layout::new(ShelfGrouping::Color, order, &items, grid).unwrap();
        assert_eq!(layout.order, [0, 2, 3, 1]);

        let first = &layout.sections[0];
        let drop = layout
            .section_drop(SectionKind::Ungrouped, first.header_rect().center())
            .unwrap();
        order.reorder(SectionKind::Ungrouped, drop.kind);
        let layout = Layout::new(ShelfGrouping::Color, order, &items, grid).unwrap();
        assert_eq!(layout.order, [3, 0, 2, 1]);
        assert_eq!(
            layout.color_drop(layout.rect(3).center()).unwrap().color,
            None
        );
    }

    #[test]
    fn selected_cards_clear_the_group_header() {
        let items = items();
        for (square_edge, compact) in [(64.0, false), (256.0, false), (64.0, true)] {
            let grid = Grid::with_layout(
                640.0,
                400.0,
                square_edge,
                320.0,
                compact,
                items.len(),
                false,
            );
            let layout =
                Layout::new(ShelfGrouping::Color, GroupOrder::default(), &items, grid).unwrap();
            let section = &layout.sections[0];
            let card = layout.rect(section.first);
            let outline = card.expand(if compact { 2.0 } else { 3.0 });
            let marker_bottom = section.rect.center().y - 1.0 + 7.5;
            for (presence, scale, lift, angle) in [
                (1.0, 1.035, 5.0, 0.0),
                (1.0, 1.05, 10.5, 0.018),
                (0.25, (0.86 + 0.14 * 0.25) * 1.05, 19.5, 0.018),
            ] {
                let pose = crate::mesh::Pose {
                    center: pos2(card.center().x, card.bottom()),
                    scale,
                    angle,
                    lift,
                    opacity: presence,
                    offset: Vec2::ZERO,
                };
                assert!(
                    pose.point(outline.left_top()).y > marker_bottom,
                    "Selection crossed its group marker at square edge {square_edge}, compact={compact}, presence={presence}"
                );
            }
        }
    }
}
