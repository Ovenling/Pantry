//! Bounded MIME negotiation and byte-preserving native transfer representations.
#![deny(unsafe_code)]

use image::ImageDecoder;
use pantry_core::{
    Content, FileExtension, ImageFormat, MAX_IMAGE_BYTES, MAX_SESSION_BYTES, MAX_TEXT_BYTES,
};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use thiserror::Error;
use url::Url;

#[allow(unsafe_code)]
mod avif;
mod jpeg_xl;
pub use avif::{decode_avif, is_avif};
pub use jpeg_xl::{decode_jpeg_xl, is_jpeg_xl};

pub const MIME_TEXT: &str = "text/plain;charset=utf-8";
const MIME_TEXT_SPACED: &str = "text/plain; charset=utf-8";
pub const MIME_URI: &str = "text/uri-list";
pub const MIME_PNG: &str = "image/png";
pub const MIME_JPEG: &str = "image/jpeg";
pub const MIME_WEBP: &str = "image/webp";
pub const MIME_JXL: &str = "image/jxl";
pub const MIME_AVIF: &str = "image/avif";
const MIME_MOZ_NATIVE_IMAGE: &str = "application/x-moz-nativeimage";
/// A named in-memory file, understood by Chromium's native Wayland drop receiver.
pub const MIME_PNG_FILE: &str = "application/octet-stream;name=\"pantry-image.png\"";
pub const MIME_JPEG_FILE: &str = "application/octet-stream;name=\"pantry-image.jpg\"";
pub const MIME_WEBP_FILE: &str = "application/octet-stream;name=\"pantry-image.webp\"";
pub const MIME_JXL_FILE: &str = "application/octet-stream;name=\"pantry-image.jxl\"";
pub const MIME_AVIF_FILE: &str = "application/octet-stream;name=\"pantry-image.avif\"";
/// Owned typed selections; native file URI fallbacks may contain temporary files.
pub const MIME_PANTRY_ITEMS: &str = "application/x-pantry-items-v1";
pub const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_DIMENSION: u32 = 32768;
const MAX_IMAGE_ALLOC: usize = 256 * 1024 * 1024;
const ITEMS_HEADER: &[u8; 8] = b"PANTRY\0\x01";

fn image_mime(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => MIME_PNG,
        ImageFormat::Jpeg => MIME_JPEG,
        ImageFormat::Webp => MIME_WEBP,
        ImageFormat::Jxl => MIME_JXL,
        ImageFormat::Avif => MIME_AVIF,
    }
}

/// Wrap encoded image bytes after the caller has validated their format and limits.
pub fn owned_image(format: ImageFormat, bytes: Arc<[u8]>) -> Content {
    match format {
        ImageFormat::Png => Content::Png(bytes),
        ImageFormat::Jpeg => Content::Jpeg(bytes),
        ImageFormat::Webp => Content::Webp(bytes),
        ImageFormat::Jxl => Content::Jxl(bytes),
        ImageFormat::Avif => Content::Avif(bytes),
    }
}

#[derive(Debug)]
pub struct StagedFiles(PathBuf);
impl Drop for StagedFiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub representations: Vec<(String, Arc<[u8]>)>,
    reference_paths: Vec<PathBuf>,
    staged: Option<Arc<StagedFiles>>,
    single_file: Arc<OnceLock<Arc<StagedFiles>>>,
    text_file: Option<(Arc<str>, FileExtension)>,
}

impl Offer {
    pub fn from_content(content: &Content) -> Result<Self, TransferError> {
        let mut text_file = None;
        let representations = match content {
            Content::Text(text) | Content::Link(text) => text_representations(text),
            Content::TextFile { text, extension } => {
                text_file = Some((text.clone(), extension.clone()));
                vec![(
                    MIME_PANTRY_ITEMS.into(),
                    encode_items(std::slice::from_ref(content))?,
                )]
            }
            Content::Reference { path, .. } => {
                // References deliberately expose the original path; no copying or deletion occurs.
                let uri = Url::from_file_path(path).map_err(|_| TransferError::InvalidPath)?;
                vec![(MIME_URI.into(), format!("{uri}\r\n").into_bytes().into())]
            }
            Content::Png(png) => vec![(MIME_PNG.into(), png.clone())],
            Content::Jpeg(jpeg) => vec![(MIME_JPEG.into(), jpeg.clone())],
            Content::Webp(webp) => vec![(MIME_WEBP.into(), webp.clone())],
            Content::Jxl(jxl) => vec![(MIME_JXL.into(), jxl.clone())],
            Content::Avif(avif) => vec![(MIME_AVIF.into(), avif.clone())],
            Content::LinkedImage { format, bytes, .. } => {
                vec![(image_mime(*format).into(), bytes.clone())]
            }
        };
        let reference_paths = match content {
            Content::Reference { path, .. } => vec![path.clone()],
            _ => Vec::new(),
        };
        Ok(Self {
            representations,
            reference_paths,
            staged: None,
            single_file: Arc::default(),
            text_file,
        })
    }

    /// A receiver outside Pantry can accept a larger drop than Pantry can import.
    pub fn from_group(contents: &[Content], directory: &Path) -> Result<Self, TransferError> {
        let owned = match encode_items(contents) {
            Ok(owned) => Some(owned),
            Err(TransferError::TooLarge) => None,
            Err(error) => return Err(error),
        };
        Self::group(contents, directory, owned)
    }

    pub fn from_clipboard_group(
        contents: &[Content],
        directory: &Path,
    ) -> Result<Self, TransferError> {
        Self::group(contents, directory, Some(encode_items(contents)?))
    }

    /// Each text item contributes its configured external format. The owned
    /// representation also preserves the complete ordered selection in Pantry.
    fn group(
        contents: &[Content],
        directory: &Path,
        owned: Option<Arc<[u8]>>,
    ) -> Result<Self, TransferError> {
        let mut staged = None;
        let mut stage = |name: &str, bytes: &[u8]| -> Result<PathBuf, TransferError> {
            if staged.is_none() {
                create_private_directory(directory)?;
                staged = Some(Arc::new(StagedFiles(directory.to_path_buf())));
            }
            let path = directory.join(name);
            fs::write(&path, bytes)?;
            Ok(path)
        };
        let mut uris = String::new();
        let mut text = String::new();
        let mut reference_paths = Vec::new();
        for (index, content) in contents.iter().enumerate() {
            let path = match content {
                Content::Reference { path, .. } => path.clone(),
                Content::Text(value) | Content::Link(value) => {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    if value.len() > MAX_TEXT_BYTES.saturating_sub(text.len()) {
                        return Err(TransferError::TooLarge);
                    }
                    text.push_str(value);
                    if matches!(content, Content::Link(_)) {
                        uris.push_str(value.trim());
                        uris.push_str("\r\n");
                    }
                    continue;
                }
                Content::TextFile { text, extension } => {
                    let name = if contents.len() == 1 {
                        extension.file_name()
                    } else {
                        format!("text-{}.{}", index + 1, extension.as_str())
                    };
                    stage(&name, text.as_bytes())?
                }
                Content::Png(png) => stage(&format!("image-{index}.png"), png)?,
                Content::Jpeg(jpeg) => stage(&format!("image-{index}.jpg"), jpeg)?,
                Content::Webp(webp) => stage(&format!("image-{index}.webp"), webp)?,
                Content::Jxl(jxl) => stage(&format!("image-{index}.jxl"), jxl)?,
                Content::Avif(avif) => stage(&format!("image-{index}.avif"), avif)?,
                Content::LinkedImage { format, bytes, .. } => {
                    stage(&format!("image-{index}.{}", format.extension()), bytes)?
                }
            };
            append_file_uri(&mut uris, &path)?;
            reference_paths.push(path);
        }
        let mut representations = Vec::new();
        if let Some(owned) = owned {
            representations.push((MIME_PANTRY_ITEMS.into(), owned));
        }
        if !reference_paths.is_empty() {
            representations.push((MIME_URI.into(), Arc::from(uris.into_bytes())));
        }
        if !text.is_empty() {
            representations.extend(text_representations(&text));
        }
        Ok(Self {
            representations,
            reference_paths,
            staged,
            single_file: Arc::default(),
            text_file: None,
        })
    }

    /// Retain generated paths for a receiver without keeping the wire payload.
    pub fn staged_files(&self) -> Option<Arc<StagedFiles>> {
        self.staged.clone()
    }

    pub fn bytes_for(&self, mime: &str) -> Option<Arc<[u8]>> {
        self.representations
            .iter()
            .find(|(format, _)| format == mime)
            .map(|(_, bytes)| bytes.clone())
    }

    /// Add a file-compatible image representation only to the native drag offer.
    /// Both formats share the original bytes; clipboard offers stay unchanged.
    pub fn for_drag(&self) -> Self {
        let mut offer = self.clone();
        for (mime, file_mime) in [
            (MIME_PNG, MIME_PNG_FILE),
            (MIME_JPEG, MIME_JPEG_FILE),
            (MIME_WEBP, MIME_WEBP_FILE),
            (MIME_JXL, MIME_JXL_FILE),
            (MIME_AVIF, MIME_AVIF_FILE),
        ] {
            if let Some(bytes) = self.bytes_for(mime)
                && self.bytes_for(file_mime).is_none()
            {
                offer.representations.push((file_mime.into(), bytes));
            }
        }
        offer
    }

    /// Prepare compatibility representations before publishing the clipboard offer.
    /// Call on a worker: image decoding and file staging do not belong on the UI thread.
    pub fn for_copy(&self, directory: &Path) -> Result<Self, TransferError> {
        let mut offer = self.clone();
        if let Some((text, extension)) = &self.text_file {
            offer.stage_single_file(directory, &extension.file_name(), text.as_bytes())?;
        }
        for format in [
            ImageFormat::Jpeg,
            ImageFormat::Webp,
            ImageFormat::Jxl,
            ImageFormat::Avif,
        ] {
            if let Some(bytes) = self.bytes_for(image_mime(format)) {
                let name = format!("pantry-image.{}", format.extension());
                offer.stage_single_file(directory, &name, &bytes)?;
                // File-paste targets consume the original named image. Pantry
                // consumes owned contents so it never retains a staged path.
                if offer.bytes_for(MIME_PANTRY_ITEMS).is_none() {
                    let content = owned_image(format, bytes);
                    offer.representations.push((
                        MIME_PANTRY_ITEMS.into(),
                        encode_items(std::slice::from_ref(&content))?,
                    ));
                }
                break;
            }
        }
        offer.add_clipboard_png(MAX_IMAGE_BYTES)?;
        Ok(offer)
    }

    fn add_clipboard_png(&mut self, max_bytes: usize) -> Result<(), TransferError> {
        if self.bytes_for(MIME_PNG).is_none() {
            for format in [
                ImageFormat::Jpeg,
                ImageFormat::Webp,
                ImageFormat::Jxl,
                ImageFormat::Avif,
            ] {
                if let Some(bytes) = self.bytes_for(image_mime(format)) {
                    match clipboard_png(&bytes, format, max_bytes) {
                        Ok(png) => self.representations.push((MIME_PNG.into(), png)),
                        // A receiver accepting the original encoding can still
                        // use this copy when its PNG representation is too large.
                        Err(TransferError::TooLarge) => {}
                        Err(error) => return Err(error),
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    /// Prepare the file representation on a transfer worker, outside the UI thread.
    pub fn for_file_drag(&self, directory: &Path) -> Result<Self, TransferError> {
        let mut offer = self.for_drag();
        if let Some((text, extension)) = &self.text_file {
            offer.stage_single_file(directory, &extension.file_name(), text.as_bytes())?;
        } else if let Some(png) = self.bytes_for(MIME_PNG) {
            offer.stage_single_file(directory, "pantry-image.png", &png)?;
        } else if let Some(jpeg) = self.bytes_for(MIME_JPEG) {
            offer.stage_single_file(directory, "pantry-image.jpg", &jpeg)?;
        } else if let Some(webp) = self.bytes_for(MIME_WEBP) {
            offer.stage_single_file(directory, "pantry-image.webp", &webp)?;
        } else if let Some(jxl) = self.bytes_for(MIME_JXL) {
            offer.stage_single_file(directory, "pantry-image.jxl", &jxl)?;
        } else if let Some(avif) = self.bytes_for(MIME_AVIF) {
            offer.stage_single_file(directory, "pantry-image.avif", &avif)?;
        }
        Ok(offer)
    }

    fn stage_single_file(
        &mut self,
        directory: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), TransferError> {
        if self.bytes_for(MIME_URI).is_some() {
            return Ok(());
        }
        if self.single_file.get().is_none() {
            create_private_directory(directory)?;
            let staged = Arc::new(StagedFiles(directory.to_path_buf()));
            fs::write(directory.join(name), bytes)?;
            // Clones share the cached file. A concurrent loser removes its own directory.
            let _ = self.single_file.set(staged);
        }
        let staged = self.single_file.get().unwrap();
        let path = staged.0.join(name);
        let mut uris = String::new();
        append_file_uri(&mut uris, &path)?;
        self.representations
            .push((MIME_URI.into(), uris.into_bytes().into()));
        self.reference_paths.push(path);
        Ok(())
    }

    /// Call on an IO worker immediately before serving a file offer.
    pub fn validate_reference(&self) -> Result<(), TransferError> {
        for path in &self.reference_paths {
            reference(path)?;
        }
        Ok(())
    }

    /// Ordered files and directories for native file lists, including staged
    /// attachments. Keep the offer alive until the receiver has used them.
    pub fn reference_paths(&self) -> &[PathBuf] {
        &self.reference_paths
    }

    pub fn references_file(&self) -> bool {
        !self.reference_paths.is_empty()
    }
}

fn append_file_uri(uris: &mut String, path: &Path) -> Result<(), TransferError> {
    let uri = Url::from_file_path(path).map_err(|_| TransferError::InvalidPath)?;
    uris.push_str(uri.as_str());
    uris.push_str("\r\n");
    Ok(())
}

fn create_private_directory(directory: &Path) -> Result<(), std::io::Error> {
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)
}

struct ItemPayload<'a> {
    kind: u8,
    bytes: &'a [u8],
    extension: Option<&'a str>,
}

impl ItemPayload<'_> {
    fn len(&self) -> usize {
        self.bytes.len() + self.extension.map_or(0, |extension| 1 + extension.len())
    }
}

fn item_payload(content: &Content) -> Result<ItemPayload<'_>, TransferError> {
    let mut extension = None;
    let (kind, bytes, limit) = match content {
        Content::Text(text) => (0, text.as_bytes(), MAX_TEXT_BYTES),
        Content::TextFile {
            text,
            extension: suffix,
        } => {
            extension = Some(suffix.as_str());
            (5, text.as_bytes(), MAX_TEXT_BYTES)
        }
        Content::Link(text) => (1, text.as_bytes(), MAX_TEXT_BYTES),
        Content::Reference { path, directory } => {
            let bytes = path.as_os_str().as_encoded_bytes();
            if !path.is_absolute() || bytes.contains(&0) {
                return Err(TransferError::InvalidPath);
            }
            #[cfg(not(unix))]
            if std::str::from_utf8(bytes).is_err() {
                return Err(TransferError::InvalidPath);
            }
            (if *directory { 3 } else { 2 }, bytes, MAX_TEXT_BYTES)
        }
        Content::Png(png) => (4, png.as_ref(), MAX_IMAGE_BYTES),
        Content::Jpeg(jpeg) => (6, jpeg.as_ref(), MAX_IMAGE_BYTES),
        Content::Webp(webp) => (7, webp.as_ref(), MAX_IMAGE_BYTES),
        Content::Jxl(jxl) => (8, jxl.as_ref(), MAX_IMAGE_BYTES),
        Content::Avif(avif) => (9, avif.as_ref(), MAX_IMAGE_BYTES),
        // External offers carry the active image representation. Its saved URL
        // stays with the shelf item and in direct shelf-to-shelf transfers.
        Content::LinkedImage { format, bytes, .. } => {
            let kind = match format {
                ImageFormat::Png => 4,
                ImageFormat::Jpeg => 6,
                ImageFormat::Webp => 7,
                ImageFormat::Jxl => 8,
                ImageFormat::Avif => 9,
            };
            (kind, bytes.as_ref(), MAX_IMAGE_BYTES)
        }
    };
    if bytes.len() > limit {
        return Err(TransferError::TooLarge);
    }
    Ok(ItemPayload {
        kind,
        bytes,
        extension,
    })
}

/// Fixed framing avoids base64 expansion and JSON arrays for image/path bytes.
/// Check the entire size before allocating or creating temporary files.
fn encode_items(contents: &[Content]) -> Result<Arc<[u8]>, TransferError> {
    if contents.is_empty() {
        return Err(TransferError::Empty);
    }
    if contents.len() > pantry_core::MAX_IMPORT_ITEMS {
        return Err(TransferError::TooLarge);
    }
    let mut length = ITEMS_HEADER.len() + 4;
    for content in contents {
        let payload = item_payload(content)?;
        length = length
            .checked_add(9)
            .and_then(|n| n.checked_add(payload.len()))
            .filter(|n| *n <= MAX_SESSION_BYTES)
            .ok_or(TransferError::TooLarge)?;
    }
    let mut bytes = Vec::with_capacity(length);
    bytes.extend_from_slice(ITEMS_HEADER);
    bytes.extend_from_slice(&(contents.len() as u32).to_le_bytes());
    for content in contents {
        let payload = item_payload(content)?;
        bytes.push(payload.kind);
        bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        if let Some(extension) = payload.extension {
            bytes.push(extension.len() as u8);
            bytes.extend_from_slice(extension.as_bytes());
        }
        bytes.extend_from_slice(payload.bytes);
    }
    Ok(bytes.into())
}

fn take_item_bytes<'a>(bytes: &mut &'a [u8], length: usize) -> Result<&'a [u8], TransferError> {
    if length > bytes.len() {
        return Err(TransferError::InvalidGroup);
    }
    let (part, remaining) = bytes.split_at(length);
    *bytes = remaining;
    Ok(part)
}

fn decode_items(bytes: &[u8]) -> Result<Vec<Content>, TransferError> {
    let mut remaining = bytes
        .strip_prefix(ITEMS_HEADER)
        .ok_or(TransferError::InvalidGroup)?;
    let count =
        u32::from_le_bytes(take_item_bytes(&mut remaining, 4)?.try_into().unwrap()) as usize;
    if count == 0 || count > pantry_core::MAX_IMPORT_ITEMS {
        return Err(TransferError::TooLarge);
    }
    let mut contents = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = take_item_bytes(&mut remaining, 1)?[0];
        let length = u64::from_le_bytes(take_item_bytes(&mut remaining, 8)?.try_into().unwrap());
        let length = usize::try_from(length).map_err(|_| TransferError::TooLarge)?;
        let payload = take_item_bytes(&mut remaining, length)?;
        let content = match kind {
            0 | 1 => {
                if payload.len() > MAX_TEXT_BYTES {
                    return Err(TransferError::TooLarge);
                }
                let text = std::str::from_utf8(payload).map_err(|_| TransferError::InvalidText)?;
                if kind == 0 {
                    Content::plain_text(text).map_err(|_| TransferError::InvalidText)?
                } else {
                    match Content::text(text) {
                        Ok(content @ Content::Link(_)) => content,
                        _ => return Err(TransferError::InvalidText),
                    }
                }
            }
            2 | 3 => {
                if payload.len() > MAX_TEXT_BYTES {
                    return Err(TransferError::TooLarge);
                }
                if payload.contains(&0) {
                    return Err(TransferError::InvalidPath);
                }
                #[cfg(unix)]
                let path = {
                    use std::os::unix::ffi::OsStringExt;
                    PathBuf::from(std::ffi::OsString::from_vec(payload.to_vec()))
                };
                #[cfg(not(unix))]
                let path = PathBuf::from(
                    std::str::from_utf8(payload).map_err(|_| TransferError::InvalidPath)?,
                );
                if !path.is_absolute() {
                    return Err(TransferError::InvalidPath);
                }
                let content = reference(&path)?;
                if !matches!(&content, Content::Reference { directory, .. } if *directory == (kind == 3))
                {
                    return Err(TransferError::InvalidPath);
                }
                content
            }
            4 => {
                validate_png(payload)?;
                Content::Png(payload.into())
            }
            6 => {
                validate_image(payload, image::ImageFormat::Jpeg)?;
                Content::Jpeg(payload.into())
            }
            7 => {
                validate_image(payload, image::ImageFormat::WebP)?;
                Content::Webp(payload.into())
            }
            8 => {
                decode_jpeg_xl(payload)?;
                Content::Jxl(payload.into())
            }
            9 => {
                decode_avif(payload)?;
                Content::Avif(payload.into())
            }
            5 => {
                let mut text = payload;
                let length = take_item_bytes(&mut text, 1)?[0] as usize;
                let extension = std::str::from_utf8(take_item_bytes(&mut text, length)?)
                    .map_err(|_| TransferError::InvalidGroup)?
                    .parse()
                    .map_err(|_| TransferError::InvalidGroup)?;
                if text.len() > MAX_TEXT_BYTES {
                    return Err(TransferError::TooLarge);
                }
                let text = std::str::from_utf8(text).map_err(|_| TransferError::InvalidText)?;
                Content::plain_text(text)
                    .and_then(|content| content.with_file_extension(Some(extension)))
                    .map_err(|_| TransferError::InvalidText)?
            }
            _ => return Err(TransferError::InvalidGroup),
        };
        contents.push(content);
    }
    if !remaining.is_empty() {
        return Err(TransferError::InvalidGroup);
    }
    Ok(contents)
}

fn text_representations(text: &str) -> Vec<(String, Arc<[u8]>)> {
    let bytes: Arc<[u8]> = text.as_bytes().into();
    [MIME_TEXT, "text/plain", "UTF8_STRING"]
        .into_iter()
        .map(|mime| (mime.into(), bytes.clone()))
        .collect()
}

pub fn preferred_mime(formats: &[String]) -> Option<String> {
    if formats.iter().any(|mime| mime == MIME_PANTRY_ITEMS) {
        return Some(MIME_PANTRY_ITEMS.into());
    }
    // Browsers and Pantry can offer an image alongside a short-lived file
    // promise. Own the encoded bytes rather than retaining that temporary path.
    if formats.iter().any(|mime| {
        matches!(
            mime.as_str(),
            MIME_MOZ_NATIVE_IMAGE
                | MIME_PNG_FILE
                | MIME_JPEG_FILE
                | MIME_WEBP_FILE
                | MIME_JXL_FILE
                | MIME_AVIF_FILE
        )
    }) && let Some(mime) = [MIME_JXL, MIME_AVIF, MIME_JPEG, MIME_WEBP, MIME_PNG]
        .into_iter()
        .find(|mime| formats.iter().any(|format| format == mime))
    {
        return Some(mime.into());
    }
    [
        MIME_URI,
        MIME_JXL,
        MIME_AVIF,
        MIME_JPEG,
        MIME_WEBP,
        MIME_PNG,
        MIME_TEXT,
        MIME_TEXT_SPACED,
        "text/plain",
        "UTF8_STRING",
    ]
    .into_iter()
    .find(|mime| formats.iter().any(|format| format == mime))
    .map(str::to_owned)
}

pub fn preferred_drop_mime(formats: &[String]) -> Option<String> {
    let preferred = preferred_mime(formats)?;
    // GTK can append a UTF-8 alias after advertising its initial drag formats.
    // Firefox selection drags may return an empty pipe for that late alias.
    if preferred == MIME_TEXT {
        return formats
            .iter()
            .find(|mime| matches!(mime.as_str(), MIME_TEXT | MIME_TEXT_SPACED))
            .cloned();
    }
    // Firefox advertises JPEG for an RGBA drag image even when GdkPixbuf cannot
    // encode RGBA as JPEG. The offered PNG keeps the alpha channel.
    if preferred == MIME_JPEG
        && formats.iter().any(|mime| mime == MIME_MOZ_NATIVE_IMAGE)
        && formats.iter().any(|mime| mime == MIME_PNG)
    {
        Some(MIME_PNG.into())
    } else {
        Some(preferred)
    }
}

/// Editors accept only text, even when the clipboard also offers files or images.
pub fn preferred_text_mime(formats: &[String]) -> Option<String> {
    [MIME_TEXT, MIME_TEXT_SPACED, "text/plain", "UTF8_STRING"]
        .into_iter()
        .find(|mime| formats.iter().any(|format| format == mime))
        .map(str::to_owned)
}

pub fn limit_for(mime: &str) -> usize {
    if mime == MIME_PANTRY_ITEMS {
        MAX_SESSION_BYTES
    } else if matches!(
        mime,
        MIME_PNG | MIME_JPEG | MIME_WEBP | MIME_JXL | MIME_AVIF
    ) {
        MAX_IMAGE_BYTES
    } else {
        MAX_TEXT_BYTES
    }
}

pub fn decode(mime: &str, bytes: &[u8]) -> Result<Vec<Content>, TransferError> {
    if bytes.len() > limit_for(mime) {
        return Err(TransferError::TooLarge);
    }
    match mime {
        MIME_PANTRY_ITEMS => decode_items(bytes),
        MIME_URI => {
            let text = std::str::from_utf8(bytes).map_err(|_| TransferError::InvalidText)?;
            let mut result = Vec::new();
            for line in text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
            {
                if result.len() >= pantry_core::MAX_IMPORT_ITEMS {
                    return Err(TransferError::TooLarge);
                }
                let url = Url::parse(line).map_err(|_| TransferError::InvalidUri)?;
                match url.scheme() {
                    "file" => {
                        if url.host_str().is_some_and(|host| host != "localhost")
                            || url.query().is_some()
                            || url.fragment().is_some()
                        {
                            return Err(TransferError::InvalidUri);
                        }
                        let path = url.to_file_path().map_err(|_| TransferError::InvalidPath)?;
                        if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
                            return Err(TransferError::InvalidPath);
                        }
                        result.push(reference(&path)?);
                    }
                    "https" | "http" => {
                        result.push(Content::text(line).map_err(|_| TransferError::InvalidUri)?)
                    }
                    _ => return Err(TransferError::InvalidUri),
                }
            }
            if result.is_empty() {
                return Err(TransferError::Empty);
            }
            Ok(result)
        }
        MIME_PNG => {
            validate_png(bytes)?;
            Ok(vec![Content::Png(bytes.into())])
        }
        MIME_JPEG => {
            validate_image(bytes, image::ImageFormat::Jpeg)?;
            Ok(vec![Content::Jpeg(bytes.into())])
        }
        MIME_WEBP => {
            validate_image(bytes, image::ImageFormat::WebP)?;
            Ok(vec![Content::Webp(bytes.into())])
        }
        MIME_JXL => {
            decode_jpeg_xl(bytes)?;
            Ok(vec![Content::Jxl(bytes.into())])
        }
        MIME_AVIF => {
            decode_avif(bytes)?;
            Ok(vec![Content::Avif(bytes.into())])
        }
        MIME_TEXT | MIME_TEXT_SPACED | "text/plain" | "UTF8_STRING" => {
            let text = std::str::from_utf8(bytes).map_err(|_| TransferError::InvalidText)?;
            Ok(vec![Content::text(text).map_err(|_| TransferError::Empty)?])
        }
        _ => Err(TransferError::UnsupportedMime),
    }
}

pub fn reference(path: &Path) -> Result<Content, TransferError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let metadata = absolute.metadata()?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(TransferError::InvalidPath);
    }
    Ok(Content::Reference {
        path: absolute,
        directory: metadata.is_dir(),
    })
}

fn validate_png(bytes: &[u8]) -> Result<(), TransferError> {
    validate_image(bytes, image::ImageFormat::Png)
}

pub fn validate_image(bytes: &[u8], format: image::ImageFormat) -> Result<(), TransferError> {
    image_reader(bytes, format)?
        .decode()
        .map_err(|_| TransferError::InvalidImage)?;
    Ok(())
}

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC as u64);
    limits
}

pub fn jpeg_xl_to_png(bytes: &[u8], max_bytes: usize) -> Result<Arc<[u8]>, TransferError> {
    encode_png(decode_jpeg_xl(bytes)?, max_bytes)
}

pub fn avif_to_png(bytes: &[u8], max_bytes: usize) -> Result<Arc<[u8]>, TransferError> {
    encode_png(decode_avif(bytes)?, max_bytes)
}

fn image_reader(
    bytes: &[u8],
    format: image::ImageFormat,
) -> Result<image::ImageReader<Cursor<&[u8]>>, TransferError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(TransferError::TooLarge);
    }
    let dimensions = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| TransferError::InvalidImage)?;
    if dimensions.0 == 0
        || dimensions.1 == 0
        || u64::from(dimensions.0) * u64::from(dimensions.1) > MAX_PIXELS
    {
        return Err(TransferError::TooLarge);
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(image_limits());
    Ok(reader)
}

fn clipboard_png(
    bytes: &[u8],
    format: ImageFormat,
    max_bytes: usize,
) -> Result<Arc<[u8]>, TransferError> {
    let format = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Jxl => return jpeg_xl_to_png(bytes, max_bytes),
        ImageFormat::Avif => return avif_to_png(bytes, max_bytes),
    };
    raster_to_png(bytes, format, max_bytes)
}

pub fn raster_to_png(
    bytes: &[u8],
    format: image::ImageFormat,
    max_bytes: usize,
) -> Result<Arc<[u8]>, TransferError> {
    let mut decoder = image_reader(bytes, format)?
        .into_decoder()
        .map_err(|_| TransferError::InvalidImage)?;
    let mut limits = image_limits();
    limits
        .reserve(decoder.total_bytes())
        .map_err(|_| TransferError::TooLarge)?;
    decoder
        .set_limits(limits)
        .map_err(|_| TransferError::InvalidImage)?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded =
        image::DynamicImage::from_decoder(decoder).map_err(|_| TransferError::InvalidImage)?;
    decoded.apply_orientation(orientation);
    encode_png(decoded, max_bytes)
}

fn encode_png(decoded: image::DynamicImage, max_bytes: usize) -> Result<Arc<[u8]>, TransferError> {
    let mut png = Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| TransferError::InvalidImage)?;
    let png = png.into_inner();
    if png.len() > max_bytes {
        return Err(TransferError::TooLarge);
    }
    Ok(png.into())
}

#[derive(Debug, Error)]
pub enum TransferError {
    #[error("The Pantry item selection is malformed.")]
    InvalidGroup,
    #[error("Unsupported clipboard/drop format.")]
    UnsupportedMime,
    #[error("The transfer exceeds the prototype's resource limit.")]
    TooLarge,
    #[error("The offer has no supported content.")]
    Empty,
    #[error("The transfer is not valid UTF-8 text.")]
    InvalidText,
    #[error("The offer contains an invalid or unsupported URI.")]
    InvalidUri,
    #[error("The offer contains an invalid or unsupported file path.")]
    InvalidPath,
    #[error("The image is malformed or exceeds the decoder limits.")]
    InvalidImage,
    #[error("Cannot access the source: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    fn clipboard_directory() -> PathBuf {
        std::env::temp_dir().join(format!(
            "pantry-clipboard-group-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn clipboard_text_groups_keep_exact_text_order_and_types_without_file_representations() {
        let directory = clipboard_directory();
        let contents = [
            Content::plain_text("https://example.org/plain-url").unwrap(),
            Content::text("  first note\nwith another line\n").unwrap(),
            Content::text(" https://example.org/a%20b?q=x#part ").unwrap(),
        ];
        let offer = Offer::from_clipboard_group(&contents, &directory).unwrap();
        assert_eq!(offer.bytes_for(MIME_TEXT).unwrap().as_ref(),
            b"https://example.org/plain-url\n  first note\nwith another line\n\n https://example.org/a%20b?q=x#part ");
        assert!(offer.bytes_for(MIME_URI).is_none());
        assert!(!offer.references_file());
        assert!(!directory.exists());
        let formats: Vec<_> = offer
            .representations
            .iter()
            .map(|(mime, _)| mime.clone())
            .collect();
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_PANTRY_ITEMS));
        let imported = decode(
            MIME_PANTRY_ITEMS,
            &offer.bytes_for(MIME_PANTRY_ITEMS).unwrap(),
        )
        .unwrap();
        assert!(
            matches!(&imported[..], [Content::Text(plain), Content::Text(note), Content::Link(link)]
            if plain.as_ref() == "https://example.org/plain-url"
                && note.as_ref() == "  first note\nwith another line\n"
                && link.as_ref() == " https://example.org/a%20b?q=x#part ")
        );
    }

    #[test]
    fn clipboard_mixed_groups_keep_private_staged_bytes_until_the_final_offer_drops() {
        let directory = clipboard_directory();
        let original = directory.with_extension("original");
        fs::write(&original, b"untouched reference bytes").unwrap();
        let png: Arc<[u8]> = b"exact image bytes".as_slice().into();
        let contents = [
            Content::Reference {
                path: original.clone(),
                directory: false,
            },
            Content::Png(png.clone()),
            Content::plain_text("note\nwith whitespace \n")
                .unwrap()
                .with_file_extension(Some(".json".parse().unwrap()))
                .unwrap(),
            Content::plain_text("ordinary text").unwrap(),
        ];
        let offer = Offer::from_clipboard_group(&contents, &directory).unwrap();
        offer.validate_reference().unwrap();
        let paths: Vec<_> = std::str::from_utf8(&offer.bytes_for(MIME_URI).unwrap())
            .unwrap()
            .lines()
            .map(|uri| Url::parse(uri).unwrap().to_file_path().unwrap())
            .collect();
        assert_eq!(paths.len(), 3);
        assert_eq!(offer.reference_paths(), paths);
        assert_eq!(paths[0], original);
        assert_eq!(fs::read(&paths[1]).unwrap(), png.as_ref());
        assert_eq!(paths[2].file_name().unwrap(), "text-3.json");
        assert_eq!(fs::read(&paths[2]).unwrap(), b"note\nwith whitespace \n");
        assert_eq!(
            offer.bytes_for(MIME_TEXT).unwrap().as_ref(),
            b"ordinary text"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let retained = offer.clone();
        drop(offer);
        assert!(directory.exists());
        retained.validate_reference().unwrap();
        drop(retained);
        assert!(!directory.exists());
        assert_eq!(fs::read(&original).unwrap(), b"untouched reference bytes");
        fs::remove_file(original).unwrap();
    }

    #[test]
    fn clipboard_groups_reject_empty_and_oversized_text_without_leaving_staged_files() {
        let directory = clipboard_directory();
        assert!(matches!(
            Offer::from_clipboard_group(&[], &directory),
            Err(TransferError::Empty)
        ));
        let contents = [
            Content::Text("a".repeat(MAX_TEXT_BYTES).into()),
            Content::Text("b".into()),
        ];
        assert!(matches!(
            Offer::from_clipboard_group(&contents, &directory),
            Err(TransferError::TooLarge)
        ));
        assert!(!directory.exists());
    }

    #[test]
    fn clipboard_mixed_groups_reimport_owned_items_after_staging_disappears() {
        let directory = clipboard_directory();
        let original = directory.with_extension("original");
        let folder = directory.with_extension("folder");
        fs::write(&original, b"original").unwrap();
        fs::create_dir(&folder).unwrap();
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let png: Arc<[u8]> = encoded.into_inner().into();
        let contents = [
            Content::plain_text("https://example.org/plain-url").unwrap(),
            Content::text(" https://example.org/a%20b?q=raw#part ").unwrap(),
            Content::Reference {
                path: original.clone(),
                directory: false,
            },
            Content::Reference {
                path: folder.clone(),
                directory: true,
            },
            Content::Png(png.clone()),
        ];
        let offer = Offer::from_clipboard_group(&contents, &directory).unwrap();
        let wire = offer
            .bytes_for(MIME_PANTRY_ITEMS)
            .expect("owned private group representation");
        let formats: Vec<_> = offer
            .representations
            .iter()
            .map(|(mime, _)| mime.clone())
            .collect();
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_PANTRY_ITEMS));
        drop(offer);
        assert!(!directory.exists());
        let imported = decode(MIME_PANTRY_ITEMS, &wire).unwrap();
        assert_eq!(imported, contents);
        assert_eq!(fs::read(original.clone()).unwrap(), b"original");
        fs::remove_file(original).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn oversized_private_clipboard_group_fails_before_creating_staging() {
        let directory = clipboard_directory();
        let one_megabyte: Arc<[u8]> = vec![0; 1024 * 1024].into();
        let contents = vec![Content::Png(one_megabyte); 128];
        assert_eq!(limit_for(MIME_PANTRY_ITEMS), pantry_core::MAX_SESSION_BYTES);
        assert!(matches!(
            Offer::from_clipboard_group(&contents, &directory),
            Err(TransferError::TooLarge)
        ));
        assert!(!directory.exists());
    }

    fn private_wire(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut wire = b"PANTRY\0\x01".to_vec();
        wire.extend_from_slice(&1_u32.to_le_bytes());
        wire.push(kind);
        wire.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        wire.extend_from_slice(payload);
        wire
    }

    #[test]
    fn text_file_wire_import_copies_and_drags_the_original_bytes_as_a_named_file() {
        let directory = clipboard_directory();
        let wire = private_wire(5, "\x04json  {\"name\": \"piñata\"}\r\n".as_bytes());
        let items = decode(MIME_PANTRY_ITEMS, &wire).unwrap();
        let offer = Offer::from_content(&items[0]).unwrap();
        let drag = offer.for_file_drag(&directory).unwrap();
        assert!(drag.bytes_for(MIME_TEXT).is_none());
        assert!(drag.bytes_for("text/plain").is_none());
        assert!(drag.bytes_for("UTF8_STRING").is_none());
        let uris = drag.bytes_for(MIME_URI).unwrap();
        let path = Url::parse(std::str::from_utf8(&uris).unwrap().trim_end())
            .unwrap()
            .to_file_path()
            .unwrap();
        assert_eq!(path.file_name().unwrap(), "text.json");
        assert_eq!(
            fs::read(path).unwrap(),
            "  {\"name\": \"piñata\"}\r\n".as_bytes()
        );
        assert_eq!(drag.bytes_for(MIME_PANTRY_ITEMS).unwrap().as_ref(), wire);
        let copy = offer.for_copy(&directory.with_extension("copy")).unwrap();
        assert_eq!(copy.bytes_for(MIME_URI), Some(uris));
        assert!(copy.bytes_for(MIME_TEXT).is_none());
        assert!(copy.bytes_for("text/plain").is_none());
        assert!(copy.bytes_for("UTF8_STRING").is_none());
        drop(offer);
        drop(copy);
        assert!(directory.exists());
        drop(drag);
        assert!(!directory.exists());
    }

    #[test]
    fn private_clipboard_decoder_rejects_malformed_framing_and_payloads() {
        let valid = private_wire(0, b"note");
        for end in 0..valid.len() {
            assert!(
                decode(MIME_PANTRY_ITEMS, &valid[..end]).is_err(),
                "truncated at {end}"
            );
        }
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(matches!(
            decode(MIME_PANTRY_ITEMS, &trailing),
            Err(TransferError::InvalidGroup)
        ));
        let mut huge_length = valid.clone();
        huge_length[13..21].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode(MIME_PANTRY_ITEMS, &huge_length).is_err());
        let mut huge_count = valid;
        huge_count[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            decode(MIME_PANTRY_ITEMS, &huge_count),
            Err(TransferError::TooLarge)
        ));
        for (kind, payload) in [
            (255, b"unknown".as_slice()),
            (0, b"\xff"),
            (0, b""),
            (1, b"not a URL"),
            (2, b"relative.txt"),
            (2, b"/tmp/a\0b"),
            (4, b"not a PNG"),
            (5, b"\x06../badtext"),
            (5, b"\x04json"),
        ] {
            assert!(
                decode(MIME_PANTRY_ITEMS, &private_wire(kind, payload)).is_err(),
                "invalid kind {kind}"
            );
        }
        assert!(matches!(
            decode(
                MIME_PANTRY_ITEMS,
                &private_wire(0, &vec![b'a'; MAX_TEXT_BYTES + 1])
            ),
            Err(TransferError::TooLarge)
        ));
    }

    #[test]
    fn private_clipboard_preserves_reference_kind_and_rejects_invalid_source_paths() {
        let directory = clipboard_directory();
        let contents = [Content::Reference {
            path: "relative.txt".into(),
            directory: false,
        }];
        assert!(matches!(
            Offer::from_clipboard_group(&contents, &directory),
            Err(TransferError::InvalidPath)
        ));
        assert!(!directory.exists());
        let path = directory.with_extension("file");
        fs::write(&path, b"file").unwrap();
        assert!(matches!(
            decode(
                MIME_PANTRY_ITEMS,
                &private_wire(3, path.as_os_str().as_encoded_bytes())
            ),
            Err(TransferError::InvalidPath)
        ));
        fs::remove_file(path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_clipboard_preserves_non_utf8_and_noncanonical_reference_paths() {
        use std::os::unix::ffi::OsStringExt;
        let directory = clipboard_directory();
        let parent = directory.with_extension("original");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(parent.join("nested")).unwrap();
        let path = parent
            .join("nested/..")
            .join(std::ffi::OsString::from_vec(b"name-\xff".to_vec()));
        fs::write(&path, b"original").unwrap();
        let contents = [Content::Reference {
            path,
            directory: false,
        }];
        let offer = Offer::from_clipboard_group(&contents, &directory).unwrap();
        assert_eq!(
            decode(
                MIME_PANTRY_ITEMS,
                &offer.bytes_for(MIME_PANTRY_ITEMS).unwrap()
            )
            .unwrap(),
            contents
        );
        drop(offer);
        fs::remove_dir_all(parent).unwrap();
    }

    use super::*;

    #[test]
    fn avif_mime_is_preferred_to_jpeg_and_preserves_named_drops() {
        let formats = [MIME_PNG, MIME_WEBP, MIME_JPEG, "image/avif"].map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/avif"));

        let formats = [
            MIME_URI,
            MIME_PNG,
            "image/avif",
            "application/octet-stream;name=\"pantry-image.avif\"",
        ]
        .map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/avif"));

        let formats = [MIME_JXL, "image/avif"].map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_JXL));
    }

    #[test]
    fn avif_copy_and_drag_keep_original_bytes_and_offer_an_oriented_png() {
        let original = include_bytes!("../../../tests/fixtures/previews/avif-alpha-rotated.avif");
        let content = decode(MIME_AVIF, original).unwrap().remove(0);
        assert!(matches!(&content, Content::Avif(bytes) if bytes.as_ref() == original));
        let offer = Offer::from_content(&content).unwrap();
        let directory = clipboard_directory();
        let copy = offer.for_copy(&directory).unwrap();
        assert_eq!(copy.bytes_for(MIME_AVIF).unwrap().as_ref(), original);
        assert_eq!(
            fs::read(directory.join("pantry-image.avif")).unwrap(),
            original
        );
        let png = image::load_from_memory(&copy.bytes_for(MIME_PNG).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(png.dimensions(), (4, 6));
        assert_eq!(png.get_pixel(0, 0)[3], 255);
        assert_eq!(png.get_pixel(0, 5)[3], 128);

        let drag = offer.for_file_drag(&directory).unwrap();
        assert_eq!(drag.bytes_for(MIME_AVIF_FILE).unwrap().as_ref(), original);
        assert_eq!(drag.bytes_for(MIME_URI), copy.bytes_for(MIME_URI));

        let selected = copy.bytes_for(MIME_PANTRY_ITEMS).unwrap();
        assert_eq!(selected.as_ref(), private_wire(9, original));
        assert_eq!(decode(MIME_PANTRY_ITEMS, &selected).unwrap(), vec![content]);
        assert!(matches!(
            decode(MIME_AVIF, &original[..32]),
            Err(TransferError::InvalidImage)
        ));
    }

    #[test]
    fn jpeg_xl_copy_and_drag_keep_original_bytes_and_offer_a_png_fallback() {
        let original = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let content = decode("image/jxl", original).unwrap().remove(0);
        let offer = Offer::from_content(&content).unwrap();
        let directory = clipboard_directory();
        let copy = offer.for_copy(&directory).unwrap();
        assert_eq!(copy.bytes_for("image/jxl").unwrap().as_ref(), original);
        assert_eq!(
            fs::read(directory.join("pantry-image.jxl")).unwrap(),
            original
        );
        let png = image::load_from_memory(&copy.bytes_for(MIME_PNG).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(png.dimensions(), (3, 2));
        assert_eq!(png.get_pixel(0, 0).0, [40, 160, 90, 80]);
        let selected = copy.bytes_for(MIME_PANTRY_ITEMS).unwrap();
        assert_eq!(decode(MIME_PANTRY_ITEMS, &selected).unwrap(), vec![content]);

        let drag = offer.for_drag();
        let file_mime = "application/octet-stream;name=\"pantry-image.jxl\"";
        assert_eq!(drag.bytes_for(file_mime).unwrap().as_ref(), original);
        let formats = [MIME_URI, MIME_PNG, MIME_JPEG, "image/jxl", file_mime].map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/jxl"));
    }

    #[test]
    fn jpeg_xl_container_applies_orientation_and_rejects_truncated_codestream() {
        let container = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-rotated.jxl");
        let content = decode("image/jxl", container).unwrap().remove(0);
        let copy = Offer::from_content(&content)
            .unwrap()
            .for_copy(&clipboard_directory())
            .unwrap();
        let png = image::load_from_memory(&copy.bytes_for(MIME_PNG).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(png.dimensions(), (2, 3));
        assert_eq!(png.get_pixel(1, 0).0, [40, 160, 90, 80]);
        let bare = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        assert!(matches!(
            decode("image/jxl", &bare[..32]),
            Err(TransferError::InvalidImage)
        ));
    }

    #[test]
    fn jpeg_xl_png_conversion_preserves_sixteen_bit_samples() {
        let original = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-rgb16.jxl");
        let png = jpeg_xl_to_png(original, MAX_IMAGE_BYTES).unwrap();
        let image::DynamicImage::ImageRgb16(pixels) = image::load_from_memory(&png).unwrap() else {
            panic!("expected 16-bit RGB PNG");
        };
        assert_eq!(pixels.get_pixel(0, 0).0, [500, 50000, 2000]);
    }

    #[test]
    fn jpeg_xl_decodes_a_codestream_split_across_container_boxes() {
        let bare = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let mut container =
            b"\0\0\0\x0CJXL \x0D\x0A\x87\x0A\0\0\0\x14ftypjxl \0\0\0\0jxl ".to_vec();
        for (index, part) in [(0u32, &bare[..1]), (0x8000_0001, &bare[1..])] {
            container.extend_from_slice(&(12 + part.len() as u32).to_be_bytes());
            container.extend_from_slice(b"jxlp");
            container.extend_from_slice(&index.to_be_bytes());
            container.extend_from_slice(part);
        }
        let decoded = decode_jpeg_xl(&container).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (3, 2));
        assert_eq!(decoded.get_pixel(0, 0).0, [40, 160, 90, 80]);
    }

    #[test]
    fn jpeg_xl_rejects_an_image_wider_than_the_decoder_limit() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-too-wide.jxl");
        assert!(matches!(
            decode(MIME_JXL, bytes),
            Err(TransferError::TooLarge)
        ));
    }

    #[test]
    fn copied_images_offer_original_named_files_and_reimport_as_owned_images() {
        for (format, mime, extension) in [
            (image::ImageFormat::Jpeg, MIME_JPEG, "jpg"),
            (image::ImageFormat::WebP, MIME_WEBP, "webp"),
        ] {
            let mut encoded = Cursor::new(Vec::new());
            image::RgbImage::from_pixel(3, 2, image::Rgb([40, 160, 90]))
                .write_to(&mut encoded, format)
                .unwrap();
            let original = encoded.into_inner();
            let content = decode(mime, &original).unwrap().remove(0);
            let source = Offer::from_content(&content).unwrap();
            let directory = clipboard_directory();
            let copy = source.for_copy(&directory).unwrap();
            let uris = copy
                .bytes_for(MIME_URI)
                .expect("File paste receivers need the original named image");
            let path = Url::parse(std::str::from_utf8(&uris).unwrap().trim_end())
                .unwrap()
                .to_file_path()
                .unwrap();
            assert_eq!(
                path.file_name().unwrap(),
                format!("pantry-image.{extension}").as_str()
            );
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(copy.bytes_for(mime).unwrap().as_ref(), original);
            assert!(source.bytes_for(MIME_URI).is_none());
            let formats = copy
                .representations
                .iter()
                .map(|(mime, _)| mime.clone())
                .collect::<Vec<_>>();
            let selected = preferred_mime(&formats).unwrap();
            assert_eq!(
                decode(&selected, &copy.bytes_for(&selected).unwrap()).unwrap(),
                vec![content]
            );
            let retained = copy.clone();
            drop(source);
            drop(copy);
            assert_eq!(fs::read(&path).unwrap(), original);
            drop(retained);
            assert!(!directory.exists());
        }
    }

    #[test]
    fn png_compatibility_limit_keeps_the_original_clipboard_representation() {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(3, 2, image::Rgb([40, 160, 90]))
            .write_to(&mut encoded, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = encoded.into_inner();
        let mut offer = Offer::from_content(&Content::Jpeg(jpeg.clone().into())).unwrap();
        offer
            .add_clipboard_png(1)
            .expect("The original JPEG copy must survive a PNG output budget failure");
        assert_eq!(offer.bytes_for(MIME_JPEG).unwrap().as_ref(), jpeg);
        assert!(offer.bytes_for(MIME_PNG).is_none());
    }

    #[test]
    fn jpeg_and_webp_copy_offer_png_to_compatible_receivers_and_keep_original_bytes() {
        for (format, mime) in [
            (image::ImageFormat::Jpeg, MIME_JPEG),
            (image::ImageFormat::WebP, MIME_WEBP),
        ] {
            let mut encoded = Cursor::new(Vec::new());
            let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([40, 160, 90, 80]));
            if format == image::ImageFormat::Jpeg {
                image::DynamicImage::ImageRgba8(image)
                    .to_rgb8()
                    .write_to(&mut encoded, format)
                    .unwrap();
            } else {
                image.write_to(&mut encoded, format).unwrap();
            }
            let original = encoded.into_inner();
            let content = decode(mime, &original).unwrap().remove(0);
            let offer = Offer::from_content(&content).unwrap();
            let directory = clipboard_directory();
            let copy = offer.for_copy(&directory).unwrap();
            let png = copy
                .bytes_for(MIME_PNG)
                .expect("PNG-only paste receiver must have image data");
            let fallback = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .unwrap()
                .to_rgba8();
            let expected = image::load_from_memory_with_format(&original, format)
                .unwrap()
                .to_rgba8();
            assert_eq!(fallback, expected);
            assert_eq!(copy.bytes_for(mime).unwrap().as_ref(), original);
            assert!(offer.bytes_for(MIME_PNG).is_none());
            assert!(directory.exists());
            let formats = copy
                .representations
                .iter()
                .map(|(mime, _)| mime.clone())
                .collect::<Vec<_>>();
            let selected = preferred_mime(&formats).unwrap();
            assert_eq!(
                decode(&selected, &copy.bytes_for(&selected).unwrap()).unwrap(),
                vec![content]
            );
        }
    }

    #[test]
    fn clipboard_png_applies_jpeg_orientation_and_keeps_png_copies_exact() {
        use image::ImageEncoder;
        let source = image::RgbImage::from_fn(3, 2, |x, y| {
            image::Rgb([(x * 80) as u8, (y * 160) as u8, 60])
        });
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
        encoder.set_exif_metadata(b"II\x2a\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00".to_vec()).unwrap();
        encoder
            .write_image(source.as_raw(), 3, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        let original_pixels = image::load_from_memory(&jpeg).unwrap().to_rgba8();
        let offer = Offer::from_content(&decode(MIME_JPEG, &jpeg).unwrap().remove(0)).unwrap();
        let copy = offer.for_copy(&clipboard_directory()).unwrap();
        let fallback = copy
            .bytes_for(MIME_PNG)
            .expect("PNG-only receivers need oriented image data");
        let pixels = image::load_from_memory(&fallback).unwrap().to_rgba8();
        assert_eq!(pixels.dimensions(), (2, 3));
        assert_eq!(pixels.get_pixel(0, 0), original_pixels.get_pixel(0, 1));
        assert_eq!(pixels.get_pixel(1, 2), original_pixels.get_pixel(2, 0));
        assert_eq!(copy.bytes_for(MIME_JPEG).unwrap().as_ref(), jpeg);
        let png_offer = Offer::from_content(&Content::Png(fallback.clone())).unwrap();
        let copied_again = png_offer.for_copy(&clipboard_directory()).unwrap();
        assert!(Arc::ptr_eq(
            &fallback,
            &copied_again.bytes_for(MIME_PNG).unwrap()
        ));
    }

    #[test]
    fn jpeg_roundtrips_as_an_image_and_a_named_jpg_without_reencoding() {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(3, 2, image::Rgb([180, 30, 60]))
            .write_to(&mut encoded, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = encoded.into_inner();
        let content = decode("image/jpeg", &jpeg).unwrap().remove(0);
        assert_eq!(content.kind(), pantry_core::ItemKind::Image);
        assert_eq!(content.resident_bytes(), jpeg.len());
        let offer = Offer::from_content(&content).unwrap();
        assert_eq!(offer.bytes_for("image/jpeg").unwrap().as_ref(), jpeg);
        assert!(offer.bytes_for(MIME_PNG).is_none());

        let directory = clipboard_directory();
        let drag = offer.for_file_drag(&directory).unwrap();
        assert_eq!(fs::read(directory.join("pantry-image.jpg")).unwrap(), jpeg);
        let formats = drag
            .representations
            .iter()
            .map(|(mime, _)| mime.clone())
            .collect::<Vec<_>>();
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/jpeg"));
        assert_eq!(
            drag.bytes_for("application/octet-stream;name=\"pantry-image.jpg\"")
                .unwrap()
                .as_ref(),
            jpeg
        );
        drop(drag);
        drop(offer);
        assert!(!directory.exists());

        let directory = clipboard_directory();
        let group = Offer::from_clipboard_group(
            &[content.clone(), Content::text("note").unwrap()],
            &directory,
        )
        .unwrap();
        assert_eq!(fs::read(directory.join("image-0.jpg")).unwrap(), jpeg);
        let decoded = decode(
            MIME_PANTRY_ITEMS,
            &group.bytes_for(MIME_PANTRY_ITEMS).unwrap(),
        )
        .unwrap();
        assert_eq!(decoded[0], content);
    }

    #[test]
    fn malformed_jpeg_is_rejected_instead_of_becoming_an_image() {
        assert!(matches!(
            decode("image/jpeg", b"not a JPEG"),
            Err(TransferError::InvalidImage)
        ));
        assert!(matches!(
            decode("image/jpeg", b"\xff\xd8\xff\xe0\x00\x10JFIF"),
            Err(TransferError::InvalidImage)
        ));
    }

    #[test]
    fn webp_roundtrips_with_its_original_format_and_named_file() {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(3, 2, image::Rgba([40, 160, 90, 80]))
            .write_to(&mut encoded, image::ImageFormat::WebP)
            .unwrap();
        let webp = encoded.into_inner();
        let content = decode("image/webp", &webp).unwrap().remove(0);
        assert_eq!(content.kind(), pantry_core::ItemKind::Image);
        let offer = Offer::from_content(&content).unwrap();
        assert_eq!(offer.bytes_for("image/webp").unwrap().as_ref(), webp);
        let directory = clipboard_directory();
        let drag = offer.for_file_drag(&directory).unwrap();
        assert_eq!(fs::read(directory.join("pantry-image.webp")).unwrap(), webp);
        assert_eq!(
            drag.bytes_for("application/octet-stream;name=\"pantry-image.webp\"")
                .unwrap()
                .as_ref(),
            webp
        );
        let group = Offer::from_clipboard_group(
            &[content.clone(), Content::text("note").unwrap()],
            &clipboard_directory(),
        )
        .unwrap();
        let imported = decode(
            MIME_PANTRY_ITEMS,
            &group.bytes_for(MIME_PANTRY_ITEMS).unwrap(),
        )
        .unwrap();
        assert_eq!(imported[0], content);
        let formats = [MIME_PNG.into(), "image/webp".into()];
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/webp"));
        let formats = [MIME_PNG.into(), "image/webp".into(), "image/jpeg".into()];
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/jpeg"));
        assert!(matches!(
            decode("image/webp", b"not WebP"),
            Err(TransferError::InvalidImage)
        ));
    }

    #[test]
    fn browser_image_drag_imports_owned_pixels_instead_of_a_temporary_file_promise() {
        let formats = [
            "application/x-moz-nativeimage",
            "application/x-moz-file-promise-url",
            MIME_URI,
            MIME_PNG,
            "image/webp",
            "image/jpeg",
        ]
        .map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/jpeg"));
        assert_eq!(preferred_drop_mime(&formats).as_deref(), Some(MIME_PNG));
        let formats = [MIME_MOZ_NATIVE_IMAGE, MIME_URI, MIME_JPEG].map(str::to_owned);
        assert_eq!(preferred_drop_mime(&formats).as_deref(), Some(MIME_JPEG));
        let formats = [MIME_MOZ_NATIVE_IMAGE, MIME_AVIF, MIME_JPEG, MIME_PNG].map(str::to_owned);
        assert_eq!(preferred_drop_mime(&formats).as_deref(), Some(MIME_AVIF));
        let formats = [
            "application/x-moz-nativeimage",
            MIME_URI,
            MIME_PNG,
            "image/webp",
        ]
        .map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some("image/webp"));
        let formats = ["application/x-moz-nativeimage", MIME_URI, MIME_PNG].map(str::to_owned);
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_PNG));
    }

    #[test]
    fn text_drop_uses_the_first_advertised_utf8_spelling() {
        let formats = [
            "text/html",
            "text/plain",
            MIME_TEXT_SPACED,
            "UTF8_STRING",
            MIME_TEXT,
        ]
        .map(str::to_owned);
        assert_eq!(
            preferred_drop_mime(&formats).as_deref(),
            Some(MIME_TEXT_SPACED)
        );
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_TEXT));

        let formats = [MIME_TEXT, MIME_TEXT_SPACED].map(str::to_owned);
        assert_eq!(preferred_drop_mime(&formats).as_deref(), Some(MIME_TEXT));
        let formats = [MIME_TEXT_SPACED].map(str::to_owned);
        assert_eq!(
            preferred_drop_mime(&formats).as_deref(),
            Some(MIME_TEXT_SPACED)
        );
        assert_eq!(
            preferred_text_mime(&formats).as_deref(),
            Some(MIME_TEXT_SPACED)
        );
        assert_eq!(
            decode(MIME_TEXT_SPACED, "Sélection — exact".as_bytes()).unwrap(),
            vec![Content::text("Sélection — exact").unwrap()]
        );
    }

    #[test]
    fn uri_precedence_avoids_duplicate_capture() {
        assert_eq!(
            preferred_mime(&["text/plain".into(), MIME_URI.into(), MIME_PNG.into()]),
            Some(MIME_URI.into())
        );
    }

    #[test]
    fn grouped_text_drag_keeps_each_jar_as_text_between_shelves() {
        let directory = std::env::temp_dir().join(format!(
            "pantry-text-group-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let contents = [
            Content::text("first note\nwith another line").unwrap(),
            Content::text("#f00").unwrap(),
            Content::text("https://example.org/item").unwrap(),
        ];
        let offer = Offer::from_group(&contents, &directory).unwrap();
        let formats = offer
            .representations
            .iter()
            .map(|(format, _)| format.clone())
            .collect::<Vec<_>>();
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_PANTRY_ITEMS));
        let imported = decode(
            MIME_PANTRY_ITEMS,
            &offer.bytes_for(MIME_PANTRY_ITEMS).unwrap(),
        )
        .unwrap();
        assert_eq!(imported.len(), contents.len());
        for (actual, original) in imported.iter().zip(&contents) {
            assert_eq!(actual.kind(), original.kind());
            assert_eq!(actual.title(), original.title());
        }
        assert!(offer.for_drag().bytes_for(MIME_URI).is_none());
        drop(offer);
        assert!(!directory.exists());
    }

    #[test]
    fn editor_paste_selects_text_without_importing_files_or_images() {
        assert_eq!(
            preferred_text_mime(&[MIME_URI.into(), MIME_PNG.into()]),
            None
        );
        assert_eq!(
            preferred_text_mime(&[MIME_URI.into(), "text/plain".into(), MIME_TEXT.into()]),
            Some(MIME_TEXT.into())
        );
        assert_eq!(
            preferred_text_mime(&["UTF8_STRING".into(), "text/html".into()]),
            Some("UTF8_STRING".into())
        );
    }

    #[test]
    fn plain_text_roundtrips_exactly() {
        let input = "first\n  second\r\nтекст\t";
        let offer = Offer::from_content(&Content::text(input).unwrap()).unwrap();
        let result = decode(MIME_TEXT, &offer.bytes_for(MIME_TEXT).unwrap()).unwrap();
        assert!(matches!(&result[0], Content::Text(text) if text.as_ref() == input));
    }

    #[test]
    fn image_drag_exposes_a_named_file_without_copying_or_changing_clipboard_data() {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let png: Arc<[u8]> = encoded.into_inner().into();
        let clipboard = Offer::from_content(&Content::Png(png.clone())).unwrap();
        let drag = clipboard.for_drag();
        assert_eq!(clipboard.representations.len(), 1);
        assert!(clipboard.bytes_for(MIME_PNG_FILE).is_none());
        assert_eq!(drag.representations.len(), 2);
        assert_eq!(drag.for_drag().representations.len(), 2);
        for mime in [MIME_PNG, MIME_PNG_FILE] {
            assert!(Arc::ptr_eq(&png, &drag.bytes_for(mime).unwrap()));
        }
        // Other Pantries retain a resident image, not a temporary file reference.
        let mimes = drag
            .representations
            .iter()
            .map(|(m, _)| m.clone())
            .collect::<Vec<_>>();
        assert_eq!(preferred_mime(&mimes).as_deref(), Some(MIME_PNG));
        assert!(!drag.references_file());
    }

    #[test]
    fn image_file_drag_retains_exact_png_until_the_last_offer_is_released() {
        let directory = std::env::temp_dir().join(format!(
            "pantry-image-drag-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let png: Arc<[u8]> = encoded.into_inner().into();
        let clipboard = Offer::from_content(&Content::Png(png.clone())).unwrap();
        let drag = clipboard.for_file_drag(&directory).unwrap();
        let uri = drag.bytes_for(MIME_URI).expect("file inputs need a URI");
        let path = Url::parse(std::str::from_utf8(&uri).unwrap().trim())
            .unwrap()
            .to_file_path()
            .unwrap();
        assert_eq!(path.file_name().unwrap(), "pantry-image.png");
        assert_eq!(fs::read(&path).unwrap(), png.as_ref());
        drag.validate_reference().unwrap();
        assert_eq!(clipboard.representations.len(), 1);
        assert!(clipboard.bytes_for(MIME_URI).is_none());
        assert!(Arc::ptr_eq(&png, &drag.bytes_for(MIME_PNG).unwrap()));
        let formats: Vec<_> = drag
            .representations
            .iter()
            .map(|(mime, _)| mime.clone())
            .collect();
        assert_eq!(preferred_mime(&formats).as_deref(), Some(MIME_PNG));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let second_directory = directory.with_extension("unused");
        let retained = clipboard.for_file_drag(&second_directory).unwrap();
        assert_eq!(retained.bytes_for(MIME_URI).unwrap(), uri);
        assert!(!second_directory.exists());
        drop(clipboard);
        drop(drag);
        assert_eq!(fs::read(&path).unwrap(), png.as_ref());
        drop(retained);
        assert!(!directory.exists());
    }

    #[test]
    fn drag_enrichment_preserves_text_links_and_original_file_references() {
        for content in [
            Content::text("a note").unwrap(),
            Content::text("https://example.org/").unwrap(),
            Content::Reference {
                path: std::env::temp_dir().join("original image.png"),
                directory: false,
            },
        ] {
            let offer = Offer::from_content(&content).unwrap();
            let drag = offer.for_drag();
            if matches!(content, Content::Link(_)) {
                assert!(offer.bytes_for(MIME_URI).is_none());
                assert!(drag.bytes_for(MIME_URI).is_none());
                assert_eq!(drag.bytes_for(MIME_TEXT), offer.bytes_for(MIME_TEXT));
                assert_eq!(drag.bytes_for("text/plain"), offer.bytes_for("text/plain"));
                assert_eq!(
                    drag.bytes_for("UTF8_STRING"),
                    offer.bytes_for("UTF8_STRING")
                );
                assert!(matches!(
                    decode(MIME_TEXT, &drag.bytes_for(MIME_TEXT).unwrap())
                        .unwrap()
                        .as_slice(),
                    [Content::Link(_)]
                ));
            } else {
                assert_eq!(offer.representations, drag.representations);
            }
            assert_eq!(offer.reference_paths, drag.reference_paths);
            assert!(drag.bytes_for(MIME_PNG_FILE).is_none());
        }
    }

    #[test]
    fn link_clipboard_exposes_only_text_with_exact_url_bytes() {
        let url = "https://example.org/x?q=1#fragment";
        let offer = Offer::from_content(&Content::text(url).unwrap()).unwrap();
        assert_eq!(offer.representations.len(), 3);
        assert!(offer.bytes_for(MIME_URI).is_none());
        for mime in [MIME_TEXT, "text/plain", "UTF8_STRING"] {
            assert_eq!(offer.bytes_for(mime).unwrap().as_ref(), url.as_bytes());
        }
    }

    #[test]
    fn obsolete_shelf_text_lists_are_never_selected_or_decoded() {
        let retired = "application/x-pantry-text-list+json";
        assert_eq!(preferred_mime(&[retired.to_owned()]), None);
        assert_eq!(
            preferred_mime(&[retired.to_owned(), MIME_TEXT.to_owned()]).as_deref(),
            Some(MIME_TEXT)
        );
        for bytes in [
            br#"["one","two"]"#.as_slice(),
            br#"[{"kind":"text","text":"one"}]"#,
        ] {
            assert!(decode(retired, bytes).is_err());
        }
    }

    #[test]
    fn grouped_links_drag_as_text_without_a_uri_file_offer() {
        let directory = std::env::temp_dir().join(format!(
            "pantry-link-drag-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let contents = [
            Content::text("https://example.org/one").unwrap(),
            Content::text("https://example.org/two").unwrap(),
        ];
        let offer = Offer::from_group(&contents, &directory).unwrap();
        let drag = offer.for_drag();
        assert!(drag.bytes_for(MIME_URI).is_none());
        assert_eq!(
            drag.bytes_for(MIME_TEXT).unwrap().as_ref(),
            b"https://example.org/one\nhttps://example.org/two"
        );
        drop(drag);
        drop(offer);
        assert!(!directory.exists());
    }

    #[test]
    fn group_drag_offers_files_as_uris_and_keeps_untyped_notes_as_text() {
        let directory = std::env::temp_dir().join(format!(
            "pantry-group-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let original = directory.with_extension("original");
        fs::write(&original, b"original").unwrap();
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let contents = [
            Content::text("first note").unwrap(),
            Content::Reference {
                path: original.clone(),
                directory: false,
            },
            Content::Png(encoded.into_inner().into()),
        ];
        let offer = Offer::from_group(&contents, &directory).unwrap();
        offer.validate_reference().unwrap();
        let uris = String::from_utf8(offer.bytes_for(MIME_URI).unwrap().to_vec()).unwrap();
        let paths: Vec<_> = uris
            .lines()
            .map(|uri| Url::parse(uri).unwrap().to_file_path().unwrap())
            .collect();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], original);
        assert!(fs::read(&paths[1]).unwrap().starts_with(b"\x89PNG"));
        assert_eq!(offer.bytes_for(MIME_TEXT).unwrap().as_ref(), b"first note");
        drop(offer);
        assert!(!directory.exists());
        assert!(original.exists());
        fs::remove_file(original).unwrap();
    }

    #[test]
    fn external_file_drag_can_exceed_pantry_import_count() {
        let directory = clipboard_directory();
        let content = Content::Reference {
            path: directory.with_extension("original"),
            directory: false,
        };
        let contents = vec![content; pantry_core::MAX_IMPORT_ITEMS + 1];
        let offer = Offer::from_group(&contents, &directory).unwrap();
        let uris = offer.bytes_for(MIME_URI).unwrap();
        assert_eq!(
            std::str::from_utf8(&uris).unwrap().lines().count(),
            contents.len()
        );
    }

    #[test]
    fn remote_and_malformed_file_uris_are_rejected() {
        for input in [
            "file://remote/tmp/data",
            "file:///tmp/%00",
            "javascript:alert(1)",
            "relative/path",
            "file:///tmp/data?query",
        ] {
            assert!(decode(MIME_URI, input.as_bytes()).is_err(), "{input}");
        }
    }

    #[test]
    fn reference_offer_encodes_reserved_characters() {
        let path = std::env::temp_dir().join("a #100%.txt");
        let offer = Offer::from_content(&Content::Reference {
            path: path.clone(),
            directory: false,
        })
        .unwrap();
        let bytes = offer.bytes_for(MIME_URI).unwrap();
        assert!(bytes.starts_with(b"file:///"));
        assert!(bytes.ends_with(b"/a%20%23100%25.txt\r\n"));
        let uri = Url::parse(std::str::from_utf8(&bytes).unwrap().trim()).unwrap();
        assert_eq!(uri.to_file_path().unwrap(), path);
    }

    #[cfg(unix)]
    #[test]
    fn unix_reference_offer_preserves_non_utf8_names() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/name-\xff".to_vec()));
        let offer = Offer::from_content(&Content::Reference {
            path: path.clone(),
            directory: false,
        })
        .unwrap();
        let bytes = offer.bytes_for(MIME_URI).unwrap();
        let uri = Url::parse(std::str::from_utf8(&bytes).unwrap().trim()).unwrap();
        assert_eq!(uri.to_file_path().unwrap(), path);
    }

    #[test]
    fn malformed_images_do_not_become_items() {
        assert!(decode(MIME_PNG, b"not a png").is_err());
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let bytes = encoded.into_inner();
        assert!(decode(MIME_PNG, &bytes).is_ok());
        assert!(
            decode(MIME_PNG, &bytes[..45]).is_err(),
            "A valid header with a truncated data stream is not an image"
        );
    }
}
