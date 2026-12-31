//! Display-only CSS swatches and aspect-preserving thumbnail crops.
use egui::{Color32, Rect, Vec2};
use pantry_core::Content;

/// Parse the complete payload, not the shortened first-line title. The original
/// text remains the transferable item, including its spelling and whitespace.
pub fn swatch(content: &Content) -> Option<Color32> {
    let Content::Text(text) = content else {
        return None;
    };
    let rgba = color::parse_color(text)
        .ok()?
        .to_alpha_color::<color::Srgb>();
    if !rgba.components.iter().all(|c| c.is_finite()) {
        return None;
    }
    let rgba = rgba.to_rgba8();
    Some(Color32::from_rgba_unmultiplied(
        rgba.r, rgba.g, rgba.b, rgba.a,
    ))
}

/// Center-crop the source to cover the target without stretching it.
pub(crate) fn cover_uv(source: Vec2, target: Vec2) -> Rect {
    let scale = (target.x / source.x).max(target.y / source.y);
    let visible = target / (source * scale);
    Rect::from_center_size(egui::pos2(0.5, 0.5), visible)
}

pub(crate) fn solid_uv() -> Rect {
    Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    #[test]
    fn css_formats_resolve_without_rewriting_the_payload() {
        for (value, expected) in [
            ("rebeccapurple", [102, 51, 153, 255]),
            ("  #f00\n", [255, 0, 0, 255]),
            ("#ff000080", [255, 0, 0, 128]),
            ("rgb(255, 0, 0)", [255, 0, 0, 255]),
            ("rgba(100% 0% 0% / 50%)", [255, 0, 0, 128]),
            ("hsl(0.5turn 100% 50%)", [0, 255, 255, 255]),
            ("hwb(120 0% 0%)", [0, 255, 0, 255]),
            ("lab(100% 0 0)", [255, 255, 255, 255]),
            ("lch(0% 0 0)", [0, 0, 0, 255]),
            ("oklab(0% 0 0)", [0, 0, 0, 255]),
            ("oklch(0% 0 0)", [0, 0, 0, 255]),
            ("color(display-p3 1 0 0)", [255, 0, 0, 255]),
            ("color(srgb-linear 1 0 0)", [255, 0, 0, 255]),
            ("rgb(none 0 255)", [0, 0, 255, 255]),
            ("transparent", [0, 0, 0, 0]),
        ] {
            let content = Content::text(value).unwrap();
            assert_eq!(
                swatch(&content).unwrap().to_srgba_unmultiplied(),
                expected,
                "{value}"
            );
            let Content::Text(original) = content else {
                unreachable!()
            };
            assert_eq!(&*original, value);
        }
    }

    #[test]
    fn prose_invalid_and_context_dependent_values_remain_plain_text() {
        for value in [
            "red apples",
            "red\nshopping list",
            "#ff0000;",
            "ff0000",
            "#12",
            "rgb(255 0)",
            "hsv(0 100% 100%)",
            "currentColor",
            "var(--brand)",
            "color-mix(in srgb, red, blue)",
            "https://example.org/red",
        ] {
            assert!(swatch(&Content::text(value).unwrap()).is_none(), "{value}");
        }
        assert!(
            swatch(&Content::Reference {
                path: "red".into(),
                directory: false
            })
            .is_none()
        );
    }

    #[test]
    fn crops_cover_target_and_preserve_aspect_for_wide_tall_and_square_images() {
        let target = Vec2::splat(128.0);
        for source in [
            egui::vec2(800.0, 200.0),
            egui::vec2(200.0, 800.0),
            Vec2::splat(256.0),
        ] {
            let uv = cover_uv(source, target);
            assert_eq!(uv.center(), egui::pos2(0.5, 0.5));
            assert!(Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)).contains_rect(uv));
            assert!((uv.width().max(uv.height()) - 1.0).abs() < 0.0001);
            let cropped = source * uv.size();
            assert!((cropped.x / cropped.y - target.x / target.y).abs() < 0.0001);
        }
    }
}
