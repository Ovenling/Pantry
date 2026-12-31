//! Preview downsampling with premultiplied alpha.
use egui::{Color32, ColorImage};
use image::{RgbaImage, imageops::FilterType};

// Filter premultiplied pixels so transparent edges cannot acquire a dark
// fringe. Preview filtering runs on the preview worker, not the render thread.
pub(crate) fn filtered(source: &ColorImage, width: u32) -> ColorImage {
    resize(source, dimensions(source, width as f32))
}
fn dimensions(source: &ColorImage, width: f32) -> [usize; 2] {
    let factor = (width.max(1.0) / source.size[0] as f32).min(1.0);
    source
        .size
        .map(|n| (n as f32 * factor).round().max(1.0) as usize)
}
fn resize(source: &ColorImage, size: [usize; 2]) -> ColorImage {
    if source.size == size {
        return source.clone();
    }
    let rgba = RgbaImage::from_raw(
        source.size[0] as u32,
        source.size[1] as u32,
        source.pixels.iter().flat_map(|p| p.to_array()).collect(),
    )
    .expect("valid preview dimensions");
    let resized =
        image::imageops::resize(&rgba, size[0] as u32, size[1] as u32, FilterType::Lanczos3);
    let pixels = resized
        .pixels()
        .map(|p| {
            let [r, g, b, a] = p.0;
            Color32::from_rgba_premultiplied(r.min(a), g.min(a), b.min(a), a)
        })
        .collect();
    ColorImage::new(size, pixels)
}
