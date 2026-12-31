//! Recover the encoded image when the browser includes a file or an image URL.

use crate::linked_image;
use base64::{
    Engine as _,
    engine::{
        DecodePaddingMode,
        general_purpose::{GeneralPurpose, GeneralPurposeConfig},
    },
};
use pantry_core::{Content, ImageFormat, MAX_IMAGE_BYTES, MAX_TEXT_BYTES};
use std::{borrow::Cow, fs::OpenOptions, io::Read, sync::Arc, time::Duration};
use url::Url;

const FILE_PROMISE_URL: &str = "application/x-moz-file-promise-url";
const NAMED_FILE: &str = "application/octet-stream;name=";
const NO_SOURCE: &str = "The browser did not supply a usable original image source.";
const LOCAL_READ_ERROR: &str = "Could not read the original image file.";
const TOO_LARGE: &str = "The original image exceeds Pantry's 64 MiB limit.";
const DATA_BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub fn is_named_file(mime: &str) -> bool {
    mime.starts_with(NAMED_FILE)
}

pub fn decode(mime: &str, bytes: &[u8], allow_conversion: bool) -> Result<Vec<Content>, String> {
    let encoded = match mime {
        FILE_PROMISE_URL => {
            let source = offer_text(bytes).ok_or(NO_SOURCE)?;
            Cow::Owned(load_source(&source, true)?)
        }
        mime if mime.split(';').next() == Some("text/html") => {
            let html = offer_text(bytes).ok_or(NO_SOURCE)?;
            Cow::Owned(load_source(&image_src(&html).ok_or(NO_SOURCE)?, false)?)
        }
        mime if is_named_file(mime) => Cow::Borrowed(bytes),
        _ => return pantry_transfer::decode(mime, bytes).map_err(|error| error.to_string()),
    };
    let image = match owned_image(&encoded) {
        Ok(image) => image,
        Err(error) if allow_conversion => convert_to_png(&encoded).ok_or(error)?,
        Err(error) => return Err(error),
    };
    Ok(vec![image])
}

pub fn fallback_png(mime: &str, bytes: &[u8]) -> Option<Vec<Content>> {
    if !is_named_file(mime) {
        return None;
    }
    Some(vec![convert_to_png(bytes)?])
}

fn convert_to_png(bytes: &[u8]) -> Option<Content> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let png = match image::guess_format(bytes) {
        Ok(
            format @ (image::ImageFormat::Gif | image::ImageFormat::Bmp | image::ImageFormat::Ico),
        ) => pantry_transfer::raster_to_png(bytes, format, MAX_IMAGE_BYTES).ok()?,
        Ok(_) => return None,
        Err(_) => svg_to_png(bytes)?,
    };
    Some(Content::Png(png))
}

fn svg_to_png(bytes: &[u8]) -> Option<Arc<[u8]>> {
    use resvg::{tiny_skia, usvg};
    const MAX_EDGE: f64 = 8192.0;
    if bytes.len() > MAX_TEXT_BYTES {
        return None;
    }
    let xml = std::str::from_utf8(bytes).ok()?;
    let mut options = usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = usvg::Tree::from_str(xml, &options).ok()?;
    let size = tree.size().to_int_size();
    let width = f64::from(size.width());
    let height = f64::from(size.height());
    let scale = (MAX_EDGE / width)
        .min(MAX_EDGE / height)
        .min((pantry_transfer::MAX_PIXELS as f64 / width / height).sqrt())
        .min(1.0);
    let width = (width * scale).floor() as u32;
    let height = (height * scale).floor() as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width.max(1), height.max(1))?;
    let scale = scale as f32;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(pixmap.encode_png().ok()?.into())
}

fn offer_text(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let utf16 = match bytes {
        [0xff, 0xfe, rest @ ..] => Some((rest, true)),
        [0xfe, 0xff, rest @ ..] => Some((rest, false)),
        [first, 0, ..] if first.is_ascii() => Some((bytes, true)),
        _ => None,
    };
    if let Some((bytes, little_endian)) = utf16 {
        let (chunks, tail) = bytes.as_chunks::<2>();
        if !tail.is_empty() {
            return None;
        }
        let read_unit: fn([u8; 2]) -> u16 = if little_endian {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        let units: Vec<_> = chunks.iter().copied().map(read_unit).collect();
        return String::from_utf16(&units).ok().map(Cow::Owned);
    }
    std::str::from_utf8(bytes)
        .ok()
        .map(|text| Cow::Borrowed(text.trim_start_matches('\u{feff}')))
}

fn image_src(html: &str) -> Option<String> {
    let mut fragment = html.trim_matches(|ch: char| ch.is_whitespace() || ch == '\0');
    // GTK adds a charset declaration before Gecko's HTML fragment.
    if fragment.starts_with("<meta ") {
        fragment = fragment.split_once('>')?.1.trim_start();
    }
    let tag = fragment.strip_suffix('>')?;
    let fragment = if tag.ends_with('/') {
        Cow::Borrowed(fragment)
    } else {
        Cow::Owned(format!("{tag}/>"))
    };
    // Browser-generated image markup quotes attributes. Parse the one element
    // as XML to resolve entities and reject arbitrary HTML fragments.
    let document = roxmltree::Document::parse(&fragment).ok()?;
    let image = document.root_element();
    if !image.tag_name().name().eq_ignore_ascii_case("img")
        || image.tag_name().namespace().is_some()
        || image.has_children()
        || image.attributes().any(|attr| {
            attr.name().eq_ignore_ascii_case("srcset") && !attr.value().trim().is_empty()
        })
    {
        return None;
    }
    let mut sources = image
        .attributes()
        .filter(|attr| attr.namespace().is_none() && attr.name().eq_ignore_ascii_case("src"));
    let source = sources.next()?.value();
    sources.next().is_none().then(|| source.to_owned())
}

fn load_source(source: &str, allow_file: bool) -> Result<Vec<u8>, String> {
    let source = source.trim_matches(|ch: char| ch.is_whitespace() || ch == '\0');
    if source.chars().any(|ch| ch.is_ascii_control()) {
        return Err(NO_SOURCE.into());
    }
    let url = Url::parse(source).map_err(|_| NO_SOURCE)?;
    match url.scheme() {
        "http" | "https" if url.username().is_empty() && url.password().is_none() => {
            linked_image::download_bytes(url.as_str(), Duration::from_secs(3))
        }
        "file" if allow_file => local_image(&url),
        "data" => data_image(&url),
        _ => Err(NO_SOURCE.into()),
    }
}

fn local_image(url: &Url) -> Result<Vec<u8>, String> {
    if url.host_str().is_some_and(|host| host != "localhost") {
        return Err(NO_SOURCE.into());
    }
    let path = url.to_file_path().map_err(|_| NO_SOURCE)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        // An offered path could have been replaced by a FIFO.
        options.custom_flags((OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32);
    }
    let file = options.open(path).map_err(|_| LOCAL_READ_ERROR)?;
    let metadata = file.metadata().map_err(|_| LOCAL_READ_ERROR)?;
    if !metadata.is_file() {
        return Err(LOCAL_READ_ERROR.into());
    }
    if metadata.len() > MAX_IMAGE_BYTES as u64 {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| LOCAL_READ_ERROR)?;
    Ok(bytes)
}

fn data_image(url: &Url) -> Result<Vec<u8>, String> {
    let (metadata, payload) = url.path().split_once(',').ok_or(NO_SOURCE)?;
    if !metadata.starts_with("image/") {
        return Err(NO_SOURCE.into());
    }
    let mut input = payload.as_bytes().iter().copied();
    let mut bytes = Vec::with_capacity(payload.len().min(MAX_IMAGE_BYTES));
    while let Some(byte) = input.next() {
        let decoded = if byte == b'%' {
            let mut hex = || input.next().and_then(|digit| (digit as char).to_digit(16));
            let high = hex().ok_or(NO_SOURCE)?;
            let low = hex().ok_or(NO_SOURCE)?;
            ((high << 4) | low) as u8
        } else {
            byte
        };
        bytes.push(decoded);
    }
    if metadata
        .rsplit_once(';')
        .is_some_and(|(_, encoding)| encoding.eq_ignore_ascii_case("base64"))
    {
        return DATA_BASE64.decode(bytes).map_err(|_| NO_SOURCE.into());
    }
    Ok(bytes)
}

pub fn from_browser(url: Option<String>, bytes: &[u8]) -> Result<Content, String> {
    match url {
        Some(source) => linked_image::decode(source.into(), bytes),
        None => owned_image(bytes),
    }
    .or_else(|error| convert_to_png(bytes).ok_or(error))
}

fn owned_image(bytes: &[u8]) -> Result<Content, String> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(TOO_LARGE.into());
    }
    let format = linked_image::decode_format(bytes)?;
    let bytes: Arc<[u8]> = bytes.into();
    Ok(match format {
        ImageFormat::Png => Content::Png(bytes),
        ImageFormat::Jpeg => Content::Jpeg(bytes),
        ImageFormat::Webp => Content::Webp(bytes),
        ImageFormat::Jxl => Content::Jxl(bytes),
        ImageFormat::Avif => Content::Avif(bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use std::io::Cursor;

    const JXL: &[u8] = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
    const AVIF: &[u8] = include_bytes!("../../../tests/fixtures/previews/avif-alpha-rotated.avif");

    #[test]
    fn browser_file_bytes_determine_type_and_are_preserved_exactly() {
        let mime = "application/octet-stream;name=\"picture.jpg\"";
        assert_eq!(
            decode(mime, JXL, false).unwrap(),
            [Content::Jxl(JXL.into())]
        );
        assert_eq!(
            decode(mime, AVIF, false).unwrap(),
            [Content::Avif(AVIF.into())]
        );
        assert!(decode(mime, b"not an image", false).is_err());
    }

    #[test]
    fn firefox_utf16_promise_and_browser_html_preserve_inline_image_bytes() {
        let source = format!("data:image/jxl;base64,{}", STANDARD.encode(JXL));
        let utf16: Vec<_> = source.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let fragment = format!(
            "<meta http-equiv=\"content-type\" content=\"text/html; charset=utf-8\"><img src=\"{source}\" alt=\"Example\">"
        );
        let expected = [Content::Jxl(JXL.into())];
        assert_eq!(decode(FILE_PROMISE_URL, &utf16, false).unwrap(), expected);
        assert_eq!(
            decode("text/html", fragment.as_bytes(), false).unwrap(),
            expected
        );
    }

    #[test]
    fn html_only_uses_an_unambiguous_image_source() {
        let fragment = r#"<img src="https://example.org/actual?a=1&amp;b=2" alt="x"/>"#;
        assert_eq!(
            image_src(fragment).as_deref(),
            Some("https://example.org/actual?a=1&b=2")
        );
        for fragment in [
            r#"<img src="https://example.org/default" srcset="https://example.org/wide 2x"/>"#,
            r#"<img src="https://example.org/one"/><img src="https://example.org/two"/>"#,
            r#"<a href="https://example.org/link"><img src="https://example.org/one"/></a>"#,
            r#"<img data-src="https://example.org/one"/>"#,
        ] {
            assert_eq!(image_src(fragment), None);
        }
        assert!(
            decode(
                "text/html",
                br#"<img src="file:///tmp/private.jpg"/>"#,
                false
            )
            .is_err()
        );
        assert!(
            decode(
                "text/html",
                br#"<img src="data:image/gif;base64,R0lGODlh"/>"#,
                false,
            )
            .is_err()
        );
    }

    #[test]
    fn unsupported_named_images_can_supply_a_png_when_the_browser_does_not() {
        let mime = "application/octet-stream;name=\"picture\"";
        for format in [
            image::ImageFormat::Gif,
            image::ImageFormat::Bmp,
            image::ImageFormat::Ico,
        ] {
            let mut bytes = Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(3, 2)
                .write_to(&mut bytes, format)
                .unwrap();
            let bytes = bytes.into_inner();
            assert!(decode(mime, &bytes, false).is_err());
            let png = fallback_png(mime, &bytes).unwrap();
            let [Content::Png(png)] = png.as_slice() else {
                panic!("Expected a PNG fallback for {format:?}");
            };
            let decoded =
                image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }

        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
            <rect width="40" height="20" fill="#ff0000"/></svg>"##;
        let png = fallback_png(mime, svg).unwrap();
        let [Content::Png(png)] = png.as_slice() else {
            panic!("Expected a PNG fallback for SVG");
        };
        let decoded = image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (40, 20));
        assert_eq!(decoded.to_rgba8().get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert!(fallback_png(mime, b"not an image").is_none());
    }
}
