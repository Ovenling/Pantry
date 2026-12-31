use super::*;
use egui::{Event, Key, Modifiers, accesskit::Role};

struct Harness {
    context: egui::Context,
    dialog: Dialog,
    size: egui::Vec2,
}

impl Harness {
    fn new(directory: bool) -> Self {
        Self::sized(directory, egui::vec2(630.0, 392.0))
    }

    fn sized(directory: bool, size: egui::Vec2) -> Self {
        let context = egui::Context::default();
        pantry_ui::configure(&context).unwrap();
        context.enable_accesskit();
        let item = Item::new(Content::Reference {
            path: "/tmp/missing/image-2.png".into(),
            directory,
        });
        let dialog = Dialog::locate(&item, std::sync::Arc::new(|| {})).unwrap();
        let mut harness = Self {
            context,
            dialog,
            size,
        };
        harness.frame(vec![]);
        harness
    }

    fn frame(&mut self, events: Vec<Event>) -> (egui::FullOutput, Option<DialogCommand>) {
        let mut command = None;
        let mut output = self.context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            },
            |ui| command = self.dialog.show(ui.ctx(), pantry_ui::Theme::Darcula).1,
        );
        output.textures_delta.clear();
        (output, command)
    }
}

#[test]
fn locate_focused_browse_is_visible_when_opened_or_resized_to_the_minimum() {
    for size in [egui::vec2(200.0, 200.0), egui::vec2(630.0, 392.0)] {
        let mut h = Harness::sized(false, size);
        h.frame(vec![]);
        h.size = egui::vec2(200.0, 200.0);
        for _ in 0..3 {
            h.frame(vec![]);
        }
        let (output, _) = h.frame(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let (id, browse) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some("Browse…"))
            .unwrap();
        assert_eq!(tree.focus, *id);
        let bounds = browse.bounds().unwrap();
        let bounds = egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        );
        let visible = output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Rect(rect)
                if rect.rect == bounds && clipped.clip_rect.contains_rect(bounds))
        });
        assert!(
            visible,
            "focused Browse is outside its scroll area's visible clip: {bounds:?}"
        );
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn locate_initially_focuses_browse_and_keyboard_entry_submits_the_exact_path() {
    for directory in [false, true] {
        let mut h = Harness::new(directory);
        let (output, _) = h.frame(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let browse = tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some("Browse…"))
            .unwrap();
        assert_eq!(
            tree.focus, browse.0,
            "Browse should be the initial keyboard action"
        );
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.role() == Role::Button && node.label() == Some("Replace") && node.is_disabled()
        }));

        // Shift+Tab from Browse reaches the preceding path input. Focus must
        // not be reclaimed on subsequent frames while the user types.
        h.frame(vec![key(Key::Tab, Modifiers::SHIFT)]);
        let path = "/tmp/replacement with spaces/./image-2.png";
        h.frame(vec![Event::Text(path.into())]);
        let (_, command) = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
        let Some(DialogCommand::Relink { id, path: chosen }) = command else {
            panic!("keyboard entry did not submit a replacement");
        };
        let Body::Locate {
            id: original_id, ..
        } = h.dialog.body
        else {
            unreachable!()
        };
        assert_eq!(id, original_id);
        assert_eq!(chosen.as_os_str(), std::ffi::OsStr::new(path));
    }
}

#[test]
fn locate_pending_save_disables_resubmission_and_recovers_focus_after_failure() {
    let mut h = Harness::new(false);
    if let Body::Locate { text, .. } = &mut h.dialog.body {
        *text = "/tmp/replacement.png".into();
    }
    let (sender, receiver) = mpsc::channel();
    h.dialog.pending(receiver);
    let (output, command) = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(command.is_none());
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.role() == Role::Button && node.label() == Some("Replace") && node.is_disabled()
    }));
    sender
        .send(Err("Could not save the new reference.".into()))
        .unwrap();
    assert!(h.dialog.poll().unwrap().is_err());
    let (output, _) = h.frame(vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let browse = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some("Browse…"))
        .unwrap();
    assert_eq!(tree.focus, browse.0);
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.role() == Role::Button && node.label() == Some("Replace") && !node.is_disabled()
    }));
}

#[test]
fn locate_long_paths_and_errors_keep_the_footer_inside_the_minimum_window() {
    let mut h = Harness::new(false);
    h.size = egui::vec2(200.0, 200.0);
    if let Body::Locate { original, .. } = &mut h.dialog.body {
        *original = PathBuf::from(format!("/tmp/{}/image-2.png", "long-directory/".repeat(12)));
    }
    h.dialog.fail(
        "The replacement could not be read. Choose another file or enter a different path."
            .repeat(3),
    );
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let (output, _) = h.frame(vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    for label in ["Cancel", "Replace"] {
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(
            bounds.x0 >= 0.0 && bounds.x1 <= 200.0,
            "{label}: {bounds:?}"
        );
        assert!(
            bounds.y0 >= 0.0 && bounds.y1 <= 200.0,
            "{label}: {bounds:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn locate_preserves_a_chosen_native_path_until_the_display_text_is_edited() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    for edit in [false, true] {
        let mut h = Harness::new(false);
        let native = PathBuf::from(std::ffi::OsString::from_vec(
            b"/tmp/image-\xff.png".to_vec(),
        ));
        if let Body::Locate { text, chosen, .. } = &mut h.dialog.body {
            *text = native.to_string_lossy().into_owned();
            *chosen = Some(native);
        }
        h.frame(vec![]);
        if edit {
            h.frame(vec![key(Key::Tab, Modifiers::SHIFT)]);
            h.frame(vec![key(Key::A, Modifiers::COMMAND)]);
            h.frame(vec![Event::Text("/tmp/manual.png".into())]);
        }
        let (output, _) = h.frame(vec![]);
        let target = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some("Replace"))
            .unwrap()
            .0;
        let (_, command) = h.frame(vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: target,
                data: None,
            },
        )]);
        let Some(DialogCommand::Relink { path, .. }) = command else {
            panic!("selected replacement was not submitted");
        };
        assert_eq!(
            path.as_os_str().as_bytes(),
            if edit {
                b"/tmp/manual.png".as_slice()
            } else {
                b"/tmp/image-\xff.png".as_slice()
            }
        );
    }
}
