use super::*;

struct Harness {
    ctx: egui::Context,
    view: ShelfView,
    items: Vec<Item>,
    name: String,
    time: f64,
    size: Vec2,
    enabled: bool,
}

impl Harness {
    fn new() -> Self {
        let ctx = egui::Context::default();
        configure(&ctx).unwrap();
        let mut view = ShelfView::new(Theme::Plain);
        view.set_behavior(BehaviorSettings {
            animate_shelf: false,
            animate_items: false,
            ..Default::default()
        });
        let items = ["one", "two", "three"]
            .map(|text| Item::new(pantry_core::Content::text(text).unwrap()))
            .to_vec();
        view.restore(&items);
        let mut harness = Self {
            ctx,
            view,
            items,
            name: "test".into(),
            time: 0.0,
            size: egui::vec2(640.0, 400.0),
            enabled: true,
        };
        harness.frame(Vec::new());
        harness.frame(Vec::new());
        harness
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> (Vec<Action>, egui::FullOutput) {
        self.frame_with_modifiers(events, egui::Modifiers::NONE)
    }

    fn frame_with_modifiers(
        &mut self,
        mut events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> (Vec<Action>, egui::FullOutput) {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        self.time += 0.1;
        let mut actions = Vec::new();
        let mut output = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ui| {
                if !self.enabled {
                    ui.disable();
                }
                actions = self.view.show(
                    ui,
                    ViewData {
                        items: &self.items,
                        name: &self.name,
                        visible: true,
                        drag_ready: false,
                    },
                );
            },
        );
        output.textures_delta.clear();
        (actions, output)
    }

    fn click(&mut self, pos: Pos2, button: egui::PointerButton) -> (Vec<Action>, egui::FullOutput) {
        self.click_with_modifiers(pos, button, egui::Modifiers::NONE)
    }

    fn click_with_modifiers(
        &mut self,
        pos: Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) -> (Vec<Action>, egui::FullOutput) {
        self.frame_with_modifiers(vec![egui::Event::PointerMoved(pos)], modifiers);
        self.frame_with_modifiers(
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers,
            }],
            modifiers,
        );
        self.frame_with_modifiers(
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers,
            }],
            modifiers,
        )
    }

    fn start_drag(&mut self, source: Pos2, target: Pos2, modifiers: egui::Modifiers) {
        self.frame_with_modifiers(vec![egui::Event::PointerMoved(source)], modifiers);
        self.frame_with_modifiers(
            vec![egui::Event::PointerButton {
                pos: source,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            modifiers,
        );
        assert!(
            self.frame_with_modifiers(vec![egui::Event::PointerMoved(target)], modifiers)
                .0
                .is_empty()
        );
    }

    fn release_drag(&mut self, target: Pos2, modifiers: egui::Modifiers) -> Vec<Action> {
        self.frame_with_modifiers(
            vec![egui::Event::PointerButton {
                pos: target,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
            modifiers,
        )
        .0
    }

    fn item_pos(&self, index: usize) -> Pos2 {
        let (column, row) = self.view.grid.position(index);
        self.view.grid.rect(column as f32, row as f32).center()
    }

    fn menu_item(&mut self, text: &str) -> Pos2 {
        // Popup placement settles after its first sizing pass.
        self.frame(Vec::new());
        let (_, output) = self.frame(Vec::new());
        menu_text_bounds(&output, text)
            .map(|bounds| bounds.center())
            .unwrap_or_else(|| panic!("Menu entry missing: {text}"))
    }

    fn choose(&mut self, text: &str) -> Vec<Action> {
        let pos = self.menu_item(text);
        self.click(pos, egui::PointerButton::Primary).0
    }
}

fn menu_text_bounds(output: &egui::FullOutput, label: &str) -> Option<Rect> {
    output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == label => {
            Some(Rect::from_min_size(text.pos, text.galley.size()))
        }
        _ => None,
    })
}

fn button_bounds(output: &egui::FullOutput, label: &str) -> Option<Rect> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    tree.nodes.iter().find_map(|(_, node)| {
        if node.role() != egui::accesskit::Role::Button || node.label() != Some(label) {
            return None;
        }
        let bounds = node.bounds().unwrap();
        Some(Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        ))
    })
}

fn close_button_bounds(output: &egui::FullOutput) -> Option<Rect> {
    button_bounds(output, "Hide shelf")
}

#[test]
fn default_close_button_hides_shelf_from_the_right() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    let (_, output) = h.frame(Vec::new());
    let button = close_button_bounds(&output).expect("missing Hide shelf button");
    assert!(button.left() > h.size.x / 2.0);
    let (actions, _) = h.click(button.center(), egui::PointerButton::Primary);
    assert!(matches!(actions.as_slice(), [Action::Hide]));
}

#[test]
fn close_button_hides_shelf_from_the_configured_left_side() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    h.view.set_view_settings(ViewSettings {
        close_button_position: CloseButtonPosition::Left,
        ..Default::default()
    });
    let (_, output) = h.frame(Vec::new());
    let button = close_button_bounds(&output).expect("missing Hide shelf button");
    assert!(button.right() < h.size.x / 2.0);
    let (actions, _) = h.click(button.center(), egui::PointerButton::Primary);
    assert!(matches!(actions.as_slice(), [Action::Hide]));
}

#[test]
fn close_button_is_absent_when_turned_off_or_the_header_is_hidden() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    let (_, output) = h.frame(Vec::new());
    let button = close_button_bounds(&output).expect("missing initial Hide shelf button");
    for settings in [
        ViewSettings {
            show_close_button: false,
            ..Default::default()
        },
        ViewSettings {
            hide_shelf_name: true,
            ..Default::default()
        },
    ] {
        h.view.set_view_settings(settings);
        let (_, output) = h.frame(Vec::new());
        assert!(close_button_bounds(&output).is_none());
        let (actions, _) = h.click(button.center(), egui::PointerButton::Primary);
        assert!(!actions.iter().any(|action| matches!(action, Action::Hide)));
    }
}

#[test]
fn dragging_the_close_button_does_not_move_the_shelf() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    let (_, output) = h.frame(Vec::new());
    let button = close_button_bounds(&output).expect("missing Hide shelf button");
    let title_center = egui::pos2(h.size.x / 2.0, button.center().y);
    for (origin, moves_window) in [(button.center(), false), (title_center, true)] {
        let end = origin - egui::vec2(40.0, 0.0);
        h.frame(vec![egui::Event::PointerMoved(origin)]);
        h.frame(vec![egui::Event::PointerButton {
            pos: origin,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        let (_, output) = h.frame(vec![egui::Event::PointerMoved(end)]);
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, egui::ViewportCommand::StartDrag)),
            moves_window
        );
        let (actions, _) = h.frame(vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        assert!(actions.is_empty());
    }
}

#[test]
fn narrow_shelf_centers_the_title_clear_of_the_close_button() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    h.size = egui::vec2(200.0, 200.0);
    h.name = "Reference material for a narrow Pantry window".into();
    for close_button_position in [CloseButtonPosition::Left, CloseButtonPosition::Right] {
        h.view.set_view_settings(ViewSettings {
            close_button_position,
            ..Default::default()
        });
        let (_, output) = h.frame(Vec::new());
        let button = close_button_bounds(&output).expect("missing Hide shelf button");
        let title = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(title) if title.galley.text() == h.name => Some(title),
                _ => None,
            })
            .expect("missing shelf title");
        let title_rect = Rect::from_min_size(title.pos, title.galley.size());
        assert!(title.galley.elided);
        assert!((title_rect.center().x - h.size.x / 2.0).abs() <= 0.5);
        assert!(!title_rect.intersects(button));
    }
}

#[test]
fn secondary_click_on_the_close_button_opens_the_shelf_menu() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    let (_, output) = h.frame(Vec::new());
    let button = close_button_bounds(&output).expect("missing Hide shelf button");
    let (actions, _) = h.click(button.center(), egui::PointerButton::Secondary);
    assert!(actions.is_empty());
    h.menu_item("New shelf");
}

#[test]
fn text_file_extension_actions_follow_the_clicked_item() {
    let mut h = Harness::new();
    h.items[1] = Item::new(
        h.items[1]
            .content
            .with_file_extension(Some("json".parse().unwrap()))
            .unwrap(),
    );
    h.view.restore(&h.items);
    h.frame(Vec::new());
    h.click(h.item_pos(0), egui::PointerButton::Secondary);
    assert!(matches!(
        h.choose("Use as file…").as_slice(),
        [Action::EditFileExtension(id)] if *id == h.items[0].id
    ));
    h.click(h.item_pos(1), egui::PointerButton::Secondary);
    h.menu_item("Change extension…");
    assert!(matches!(
        h.choose("Use as text").as_slice(),
        [Action::UseAsText(id)] if *id == h.items[1].id
    ));
}

#[test]
fn image_link_actions_follow_the_clicked_items_representation() {
    use pantry_core::{Content, ImageFormat};

    let mut h = Harness::new();
    let url = "https://example.com/photo";
    h.items[0] = Item::new(Content::Png(b"png".as_slice().into()));
    h.items[1] = Item::new(Content::text(url).unwrap());
    h.items[2] = Item::new(Content::LinkedImage {
        format: ImageFormat::Png,
        bytes: b"png".as_slice().into(),
        source: url.into(),
    });
    h.view.restore(&h.items);
    h.frame(Vec::new());
    h.click(h.item_pos(1), egui::PointerButton::Secondary);
    assert!(matches!(
        h.choose("Download and use image").as_slice(),
        [Action::DownloadImage(id)] if *id == h.items[1].id
    ));
    h.view.set_downloading_image(Some(h.items[1].id));
    h.click(h.item_pos(1), egui::PointerButton::Secondary);
    assert!(h.choose("Downloading image…").is_empty());
    h.frame(vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    h.view.set_downloading_image(None);
    h.click(h.item_pos(2), egui::PointerButton::Secondary);
    assert!(matches!(
        h.choose("Use as link").as_slice(),
        [Action::UseAsLink(id)] if *id == h.items[2].id
    ));
    h.click(h.item_pos(0), egui::PointerButton::Secondary);
    h.menu_item("Copy item");
    let (_, output) = h.frame(Vec::new());
    assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Text(text) if matches!(text.galley.text(), "Use as link" | "Download and use image")
    )));

    let (other, link, image) = (h.items[0].id, h.items[1].id, h.items[2].id);
    h.view.restore_selection(&[other, link], Some(other));
    h.view.replace_selection(link, image);
    assert_eq!(h.view.selection_in_order(&h.items), [other, image]);
    assert_eq!(h.view.selected, Some(other));
}

#[test]
fn an_external_modal_disables_shelf_keyboard_removal_and_selection() {
    let mut h = Harness::new();
    h.view.select(&h.items[1]);
    h.enabled = false;
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let actions = h.frame(vec![key(egui::Key::Delete, Default::default())]).0;
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Remove(_) | Action::RemoveMany(_)))
    );
    h.frame(vec![key(egui::Key::A, egui::Modifiers::CTRL)]);
    assert_eq!(h.view.selection_in_order(&h.items), vec![h.items[1].id]);
    h.frame(vec![key(egui::Key::ArrowRight, Default::default())]);
    assert_eq!(h.view.selection_in_order(&h.items), vec![h.items[1].id]);
}

#[test]
fn right_click_selects_target_and_menu_deletes_that_item() {
    let mut h = Harness::new();
    h.view.select(&h.items[0]);
    h.click(h.item_pos(1), egui::PointerButton::Secondary);
    assert_eq!(h.view.selection_in_order(&h.items), vec![h.items[1].id]);
    let pos = h.menu_item("Remove from shelf");
    let (actions, _) = h.click(pos, egui::PointerButton::Primary);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::Remove(id) if *id == h.items[1].id))
    );
}

#[test]
fn right_click_preserves_group_and_copy_includes_the_selection_in_shelf_order() {
    let mut h = Harness::new();
    let ids = vec![h.items[0].id, h.items[2].id];
    h.view.restore_selection(&ids, Some(ids[0]));
    h.click(h.item_pos(2), egui::PointerButton::Secondary);
    assert_eq!(h.view.selection_in_order(&h.items), ids);
    let pos = h.menu_item("Copy selection");
    let (actions, _) = h.click(pos, egui::PointerButton::Primary);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::CopyMany(actual) if *actual == ids))
    );
}

#[test]
fn shelf_transfer_menu_keeps_the_selected_group_in_shelf_order() {
    for (label, moving) in [("Copy to shelf…", false), ("Move to shelf…", true)] {
        let mut h = Harness::new();
        let ids = vec![h.items[0].id, h.items[2].id];
        h.view.restore_selection(&[ids[1], ids[0]], Some(ids[1]));
        h.click(h.item_pos(2), egui::PointerButton::Secondary);
        let actions = h.choose(label);
        assert!(actions.iter().any(|action| matches!(action,
            Action::TransferMany { ids: actual, move_items } if *actual == ids && *move_items == moving
        )));
    }
}

#[test]
fn locate_replacement_is_offered_only_for_an_unavailable_reference_target() {
    for directory in [false, true] {
        let mut h = Harness::new();
        h.items[1] = Item::new(pantry_core::Content::Reference {
            path: "/missing/item".into(),
            directory,
        });
        h.view.restore(&h.items);
        for unavailable in [true, false] {
            h.view.set_reference_unavailable(h.items[1].id, unavailable);
            h.click(h.item_pos(1), egui::PointerButton::Secondary);
            h.menu_item("Copy item");
            let (_, output) = h.frame(Vec::new());
            let present = output.shapes.iter().any(|shape| {
                matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.text() == "Locate replacement…"
                )
            });
            assert_eq!(present, unavailable);
            if unavailable {
                let actions = h.choose("Locate replacement…");
                assert!(actions.iter().any(|action| matches!(action,
                    Action::LocateReplacement(id) if *id == h.items[1].id
                )));
            }
        }
    }
}

#[test]
fn visible_folders_and_files_both_request_background_reference_checks() {
    let mut h = Harness::new();
    h.items = [false, true]
        .map(|directory| {
            Item::new(pantry_core::Content::Reference {
                path: "/missing/reference".into(),
                directory,
            })
        })
        .to_vec();
    h.view.restore(&h.items);
    h.frame(Vec::new());
    let (ids, visible, _, _) = h.view.preview_demand();
    for item in &h.items {
        assert!(
            ids[..visible].contains(&item.id),
            "visible {:?} must be checked",
            item.content.kind()
        );
    }
}

#[test]
fn rolling_pin_menu_is_visible_only_for_enabled_image_targets() {
    use pantry_core::Content;

    let cases = [
        (
            "pasted image",
            Content::Png(std::sync::Arc::from(&b"png"[..])),
            true,
        ),
        (
            "image file",
            Content::Reference {
                path: "/tmp/photo.JPEG".into(),
                directory: false,
            },
            true,
        ),
        (
            "JPEG XL file",
            Content::Reference {
                path: "/tmp/photo.JXL".into(),
                directory: false,
            },
            true,
        ),
        ("text", Content::Text("note".into()), false),
        (
            "link",
            Content::Link("https://example.com/photo.png".into()),
            false,
        ),
        (
            "other file",
            Content::Reference {
                path: "/tmp/document.pdf".into(),
                directory: false,
            },
            false,
        ),
        (
            "folder named like an image",
            Content::Reference {
                path: "/tmp/folder.png".into(),
                directory: true,
            },
            false,
        ),
    ];
    for enabled in [false, true] {
        for (name, content, image) in &cases {
            let mut h = Harness::new();
            h.items[1].content = content.clone();
            h.view.set_behavior(BehaviorSettings {
                rolling_pin: enabled,
                ..h.view.behavior
            });
            h.click(h.item_pos(1), egui::PointerButton::Secondary);
            h.menu_item("Copy item");
            let (_, output) = h.frame(Vec::new());
            let present = output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Pin via Rolling Pin"));
            assert_eq!(
                present,
                enabled && *image,
                "{name}, integration enabled: {enabled}"
            );
            if enabled && *image {
                let actions = h.choose("Pin via Rolling Pin");
                assert!(actions.iter().any(
                    |action| matches!(action, Action::PinViaRollingPin(id) if *id == h.items[1].id)
                ));
            }
        }
    }
}

#[test]
fn rolling_pin_menu_uses_only_an_image_target_or_selection() {
    let mut h = Harness::new();
    h.items[0].content = pantry_core::Content::Png(std::sync::Arc::from(&b"png"[..]));
    h.view.set_behavior(BehaviorSettings {
        rolling_pin: true,
        ..h.view.behavior
    });
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    h.menu_item("Paste");
    let (_, output) = h.frame(Vec::new());
    assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Pin via Rolling Pin")));

    h.view.select(&h.items[0]);
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    let actions = h.choose("Pin via Rolling Pin");
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::PinViaRollingPin(id) if *id == h.items[0].id))
    );
}

#[test]
fn rolling_pin_keeps_the_clicked_target_and_reacts_to_live_disable() {
    let mut h = Harness::new();
    h.items[0].content = pantry_core::Content::Reference {
        path: "/tmp/source image.PNG".into(),
        directory: false,
    };
    h.view.set_behavior(BehaviorSettings {
        rolling_pin: true,
        ..h.view.behavior
    });
    h.click(h.item_pos(0), egui::PointerButton::Secondary);
    h.view.select(&h.items[2]);
    let actions = h.choose("Pin via Rolling Pin");
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::PinViaRollingPin(id) if *id == h.items[0].id))
    );
    h.view.set_behavior(BehaviorSettings {
        rolling_pin: false,
        ..h.view.behavior
    });
    h.click(h.item_pos(0), egui::PointerButton::Secondary);
    let (_, output) = h.frame(Vec::new());
    assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Pin via Rolling Pin")));
}

#[test]
fn empty_space_menu_can_paste_without_selecting_an_item() {
    let mut h = Harness::new();
    h.items.clear();
    h.view.restore(&h.items);
    h.frame(Vec::new());
    h.click(egui::pos2(320.0, 200.0), egui::PointerButton::Secondary);
    let pos = h.menu_item("Paste");
    let (actions, _) = h.click(pos, egui::PointerButton::Primary);
    assert!(actions.iter().any(|action| matches!(action, Action::Paste)));
    assert!(h.view.selection_in_order(&h.items).is_empty());
}

#[test]
fn context_menu_pads_commands_shortcuts_and_submenu_choices() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    h.frame(Vec::new());
    let (_, output) = h.frame(Vec::new());
    let padded_row = |output: &egui::FullOutput, label: &str, accessible_label: &str| {
        let row = button_bounds(output, accessible_label).unwrap();
        let text = menu_text_bounds(output, label).unwrap();
        assert!(text.left() - row.left() >= 7.0, "{label} left padding");
        assert!(text.top() - row.top() >= 2.0, "{label} top padding");
        assert!(
            row.bottom() - text.bottom() >= 2.0,
            "{label} bottom padding"
        );
        row
    };
    let paste = padded_row(&output, "Paste", "Paste Ctrl+V");
    let shortcut = menu_text_bounds(&output, "Ctrl+V").unwrap();
    assert!(paste.right() - shortcut.right() >= 7.0);
    padded_row(&output, "View", "View   ");
    let padding = egui::pos2(paste.left() + 3.0, paste.center().y);
    let (actions, _) = h.click(padding, egui::PointerButton::Primary);
    assert!(matches!(actions.as_slice(), [Action::Paste]));

    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    h.choose("View");
    h.choose("Group by");
    h.frame(Vec::new());
    let (_, output) = h.frame(Vec::new());
    padded_row(&output, "By color", "By color");
    h.choose("By color");
    assert_eq!(h.view.view_settings().grouping, ShelfGrouping::Color);
}

#[test]
fn small_context_menu_can_scroll_to_its_last_command() {
    let mut h = Harness::new();
    h.size = egui::vec2(200.0, 200.0);
    h.frame(Vec::new());
    h.click(egui::pos2(160.0, 160.0), egui::PointerButton::Secondary);
    // Scroll from the first row so the pointer stays clear of the submenus
    // revealed farther down the popup.
    let first_row = h.menu_item("Copy item");
    scroll_to_last_command(&mut h, first_row);
    let hide = h.menu_item("Hide shelf");
    assert!(h.ctx.content_rect().contains(hide), "{hide:?}");
    let (actions, _) = h.click(hide, egui::PointerButton::Primary);
    assert!(matches!(actions.as_slice(), [Action::Hide]), "{hide:?}");
}

#[test]
fn selection_menu_omits_the_item_chooser() {
    let mut h = Harness::new();
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    h.choose("Selection");
    h.frame(Vec::new());
    let (_, output) = h.frame(Vec::new());
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    assert!(!labels.contains(&"Choose items"));
    for label in [
        "Select all",
        "Invert selection",
        "Clear selection",
        "Group color",
    ] {
        assert!(
            labels.contains(&label),
            "Missing selection command: {label}"
        );
    }
}

#[test]
fn reorder_can_pack_a_disjoint_selection_at_the_beginning() {
    let mut h = Harness::new();
    let ids = vec![h.items[0].id, h.items[2].id];
    h.view.restore_selection(&ids, Some(ids[0]));
    h.click(h.item_pos(0), egui::PointerButton::Secondary);
    h.choose("Reorder");
    let actions = h.choose("Move to beginning");
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::ReorderMany(actual, 0) if *actual == ids))
    );
}

#[test]
fn grouping_modes_are_in_the_shelf_view_menu() {
    let mut h = Harness::new();
    for (label, grouping) in [
        ("By type", ShelfGrouping::Type),
        ("By color", ShelfGrouping::Color),
        ("Flat", ShelfGrouping::Flat),
    ] {
        h.click(egui::pos2(30.0, 330.0), egui::PointerButton::Secondary);
        h.choose("View");
        h.choose("Group by");
        assert!(h.choose(label).is_empty());
        assert_eq!(h.view.view_settings().grouping, grouping);
    }
}

#[test]
fn group_color_menu_applies_to_the_selection_in_each_view() {
    use pantry_core::GroupColor;

    for grouping in [
        ShelfGrouping::Flat,
        ShelfGrouping::Type,
        ShelfGrouping::Color,
    ] {
        let mut h = Harness::new();
        h.ctx.enable_accesskit();
        h.view.set_grouping(grouping);
        let ids = vec![h.items[0].id, h.items[2].id];
        h.view.restore_selection(&[ids[1], ids[0]], Some(ids[1]));
        h.click(egui::pos2(30.0, 330.0), egui::PointerButton::Secondary);
        h.choose("Selection");
        h.choose("Group color");
        h.frame(Vec::new());
        let (_, output) = h.frame(Vec::new());
        let swatches: Vec<_> = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().filter(|label| label.ends_with(" swatch")))
            .collect();
        assert_eq!(swatches.len(), 7);
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if swatches.contains(&text.galley.text())
                || swatches.iter().any(|label| label.strip_suffix(" swatch") == Some(text.galley.text()))
        )));
        let blue = button_bounds(&output, "Blue swatch").unwrap();
        let (actions, _) = h.click(blue.center(), egui::PointerButton::Primary);
        assert!(matches!(
            actions.as_slice(),
            [Action::SetGroupColor(actual, Some(GroupColor::Blue))] if *actual == ids
        ));
        assert_eq!(h.view.selection_in_order(&h.items), ids);

        // The session worker publishes saved assignments with the shelf contents.
        h.items[0].group_color = Some(GroupColor::Blue);
        h.items[2].group_color = Some(GroupColor::Blue);
        h.click(egui::pos2(330.0, 330.0), egui::PointerButton::Secondary);
        assert_eq!(h.view.selection_in_order(&h.items), ids);
        h.choose("Selection");
        h.choose("Group color");
        assert!(
            matches!(
                h.choose("Clear color").as_slice(),
                [Action::SetGroupColor(actual, None)] if *actual == ids
            ),
            "clear color in {grouping:?}"
        );
    }
}

#[test]
fn alt_right_click_opens_a_quick_color_palette_for_the_existing_selection() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    let ids = vec![h.items[0].id, h.items[2].id];
    h.view.restore_selection(&[ids[1], ids[0]], Some(ids[1]));
    let unselected = h.item_pos(1);
    h.click_with_modifiers(
        unselected,
        egui::PointerButton::Secondary,
        egui::Modifiers::ALT,
    );
    h.frame(Vec::new());
    let (_, output) = h.frame(Vec::new());
    assert_eq!(h.view.selection_in_order(&h.items), ids);
    let buttons = output.platform_output.accesskit_update.as_ref().unwrap();
    let swatches = buttons
        .nodes
        .iter()
        .filter(|(_, node)| node.label().is_some_and(|label| label.ends_with(" swatch")))
        .count();
    assert_eq!(swatches, 7);
    let clear = buttons
        .nodes
        .iter()
        .find(|(_, node)| node.label().map(str::trim_end) == Some("Clear color"))
        .expect("missing Clear color action on the quick palette");
    assert!(clear.1.is_disabled(), "the selection has no group colors");
    for label in ["Selection", "Paste", "View"] {
        assert!(
            menu_text_bounds(&output, label).is_none(),
            "{label} was visible"
        );
    }
    // An asynchronous import can select another item while the palette is open.
    h.view.select(&h.items[1]);
    let blue = button_bounds(&output, "Blue swatch").unwrap();
    let (actions, _) = h.click(blue.center(), egui::PointerButton::Primary);
    assert!(matches!(
        actions.as_slice(),
        [Action::SetGroupColor(actual, Some(GroupColor::Blue))] if *actual == ids
    ));

    h.view.restore_selection(&ids, Some(ids[0]));
    h.click(unselected, egui::PointerButton::Secondary);
    h.menu_item("Selection");
    assert_eq!(h.view.selection_in_order(&h.items), vec![h.items[1].id]);
}

#[test]
fn quick_color_palette_clears_color_for_the_opening_selection() {
    let mut h = Harness::new();
    h.items[2].group_color = Some(GroupColor::Green);
    let ids = vec![h.items[0].id, h.items[2].id];
    h.view.restore_selection(&[ids[1], ids[0]], Some(ids[1]));
    h.click_with_modifiers(
        h.item_pos(1),
        egui::PointerButton::Secondary,
        egui::Modifiers::ALT,
    );
    h.view.select(&h.items[1]);
    assert!(matches!(
        h.choose("Clear color").as_slice(),
        [Action::SetGroupColor(actual, None)] if *actual == ids
    ));
}

#[test]
fn quick_color_palette_ignores_items_removed_since_opening() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();
    let first = h.items[0].id;
    h.view
        .restore_selection(&[first, h.items[2].id], Some(first));
    h.click_with_modifiers(
        h.item_pos(0),
        egui::PointerButton::Secondary,
        egui::Modifiers::ALT,
    );
    h.items.pop();
    h.frame(Vec::new());
    let (_, output) = h.frame(Vec::new());
    let blue = button_bounds(&output, "Blue swatch").unwrap();
    let (actions, _) = h.click(blue.center(), egui::PointerButton::Primary);
    assert!(matches!(
        actions.as_slice(),
        [Action::SetGroupColor(ids, Some(GroupColor::Blue))] if *ids == [first]
    ));
}

fn grouped_shelf(mode: ViewMode, grouping: ShelfGrouping) -> Harness {
    let mut h = Harness::new();
    if grouping == ShelfGrouping::Type {
        for index in [0, 2] {
            let link = format!("https://example.com/{index}");
            h.items[index] = Item::new(pantry_core::Content::text(link).unwrap());
        }
        h.view.restore(&h.items);
    } else {
        h.items[0].group_color = Some(GroupColor::Red);
        h.items[1].group_color = Some(GroupColor::Blue);
        h.items[2].group_color = Some(GroupColor::Red);
    }
    h.view.set_view_settings(ViewSettings {
        mode,
        grouping,
        square_size: 96.0,
        row_width: 160.0,
        ..Default::default()
    });
    h
}

#[test]
fn shift_released_after_the_button_in_the_same_frame_keeps_the_sort() {
    let mut h = Harness::new();
    h.frame(Vec::new());
    let source = h.item_pos(0);
    let target = h.item_pos(2);
    h.start_drag(source, target, egui::Modifiers::SHIFT);
    let (actions, _) = h.frame_with_modifiers(
        vec![egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::SHIFT,
        }],
        egui::Modifiers::NONE,
    );
    assert!(actions.iter().any(|a| matches!(a, Action::Reorder(_, _))));
}

#[test]
fn shift_drag_moves_every_selected_tile_visually() {
    let mut h = Harness::new();
    let ids = [h.items[0].id, h.items[2].id];
    h.view.restore_selection(&ids, Some(ids[0]));
    h.frame(Vec::new());
    let source = h.view.grid.rect(0., 0.).center();
    let target = source + egui::vec2(40., 20.);
    h.start_drag(source, target, egui::Modifiers::SHIFT);
    h.frame_with_modifiers(
        vec![egui::Event::PointerMoved(target)],
        egui::Modifiers::SHIFT,
    );
    for id in ids {
        let jar = &h.view.jars[&id];
        assert_eq!(jar.offset_x.value(h.time), 40.);
        assert_eq!(jar.offset_y.value(h.time), 20.);
    }
    assert_eq!(h.view.jars[&h.items[1].id].offset_x.value(h.time), 0.);
}

fn drag_color_group(
    mode: ViewMode,
    finish_with_shift: bool,
    change_selection: bool,
) -> (Vec<Uuid>, Vec<Action>) {
    let mut h = grouped_shelf(mode, ShelfGrouping::Color);
    let ids = vec![h.items[0].id, h.items[2].id];
    h.view.restore_selection(&[ids[1], ids[0]], Some(ids[1]));
    h.frame(Vec::new());
    h.frame(Vec::new());

    let layout = h.view.grouped_layout.as_ref().unwrap();
    let scroll = match mode {
        ViewMode::Squares => egui::vec2(0.0, h.view.rendered_scroll),
        ViewMode::Rows => egui::vec2(h.view.rendered_scroll, 0.0),
    };
    let source = layout.rect(2).center() - scroll;
    let target = layout.rect(1).center() - scroll;
    let shift = egui::Modifiers::SHIFT;
    h.start_drag(source, target, shift);
    let selected = if change_selection {
        let target_id = h.items[1].id;
        h.view.restore_selection(&[target_id], Some(target_id));
        vec![target_id]
    } else {
        ids.clone()
    };
    let modifiers = if finish_with_shift {
        shift
    } else {
        assert!(h.frame(Vec::new()).0.is_empty());
        egui::Modifiers::NONE
    };
    let actions = h.release_drag(target, modifiers);
    assert_eq!(h.view.selection_in_order(&h.items), selected);
    (ids, actions)
}

#[test]
fn shift_drag_assigns_the_target_color_to_selected_items_in_shelf_order() {
    for mode in [ViewMode::Squares, ViewMode::Rows] {
        let (ids, actions) = drag_color_group(mode, true, false);
        assert!(
            matches!(
                actions.as_slice(),
                [Action::SetGroupColor(actual, Some(GroupColor::Blue))] if *actual == ids
            ),
            "The drop in {mode:?} should assign Blue once, in shelf order."
        );
    }
}

#[test]
fn releasing_shift_cancels_the_group_move() {
    for mode in [ViewMode::Squares, ViewMode::Rows] {
        let (_, actions) = drag_color_group(mode, false, false);
        assert!(actions.is_empty(), "The drop in {mode:?} was canceled.");
    }
}

#[test]
fn shift_drag_keeps_the_items_selected_when_it_started() {
    let (ids, actions) = drag_color_group(ViewMode::Squares, true, true);
    assert!(matches!(
        actions.as_slice(),
        [Action::SetGroupColor(actual, Some(GroupColor::Blue))] if *actual == ids
    ));
}

#[test]
fn dragging_a_group_header_reorders_the_whole_group() {
    use ItemKind::{File, Folder, Image, Link, Text};

    for mode in [ViewMode::Squares, ViewMode::Rows] {
        for grouping in [ShelfGrouping::Color, ShelfGrouping::Type] {
            let mut h = grouped_shelf(mode, grouping);
            h.frame(Vec::new());
            h.frame(Vec::new());
            let layout = h.view.grouped_layout.as_ref().unwrap();
            assert_eq!(layout.order, [0, 2, 1]);
            let source = layout.sections[0].header_rect().center();
            let target = layout.sections[1].header_rect().center();
            assert_eq!(h.view.rendered_scroll, 0.0);

            let mut expected = h.view.view_settings().group_order;
            match grouping {
                ShelfGrouping::Color => {
                    use GroupColor::{Blue, Green, Orange, Pink, Red, Violet, Yellow};
                    expected.colors = [Orange, Yellow, Green, Blue, Red, Violet, Pink];
                }
                ShelfGrouping::Type => expected.types = [Image, File, Folder, Text, Link],
                ShelfGrouping::Flat => unreachable!(),
            }
            h.start_drag(source, target, egui::Modifiers::NONE);
            let actions = h.release_drag(target, egui::Modifiers::NONE);
            assert!(actions.is_empty(), "{grouping:?}, {mode:?}");
            assert_eq!(
                h.view.view_settings().group_order,
                expected,
                "{grouping:?}, {mode:?}"
            );
            h.frame(Vec::new());
            assert_eq!(h.view.grouped_layout.as_ref().unwrap().order, [1, 0, 2]);
        }
    }
}

#[test]
fn dragging_the_uncolored_header_can_move_it_before_and_after_a_color() {
    for mode in [ViewMode::Squares, ViewMode::Rows] {
        let mut h = grouped_shelf(mode, ShelfGrouping::Color);
        h.items[0].group_color = Some(GroupColor::Pink);
        h.items[1].group_color = None;
        h.items[2].group_color = Some(GroupColor::Pink);
        let stored_items = |h: &Harness| {
            h.items
                .iter()
                .map(|item| (item.id, item.group_color))
                .collect::<Vec<_>>()
        };
        let original = stored_items(&h);
        let original_order = h.view.view_settings().group_order;
        h.frame(Vec::new());
        h.frame(Vec::new());
        assert_eq!(h.view.grouped_layout.as_ref().unwrap().order, [0, 2, 1]);

        for (from, to, order, index) in [(1, 0, [1, 0, 2], 6), (0, 1, [0, 2, 1], 7)] {
            let layout = h.view.grouped_layout.as_ref().unwrap();
            let source = layout.sections[from].header_rect().center();
            let target = layout.sections[to].header_rect().center();
            assert_eq!(h.view.rendered_scroll, 0.0);
            h.start_drag(source, target, egui::Modifiers::NONE);
            assert!(
                h.release_drag(target, egui::Modifiers::NONE).is_empty(),
                "Header moves in {mode:?} should leave card membership alone."
            );
            h.frame(Vec::new());
            assert_eq!(
                h.view.grouped_layout.as_ref().unwrap().order,
                order,
                "{mode:?}"
            );
            assert_eq!(h.view.view_settings().group_order.uncolored_index, index);
            assert_eq!(stored_items(&h), original);
        }
        assert_eq!(h.view.view_settings().group_order, original_order);
    }
}

#[test]
fn view_menu_changes_mode_and_respects_disabled_modes() {
    for allow_rows in [false, true] {
        let mut h = Harness::new();
        h.view.set_behavior(BehaviorSettings {
            allow_rows,
            ..h.view.behavior
        });
        h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
        h.choose("View");
        h.choose("Rows");
        assert_eq!(
            h.view.view_settings().mode,
            if allow_rows {
                ViewMode::Rows
            } else {
                ViewMode::Squares
            }
        );
    }
}

#[test]
fn view_menu_toggles_shelf_header_in_both_modes() {
    for mode in [ViewMode::Squares, ViewMode::Rows] {
        let mut h = Harness::new();
        let settings = ViewSettings {
            mode,
            square_size: 96.0,
            row_width: 224.0,
            ..Default::default()
        };
        h.view.set_view_settings(settings);
        h.frame(Vec::new());

        h.click(h.item_pos(0), egui::PointerButton::Secondary);
        h.choose("View");
        h.choose("Hide shelf header");
        assert_eq!(
            h.view.view_settings(),
            ViewSettings {
                hide_shelf_name: true,
                ..settings
            }
        );

        h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
        h.choose("View");
        h.choose("Show shelf header");
        assert_eq!(h.view.view_settings(), settings);
    }
}

#[test]
fn view_menu_hides_shows_and_moves_the_close_button() {
    let mut h = Harness::new();
    h.ctx.enable_accesskit();

    for (choice, left_of_center) in [
        ("Hidden", None),
        ("Left", Some(true)),
        ("Right", Some(false)),
    ] {
        h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
        h.choose("View");
        h.choose("Close button");
        assert!(h.choose(choice).is_empty());
        let (_, output) = h.frame(Vec::new());
        assert_eq!(
            close_button_bounds(&output).map(|bounds| bounds.center().x < h.size.x / 2.0),
            left_of_center,
        );
    }
}

#[test]
fn undo_is_disabled_until_committed_history_is_available() {
    for available in [false, true] {
        let mut h = Harness::new();
        h.view.set_history_availability(available, false);
        h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
        let actions = h.choose("Undo");
        assert_eq!(
            actions.iter().any(|action| matches!(action, Action::Undo)),
            available
        );
    }
}

#[test]
fn item_menu_copy_keeps_its_target_when_an_import_changes_selection() {
    let mut h = Harness::new();
    h.click(h.item_pos(0), egui::PointerButton::Secondary);
    h.view.select(&h.items[2]);
    let actions = h.choose("Copy item");
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::Copy(id) if *id == h.items[0].id))
    );
}

#[test]
fn shelf_menu_hides_delete_only_for_main_shelf() {
    for name in ["Main Shelf", "main shelf", "Main Shelf 2"] {
        for item_menu in [false, true] {
            let mut h = Harness::new();
            h.name = name.into();
            let position = if item_menu {
                h.item_pos(0)
            } else {
                egui::pos2(30.0, 240.0)
            };
            h.click(position, egui::PointerButton::Secondary);
            // Native typefaces can push the last command below the scroll area.
            let new = h.menu_item("New shelf");
            scroll_to_last_command(&mut h, new);
            h.menu_item("Hide shelf");
            let (_, output) = h.frame(Vec::new());
            let delete_present = output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Delete this shelf")
            });
            assert_eq!(
                delete_present,
                name != "Main Shelf",
                "{name}, item menu: {item_menu}"
            );
        }
    }
}

#[test]
fn deleting_a_shelf_requires_confirmation_and_cancel_keeps_it() {
    let mut h = Harness::new();
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    let actions = h.choose("Delete this shelf");
    assert!(
        actions.is_empty(),
        "Opening confirmation must not delete anything"
    );
    h.menu_item("Delete this shelf?");
    assert!(h.choose("Cancel").is_empty());
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    assert!(h.choose("Delete this shelf").is_empty());
    let actions = h.choose("Delete shelf");
    assert_eq!(
        actions.len(),
        1,
        "Confirmation must issue exactly one deletion"
    );
    assert!(matches!(actions[0], Action::DeletePantry));
    assert!(h.frame(Vec::new()).0.is_empty(), "Deletion must not repeat");
}

#[test]
fn deletion_modal_blocks_item_removal_and_escape_cancels() {
    let mut h = Harness::new();
    h.view.select(&h.items[0]);
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    h.choose("Delete this shelf");
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    assert!(h.frame(vec![key(egui::Key::Delete)]).0.is_empty());
    assert!(h.frame(vec![key(egui::Key::Escape)]).0.is_empty());
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    assert!(!h.choose("Remove from shelf").is_empty());
}

#[test]
fn small_deletion_modal_keeps_both_actions_accessible() {
    let mut h = Harness::new();
    h.click(egui::pos2(30.0, 240.0), egui::PointerButton::Secondary);
    h.choose("Delete this shelf");
    h.size = egui::vec2(200.0, 200.0);
    h.frame(Vec::new());
    for label in ["Cancel", "Delete shelf"] {
        let pos = h.menu_item(label);
        assert!(
            Rect::from_min_size(Pos2::ZERO, h.size).contains(pos),
            "{label} must remain visible"
        );
        let (_, output) = h.frame(Vec::new());
        let text_rect = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.text() == label => {
                    Some(Rect::from_min_size(shape.pos, shape.galley.size()))
                }
                _ => None,
            })
            .unwrap();
        assert!(
            Rect::from_min_size(Pos2::ZERO, h.size).contains_rect(text_rect),
            "{label} must not be clipped"
        );
    }
    assert!(h.choose("Cancel").is_empty());
}

fn scroll_to_last_command(h: &mut Harness, first_row: Pos2) {
    h.frame(vec![
        egui::Event::PointerMoved(first_row),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    for _ in 0..6 {
        h.frame(Vec::new());
    }
}
