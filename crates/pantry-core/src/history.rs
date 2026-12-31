//! Session-scoped command history. Payloads are shared, never copied for undo.
use crate::{Content, GroupColor, Item, ItemError, MAX_SESSION_BYTES, Shelf};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

pub const MAX_HISTORY_ACTIONS: usize = 100;
/// Additional source bytes retained by history, excluding the live shelf.
pub const MAX_HISTORY_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone)]
enum Edit {
    Add {
        items: Vec<Item>,
        index: usize,
    },
    Remove {
        item: Item,
        index: usize,
    },
    RemoveMany {
        items: Vec<(Item, usize)>,
    },
    Replace {
        items: [Item; 2],
        index: usize,
    },
    Reorder {
        from: usize,
        to: usize,
    },
    Order {
        swaps: std::sync::Arc<[(usize, usize)]>,
    },
    GroupColor {
        before: HashMap<Uuid, Option<GroupColor>>,
        after: Option<GroupColor>,
    },
}
impl Edit {
    fn changes_payloads(&self) -> bool {
        !matches!(
            self,
            Self::Reorder { .. } | Self::Order { .. } | Self::GroupColor { .. }
        )
    }
    fn items(&self) -> &[Item] {
        match self {
            Self::Add { items, .. } => items,
            Self::Remove { item, .. } => std::slice::from_ref(item),
            Self::Replace { items, .. } => items,
            Self::RemoveMany { .. }
            | Self::Reorder { .. }
            | Self::Order { .. }
            | Self::GroupColor { .. } => &[],
        }
    }
    fn apply(&self, shelf: &mut Shelf, forward: bool) {
        match (self, forward) {
            (Self::Add { items, index }, true) => {
                shelf.bytes += items
                    .iter()
                    .map(|i| i.content.resident_bytes())
                    .sum::<usize>();
                shelf.items.splice(*index..*index, items.iter().cloned());
            }
            (Self::Add { items, index }, false) => {
                // Later edits have already been undone, so the batch is contiguous.
                for item in shelf.items.drain(*index..*index + items.len()) {
                    shelf.bytes -= item.content.resident_bytes();
                }
            }
            (Self::Remove { item, index }, false) => {
                shelf.bytes += item.content.resident_bytes();
                shelf.items.insert(*index, item.clone());
            }
            (Self::Remove { item, .. }, true) => shelf.remove(item.id),
            (Self::RemoveMany { items }, false) => {
                // Original indices are ascending. Merge the gaps in one pass.
                let mut restored = Vec::with_capacity(shelf.items.len() + items.len());
                let mut remaining = shelf.items.drain(..);
                for (item, index) in items {
                    restored.extend(remaining.by_ref().take(index - restored.len()));
                    restored.push(item.clone());
                    shelf.bytes += item.content.resident_bytes();
                }
                restored.extend(remaining);
                shelf.items = restored;
            }
            (Self::RemoveMany { items }, true) => {
                let mut removed = items.iter().peekable();
                shelf.items.retain(|item| {
                    if removed.next_if(|(old, _)| old.id == item.id).is_some() {
                        shelf.bytes -= item.content.resident_bytes();
                        false
                    } else {
                        true
                    }
                });
                debug_assert!(removed.next().is_none());
            }
            (Self::Replace { items, index }, _) => {
                let (previous, next) = if forward {
                    (&items[0], &items[1])
                } else {
                    (&items[1], &items[0])
                };
                shelf.bytes =
                    shelf.bytes - previous.content.resident_bytes() + next.content.resident_bytes();
                shelf.items[*index] = next.clone();
            }
            (Self::Order { swaps }, true) => {
                for &(a, b) in swaps.iter() {
                    shelf.items.swap(a, b);
                }
            }
            (Self::Order { swaps }, false) => {
                for &(a, b) in swaps.iter().rev() {
                    shelf.items.swap(a, b);
                }
            }
            (Self::GroupColor { before, after }, _) => {
                for item in &mut shelf.items {
                    if let Some(previous) = before.get(&item.id) {
                        item.group_color = if forward { *after } else { *previous };
                    }
                }
            }
            (Self::Reorder { from, to }, true) => shelf.move_item(*from, *to),
            (Self::Reorder { from, to }, false) => shelf.move_item(*to, *from),
        }
        // Undo follows previously valid states. No independent mutation can bypass history.
        debug_assert!(shelf.bytes <= MAX_SESSION_BYTES);
    }
}

#[derive(Clone, Default)]
pub struct History {
    shelf: Shelf,
    undo: VecDeque<Edit>,
    redo: Vec<Edit>,
}
impl History {
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// Restored jars start a new session, with no undoable loading operation.
    pub fn restore(items: Vec<Item>) -> Result<Self, ItemError> {
        let mut history = Self::default();
        history.shelf.insert(items)?;
        Ok(history)
    }
    pub fn items(&self) -> &[Item] {
        self.shelf.items()
    }

    /// Live and historical items; callers can deduplicate by immutable item ID.
    pub fn retained(&self) -> impl Iterator<Item = &Item> {
        self.items().iter().chain(self.historical_items())
    }
    fn historical_items(&self) -> impl Iterator<Item = &Item> {
        self.undo.iter().chain(&self.redo).flat_map(|edit| {
            let removed = match edit {
                Edit::RemoveMany { items } => items.as_slice(),
                _ => &[],
            };
            edit.items()
                .iter()
                .chain(removed.iter().map(|(item, _)| item))
        })
    }
    pub fn retained_bytes(&self) -> usize {
        let mut live: HashSet<_> = self.items().iter().map(|item| item.id).collect();
        self.historical_items()
            .filter(|item| live.insert(item.id))
            .map(|item| item.content.resident_bytes())
            .sum()
    }
    pub fn insert(&mut self, items: Vec<Item>) -> Result<bool, ItemError> {
        self.insert_at(self.items().len(), items)
    }
    pub fn insert_at(&mut self, index: usize, items: Vec<Item>) -> Result<bool, ItemError> {
        if items.is_empty() {
            return Ok(false);
        }
        let index = index.min(self.items().len());
        self.shelf.insert_at(index, items.clone())?;
        self.record(Edit::Add { items, index });
        Ok(true)
    }
    pub fn remove(&mut self, id: Uuid) -> bool {
        let Some(index) = self.items().iter().position(|i| i.id == id) else {
            return false;
        };
        let item = self.items()[index].clone();
        self.shelf.remove(id);
        self.record(Edit::Remove { item, index });
        true
    }
    /// Replacing content creates a fresh immutable identity at the same position.
    pub fn replace(&mut self, id: Uuid, content: Content) -> Result<Option<Uuid>, ItemError> {
        let Some(index) = self.items().iter().position(|item| item.id == id) else {
            return Ok(None);
        };
        let previous = self.items()[index].clone();
        let remaining = self.shelf.bytes - previous.content.resident_bytes();
        if content.resident_bytes() > MAX_SESSION_BYTES.saturating_sub(remaining) {
            return Err(ItemError::ShelfFull);
        }
        let mut next = Item::new(content);
        next.group_color = previous.group_color;
        let id = next.id;
        let edit = Edit::Replace {
            items: [previous, next],
            index,
        };
        edit.apply(&mut self.shelf, true);
        self.record(edit);
        Ok(Some(id))
    }
    /// Apply one color to the selected items without changing their identity or order.
    pub fn set_group_color(&mut self, ids: &[Uuid], color: Option<GroupColor>) -> bool {
        let ids: HashSet<_> = ids.iter().copied().collect();
        let mut before = HashMap::new();
        for item in &mut self.shelf.items {
            if ids.contains(&item.id) && item.group_color != color {
                before.insert(item.id, item.group_color);
                item.group_color = color;
            }
        }
        if before.is_empty() {
            return false;
        }
        self.record(Edit::GroupColor {
            before,
            after: color,
        });
        true
    }
    pub fn reorder(&mut self, id: Uuid, destination: usize) -> bool {
        let Some(from) = self.items().iter().position(|i| i.id == id) else {
            return false;
        };
        let to = destination.min(self.items().len() - 1);
        if from == to {
            return false;
        }
        self.shelf.move_item(from, to);
        self.record(Edit::Reorder { from, to });
        true
    }
    pub fn remove_many(&mut self, ids: &[Uuid]) -> bool {
        let ids: HashSet<_> = ids.iter().copied().collect();
        let mut items = Vec::new();
        let mut index = 0;
        self.shelf.items.retain(|item| {
            let remove = ids.contains(&item.id);
            if remove {
                self.shelf.bytes -= item.content.resident_bytes();
                items.push((item.clone(), index));
            }
            index += 1;
            !remove
        });
        if items.is_empty() {
            return false;
        }
        self.record(Edit::RemoveMany { items });
        true
    }
    pub fn reorder_many(&mut self, ids: &[Uuid], destination: usize) -> bool {
        let ids: HashSet<_> = ids.iter().copied().collect();
        // Keep each group in shelf order, even for unordered or stale IDs.
        let (moved, mut order): (Vec<_>, Vec<_>) =
            (0..self.items().len()).partition(|&i| ids.contains(&self.items()[i].id));
        let insert = destination.min(order.len());
        order.splice(insert..insert, moved);

        // order[destination] is the original index. Reduce this permutation
        // to identity, then replay those swaps backwards to make the move.
        let mut swaps = Vec::new();
        for i in 0..order.len() {
            while order[i] != i {
                let j = order[i];
                order.swap(i, j);
                swaps.push((i, j));
            }
        }
        if swaps.is_empty() {
            return false;
        }
        swaps.reverse();
        let edit = Edit::Order {
            swaps: swaps.into(),
        };
        edit.apply(&mut self.shelf, true);
        self.record(edit);
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(edit) = self.undo.pop_back() else {
            return false;
        };
        edit.apply(&mut self.shelf, false);
        let changes_payloads = edit.changes_payloads();
        self.redo.push(edit);
        self.trim_after_edit(changes_payloads);
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(edit) = self.redo.pop() else {
            return false;
        };
        edit.apply(&mut self.shelf, true);
        let changes_payloads = edit.changes_payloads();
        self.undo.push_back(edit);
        self.trim_after_edit(changes_payloads);
        true
    }
    fn record(&mut self, edit: Edit) {
        self.redo.clear();
        let changes_payloads = edit.changes_payloads();
        self.undo.push_back(edit);
        self.trim_after_edit(changes_payloads);
    }
    fn trim_after_edit(&mut self, changes_payloads: bool) {
        // Moving or recoloring items cannot increase retained payload bytes.
        if changes_payloads || self.undo.len() + self.redo.len() > MAX_HISTORY_ACTIONS {
            self.trim(MAX_HISTORY_ACTIONS, MAX_HISTORY_BYTES);
        }
    }
    fn trim(&mut self, actions: usize, bytes: usize) {
        while self.undo.len() + self.redo.len() > actions || self.retained_bytes() > bytes {
            if self.undo.pop_front().is_none() {
                // Index zero is farthest from the current state in the redo stack.
                self.redo.remove(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Content;
    fn notes() -> Vec<Item> {
        ["  first\r\n", "#ff0044", "https://example.org/"]
            .map(|s| Item::new(Content::text(s).unwrap()))
            .to_vec()
    }
    fn ids(h: &History) -> Vec<Uuid> {
        h.items().iter().map(|i| i.id).collect()
    }

    #[test]
    fn group_color_edits_preserve_item_identity_and_replay_as_a_batch() {
        let original = notes();
        let original_ids = original.iter().map(|item| item.id).collect::<Vec<_>>();
        let selected = [original_ids[2], original_ids[0], original_ids[2]];
        let mut history = History::restore(original.clone()).unwrap();

        assert!(history.set_group_color(&selected, Some(GroupColor::Blue)));
        assert!(!history.set_group_color(&selected, Some(GroupColor::Blue)));
        assert!(!history.set_group_color(&[Uuid::new_v4()], Some(GroupColor::Pink)));
        assert_eq!(ids(&history), original_ids);
        assert_eq!(history.items()[0].group_color, Some(GroupColor::Blue));
        assert_eq!(history.items()[1].group_color, None);
        assert_eq!(history.items()[2].group_color, Some(GroupColor::Blue));
        assert_eq!(history.retained_bytes(), 0);
        for (item, previous) in history.items().iter().zip(&original) {
            assert_eq!(item.content, previous.content);
        }

        assert!(history.undo());
        assert!(
            history
                .items()
                .iter()
                .all(|item| item.group_color.is_none())
        );
        assert!(!history.can_undo());
        assert!(history.redo());
        assert_eq!(history.items()[0].group_color, Some(GroupColor::Blue));
        assert_eq!(history.items()[2].group_color, Some(GroupColor::Blue));

        let replacement = history
            .replace(original_ids[0], Content::text("replacement").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(history.items()[0].id, replacement);
        assert_eq!(history.items()[0].group_color, Some(GroupColor::Blue));
        assert!(history.set_group_color(&[replacement], None));
        assert_eq!(history.items()[0].group_color, None);
        assert!(history.undo());
        assert_eq!(history.items()[0].group_color, Some(GroupColor::Blue));
    }

    #[test]
    fn positioned_batch_replays_at_its_original_position() {
        let original = notes();
        let batch = notes();
        let mut history = History::restore(original.clone()).unwrap();
        history.insert_at(1, batch.clone()).unwrap();
        let positioned = [
            original[0].id,
            batch[0].id,
            batch[1].id,
            batch[2].id,
            original[1].id,
            original[2].id,
        ];
        assert_eq!(ids(&history), positioned);
        assert!(history.undo());
        assert_eq!(
            ids(&history),
            [original[0].id, original[1].id, original[2].id]
        );
        assert!(!history.undo());
        assert!(history.redo());
        assert_eq!(ids(&history), positioned);
    }

    #[test]
    fn replacement_preserves_position_with_new_identity_and_one_undo_action() {
        let original = notes();
        let old_id = original[1].id;
        let old_bytes = original[1].content.resident_bytes();
        let mut history = History::restore(original.clone()).unwrap();
        let next_id = history
            .replace(old_id, Content::text("replacement").unwrap())
            .unwrap()
            .unwrap();
        assert_ne!(next_id, old_id);
        assert_eq!(ids(&history), [original[0].id, next_id, original[2].id]);
        assert_eq!(history.items()[1].title, "replacement");
        assert_eq!(history.retained_bytes(), old_bytes);
        assert!(history.undo());
        assert_eq!(
            ids(&history),
            original.iter().map(|item| item.id).collect::<Vec<_>>()
        );
        assert_eq!(history.retained_bytes(), "replacement".len());
        assert!(!history.undo());
        assert!(history.redo());
        assert_eq!(history.items()[1].id, next_id);
        assert!(!history.redo());
    }

    #[test]
    fn rejected_replacements_preserve_history_and_live_byte_budget() {
        let mut history = History::restore(notes()).unwrap();
        let id = history.items()[1].id;
        let bytes = history.shelf.bytes;
        assert!(
            history
                .replace(Uuid::new_v4(), Content::text("missing").unwrap())
                .unwrap()
                .is_none()
        );
        history.shelf.bytes = MAX_SESSION_BYTES;
        assert!(matches!(
            history.replace(id, Content::text("longer replacement").unwrap()),
            Err(ItemError::ShelfFull)
        ));
        assert_eq!(history.items()[1].id, id);
        assert_eq!(history.shelf.bytes, MAX_SESSION_BYTES);
        assert!(!history.can_undo());
        history.shelf.bytes = bytes;
        let next = history
            .replace(id, Content::text("x").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(history.shelf.bytes, bytes - 7 + 1);
        assert!(history.undo());
        assert_eq!(history.shelf.bytes, bytes);
        history
            .insert(vec![Item::new(Content::text("new action").unwrap())])
            .unwrap();
        assert!(!history.can_redo());
        assert!(!history.retained().any(|item| item.id == next));
    }

    #[test]
    fn replacement_retention_budget_can_evict_undo_and_redo_payloads() {
        let mut history = History::restore(notes()).unwrap();
        let old_id = history.items()[0].id;
        history
            .replace(old_id, Content::text("new").unwrap())
            .unwrap();
        history.trim(MAX_HISTORY_ACTIONS, 0);
        assert!(!history.can_undo());
        assert_eq!(history.retained_bytes(), 0);
        assert!(!history.retained().any(|item| item.id == old_id));
        let current = history.items()[0].id;
        let next = history
            .replace(current, Content::text("another").unwrap())
            .unwrap()
            .unwrap();
        history.undo();
        history.trim(MAX_HISTORY_ACTIONS, 0);
        assert!(!history.can_redo());
        assert!(!history.retained().any(|item| item.id == next));
    }

    #[test]
    fn bulk_history_preserves_positions_and_bytes_for_every_selection() {
        let original = notes();
        let batch = notes();
        for mask in 1..64 {
            let mut history = History::restore(original.clone()).unwrap();
            history.insert_at(1, batch.clone()).unwrap();
            let before = ids(&history);
            let (mut removed, kept): (Vec<_>, Vec<_>) = before
                .iter()
                .copied()
                .enumerate()
                .partition(|(index, _)| mask & (1 << index) != 0);
            removed.reverse();
            let mut selection: Vec<_> = removed.iter().map(|(_, id)| *id).collect();
            selection.extend([selection[0], Uuid::new_v4()]);
            let kept: Vec<_> = kept.into_iter().map(|(_, id)| id).collect();
            let check = |history: &History, expected: &[Uuid]| {
                assert_eq!(ids(history), expected);
                assert_eq!(
                    history.shelf.bytes,
                    history
                        .items()
                        .iter()
                        .map(|item| item.content.resident_bytes())
                        .sum::<usize>()
                );
            };
            assert!(history.remove_many(&selection));
            check(&history, &kept);
            assert!(history.undo());
            check(&history, &before);
            assert!(history.undo());
            check(
                &history,
                &original.iter().map(|item| item.id).collect::<Vec<_>>(),
            );
            assert!(history.redo());
            check(&history, &before);
            assert!(history.redo());
            check(&history, &kept);
        }
    }

    #[test]
    fn reorder_matches_stable_insertion_for_every_selection_and_destination() {
        let items: Vec<_> = notes().into_iter().chain(notes()).collect();
        let original: Vec<_> = items.iter().map(|item| item.id).collect();
        for mask in 0..64 {
            let (moved, remaining): (Vec<_>, Vec<_>) = (0..6).partition(|i| mask & (1 << i) != 0);
            let mut selected: Vec<_> = moved.iter().rev().map(|&i| original[i]).collect();
            selected.push(Uuid::new_v4());
            selected.push(selected[0]);
            for destination in 0..=7 {
                let mut history = History::restore(items.clone()).unwrap();
                let mut expected: Vec<_> = remaining.iter().map(|&i| original[i]).collect();
                let at = destination.min(expected.len());
                expected.splice(at..at, moved.iter().map(|&i| original[i]));
                let changed = original != expected;
                assert_eq!(history.reorder_many(&selected, destination), changed);
                assert_eq!(ids(&history), expected);
                assert_eq!(history.undo(), changed);
                assert_eq!(ids(&history), original);
                assert_eq!(history.redo(), changed);
                assert_eq!(ids(&history), expected);
            }
        }
    }

    #[test]
    fn multi_selection_edits_are_atomic_and_preserve_group_order() {
        let mut history = History::default();
        let items = (0..6)
            .map(|i| Item::new(Content::text(format!("item {i}")).unwrap()))
            .collect::<Vec<_>>();
        let ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
        history.insert(items).unwrap();
        assert!(history.reorder_many(&[ids[1], ids[3]], 4));
        assert_eq!(
            history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [ids[0], ids[2], ids[4], ids[5], ids[1], ids[3]]
        );
        assert!(history.undo());
        assert_eq!(
            history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            ids
        );
        assert!(history.redo());
        assert!(history.remove_many(&[ids[1], ids[3]]));
        assert_eq!(history.items().len(), 4);
        assert_eq!(
            history
                .retained()
                .filter(|item| [ids[1], ids[3]].contains(&item.id))
                .map(|item| item.id)
                .collect::<HashSet<_>>()
                .len(),
            2
        );
        assert!(history.undo());
        assert_eq!(
            history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [ids[0], ids[2], ids[4], ids[5], ids[1], ids[3]]
        );
        assert!(history.undo());
        assert_eq!(
            history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            ids
        );
    }

    #[test]
    fn batch_delete_and_reorder_walk_back_and_forward_with_exact_identity() {
        let mut h = History::default();
        let items = notes();
        let original: Vec<_> = items.iter().map(|i| i.id).collect();
        h.insert(items.clone()).unwrap();
        h.reorder(original[0], 2);
        h.remove(original[1]);
        assert_eq!(ids(&h), [original[2], original[0]]);
        assert!(h.undo());
        assert_eq!(ids(&h), [original[1], original[2], original[0]]);
        assert!(h.undo());
        assert_eq!(ids(&h), original);
        assert!(h.undo());
        assert!(h.items().is_empty());
        assert!(!h.undo());
        assert!(h.redo());
        assert_eq!(ids(&h), original);
        assert!(matches!(&h.items()[0].content, Content::Text(t) if t.as_ref()=="  first\r\n"));
        assert!(h.redo());
        assert!(h.redo());
        assert!(!h.redo());
        assert_eq!(ids(&h), [original[2], original[0]]);
    }
    #[test]
    fn noops_and_rejected_imports_preserve_redo_but_a_new_edit_clears_it() {
        let mut h = History::default();
        h.insert(notes()).unwrap();
        h.undo();
        assert!(!h.remove(Uuid::new_v4()));
        assert!(!h.reorder(Uuid::new_v4(), 0));
        assert!(!h.insert(vec![]).unwrap());
        h.shelf.bytes = MAX_SESSION_BYTES;
        assert!(h.insert(notes()).is_err());
        h.shelf.bytes = 0;
        assert!(h.redo());
        h.undo();
        h.insert(notes()).unwrap();
        assert!(!h.redo());
    }
    #[test]
    fn restored_and_independent_pantries_have_no_shared_history() {
        let mut a = History::default();
        a.insert(notes()).unwrap();
        let mut b = History::restore(a.items().to_vec()).unwrap();
        assert!(!b.undo());
        assert!(!b.redo());
        a.undo();
        assert_eq!(b.items().len(), 3);
    }
    #[test]
    fn limits_evict_oldest_actions_and_count_only_unique_nonlive_payloads() {
        let mut h = History::default();
        h.insert(notes()).unwrap();
        let id = h.items()[0].id;
        let size = h.items()[0].content.resident_bytes();
        assert_eq!(h.retained_bytes(), 0);
        h.remove(id);
        assert_eq!(h.retained_bytes(), size);
        h.trim(100, size - 1);
        assert_eq!(h.retained_bytes(), 0);
        assert!(!h.undo());
        for _ in 0..MAX_HISTORY_ACTIONS + 2 {
            h.insert(notes()).unwrap();
        }
        let mut count = 0;
        while h.undo() {
            count += 1;
        }
        assert_eq!(count, MAX_HISTORY_ACTIONS);
        assert_eq!(h.items().len(), 8);
    }
}
