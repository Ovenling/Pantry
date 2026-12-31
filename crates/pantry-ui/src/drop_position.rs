use egui::{Pos2, Rect};
use pantry_core::{InsertionAnchor, Item};

struct Slot {
    index: usize,
    rect: Rect,
    clip: Rect,
    before: InsertionAnchor,
    after: InsertionAnchor,
}

/// Hit boxes from the visible frame, including the current scroll and animations.
#[derive(Default)]
pub(super) struct Layout {
    slots: Vec<Slot>,
    vertical: bool,
}

pub(super) struct Placement {
    pub anchor: InsertionAnchor,
    pub marker: [Pos2; 2],
}

impl Layout {
    pub fn reset(&mut self, vertical: bool) {
        self.vertical = vertical;
        self.slots.clear();
    }

    pub fn add(&mut self, index: usize, items: &[Item], rect: Rect, clip: Rect) {
        self.slots.push(Slot {
            index,
            rect,
            clip,
            before: InsertionAnchor::at(items, index),
            after: InsertionAnchor::at(items, index + 1),
        });
    }

    pub fn target(&self, position: Pos2) -> Option<Placement> {
        let (along, across) = self.axes(position);
        let value = |slot: &Slot| {
            let visible = slot.rect.intersect(slot.clip);
            let (_, start) = self.axes(visible.min);
            let (_, end) = self.axes(visible.max);
            let (center, _) = self.axes(slot.rect.center());
            // Select the row or column first, then the closest item along it.
            (
                (start - across).max(across - end).max(0.0),
                (center - along).abs(),
            )
        };
        let closest = self
            .slots
            .iter()
            .filter(|slot| slot.clip.contains(position))
            .min_by(|left, right| {
                let (left_track, left_item) = value(left);
                let (right_track, right_item) = value(right);
                left_track
                    .total_cmp(&right_track)
                    .then_with(|| left_item.total_cmp(&right_item))
                    .then_with(|| left.index.cmp(&right.index))
            })?;
        // An empty area beyond the last row/column means append.
        let last = self.slots.iter().max_by_key(|slot| slot.index)?;
        let (_, last_edge) = self.axes(last.rect.max);
        let (_, closest_edge) = self.axes(closest.rect.max);
        let (slot, before) = if across > last_edge + 4.0 && across > closest_edge + 4.0 {
            (last, false)
        } else {
            (closest, along < self.axes(closest.rect.center()).0)
        };
        let adjacent_index = if before {
            slot.index.checked_sub(1)
        } else {
            Some(slot.index + 1)
        };
        let (center, track) = self.axes(slot.rect.center());
        let adjacent = self.slots.iter().find(|other| {
            let (other_center, other_track) = self.axes(other.rect.center());
            Some(other.index) == adjacent_index
                && (track - other_track).abs() < 1.0
                && if before {
                    other_center < center
                } else {
                    other_center > center
                }
        });
        let axis = if before {
            let (edge, _) = self.axes(slot.rect.min);
            adjacent.map_or(edge - 4.0, |other| {
                (edge + self.axes(other.rect.max).0) / 2.0
            })
        } else {
            let (edge, _) = self.axes(slot.rect.max);
            adjacent.map_or(edge + 4.0, |other| {
                (edge + self.axes(other.rect.min).0) / 2.0
            })
        };
        let clip = slot.clip.shrink(1.5);
        if !clip.is_positive() {
            return None;
        }
        let (clip_start, _) = self.axes(clip.min);
        let (clip_end, _) = self.axes(clip.max);
        let axis = axis.clamp(clip_start, clip_end);
        let visible = slot.rect.intersect(clip);
        if !visible.is_positive() {
            return None;
        }
        let (_, start) = self.axes(visible.min);
        let (_, end) = self.axes(visible.max);
        let inset = ((end - start) / 4.0).clamp(0.0, 6.0);
        Some(Placement {
            anchor: if before { slot.before } else { slot.after },
            marker: [
                self.point(axis, start + inset),
                self.point(axis, end - inset),
            ],
        })
    }

    fn axes(&self, point: Pos2) -> (f32, f32) {
        if self.vertical {
            (point.y, point.x)
        } else {
            (point.x, point.y)
        }
    }

    fn point(&self, along: f32, across: f32) -> Pos2 {
        if self.vertical {
            egui::pos2(across, along)
        } else {
            egui::pos2(along, across)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};
    use pantry_core::Content;

    #[test]
    fn scrolled_columns_use_vertical_midpoints_and_share_gap_markers() {
        let items =
            ["one", "two", "three", "four"].map(|text| Item::new(Content::text(text).unwrap()));
        let mut layout = Layout::default();
        layout.reset(true);
        let clip = Rect::from_min_max(pos2(0.0, 12.0), pos2(250.0, 140.0));
        for (index, pos) in [
            pos2(-32.0, 20.0),
            pos2(-32.0, 70.0),
            pos2(74.0, 20.0),
            pos2(74.0, 70.0),
        ]
        .into_iter()
        .enumerate()
        {
            layout.add(
                index,
                &items,
                Rect::from_min_size(pos, vec2(98.0, 42.0)),
                clip,
            );
        }
        let after_one = layout.target(pos2(35.0, 60.0)).unwrap();
        let before_two = layout.target(pos2(35.0, 73.0)).unwrap();
        assert_eq!(after_one.anchor.resolve(&items), 1);
        assert_eq!(before_two.anchor.resolve(&items), 1);
        assert_eq!(after_one.marker, before_two.marker);
        assert_eq!(after_one.marker[0].y, 66.0);
        assert_eq!(
            layout
                .target(pos2(110.0, 27.0))
                .unwrap()
                .anchor
                .resolve(&items),
            2
        );
        assert_eq!(
            layout
                .target(pos2(197.0, 25.0))
                .unwrap()
                .anchor
                .resolve(&items),
            4
        );
        assert!(layout.target(pos2(35.0, 8.0)).is_none());
    }

    #[test]
    fn square_tiles_use_horizontal_midpoints() {
        let items = ["one", "two", "three"].map(|text| Item::new(Content::text(text).unwrap()));
        let clip = Rect::from_min_max(pos2(0.0, 10.0), pos2(210.0, 210.0));
        let mut layout = Layout::default();
        for (index, pos) in [pos2(10.0, 0.0), pos2(90.0, 0.0), pos2(10.0, 80.0)]
            .into_iter()
            .enumerate()
        {
            layout.add(
                index,
                &items,
                Rect::from_min_size(pos, vec2(70.0, 70.0)),
                clip,
            );
        }
        let after_one = layout.target(pos2(72.0, 20.0)).unwrap();
        let before_two = layout.target(pos2(99.0, 20.0)).unwrap();
        assert_eq!(after_one.anchor.resolve(&items), 1);
        assert_eq!(after_one.marker, before_two.marker);
        assert_eq!(after_one.marker[0].x, 85.0);
        assert_eq!(
            layout
                .target(pos2(26.0, 98.0))
                .unwrap()
                .anchor
                .resolve(&items),
            2
        );
        assert_eq!(
            layout
                .target(pos2(26.0, 190.0))
                .unwrap()
                .anchor
                .resolve(&items),
            3
        );
    }
}
