//! Bounded, display-only previews for references that have richer contents than a file icon.
//! All results enter the shelf-owned preview cache through `preview::thumbnail`.
use image::{DynamicImage, GenericImageView, Rgba, RgbaImage};
use resvg::{tiny_skia, usvg};
use std::{
    collections::BTreeSet,
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

const SIZE: u32 = 512;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Svg,
    Book,
    Comic,
    OpenDocument,
    OfficeDocument,
    OpenRaster,
    Krita,
    Archive,
    Font,
    Palette,
}

fn kind(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "svg" => Kind::Svg,
        "epub" => Kind::Book,
        "cbz" => Kind::Comic,
        "odt" | "ods" | "odp" | "odg" | "odf" | "ott" | "ots" | "otp" | "otg" => Kind::OpenDocument,
        "docx" | "xlsx" | "pptx" | "dotx" | "xltx" | "potx" | "docm" | "xlsm" | "pptm" => {
            Kind::OfficeDocument
        }
        "ora" => Kind::OpenRaster,
        "kra" => Kind::Krita,
        "zip" | "tar" | "tgz" => Kind::Archive,
        "gz" if path
            .file_name()?
            .to_str()?
            .to_ascii_lowercase()
            .ends_with(".tar.gz") =>
        {
            Kind::Archive
        }
        "ttf" | "otf" | "ttc" | "otc" | "woff" | "woff2" => Kind::Font,
        "gpl" | "ase" => Kind::Palette,
        _ => return None,
    })
}

pub(crate) fn supports(path: &Path) -> bool {
    kind(path).is_some()
}

pub(crate) fn thumbnail(path: &Path) -> Option<egui::ColorImage> {
    thumbnail_with_edge(path, SIZE)
}

pub(crate) fn thumbnail_with_edge(path: &Path, edge: u32) -> Option<egui::ColorImage> {
    let path = fs::canonicalize(path).ok()?;
    let metadata = fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 * 1024 {
        return None;
    }
    let image = match kind(&path)? {
        Kind::Svg => svg(&path),
        Kind::Book => book(&path),
        Kind::Comic => comic(&path),
        Kind::OpenDocument => packaged_image(&path, &["Thumbnails/thumbnail.png"]),
        Kind::OfficeDocument => office_document(&path),
        Kind::OpenRaster => packaged_image(&path, &["Thumbnails/thumbnail.png", "mergedimage.png"]),
        Kind::Krita => packaged_image(&path, &["preview.png", "mergedimage.png"]),
        Kind::Archive => archive(&path, edge),
        Kind::Font => font(&path),
        Kind::Palette => palette(&path),
    }?;
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [SIZE as usize, SIZE as usize],
        image.as_raw(),
    ))
}

fn blank(color: [u8; 4]) -> RgbaImage {
    RgbaImage::from_pixel(SIZE, SIZE, Rgba(color))
}

fn decode_image(bytes: &[u8]) -> Option<DynamicImage> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return None;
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
    let reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let (width, height) = reader.into_dimensions().ok()?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 32 * 1024 * 1024 {
        return None;
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn place_contained(canvas: &mut RgbaImage, image: &DynamicImage, margin: u32) {
    let edge = SIZE - margin * 2;
    let (width, height) = image.dimensions();
    let scale = (edge as f32 / width as f32).min(edge as f32 / height as f32);
    let (width, height) = (
        (width as f32 * scale).round().max(1.0) as u32,
        (height as f32 * scale).round().max(1.0) as u32,
    );
    let image = image.resize_exact(width, height, image::imageops::FilterType::Lanczos3);
    image::imageops::overlay(
        canvas,
        &image,
        ((SIZE - width) / 2).into(),
        ((SIZE - height) / 2).into(),
    );
}

#[cfg(windows)]
fn system_fonts() -> &'static Arc<usvg::fontdb::Database> {
    pantry_ui::windows_fonts()
}

#[cfg(not(windows))]
fn system_fonts() -> &'static Arc<usvg::fontdb::Database> {
    use std::sync::OnceLock;
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut fonts = usvg::fontdb::Database::new();
        // A badge needs one outline face, not a copy of the desktop's entire
        // font collection retained by every running shelf process.
        #[cfg(target_os = "linux")]
        if let Some(fc) = fontconfig::Fontconfig::new() {
            let mut query = fontconfig::Pattern::new(&fc);
            query.add_string(fontconfig::FC_FAMILY, c"sans-serif");
            for candidate in query.sort_fonts(true).iter().take(8) {
                let Some(path) = candidate.filename() else {
                    continue;
                };
                if !fs::metadata(path).is_ok_and(|metadata| metadata.len() <= 32 * 1024 * 1024) {
                    continue;
                }
                if fonts.load_font_file(path).is_ok() {
                    let family = fonts
                        .faces()
                        .next()
                        .and_then(|face| face.families.first())
                        .map(|(name, _)| name.clone());
                    if let Some(family) = family {
                        fonts.set_sans_serif_family(family);
                        break;
                    }
                }
            }
        }
        Arc::new(fonts)
    })
}

fn svg_to_rgba(xml: &[u8], options: &usvg::Options<'_>) -> Option<RgbaImage> {
    let tree = usvg::Tree::from_data(xml, options).ok()?;
    let size = tree.size();
    let scale = (SIZE as f32 / size.width()).min(SIZE as f32 / size.height());
    let dx = (SIZE as f32 - size.width() * scale) / 2.0;
    let dy = (SIZE as f32 - size.height() * scale) / 2.0;
    let mut pixmap = tiny_skia::Pixmap::new(SIZE, SIZE)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, dx, dy),
        &mut pixmap.as_mut(),
    );
    let converted =
        egui::ColorImage::from_rgba_premultiplied([SIZE as usize, SIZE as usize], pixmap.data());
    let mut rgba = RgbaImage::new(SIZE, SIZE);
    for (target, pixel) in rgba.pixels_mut().zip(converted.pixels) {
        *target = Rgba(pixel.to_srgba_unmultiplied());
    }
    Some(rgba)
}

fn svg_overlay(canvas: &mut RgbaImage, body: &str) -> Option<()> {
    let xml = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='512' height='512' viewBox='0 0 512 512'>{body}</svg>"
    );
    let options = usvg::Options {
        fontdb: Arc::clone(system_fonts()),
        ..usvg::Options::default()
    };
    let overlay = svg_to_rgba(xml.as_bytes(), &options)?;
    image::imageops::overlay(canvas, &overlay, 0, 0);
    Some(())
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn svg(path: &Path) -> Option<RgbaImage> {
    if fs::metadata(path).ok()?.len() > 8 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let mut options = usvg::Options::default();
    #[cfg(windows)]
    {
        options.fontdb = Arc::clone(system_fonts());
    }
    // An SVG preview must not read neighboring files through <image href>.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let artwork = svg_to_rgba(&bytes, &options)?;
    let mut canvas = RgbaImage::from_fn(SIZE, SIZE, |x, y| {
        if (x / 24 + y / 24) % 2 == 0 {
            Rgba([237, 238, 240, 255])
        } else {
            Rgba([205, 208, 213, 255])
        }
    });
    image::imageops::overlay(&mut canvas, &artwork, 0, 0);
    Some(canvas)
}

fn archive_entries(path: &Path) -> Option<Vec<String>> {
    let mut names = Vec::new();
    if is_zip(path) {
        let mut archive = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
        for index in 0..archive.len().min(20_000) {
            let entry = archive.by_index(index).ok()?;
            if entry.name().len() <= 1024 {
                names.push(entry.name().to_owned());
            }
        }
    } else {
        let reader = archive_reader(path)?;
        let mut archive = tar::Archive::new(reader.take(256 * 1024 * 1024));
        for entry in archive.entries().ok()?.take(20_000) {
            let entry = entry.ok()?;
            let name = entry.path().ok()?.to_string_lossy().to_string();
            if name.len() <= 1024 {
                names.push(name);
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

fn archive_file(path: &Path, name: &str, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    if is_zip(path) {
        let mut archive = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
        let entry = archive.by_name(name).ok()?;
        if entry.size() > limit as u64 {
            return None;
        }
        entry.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    } else {
        let reader = archive_reader(path)?;
        let mut archive = tar::Archive::new(reader.take(256 * 1024 * 1024));
        for entry in archive.entries().ok()?.take(20_000) {
            let entry = entry.ok()?;
            if entry.path().ok()?.to_string_lossy() == name {
                if entry.size() > limit as u64 {
                    return None;
                }
                entry.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
                break;
            }
        }
    }
    (bytes.len() <= limit && !bytes.is_empty()).then_some(bytes)
}

fn is_zip(path: &Path) -> bool {
    matches!(
        kind(path),
        Some(
            Kind::Book
                | Kind::Comic
                | Kind::OpenDocument
                | Kind::OfficeDocument
                | Kind::OpenRaster
                | Kind::Krita
        )
    ) || path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

fn archive_reader(path: &Path) -> Option<Box<dyn Read>> {
    let file = fs::File::open(path).ok()?;
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some(Box::new(flate2::read::GzDecoder::new(file)))
    } else if name.ends_with(".tar") {
        Some(Box::new(file))
    } else {
        None
    }
}

fn image_entry(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif"
        )
    })
}

fn cover_candidate(entries: &[String]) -> Option<&str> {
    entries
        .iter()
        .filter(|entry| image_entry(entry))
        .min_by_key(|entry| {
            let lower = entry.to_ascii_lowercase();
            let cover = lower.contains("cover") || lower.contains("front");
            (!cover, lower)
        })
        .map(String::as_str)
}

fn book_cover(path: &Path, entries: &[String]) -> Option<String> {
    let container = archive_file(path, "META-INF/container.xml", 1024 * 1024)?;
    let container = std::str::from_utf8(&container).ok()?;
    let xml = roxmltree::Document::parse(container).ok()?;
    let opf = xml
        .descendants()
        .find(|node| node.has_tag_name("rootfile"))?
        .attribute("full-path")?;
    let opf_bytes = archive_file(path, opf, 2 * 1024 * 1024)?;
    let opf_text = std::str::from_utf8(&opf_bytes).ok()?;
    let xml = roxmltree::Document::parse(opf_text).ok()?;
    let cover_id = xml.descendants().find_map(|node| {
        (node.tag_name().name() == "meta" && node.attribute("name") == Some("cover"))
            .then(|| node.attribute("content"))
            .flatten()
    });
    let href = xml.descendants().find_map(|node| {
        if node.tag_name().name() != "item" {
            return None;
        }
        let marked = node
            .attribute("properties")
            .is_some_and(|properties| properties.split_whitespace().any(|p| p == "cover-image"));
        (marked || node.attribute("id") == cover_id)
            .then(|| node.attribute("href"))
            .flatten()
    })?;
    let joined = Path::new(opf).parent()?.join(href);
    let normalized = joined
        .components()
        .fold(PathBuf::new(), |mut path, component| {
            match component {
                std::path::Component::Normal(name) => path.push(name),
                std::path::Component::ParentDir => {
                    path.pop();
                }
                _ => {}
            }
            path
        });
    let name = normalized.to_string_lossy().replace('\\', "/");
    entries.iter().find(|entry| entry.as_str() == name).cloned()
}

fn archive_image(path: &Path, prefer_epub_cover: bool) -> Option<RgbaImage> {
    let entries = archive_entries(path)?;
    let entry = if prefer_epub_cover {
        book_cover(path, &entries).or_else(|| cover_candidate(&entries).map(str::to_owned))?
    } else {
        cover_candidate(&entries)?.to_owned()
    };
    let bytes = archive_file(path, &entry, MAX_IMAGE_BYTES)?;
    let image = decode_image(&bytes)?;
    let mut canvas = blank([43, 47, 53, 255]);
    place_contained(&mut canvas, &image, 12);
    Some(canvas)
}

fn book(path: &Path) -> Option<RgbaImage> {
    archive_image(path, true)
}

fn comic(path: &Path) -> Option<RgbaImage> {
    archive_image(path, false)
}

fn packaged_image(path: &Path, names: &[&str]) -> Option<RgbaImage> {
    for name in names {
        let Some(bytes) = archive_file(path, name, MAX_IMAGE_BYTES) else {
            continue;
        };
        let Some(image) = decode_image(&bytes) else {
            continue;
        };
        let mut canvas = blank([43, 47, 53, 255]);
        place_contained(&mut canvas, &image, 12);
        return Some(canvas);
    }
    None
}

fn office_document(path: &Path) -> Option<RgbaImage> {
    const THUMBNAIL_RELATIONSHIP: &str =
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail";
    const STRICT_THUMBNAIL_RELATIONSHIP: &str =
        "http://purl.oclc.org/ooxml/officeDocument/relationships/metadata/thumbnail";
    let bytes = archive_file(path, "_rels/.rels", 1024 * 1024)?;
    let xml = roxmltree::Document::parse(std::str::from_utf8(&bytes).ok()?).ok()?;
    let target = xml.descendants().find_map(|node| {
        (node.tag_name().name() == "Relationship"
            && matches!(
                node.attribute("Type"),
                Some(THUMBNAIL_RELATIONSHIP | STRICT_THUMBNAIL_RELATIONSHIP)
            )
            && node
                .attribute("TargetMode")
                .is_none_or(|mode| mode == "Internal"))
        .then(|| node.attribute("Target"))
        .flatten()
    })?;
    let target = target.trim_start_matches('/');
    if !Path::new(target)
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    packaged_image(path, &[target])
}

fn font(path: &Path) -> Option<RgbaImage> {
    if fs::metadata(path).ok()?.len() > 32 * 1024 * 1024 {
        return None;
    }
    let mut options = usvg::Options::default();
    options.fontdb_mut().load_font_file(path).ok()?;
    let family = options.fontdb.faces().next()?.families.first()?.0.clone();
    let name = escape_xml(&family);
    let xml = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='512' height='512'><rect width='512' height='512' fill='#30343b'/><text x='256' y='292' text-anchor='middle' fill='#eef2f7' font-family='{name}' font-size='220'>Ag</text><text x='256' y='446' text-anchor='middle' fill='#cad3df' font-family='{name}' font-size='32'>{name}</text></svg>"
    );
    svg_to_rgba(xml.as_bytes(), &options)
}

fn gpl_colors(bytes: &[u8]) -> Vec<[u8; 3]> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Vec::new();
    };
    if !text.starts_with("GIMP Palette") {
        return Vec::new();
    }
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let red: u8 = parts.next()?.parse().ok()?;
            let green: u8 = parts.next()?.parse().ok()?;
            let blue: u8 = parts.next()?.parse().ok()?;
            Some([red, green, blue])
        })
        .take(64)
        .collect()
}

fn ase_colors(bytes: &[u8]) -> Vec<[u8; 3]> {
    if bytes.len() < 12 || &bytes[..4] != b"ASEF" {
        return Vec::new();
    }
    let mut colors = Vec::new();
    let mut offset = 12;
    while offset + 6 <= bytes.len() && colors.len() < 64 {
        let kind = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
        let len = u32::from_be_bytes(bytes[offset + 2..offset + 6].try_into().unwrap()) as usize;
        offset += 6;
        let Some(block) = bytes.get(offset..offset.saturating_add(len)) else {
            break;
        };
        offset += len;
        if kind != 1 || block.len() < 2 {
            continue;
        }
        let name_units = u16::from_be_bytes([block[0], block[1]]) as usize;
        let Some(model_offset) = 2usize.checked_add(name_units.saturating_mul(2)) else {
            continue;
        };
        let Some(model) = block.get(model_offset..model_offset + 4) else {
            continue;
        };
        let float = |index: usize| -> Option<f32> {
            let data: [u8; 4] = block.get(index..index + 4)?.try_into().ok()?;
            Some(f32::from_be_bytes(data).clamp(0.0, 1.0))
        };
        let base = model_offset + 4;
        let rgb = match model {
            b"RGB " => [float(base), float(base + 4), float(base + 8)],
            b"Gray" => [float(base), float(base), float(base)],
            b"CMYK" => {
                let (c, m, y, k) = (
                    float(base),
                    float(base + 4),
                    float(base + 8),
                    float(base + 12),
                );
                match (c, m, y, k) {
                    (Some(c), Some(m), Some(y), Some(k)) => [
                        Some((1.0 - c) * (1.0 - k)),
                        Some((1.0 - m) * (1.0 - k)),
                        Some((1.0 - y) * (1.0 - k)),
                    ],
                    _ => continue,
                }
            }
            _ => continue,
        };
        if let [Some(r), Some(g), Some(b)] = rgb {
            colors.push([
                (r * 255.0).round() as u8,
                (g * 255.0).round() as u8,
                (b * 255.0).round() as u8,
            ]);
        }
    }
    colors
}

fn palette(path: &Path) -> Option<RgbaImage> {
    if fs::metadata(path).ok()?.len() > 2 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let colors = if path.extension()?.eq_ignore_ascii_case("gpl") {
        gpl_colors(&bytes)
    } else {
        ase_colors(&bytes)
    };
    if colors.is_empty() {
        return None;
    }
    let mut canvas = blank([40, 43, 49, 255]);
    let columns = if colors.len() <= 4 { colors.len() } else { 4 } as u32;
    let rows = (colors.len() as u32).div_ceil(columns).min(8);
    let cell_width = (SIZE - 48) / columns;
    let cell_height = (SIZE - 86) / rows;
    for (index, color) in colors.iter().take((rows * columns) as usize).enumerate() {
        let x = 24 + (index as u32 % columns) * cell_width;
        let y = 24 + (index as u32 / columns) * cell_height;
        for py in y..(y + cell_height - 6) {
            for px in x..(x + cell_width - 6) {
                canvas.put_pixel(px, py, Rgba([color[0], color[1], color[2], 255]));
            }
        }
    }
    let label = format!("{} colors", colors.len());
    let _ = svg_overlay(
        &mut canvas,
        &format!(
            "<text x='256' y='496' text-anchor='middle' fill='#e5e8ed' font-family='sans-serif' font-size='24'>{label}</text>"
        ),
    );
    Some(canvas)
}

fn archive(path: &Path, edge: u32) -> Option<RgbaImage> {
    let entries = archive_entries(path)?;
    let files = entries.iter().filter(|name| !name.ends_with('/')).count();
    let top: BTreeSet<_> = entries
        .iter()
        .filter_map(|entry| {
            let first = entry.trim_start_matches("./").split('/').next()?;
            (!first.is_empty()).then_some(first.to_owned())
        })
        .collect();
    let icon = crate::file_icons::thumbnail(&pantry_core::Content::Reference {
        path: path.to_owned(),
        directory: false,
    })?;
    let bytes = icon
        .pixels
        .iter()
        .flat_map(|pixel| pixel.to_srgba_unmultiplied())
        .collect::<Vec<_>>();
    let icon = RgbaImage::from_raw(icon.size[0] as u32, icon.size[1] as u32, bytes)?;
    let icon = DynamicImage::ImageRgba8(icon).resize_exact(
        214,
        214,
        image::imageops::FilterType::Lanczos3,
    );
    let mut canvas = blank([43, 47, 53, 255]);
    image::imageops::overlay(&mut canvas, &icon, 149, 28);
    if edge <= 128 {
        return Some(canvas);
    }
    let mut body = format!(
        "<text x='256' y='300' text-anchor='middle' fill='#f1f4f7' font-family='sans-serif' font-size='30'>{files} {}</text>",
        if files == 1 { "file" } else { "files" }
    );
    if edge > 256 {
        for (index, name) in top.iter().take(3).enumerate() {
            let name = name.chars().take(28).collect::<String>();
            body.push_str(&format!("<text x='256' y='{}' text-anchor='middle' fill='#bac7d5' font-family='sans-serif' font-size='23'>{}</text>", 350 + index * 40, escape_xml(&name)));
        }
    }
    let _ = svg_overlay(&mut canvas, &body);
    Some(canvas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;
    use std::io::Write;

    #[test]
    fn zip_count_and_epub_comic_covers_are_read_in_process() {
        let root = std::env::temp_dir().join(format!("pantry-archive-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[240, 30, 20, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        for name in ["files.zip", "comic.cbz", "book.epub"] {
            let path = root.join(name);
            let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            if name == "files.zip" {
                for file in ["a.txt", "b.txt"] {
                    zip.start_file(file, options).unwrap();
                    zip.write_all(file.as_bytes()).unwrap();
                }
            } else if name == "comic.cbz" {
                zip.start_file("001-cover.png", options).unwrap();
                zip.write_all(&png).unwrap();
            } else {
                zip.start_file("META-INF/container.xml", options).unwrap();
                zip.write_all(br#"<container><rootfile full-path="OEBPS/book.opf"/></container>"#)
                    .unwrap();
                zip.start_file("OEBPS/book.opf", options).unwrap();
                zip.write_all(br#"<package><manifest><item id="cover" href="cover.png" properties="cover-image"/></manifest></package>"#).unwrap();
                zip.start_file("OEBPS/cover.png", options).unwrap();
                zip.write_all(&png).unwrap();
            }
            zip.finish().unwrap();
            assert!(thumbnail(&path).is_some(), "{name}");
            if name == "files.zip" {
                assert_eq!(archive_entries(&path).unwrap().len(), 2);
                let small = thumbnail_with_edge(&path, 64).unwrap();
                assert_ne!(small.pixels, thumbnail(&path).unwrap().pixels);
            } else {
                let preview = thumbnail(&path).unwrap();
                assert!(
                    preview
                        .pixels
                        .iter()
                        .any(|pixel| pixel.r() > 180 && pixel.g() < 60)
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_rust_rendered_types_get_special_previews() {
        assert_eq!(kind(Path::new("source.svg")), Some(Kind::Svg));
        assert_eq!(kind(Path::new("theme.ase")), Some(Kind::Palette));
        assert_eq!(kind(Path::new("font.otf")), Some(Kind::Font));
        assert_eq!(kind(Path::new("deck.pptx")), Some(Kind::OfficeDocument));
        assert_eq!(kind(Path::new("drawing.ora")), Some(Kind::OpenRaster));
        for name in ["slides.pdf", "bundle.rar"] {
            assert_eq!(kind(Path::new(name)), None, "{name}");
        }
    }

    #[test]
    fn packaged_documents_use_their_embedded_previews_and_fallbacks() {
        let root = std::env::temp_dir().join(format!("pantry-documents-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let png = |color: [u8; 4]| {
            let mut bytes = Vec::new();
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&color, 1, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        };
        let red = png([230, 20, 30, 255]);
        let blue = png([20, 30, 230, 255]);
        type ArchiveCase<'a> = (&'a str, Vec<(&'a str, &'a [u8])>, [u8; 3]);
        let cases: [ArchiveCase<'_>; 7] = [
            ("letter.odt", vec![("Thumbnails/thumbnail.png", &red)], [230, 20, 30]),
            ("sheet.ods", vec![("Thumbnails/thumbnail.png", &red)], [230, 20, 30]),
            ("slides.odp", vec![("Thumbnails/thumbnail.png", &red)], [230, 20, 30]),
            (
                "painting.ora",
                vec![("Thumbnails/thumbnail.png", &red), ("mergedimage.png", &blue)],
                [230, 20, 30],
            ),
            (
                "painting.kra",
                vec![("preview.png", b"invalid"), ("mergedimage.png", &blue)],
                [20, 30, 230],
            ),
            (
                "letter.docx",
                vec![
                    (
                        "_rels/.rels",
                        br#"<Relationships><Relationship Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="docProps/custom.png"/></Relationships>"#,
                    ),
                    ("docProps/custom.png", &red),
                ],
                [230, 20, 30],
            ),
            (
                "strict.xlsx",
                vec![
                    (
                        "_rels/.rels",
                        br#"<Relationships><Relationship Type="http://purl.oclc.org/ooxml/officeDocument/relationships/metadata/thumbnail" Target="/docProps/thumbnail.png"/></Relationships>"#,
                    ),
                    ("docProps/thumbnail.png", &blue),
                ],
                [20, 30, 230],
            ),
        ];
        for (name, entries, expected) in cases {
            let path = root.join(name);
            let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for (entry, bytes) in entries {
                zip.start_file(entry, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
            let preview = thumbnail(&path).expect(name);
            let center =
                preview.pixels[(SIZE / 2 * SIZE + SIZE / 2) as usize].to_srgba_unmultiplied();
            assert_eq!(&center[..3], &expected, "{name}");
        }

        let missing = root.join("missing.pptx");
        let mut zip = zip::ZipWriter::new(fs::File::create(&missing).unwrap());
        zip.start_file("slide1.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"<slide/>").unwrap();
        zip.finish().unwrap();
        assert!(thumbnail(&missing).is_none());
        let reference = pantry_core::Content::Reference {
            path: missing,
            directory: false,
        };
        assert!(crate::preview::thumbnail_with_info(&reference, false, 512, 0).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gimp_palette_reads_swatches() {
        assert_eq!(
            gpl_colors(b"GIMP Palette\nName: test\n# note\n255 0 32 Red\n0 128 200 Blue\n"),
            vec![[255, 0, 32], [0, 128, 200]]
        );
    }

    #[test]
    fn adobe_palette_reads_rgb_swatches() {
        let mut bytes = b"ASEF\0\x01\0\0\0\0\0\x01".to_vec();
        let mut block = vec![0, 1, 0, 0]; // one UTF-16 terminator
        block.extend_from_slice(b"RGB ");
        for value in [1.0f32, 0.5, 0.0] {
            block.extend_from_slice(&value.to_be_bytes());
        }
        block.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&(block.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&block);
        assert_eq!(ase_colors(&bytes), vec![[255, 128, 0]]);
    }

    #[test]
    fn renders_real_svg_and_palette_fixtures() {
        // The test executable may run on a different machine from the build.
        let fixtures = crate::storage::tests::Directory::new();
        for (name, bytes) in [
            (
                "sample.svg",
                include_bytes!("../../../tests/fixtures/previews/sample.svg").as_slice(),
            ),
            (
                "sample.gpl",
                include_bytes!("../../../tests/fixtures/previews/sample.gpl").as_slice(),
            ),
        ] {
            let path = fixtures.0.join(name);
            fs::write(&path, bytes).unwrap();
            let preview = thumbnail(&path).expect(name);
            assert_eq!(preview.size, [SIZE as usize, SIZE as usize], "{name}");
            let center =
                preview.pixels[(SIZE / 2 * SIZE + SIZE / 2) as usize].to_srgba_unmultiplied();
            match name {
                "sample.svg" => {
                    assert!(center[0] > 200 && center[1] < 40, "{name}: {center:?}");
                    assert_eq!(preview.pixels[0].r(), 237);
                }
                "sample.gpl" => assert!(center[1] > center[0] * 2, "{name}: {center:?}"),
                _ => unreachable!(),
            }
        }
    }
}
