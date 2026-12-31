//! Shared clipboard and drag representations. Use movable global memory for
//! standard Win32 consumers and a length-delimited private format for exact
//! Pantry-to-Pantry transfers (GlobalSize may include allocation padding).
use super::dib;
use crate::Incoming;
use pantry_core::{MAX_IMPORT_ITEMS, MAX_SESSION_BYTES, MAX_TEXT_BYTES};
use pantry_transfer::{
    MIME_AVIF, MIME_JPEG, MIME_JXL, MIME_PANTRY_ITEMS, MIME_PNG, MIME_TEXT, MIME_URI, MIME_WEBP,
    Offer, limit_for,
};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    slice,
    sync::OnceLock,
};
use url::Url;
use windows::{
    Win32::{
        Foundation::{
            DV_E_FORMATETC, E_NOTIMPL, E_OUTOFMEMORY, GlobalFree, OLE_E_ADVISENOTSUPPORTED, S_OK,
        },
        System::{
            Com::{
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
                TYMED_HGLOBAL,
            },
            DataExchange::RegisterClipboardFormatW,
            Memory::{
                GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
            },
            Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT, ReleaseStgMedium},
        },
        UI::Shell::{DragQueryFileW, HDROP, SHCreateStdEnumFmtEtc},
    },
    core::{BOOL, HRESULT, PCWSTR, Ref, Result as ComResult, implement, w},
};

struct Formats {
    private: u16,
    html: u16,
    url: u16,
    images: [(u16, &'static str); 7],
}

fn formats() -> &'static Formats {
    static FORMATS: OnceLock<Formats> = OnceLock::new();
    fn register(name: PCWSTR) -> u16 {
        // SAFETY: each caller passes a static nul-terminated format name.
        unsafe { RegisterClipboardFormatW(name) as u16 }
    }
    FORMATS.get_or_init(|| Formats {
        private: register(w!("ing.ovenl.pantry.transfer.v1")),
        html: register(w!("HTML Format")),
        url: register(w!("UniformResourceLocatorW")),
        images: [
            (register(w!("image/jxl")), MIME_JXL),
            (register(w!("image/avif")), MIME_AVIF),
            (register(w!("image/webp")), MIME_WEBP),
            (register(w!("image/jpeg")), MIME_JPEG),
            (register(w!("JPEG")), MIME_JPEG),
            (register(w!("PNG")), MIME_PNG),
            (register(w!("image/png")), MIME_PNG),
        ],
    })
}

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

fn medium(bytes: &[u8]) -> ComResult<STGMEDIUM> {
    medium_parts(&[bytes])
}

fn medium_parts(parts: &[&[u8]]) -> ComResult<STGMEDIUM> {
    let size = parts
        .iter()
        .try_fold(0usize, |sum, part| sum.checked_add(part.len()))
        .ok_or(E_OUTOFMEMORY)?;
    // SAFETY: allocate a movable block and copy exactly its requested size.
    // On success the recipient takes ownership via ReleaseStgMedium.
    let memory = unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size)?;
        let dst = GlobalLock(memory).cast::<u8>();
        if dst.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(E_OUTOFMEMORY.into());
        }
        let mut offset = 0;
        for part in parts {
            dst.add(offset)
                .copy_from_nonoverlapping(part.as_ptr(), part.len());
            offset += part.len();
        }
        let _ = GlobalUnlock(memory);
        memory
    };
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: memory },
        ..Default::default()
    })
}

fn unicode(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn file_list(paths: &[PathBuf]) -> Vec<u8> {
    // DROPFILES { pFiles = 20, pt = (0,0), fNC = FALSE, fWide = TRUE }.
    let mut bytes = vec![0; 20];
    bytes[0] = 20;
    bytes[16] = 1;
    for path in paths {
        bytes.extend(
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .flat_map(u16::to_le_bytes),
        );
    }
    bytes.extend([0, 0]);
    bytes
}

#[implement(IDataObject)]
struct Provider {
    offer: Offer,
    formats: Vec<u16>,
}

pub fn outgoing(offer: Offer) -> Result<IDataObject, String> {
    offer.validate_reference().map_err(|e| e.to_string())?;
    let f = formats();
    let mut ids = Vec::new();
    if let Some(value) = offer.bytes_for(MIME_TEXT) {
        ids.push(CF_UNICODETEXT.0);
        if std::str::from_utf8(&value)
            .ok()
            .and_then(|s| Url::parse(s).ok())
            .is_some_and(|url| matches!(url.scheme(), "http" | "https"))
        {
            ids.push(f.url);
        }
    }
    for (id, mime) in f.images {
        if offer.bytes_for(mime).is_some() {
            ids.push(id);
        }
    }
    if offer.bytes_for(MIME_PNG).is_some() {
        ids.push(CF_DIBV5.0);
    }
    if !offer.reference_paths().is_empty() {
        ids.push(CF_HDROP.0);
    }
    ids.push(f.private);
    ids.retain(|&id| id != 0);
    if ids.is_empty() {
        return Err("No Windows transfer format available.".into());
    }
    Ok(Provider {
        offer,
        formats: ids,
    }
    .into())
}

impl Provider {
    fn render(&self, id: u16) -> ComResult<STGMEDIUM> {
        let f = formats();
        if id == f.private {
            // The first representation is the original, or the ordered group.
            let (mime, bytes) = self.offer.representations.first().ok_or(DV_E_FORMATETC)?;
            let length = u32::try_from(bytes.len()).map_err(|_| DV_E_FORMATETC)?;
            return medium_parts(&[&length.to_le_bytes(), mime.as_bytes(), &[0], bytes]);
        }
        if id == CF_HDROP.0 {
            return medium(&file_list(self.offer.reference_paths()));
        }
        if id == CF_UNICODETEXT.0 || id == f.url {
            let bytes = self.offer.bytes_for(MIME_TEXT).ok_or(DV_E_FORMATETC)?;
            let value = std::str::from_utf8(&bytes).map_err(|_| DV_E_FORMATETC)?;
            return medium(&unicode(value));
        }
        if id == CF_DIBV5.0 {
            let png = self.offer.bytes_for(MIME_PNG).ok_or(DV_E_FORMATETC)?;
            return medium(&dib::from_png(&png).map_err(|_| DV_E_FORMATETC)?);
        }
        let (_, mime) = f
            .images
            .iter()
            .find(|(fmt, _)| *fmt == id)
            .ok_or(DV_E_FORMATETC)?;
        medium(&self.offer.bytes_for(mime).ok_or(DV_E_FORMATETC)?)
    }

    fn requested(&self, request: *const FORMATETC) -> Option<u16> {
        // SAFETY: OLE supplies a readable FORMATETC for this call or null.
        let request = unsafe { request.as_ref() }?;
        (request.dwAspect == DVASPECT_CONTENT.0
            && request.lindex == -1
            && request.tymed & TYMED_HGLOBAL.0 as u32 != 0
            && self.formats.contains(&request.cfFormat))
        .then_some(request.cfFormat)
    }
}

impl IDataObject_Impl for Provider_Impl {
    fn GetData(&self, request: *const FORMATETC) -> ComResult<STGMEDIUM> {
        self.render(self.requested(request).ok_or(DV_E_FORMATETC)?)
    }

    fn QueryGetData(&self, request: *const FORMATETC) -> HRESULT {
        if self.requested(request).is_some() {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn EnumFormatEtc(&self, direction: u32) -> ComResult<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let items: Vec<_> = self.formats.iter().copied().map(format).collect();
        // SAFETY: the shell copies this short slice of target-independent formats.
        unsafe { SHCreateStdEnumFmtEtc(&items) }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }
    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }
    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<'_, IAdviseSink>) -> ComResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn DUnadvise(&self, _: u32) -> ComResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn EnumDAdvise(&self) -> ComResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

struct Medium(STGMEDIUM);

impl Drop for Medium {
    fn drop(&mut self) {
        // SAFETY: successful GetData transfers exactly one release obligation.
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

fn has(object: &IDataObject, id: u16) -> bool {
    // SAFETY: FORMATETC is valid during this synchronous query.
    id != 0 && unsafe { object.QueryGetData(&format(id)) } == S_OK
}

pub fn supported(object: &IDataObject) -> bool {
    let f = formats();
    [
        f.private,
        CF_HDROP.0,
        CF_UNICODETEXT.0,
        CF_DIBV5.0,
        CF_DIB.0,
        f.url,
        f.html,
    ]
    .into_iter()
    .chain(f.images.map(|(id, _)| id))
    .any(|id| has(object, id))
}

fn get(object: &IDataObject, id: u16, limit: usize) -> Result<(Medium, usize), String> {
    // SAFETY: FORMATETC requests a single HGLOBAL with no target device.
    let medium = Medium(unsafe { object.GetData(&format(id)) }.map_err(|e| e.to_string())?);
    if medium.0.tymed != TYMED_HGLOBAL.0 as u32 {
        return Err("Unsupported Windows transfer medium.".into());
    }
    // SAFETY: the validated discriminant identifies the hGlobal union field.
    let size = unsafe { GlobalSize(medium.0.u.hGlobal) };
    if size == 0 || size > limit {
        return Err("Empty or oversized Windows transfer.".into());
    }
    Ok((medium, size))
}

fn read(object: &IDataObject, id: u16, limit: usize) -> Result<Vec<u8>, String> {
    let (medium, size) = get(object, id, limit)?;
    // SAFETY: the medium owns its HGLOBAL for the entire lock and copy. No
    // borrowed data is kept after the guard releases the storage medium.
    unsafe {
        let memory = medium.0.u.hGlobal;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|e| e.to_string())?;
        let source = GlobalLock(memory).cast::<u8>();
        if source.is_null() {
            return Err("Cannot lock transfer data.".into());
        }
        bytes.extend_from_slice(slice::from_raw_parts(source, size));
        let _ = GlobalUnlock(memory);
        Ok(bytes)
    }
}

// Snapshot Rolling Pin's short-lived CF_HDROP payload before OLE returns.
// Only that exact temp-file convention is imported as owned image data.
fn rolling_pin_png(path: &std::path::Path) -> Result<Option<Vec<u8>>, String> {
    use std::{
        io::Read,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    let Some(id) = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("rolling-pin-pin-"))
        .and_then(|s| s.strip_suffix(".png"))
    else {
        return Ok(None);
    };
    if path.parent() != Some(std::env::temp_dir().as_path())
        || !uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
    {
        return Ok(None);
    }
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let limit = pantry_core::MAX_IMAGE_BYTES as u64;
    if !meta.is_file() || meta.file_attributes() & 0x440 != 0 || meta.len() > limit {
        return Err("Invalid Rolling Pin image file.".into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Invalid Rolling Pin PNG.".into());
    }
    Ok(Some(bytes))
}

fn file_uris(object: &IDataObject) -> Result<Incoming, String> {
    let (medium, _) = get(object, CF_HDROP.0, MAX_TEXT_BYTES * 2 + 20)?;
    // SAFETY: CF_HDROP uses an HGLOBAL containing DROPFILES. DragQueryFileW
    // borrows this handle; ReleaseStgMedium releases it instead of DragFinish.
    let drop = unsafe { HDROP(medium.0.u.hGlobal.0) };
    // SAFETY: index u32::MAX and no destination query the file count.
    let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
    if count == 0 || count as usize > MAX_IMPORT_ITEMS {
        return Err(format!("Drop between 1 and {MAX_IMPORT_ITEMS} files."));
    }
    let mut uris = String::new();
    for i in 0..count {
        // SAFETY: first query the length, then pass enough writable UTF-16
        // units for the filename and the terminator.
        let len = unsafe { DragQueryFileW(drop, i, None) };
        if len == 0 || len > 32_767 {
            return Err("Invalid Windows file name.".into());
        }
        let mut buffer = vec![0; len as usize + 1];
        // SAFETY: the same medium is still alive. The slice supplies its size.
        if unsafe { DragQueryFileW(drop, i, Some(&mut buffer)) } != len {
            return Err("Could not read a dropped file name.".into());
        }
        let path = PathBuf::from(OsString::from_wide(&buffer[..len as usize]));
        if count == 1
            && let Some(bytes) = rolling_pin_png(&path)?
        {
            return Ok(Incoming(vec![(MIME_PNG.into(), bytes)]));
        }
        let url = Url::from_file_path(path).map_err(|_| "Invalid path in file transfer.")?;
        if uris.len() + url.as_str().len() + 2 > MAX_TEXT_BYTES {
            return Err("File list exceeds the import limit.".into());
        }
        uris.push_str(url.as_str());
        uris.push_str("\r\n");
    }
    Ok(Incoming(vec![(MIME_URI.into(), uris.into_bytes())]))
}

pub fn text(object: &IDataObject) -> Result<String, String> {
    let id = [CF_UNICODETEXT.0, formats().url]
        .into_iter()
        .find(|id| has(object, *id))
        .ok_or("No text is available.")?;
    let bytes = read(object, id, MAX_TEXT_BYTES * 2 + 2)?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .take_while(|&x| x != 0)
        .collect();
    let value = String::from_utf16(&units).map_err(|_| "Invalid Unicode text.")?;
    if value.len() > MAX_TEXT_BYTES {
        return Err("Clipboard text exceeds 8 MiB.".into());
    }
    Ok(value)
}

fn original(bytes: &[u8]) -> Option<Incoming> {
    let len = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let rest = bytes.get(4..)?;
    let end = rest.iter().take(64).position(|&b| b == 0)?;
    let mime = std::str::from_utf8(&rest[..end]).ok()?;
    if !matches!(
        mime,
        MIME_PANTRY_ITEMS
            | MIME_URI
            | MIME_TEXT
            | MIME_AVIF
            | MIME_JXL
            | MIME_WEBP
            | MIME_JPEG
            | MIME_PNG
    ) || len > limit_for(mime)
    {
        return None;
    }
    let payload = rest.get(end + 1..)?.get(..len)?;
    Some(Incoming(vec![(mime.into(), payload.to_vec())]))
}

fn html_fragment(bytes: &[u8]) -> Option<Vec<u8>> {
    // CF_HTML positions are byte offsets into the complete UTF-8 payload.
    let header = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let offset = |name| {
        header
            .lines()
            .find_map(|line| line.strip_prefix(name)?.trim().parse::<usize>().ok())
    };
    let fragment = bytes.get(offset("StartFragment:")?..offset("EndFragment:")?)?;
    if fragment.is_empty() {
        return None;
    }
    Some(fragment.to_vec())
}

pub fn incoming(object: &IDataObject) -> Result<Incoming, String> {
    let f = formats();
    if has(object, f.private) {
        let bytes = read(object, f.private, MAX_SESSION_BYTES + 128)?;
        return original(&bytes).ok_or_else(|| "Invalid Pantry transfer.".into());
    }
    // Ordinary Explorer drags should remain references. A temporary browser
    // file paired with image data is instead imported as an owned image.
    let files = has(object, CF_HDROP.0);
    let from_files = || file_uris(object);
    if files && !has(object, f.html) {
        return from_files();
    }
    let mut entries = Vec::new();
    let mut png = false;
    for (id, mime) in f.images {
        if !entries.is_empty() && mime != MIME_PNG {
            continue;
        }
        if has(object, id)
            && let Ok(bytes) = read(object, id, limit_for(mime))
        {
            entries.push((mime.to_owned(), bytes));
            if mime == MIME_PNG {
                png = true;
                break;
            }
        }
    }
    if !png {
        for id in [CF_DIBV5.0, CF_DIB.0] {
            if has(object, id)
                && let Ok(bytes) = read(object, id, dib::MAX_DIB).and_then(dib::to_png)
            {
                entries.push((MIME_PNG.to_owned(), bytes));
                break;
            }
        }
    }
    if entries.is_empty() && files {
        return from_files();
    }
    // Recover original browser images only from isolated <img> markup,
    // preserving the native PNG as fallback. No HTML interpretation here.
    if entries.first().is_none_or(|(mime, _)| mime == MIME_PNG)
        && has(object, f.html)
        && let Ok(bytes) = read(object, f.html, MAX_TEXT_BYTES)
        && let Some(html) = html_fragment(&bytes)
        && html
            .trim_ascii_start()
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"<img"))
    {
        entries.insert(0, ("text/html".to_owned(), html));
    }
    if entries.is_empty() {
        entries.push((MIME_TEXT.to_owned(), text(object)?.into_bytes()));
    }
    Ok(Incoming(entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::Apartment;
    use pantry_core::Content;
    use pantry_transfer::{decode, reference};
    use std::{fs, io::Cursor};
    use uuid::Uuid;

    fn external(offer: Offer, ids: Vec<u16>) -> IDataObject {
        // Simulate native programs offering only the indicated public formats.
        Provider {
            offer,
            formats: ids,
        }
        .into()
    }

    #[test]
    fn private_transfer_checks_lengths_and_ignores_global_allocation_padding() {
        let msg = b"\x03\x00\x00\x00text/plain;charset=utf-8\0ABC\0\0\0";
        assert_eq!(original(msg).unwrap().0[0].1, b"ABC");
        assert!(original(&msg[..msg.len() - 4]).is_none());
        assert!(original(b"\x00\x00\x00\x00other\0").is_none());
        assert!(original(b"\xff\xff\xff\xffimage/png\0").is_none());
    }

    #[test]
    fn cf_html_offsets_count_utf8_bytes_and_reject_bad_ranges() {
        let header = "Version:1.0\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
        let before = "<html>Δ<!--StartFragment-->";
        let content = r#"<img src="https://example.org/a.png">"#;
        let after = "<!--EndFragment--></html>";
        let start = header.len() + before.len();
        let end = start + content.len();
        let html = format!(
            "Version:1.0\r\nStartFragment:{start:010}\r\nEndFragment:{end:010}\r\n{before}{content}{after}"
        );
        assert_eq!(html_fragment(html.as_bytes()).unwrap(), content.as_bytes());
        assert!(html_fragment(&html.as_bytes()[..end - 1]).is_none());
    }

    #[test]
    fn unicode_text_and_links_offer_standard_formats() {
        let _ole = Apartment::init().unwrap();
        for value in ["α日本語🧁\nnext line", "https://example.org/file?x=1"] {
            let offer = Offer::from_content(&Content::text(value).unwrap()).unwrap();
            let standard = external(offer.clone(), vec![CF_UNICODETEXT.0]);
            assert_eq!(text(&standard).unwrap(), value);
            assert_eq!(incoming(&standard).unwrap().0[0].1, value.as_bytes());
            let data = outgoing(offer).unwrap();
            assert!(has(&data, CF_UNICODETEXT.0));
            assert_eq!(has(&data, formats().url), value.starts_with("https"));
            assert_eq!(incoming(&data).unwrap().0[0].1, value.as_bytes());
        }
    }

    #[test]
    fn hdrop_preserves_unicode_paths_and_order_without_owning_the_files() {
        let _ole = Apartment::init().unwrap();
        let dir = std::env::temp_dir().join(format!("pantry-ole-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("a % file 🍪.txt");
        fs::write(&file, b"keep").unwrap();
        let contents = [reference(&file).unwrap(), reference(&dir).unwrap()];
        let offer = Offer::from_group(&contents, &dir.join("staged")).unwrap();
        for object in [
            external(offer.clone(), vec![CF_HDROP.0]),
            outgoing(offer).unwrap(),
        ] {
            assert!(has(&object, CF_HDROP.0));
            let Incoming(items) = incoming(&object).unwrap();
            let (mime, payload) = &items[0];
            assert_eq!(decode(mime, payload).unwrap(), contents);
        }
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn native_bitmap_and_exact_png_are_both_consumable() {
        let _ole = Apartment::init().unwrap();
        let pixels = image::RgbaImage::from_raw(1, 1, vec![72, 100, 201, 170]).unwrap();
        let mut buf = Cursor::new(Vec::new());
        pixels.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let png = buf.into_inner();
        let offer = Offer::from_content(&Content::Png(png.clone().into())).unwrap();
        let data = outgoing(offer.clone()).unwrap();
        assert_eq!(incoming(&data).unwrap().0[0].1, png);
        let dir = std::env::temp_dir().join(format!("pantry-ole-{}", Uuid::new_v4()));
        let staged = offer.for_file_drag(&dir).unwrap();
        let files = external(staged, vec![CF_HDROP.0, CF_DIBV5.0]);
        assert_eq!(incoming(&files).unwrap().0[0].0, MIME_URI);
        let bitmap = external(offer, vec![CF_DIBV5.0]);
        let Incoming(items) = incoming(&bitmap).unwrap();
        assert_eq!(
            image::load_from_memory(&items[0].1).unwrap().into_rgba8(),
            pixels
        );
    }
}
