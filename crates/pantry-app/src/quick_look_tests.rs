use super::*;
use egui::{Event, Pos2, Rect, accesskit};

struct Harness {
    ctx: Context,
    dialog: Dialog,
    size: Vec2,
    closed: bool,
}

impl Harness {
    fn new(content: Content) -> Self {
        let ctx = Context::default();
        pantry_ui::configure(&ctx).unwrap();
        ctx.enable_accesskit();
        let loader = Loader::start(Arc::new(|| {})).unwrap();
        Self {
            ctx,
            dialog: Dialog::new(&Item::new(content), &loader),
            size: vec2(640.0, 400.0),
            closed: false,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| {
            self.closed |= self.dialog.show(ui.ctx(), pantry_ui::Theme::Darcula);
        });
        output.textures_delta.clear();
        output
    }

    fn settle(&mut self) -> egui::FullOutput {
        self.frame(vec![]);
        self.frame(vec![])
    }

    fn press(&mut self, key: Key) {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
}

#[test]
fn page_controls_fit_at_minimum_size_and_preserve_utf8_across_the_break() {
    let first = "a ".repeat(PAGE_BYTES / 2 - 1) + "x";
    let second = "€ last line";
    let mut h = Harness::new(Content::Text(format!("{first}{second}").into()));
    h.settle();
    h.size = Vec2::splat(200.0);
    let tree = h.settle().platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.value() == Some(first.as_str()))
    );
    let button = |name: &str| {
        let (id, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == accesskit::Role::Button && n.label() == Some(name))
            .unwrap();
        let r = node.bounds().unwrap();
        assert!(r.x0 >= 0.0 && r.x1 <= 200.0, "{name}: {r:?}");
        assert!(r.y0 >= 0.0 && r.y1 <= 200.0, "{name}: {r:?}");
        (*id, node.is_disabled())
    };
    assert_eq!(button("Close Quick Look"), (tree.focus, false));
    assert!(button("Previous page").1);
    let (next, disabled) = button("Next page");
    assert!(!disabled);
    h.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: next,
            data: None,
        },
    )]);
    let tree = h.settle().platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(second)));
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| { n.label() == Some("Previous page") && !n.is_disabled() })
    );
    h.press(Key::ArrowLeft);
    assert_eq!(h.dialog.details.as_ref().unwrap().current_text(), first);
    h.press(Key::ArrowRight);
    assert_eq!(h.dialog.details.as_ref().unwrap().current_text(), second);
    assert!(!h.closed);
    h.press(Key::Space);
    assert!(h.closed);
}

#[test]
fn keyboard_scroll_moves_text_without_dismissing_the_preview() {
    let text = "A short line\n".repeat(60);
    let mut h = Harness::new(Content::Text(text.clone().into()));
    let top = |h: &mut Harness| {
        let tree = h.settle().platform_output.accesskit_update.unwrap();
        tree.nodes
            .iter()
            .find(|(_, n)| n.value() == Some(text.as_str()))
            .unwrap()
            .1
            .bounds()
            .unwrap()
            .y0
    };
    h.ctx
        .all_styles_mut(|s| s.scroll_animation = egui::style::ScrollAnimation::none());
    let start = top(&mut h);
    h.press(Key::ArrowDown);
    let line = top(&mut h);
    h.press(Key::PageDown);
    let down = top(&mut h);
    assert!(start > line && line > down, "{start} {line} {down}");
    h.press(Key::PageUp);
    h.press(Key::ArrowUp);
    assert_eq!(top(&mut h), start);
    assert!(!h.closed);
}

#[test]
fn titles_and_details_keep_distinct_roles() {
    let link = "https://name:pass@example.org:8080/folder?a=b";
    let h = Harness::new(Content::text(link).unwrap());
    assert_eq!(h.dialog.title, "example.org:8080");
    assert_eq!(h.dialog.details.unwrap().current_text(), link);
    let h = Harness::new(Content::text("  #ed713f\n").unwrap());
    assert!(matches!(h.dialog.visual, Visual::Swatch(_)));
    assert_eq!(h.dialog.details.unwrap().current_text(), "  #ed713f\n");
    let h = Harness::new(Content::TextFile {
        text: "#ed713f".into(),
        extension: "css".parse().unwrap(),
    });
    assert!(matches!(h.dialog.visual, Visual::Text));
    assert_eq!(h.dialog.title, "text.css");
}

#[test]
fn image_keeps_its_edges_and_aspect_ratio_after_loading_and_resizing() {
    let mut h = Harness::new(Content::LinkedImage {
        format: pantry_core::ImageFormat::Png,
        bytes: Arc::from([]),
        source: format!("https://example.org/{}", "path/".repeat(80)).into(),
    });
    // Hold the loading state until the dialog has been laid out.
    let (_sender, receiver) = mpsc::channel();
    h.dialog.visual = Visual::Loading(receiver);
    h.settle();
    let texture = h.ctx.load_texture(
        "test-image",
        egui::ColorImage::filled([1200, 660], Color32::WHITE),
        egui::TextureOptions::LINEAR,
    );
    let id = texture.id();
    h.dialog.visual = Visual::Image(texture);
    for size in [h.size, Vec2::splat(200.0), vec2(420.0, 720.0)] {
        h.size = size;
        // Check the first visible frame, before any further input or repaint.
        let output = h.frame(vec![]);
        let image = output
            .shapes
            .iter()
            .find(|s| s.shape.texture_id() == id)
            .expect("preview texture was not painted");
        let egui::Shape::Rect(shape) = &image.shape else {
            panic!("expected a textured rectangle");
        };
        let rect = shape.rect;
        assert!(
            (rect.center().x - size.x / 2.0).abs() <= 1.0,
            "{rect:?} in {size:?}"
        );
        assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(rect));
        assert!(image.clip_rect.contains_rect(rect));
        assert!((rect.height() - rect.width() * 660.0 / 1200.0).abs() < 1.0);
        assert_eq!(
            shape.brush.as_ref().unwrap().uv,
            Rect::from_min_size(Pos2::ZERO, Vec2::ONE)
        );
    }
    assert!(!h.closed);
    h.press(Key::Escape);
    assert!(h.closed);
}
