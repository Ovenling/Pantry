use crate::Palette;
use egui::{
    Context, Frame, Id, Key, Label, Layout, Modifiers, Rect, Sense, Stroke, TextEdit, Ui,
    UiBuilder, pos2,
};
use pantry_core::{Content, Item};
use unicase::UniCase;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Find {
    search: Option<Search>,
    generation: u64,
}

#[derive(Default)]
struct Search {
    query: String,
    items: Vec<Uuid>,
    matches: Vec<usize>,
    active: usize,
}

impl Find {
    pub fn prepare_keyboard(&mut self, ctx: &Context) -> Option<Id> {
        if ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::F)) {
            if self.search.is_none() {
                self.search = Some(Search::default());
                self.generation = self.generation.wrapping_add(1);
            }
            ctx.memory_mut(|memory| memory.request_focus(self.query_id()));
        }
        if self.is_open() && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.close(ctx);
        }
        self.is_open().then(|| self.query_id())
    }

    pub fn is_open(&self) -> bool {
        self.search.is_some()
    }

    pub fn close(&mut self, ctx: &Context) {
        if self.search.take().is_some() {
            let editor = self.query_id();
            ctx.memory_mut(|memory| {
                memory.surrender_focus(editor);
                memory.data.remove::<egui::text_edit::TextEditState>(editor);
            });
        }
    }

    fn query_id(&self) -> Id {
        // A clipboard reply from a dismissed search must not reach a new one.
        Id::unique(("shelf-find-query", self.generation))
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        palette: Palette,
        items: &[Item],
        order: Option<&[usize]>,
    ) -> Option<usize> {
        let editor = self.query_id();
        let search = self.search.as_mut()?;
        let (up, down, enter) = if ui.memory(|memory| memory.has_focus(editor)) {
            ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::NONE, Key::ArrowUp),
                    input.consume_key(Modifiers::NONE, Key::ArrowDown),
                    input.consume_key(Modifiers::NONE, Key::Enter),
                )
            })
        } else {
            (false, false, false)
        };
        let width = (rect.width() - 24.0).clamp(160.0, 400.0);
        let panel_rect = Rect::from_min_max(
            pos2(rect.center().x - width / 2.0, rect.top() + 10.0),
            pos2(rect.center().x + width / 2.0, rect.bottom()),
        );
        // Paint over the shelf without reserving grid space. The field must
        // accept input in the same frame as Ctrl+F opens it.
        let mut overlay = ui.new_child(
            UiBuilder::new()
                .scope_id(Id::unique("shelf-find"))
                .max_rect(panel_rect)
                .layout(Layout::top_down(egui::Align::Min))
                .sense(Sense::click_and_drag()),
        );
        let panel = Frame::new()
            .fill(palette.paper)
            .stroke(Stroke::new(1.0, palette.border))
            .inner_margin(8.0)
            .corner_radius(8)
            .show(&mut overlay, |ui| {
                ui.set_width(width - 18.0);
                ui.visuals_mut().override_text_color = Some(palette.ink);
                ui.visuals_mut().selection.stroke.color = palette.ink;
                ui.visuals_mut().selection.bg_fill = palette.accent.gamma_multiply(0.35);
                let (query_changed, close) = ui
                    .horizontal(|ui| {
                        let response = ui
                            .add(
                                TextEdit::singleline(&mut search.query)
                                    .id(editor)
                                    .hint_text("Find in shelf")
                                    .background_color(palette.window)
                                    .desired_width((ui.available_width() - 32.0).max(40.0)),
                            )
                            .accessible_name("Find in shelf");
                        let close = ui
                            .add(egui::Button::new("×").frame(false))
                            .accessible_name("Close find")
                            .on_hover_text("Close find")
                            .clicked();
                        (response.changed(), close)
                    })
                    .inner;
                if query_changed {
                    crate::fonts::ensure_text(ui.ctx(), &search.query);
                }
                search.update(items, order, query_changed);
                if let Some(last) = search.matches.len().checked_sub(1) {
                    if up {
                        search.active = search.active.checked_sub(1).unwrap_or(last);
                    } else if down {
                        search.active = (search.active + 1) % (last + 1);
                    }
                }
                let selected = search
                    .matches
                    .get(search.active)
                    .map(|&index| order.map_or(index, |order| order[index]));
                if let Some(index) = selected {
                    ui.add(
                        Label::new(format!(
                            "{} of {} · {}",
                            search.active + 1,
                            search.matches.len(),
                            items[index].title,
                        ))
                        .truncate(),
                    );
                } else if !search.query.trim().is_empty() {
                    ui.label("No matches");
                }
                (selected.filter(|_| enter), close)
            });
        let (selected, close) = panel.inner;
        let outside_click = ui.input(|input| {
            input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pointer| !panel.response.rect.contains(pointer))
        });
        if close || outside_click || selected.is_some() {
            self.close(ui.ctx());
        }
        selected
    }
}

impl Search {
    fn update(&mut self, items: &[Item], order: Option<&[usize]>, query_changed: bool) {
        let ordered =
            (0..items.len()).map(|index| &items[order.map_or(index, |order| order[index])]);
        if !query_changed
            && self
                .items
                .iter()
                .copied()
                .eq(ordered.clone().map(|item| item.id))
        {
            return;
        }
        let previous = self
            .matches
            .get(self.active)
            .map(|&index| self.items[index]);
        self.items.clear();
        self.items.extend(ordered.clone().map(|item| item.id));
        self.matches.clear();
        let needle = UniCase::new(self.query.trim()).to_folded_case();
        if !needle.is_empty() {
            self.matches.extend(
                ordered
                    .enumerate()
                    .filter_map(|(index, item)| match_item(item, &needle).then_some(index)),
            );
        }
        self.active = if query_changed {
            0
        } else {
            self.matches
                .iter()
                .position(|&index| Some(self.items[index]) == previous)
                .unwrap_or(0)
        };
    }
}

fn match_item(item: &Item, needle: &str) -> bool {
    let contains =
        |text: &str| text.contains(needle) || UniCase::new(text).to_folded_case().contains(needle);
    contains(&item.title)
        || match &item.content {
            Content::Text(text) | Content::Link(text) => contains(text),
            Content::TextFile { text, extension } => {
                contains(text) || contains(&extension.file_name())
            }
            Content::Reference { path, .. } => contains(&path.to_string_lossy()),
            Content::LinkedImage { source, .. } => contains(source),
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_find_follows_display_order_and_retains_the_active_item_on_regroup() {
        let items = [
            Item::new(Content::plain_text("first note").unwrap()),
            Item::new(Content::plain_text("second note").unwrap()),
            Item::new(Content::plain_text("third note").unwrap()),
        ];
        let mut search = Search {
            query: "note".into(),
            ..Search::default()
        };
        search.update(&items, Some(&[1, 2, 0]), true);
        assert_eq!(search.items[search.matches[0]], items[1].id);
        search.active = 1;
        search.update(&items, None, false);
        assert_eq!(search.items[search.matches[search.active]], items[2].id);
    }

    #[test]
    fn find_matches_unicode_case_folding_in_substrings() {
        for (text, query) in [("Die Straße", "STRASSE"), ("ΟΣΑ", "ΟΣ")] {
            let items = [Item::new(Content::plain_text(text).unwrap())];
            let mut search = Search {
                query: query.into(),
                ..Search::default()
            };
            search.update(&items, None, true);
            assert_eq!(search.matches, [0], "{query:?} should match {text:?}");
        }
    }
}
