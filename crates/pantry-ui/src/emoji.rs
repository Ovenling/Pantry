//! Whole-sequence Twemoji artwork, rasterized only on the preview worker.
use egui::ColorImage;
use pantry_core::Content;
use resvg::{tiny_skia, usvg};

pub(crate) fn preview(content: &Content, edge: u32) -> Option<ColorImage> {
    let emoji = crate::labels::single_emoji(content)?;
    let svg = crate::twemoji::svg(emoji.as_str())?;
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(&svg, &options).ok()?;
    let edge = edge.clamp(1, 512);
    let mut pixmap = tiny_skia::Pixmap::new(edge, edge)?;
    let size = tree.size();
    let scale = edge as f32 / size.width().max(size.height());
    let x = (edge as f32 - size.width() * scale) / 2.0;
    let y = (edge as f32 - size.height() * scale) / 2.0;
    let transform = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, x, y);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(ColorImage::from_rgba_premultiplied(
        [edge as usize; 2],
        pixmap.data(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_sequences_render_at_preview_size_without_system_fonts() {
        for text in ["  🍞\n", "👍🏽", "👩🏽‍💻", "🇷🇸", "1️⃣", "❤️", "👨‍👩‍👧‍👦", "🏳️‍🌈"]
        {
            let content = Content::text(text).unwrap();
            let image = preview(&content, 128).unwrap_or_else(|| panic!("Cannot render {text}"));
            assert_eq!(image.size, [128; 2]);
            assert!(image.pixels.iter().any(|p| p.a() == 0), "{text}");
            assert!(
                image.pixels.iter().any(|p| p.a() > 100
                    && p.r().max(p.g()).max(p.b()) - p.r().min(p.g()).min(p.b()) > 50),
                "{text}"
            );
            assert!(matches!(content, Content::Text(original) if original.as_ref() == text));
        }
    }

    #[test]
    fn previews_stay_bounded_and_leave_other_text_alone() {
        let item = pantry_core::Item::new(Content::text("🍞").unwrap());
        assert_eq!(crate::labels::Label::new(&item).primary, "bread");
        assert_eq!(preview(&item.content, u32::MAX).unwrap().size, [512; 2]);
        for text in ["plain text", "😀😀", "👩‍", "❤\u{fe0e}"] {
            assert!(
                preview(&Content::text(text).unwrap(), 128).is_none(),
                "{text}"
            );
        }
    }
}
