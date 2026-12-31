//! Optional visual copies made on the preview worker, never used for transfers.
use image::ImageDecoder;
use pantry_core::{Content, MAX_IMAGE_BYTES};
use std::io::{Cursor, Read};

const EDGE: u32 = 512;
const QUICK_LOOK_EDGE: u32 = 1600;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

pub fn thumbnail(content: &Content) -> Option<egui::ColorImage> {
    if let Content::Link(link) = content {
        return crate::favicon::thumbnail(link);
    }
    if let Content::Reference {
        path,
        directory: false,
    } = content
        && crate::special_preview::supports(path)
    {
        return crate::special_preview::thumbnail(path);
    }
    let decoded = raster_from_item(content)?;
    Some(square_thumbnail(&decoded))
}

// Read the center square directly from the decoded pixels. An owned crop
// can be almost as large as the original, even for a 512px thumbnail.
fn square_thumbnail(decoded: &image::DynamicImage) -> egui::ColorImage {
    use image::{DynamicImage, GenericImageView};
    let (width, height) = decoded.dimensions();
    let side = width.min(height);
    let edge = EDGE.min(side);
    let (x, y) = ((width - side) / 2, (height - side) / 2);
    // Preserve the original sample depth through the box filter.
    macro_rules! shrink {
        ($pixels:expr) => {
            DynamicImage::from(image::imageops::thumbnail(
                &*$pixels.view(x, y, side, side),
                edge,
                edge,
            ))
        };
    }
    let thumb = match decoded {
        DynamicImage::ImageRgb8(pixels) => shrink!(pixels),
        DynamicImage::ImageRgba8(pixels) => shrink!(pixels),
        DynamicImage::ImageLuma8(pixels) => shrink!(pixels),
        DynamicImage::ImageLumaA8(pixels) => shrink!(pixels),
        DynamicImage::ImageRgb16(pixels) => shrink!(pixels),
        DynamicImage::ImageRgba16(pixels) => shrink!(pixels),
        DynamicImage::ImageLuma16(pixels) => shrink!(pixels),
        DynamicImage::ImageLumaA16(pixels) => shrink!(pixels),
        _ => decoded.crop_imm(x, y, side, side).thumbnail(edge, edge),
    };
    to_color_image(thumb)
}

#[derive(Default)]
pub(crate) struct QuickLook {
    pub image: Option<egui::ColorImage>,
    /// Oriented raster dimensions before scaling, never the size of a generated thumbnail.
    pub dimensions: Option<[u32; 2]>,
    pub file_size: Option<u64>,
    pub file_icon: Option<egui::ColorImage>,
    pub missing_reference: bool,
}

pub(crate) fn quick_look(content: &Content) -> QuickLook {
    let mut preview = QuickLook::default();
    if matches!(content, Content::Text(_)) {
        preview.image = pantry_ui::emoji_preview(content, EDGE);
        return preview;
    }
    if let Content::Reference { path, directory } = content {
        match std::fs::metadata(path) {
            Ok(metadata) if *directory && metadata.is_dir() => {}
            Ok(metadata) if !*directory && metadata.is_file() => {
                preview.file_size = Some(metadata.len());
            }
            _ => {
                preview.missing_reference = true;
                return preview;
            }
        }
    }
    if let Content::Reference {
        path,
        directory: false,
    } = content
        && crate::special_preview::supports(path)
    {
        preview.image = crate::special_preview::thumbnail(path);
    } else if let Some(image) = raster_from_item(content) {
        preview.dimensions = Some([image.width(), image.height()]);
        let width = QUICK_LOOK_EDGE.min(image.width());
        let height = QUICK_LOOK_EDGE.min(image.height());
        preview.image = Some(to_color_image(image.thumbnail(width, height)));
    }
    if preview.image.is_none() && matches!(content, Content::Reference { .. }) {
        preview.file_icon = crate::file_icons::thumbnail(content);
    }
    preview
}

fn raster_from_item(content: &Content) -> Option<image::DynamicImage> {
    let owned;
    let bytes = match content {
        Content::Png(bytes)
        | Content::Jpeg(bytes)
        | Content::Webp(bytes)
        | Content::Jxl(bytes)
        | Content::Avif(bytes)
        | Content::LinkedImage { bytes, .. } => bytes.as_ref(),
        Content::Reference {
            path,
            directory: false,
        } => {
            // A reference remains usable even if its preview is unsupported or cannot be read.
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                // A reference can be replaced by a FIFO after import. Open it
                // without blocking, then reject non-regular files using the fd.
                options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
            }
            let mut file = options.open(path).ok()?;
            let metadata = file.metadata().ok()?;
            if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES as u64 {
                return None;
            }
            let mut header = [0; 256];
            let count = file.read(&mut header).ok()?;
            let header = &header[..count];
            // AVIF detection needs the entire file type box, including compatible brands.
            let incomplete_file_type = match header {
                [a, b, c, d, b'f', b't', b'y', b'p', ..] => {
                    let size = u32::from_be_bytes([*a, *b, *c, *d]);
                    size == 1 || size as usize > count
                }
                _ => false,
            };
            if !incomplete_file_type
                && !pantry_transfer::is_jpeg_xl(header)
                && !pantry_transfer::is_avif(header)
                && image::guess_format(header).is_err()
            {
                return None;
            }
            owned = {
                let mut bytes = header.to_vec();
                file.take((MAX_IMAGE_BYTES + 1 - header.len()) as u64)
                    .read_to_end(&mut bytes)
                    .ok()?;
                bytes
            };
            &owned
        }
        _ => return None,
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    decode_raster(bytes)
}

fn to_color_image(image: image::DynamicImage) -> egui::ColorImage {
    let size = [image.width() as usize, image.height() as usize];
    if let Some(rgb) = image.as_rgb8() {
        return egui::ColorImage::from_rgb(size, rgb);
    }
    if let Some(gray) = image.as_luma8() {
        return egui::ColorImage::from_gray(size, gray);
    }
    let rgba = image.into_rgba8();
    egui::ColorImage::from_rgba_unmultiplied(size, &rgba)
}

fn decode_raster(bytes: &[u8]) -> Option<image::DynamicImage> {
    if pantry_transfer::is_jpeg_xl(bytes) {
        return pantry_transfer::decode_jpeg_xl(bytes).ok();
    }
    if pantry_transfer::is_avif(bytes) {
        return pantry_transfer::decode_avif(bytes).ok();
    }
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
            | image::ImageFormat::Ico
            | image::ImageFormat::Bmp
    ) {
        return None;
    }
    let reader = || image::ImageReader::with_format(Cursor::new(bytes), format);
    let (width, height) = reader().into_dimensions().ok()?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let mut reader = reader();
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    // Match ImageReader::decode's decoded-buffer reservation when taking over
    // decoding to read orientation. Decoder-specific limits remain in force.
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    Some(decoded)
}

pub(crate) fn thumbnail_with_info(
    content: &Content,
    compact: bool,
    edge: u32,
    audio_width: u32,
) -> Option<(egui::ColorImage, bool)> {
    if matches!(content, Content::Text(_)) {
        return pantry_ui::emoji_preview(content, edge).map(|image| (image, false));
    }
    if let Content::Reference {
        path,
        directory: false,
    } = content
        && crate::audio::is_audio(path)
    {
        return crate::audio::thumbnail(path, compact, edge, audio_width)
            .or_else(|| crate::file_icons::thumbnail(content).map(|image| (image, false)));
    }
    if let Content::Reference {
        path,
        directory: false,
    } = content
        && crate::special_preview::supports(path)
    {
        return crate::special_preview::thumbnail_with_edge(path, edge)
            .or_else(|| crate::file_icons::thumbnail(content))
            .map(|image| (image, false));
    }
    thumbnail(content)
        .or_else(|| crate::file_icons::thumbnail(content))
        .map(|image| (image, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    const QUADRANTS: [[u8; 3]; 4] = [[230, 20, 30], [20, 180, 40], [30, 50, 220], [230, 180, 20]];

    #[test]
    fn borrowed_center_crop_matches_full_copy_at_native_depth() {
        let rgba = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(551, 521, |x, y| {
            image::Rgba([x as u8, y as u8, (x ^ y) as u8, (x + y) as u8])
        }));
        for source in [
            image::DynamicImage::ImageRgb8(rgba.to_rgb8()),
            image::DynamicImage::ImageLuma8(rgba.to_luma8()),
            image::DynamicImage::ImageLumaA16(rgba.to_luma_alpha16()),
            image::DynamicImage::ImageRgba16(rgba.to_rgba16()),
            rgba,
        ] {
            let expected = source
                .crop_imm(15, 0, 521, 521)
                .thumbnail(EDGE, EDGE)
                .into_rgba8();
            assert_eq!(
                square_thumbnail(&source),
                egui::ColorImage::from_rgba_unmultiplied([EDGE as usize; 2], &expected)
            );
        }
    }

    #[test]
    fn quick_look_keeps_both_edges_of_a_wide_image() {
        let source = image::RgbImage::from_fn(3200, 400, |x, _| {
            image::Rgb(if x < 300 { QUADRANTS[0] } else { QUADRANTS[1] })
        });
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(source.as_raw(), 3200, 400, image::ExtendedColorType::Rgb8)
            .unwrap();
        let content = Content::Png(bytes.into());
        let result = quick_look(&content);
        assert_eq!(result.dimensions, Some([3200, 400]));
        assert_eq!(result.file_size, None);
        let preview = result.image.unwrap();
        assert_eq!(preview.size, [1600, 200]);
        assert_eq!(preview.pixels[0], egui::Color32::from_rgb(230, 20, 30));
        assert_eq!(preview.pixels[1599], egui::Color32::from_rgb(20, 180, 40));
    }

    #[test]
    fn quick_look_only_shows_icons_for_existing_references_without_a_preview() {
        let root = crate::storage::tests::Directory::new();
        let folder = quick_look(&Content::Reference {
            path: root.0.clone(),
            directory: true,
        });
        assert!(folder.file_icon.is_some() && folder.image.is_none());
        assert_eq!(folder.file_size, None);

        let path = root.0.join("note.txt");
        let file = Content::Reference {
            path: path.clone(),
            directory: false,
        };
        let missing = quick_look(&file);
        assert!(missing.missing_reference && missing.file_icon.is_none());
        assert_eq!(missing.file_size, None);

        std::fs::write(path, b"hello").unwrap();
        let existing = quick_look(&file);
        assert!(existing.file_icon.is_some() && existing.image.is_none());
        assert_eq!(existing.file_size, Some(5));
        assert_eq!(existing.dimensions, None);
    }

    #[test]
    fn jpeg_xl_previews_match_for_extensionless_files_and_owned_images() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let path = std::env::temp_dir().join(format!("pantry-jxl-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, bytes).unwrap();
        let preview = thumbnail(&Content::Reference {
            path: path.clone(),
            directory: false,
        });
        std::fs::remove_file(path).unwrap();
        let preview = preview.unwrap();
        assert_eq!(preview.size, [2, 2]);
        assert_eq!(preview.pixels[0].a(), 80);
        let bytes: std::sync::Arc<[u8]> = bytes.as_slice().into();
        let pasted = Content::Jxl(bytes.clone());
        let linked = Content::LinkedImage {
            format: pantry_core::ImageFormat::Jxl,
            bytes,
            source: "https://example.org/photo".into(),
        };
        assert_eq!(thumbnail(&pasted), Some(preview.clone()));
        assert_eq!(thumbnail(&linked), Some(preview));
    }

    #[test]
    fn extensionless_avif_previews_keep_orientation_and_alpha() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/avif-alpha-rotated.avif");
        let root = crate::storage::tests::Directory::new();
        let path = root.0.join("picture");
        std::fs::write(&path, bytes).unwrap();
        let reference = Content::Reference {
            path,
            directory: false,
        };

        let result = quick_look(&reference);
        assert_eq!(result.dimensions, Some([4, 6]));
        assert_eq!(result.file_size, Some(bytes.len() as u64));
        assert!(result.file_icon.is_none());
        let preview = result.image.unwrap();
        assert_eq!(preview.size, [4, 6]);
        assert_eq!(preview.pixels[0].a(), 255);
        assert_eq!(preview.pixels[23].a(), 128);
        assert_eq!(thumbnail(&reference).unwrap().size, [4, 4]);
    }

    #[test]
    fn local_ico_and_bmp_files_get_image_previews() {
        let root =
            std::env::temp_dir().join(format!("pantry-image-formats-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        for extension in ["ico", "bmp"] {
            let mut bytes = Vec::new();
            if extension == "ico" {
                image::codecs::ico::IcoEncoder::new(&mut bytes)
                    .write_image(
                        &[230, 20, 30, 255].repeat(16 * 16),
                        16,
                        16,
                        image::ExtendedColorType::Rgba8,
                    )
                    .unwrap();
            } else {
                image::codecs::bmp::BmpEncoder::new(&mut bytes)
                    .write_image(
                        &[230, 20, 30].repeat(16 * 16),
                        16,
                        16,
                        image::ExtendedColorType::Rgb8,
                    )
                    .unwrap();
            }
            let path = root.join(format!("picture.{extension}"));
            std::fs::write(&path, &bytes).unwrap();
            let content = Content::Reference {
                path: path.clone(),
                directory: false,
            };
            let preview = thumbnail(&content).unwrap();
            assert_eq!(preview.size, [16, 16]);
            assert_eq!(
                &preview.pixels[0].to_srgba_unmultiplied()[..3],
                &[230, 20, 30]
            );
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portrait_thumbnail_uses_a_centered_square_crop() {
        let source = image::RgbImage::from_fn(120, 180, |_, y| {
            image::Rgb(if (50..130).contains(&y) {
                [20, 180, 40]
            } else {
                [230, 20, 30]
            })
        });
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(source.as_raw(), 120, 180, image::ExtendedColorType::Rgb8)
            .unwrap();
        let content = Content::Png(bytes.into());
        let square = thumbnail(&content).unwrap();
        assert_eq!(square.size, [120, 120]);
        assert_eq!(square.pixels[10 * 120 + 60].r(), 230);
        assert_eq!(square.pixels[60 * 120 + 60].g(), 180);
    }

    fn exif(orientation: u16, little: bool) -> Vec<u8> {
        let mut bytes = Vec::from(if little { &b"II"[..] } else { &b"MM"[..] });
        let short = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let long = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        bytes.extend(short(42));
        bytes.extend(long(8));
        bytes.extend(short(1)); // One IFD entry: Orientation, SHORT, count 1.
        bytes.extend(short(0x112));
        bytes.extend(short(3));
        bytes.extend(long(1));
        bytes.extend(short(orientation));
        bytes.extend(short(0));
        bytes.extend(long(0));
        bytes
    }

    fn encode(encoder: impl ImageEncoder, metadata: Vec<u8>) {
        let source = image::RgbImage::from_fn(120, 180, |x, y| {
            image::Rgb(QUADRANTS[usize::from(x >= 60) + 2 * usize::from(y >= 90)])
        });
        let mut encoder = encoder;
        encoder.set_exif_metadata(metadata).unwrap();
        encoder
            .write_image(source.as_raw(), 120, 180, image::ExtendedColorType::Rgb8)
            .unwrap();
    }

    fn assert_quadrants(preview: &egui::ColorImage, order: [usize; 4]) {
        let [w, h] = preview.size;
        for (i, (x, y)) in [
            (w / 4, h / 4),
            (3 * w / 4, h / 4),
            (w / 4, 3 * h / 4),
            (3 * w / 4, 3 * h / 4),
        ]
        .into_iter()
        .enumerate()
        {
            let actual = preview.pixels[y * w + x].to_srgba_unmultiplied();
            assert!(
                actual[..3]
                    .iter()
                    .zip(QUADRANTS[order[i]])
                    .all(|(a, b)| a.abs_diff(b) <= 5),
                "{actual:?} != {:?}",
                QUADRANTS[order[i]]
            );
        }
    }

    #[test]
    fn all_exif_rotations_and_mirrors_precede_crop_for_png_jpeg_and_webp() {
        // Explicit corner expectations also distinguish the two diagonal mirrors.
        let orders = [
            [0, 1, 2, 3],
            [1, 0, 3, 2],
            [3, 2, 1, 0],
            [2, 3, 0, 1],
            [0, 2, 1, 3],
            [2, 0, 3, 1],
            [3, 1, 2, 0],
            [1, 3, 0, 2],
        ];
        let path = std::env::temp_dir().join(format!("pantry-exif-{}", uuid::Uuid::new_v4()));
        for format in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::WebP,
        ] {
            for (index, order) in orders.into_iter().enumerate() {
                let mut bytes = Vec::new();
                let metadata = exif(index as u16 + 1, index % 2 == 0);
                match format {
                    image::ImageFormat::Png => {
                        encode(image::codecs::png::PngEncoder::new(&mut bytes), metadata)
                    }
                    image::ImageFormat::Jpeg => encode(
                        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95),
                        metadata,
                    ),
                    image::ImageFormat::WebP => encode(
                        image::codecs::webp::WebPEncoder::new_lossless(&mut bytes),
                        metadata,
                    ),
                    _ => unreachable!(),
                }
                std::fs::write(&path, &bytes).unwrap();
                let reference = Content::Reference {
                    path: path.clone(),
                    directory: false,
                };
                let preview = thumbnail(&reference).unwrap();
                assert_eq!(preview.size, [120, 120]);
                assert_quadrants(&preview, order);
                assert_eq!(
                    std::fs::read(&path).unwrap(),
                    bytes,
                    "the source file must remain exact"
                );
                if format == image::ImageFormat::Png {
                    let content = Content::Png(bytes.clone().into());
                    assert_quadrants(&thumbnail(&content).unwrap(), order);
                    let Content::Png(original) = content else {
                        unreachable!()
                    };
                    assert_eq!(original.as_ref(), bytes);
                }
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_invalid_and_truncated_exif_leave_valid_pixels_usable() {
        for metadata in [
            Vec::new(),
            b"invalid metadata".to_vec(),
            exif(9, true),
            exif(6, false)[..12].to_vec(),
        ] {
            let mut bytes = Vec::new();
            encode(image::codecs::png::PngEncoder::new(&mut bytes), metadata);
            let preview = thumbnail(&Content::Png(bytes.into())).unwrap();
            assert_eq!(preview.size, [120, 120]);
            assert_quadrants(&preview, [0, 1, 2, 3]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_reference_replaced_by_a_fifo_cannot_block_the_preview_worker() {
        let path = std::env::temp_dir().join(format!("pantry-fifo-{}", uuid::Uuid::new_v4()));
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &path,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        let content = Content::Reference {
            path: path.clone(),
            directory: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = tx.send(thumbnail(&content));
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        std::fs::remove_file(path).unwrap();
        assert!(result.unwrap().is_none());
        worker.join().unwrap();
    }
    #[test]
    fn panoramic_and_portrait_previews_crop_before_shrinking() {
        for (width, height) in [(2000, 200), (200, 2000), (1, 1)] {
            let image = image::RgbaImage::from_fn(width, height, |x, y| {
                let middle = if width > height {
                    (width / 2 - 160..width / 2 + 160).contains(&x)
                } else if height > width {
                    (height / 2 - 100..height / 2 + 100).contains(&y)
                } else {
                    true
                };
                image::Rgba(if middle {
                    [0, 160, 220, 255]
                } else {
                    [255, 0, 0, 255]
                })
            });
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            let preview = thumbnail(&Content::Png(bytes.into_inner().into())).unwrap();
            // The center stays sharp at the small image's native resolution;
            // outer red bands do not leak into the square crop.
            let side = width.min(height) as usize;
            assert_eq!(preview.size, [side, side]);
            assert!(
                preview
                    .pixels
                    .iter()
                    .all(|p| p.to_srgba_unmultiplied() == [0, 160, 220, 255])
            );
        }
    }

    #[test]
    fn thumbnail_is_bounded_and_does_not_change_payload() {
        let image = image::RgbaImage::from_pixel(1200, 600, image::Rgba([230, 10, 20, 128]));
        let mut output = Cursor::new(Vec::new());
        image
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        let original = output.into_inner();
        let content = Content::Png(original.clone().into());
        let thumb = thumbnail(&content).unwrap();
        assert_eq!(thumb.size, [512, 512]);
        assert_eq!(thumb.pixels[0].to_srgba_unmultiplied()[3], 128);
        let Content::Png(bytes) = content else {
            unreachable!()
        };
        assert_eq!(bytes.as_ref(), &original);
    }
    #[test]
    fn malformed_and_non_image_contents_have_no_preview() {
        assert!(thumbnail(&Content::Png(b"not an image".as_slice().into())).is_none());
        assert!(thumbnail(&Content::Text("a note".into())).is_none());
        assert!(
            thumbnail(&Content::Reference {
                path: "/does/not/exist.png".into(),
                directory: false
            },)
            .is_none()
        );
    }
}
