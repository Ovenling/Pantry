//! Display-only website icons, cached by host independently of shelf items.
use std::io::Read;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use ureq::ResponseExt;
use url::Url;
use uuid::Uuid;

pub(crate) const MONTH: Duration = Duration::from_secs(30 * 24 * 60 * 60);
pub(crate) const MISSING_RETRY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_HTML: usize = 1024 * 1024;
const MAX_ICON: usize = 2 * 1024 * 1024;

pub(crate) fn thumbnail(link: &str) -> Option<egui::ColorImage> {
    let page = Url::parse(link.trim()).ok()?;
    if !matches!(page.scheme(), "http" | "https") {
        return None;
    }
    let host = page.host_str()?.to_ascii_lowercase();
    let cache = cache_home()?.join(format!("{:016x}.icon", host_hash(&host)));
    load(&page, &cache)
}

fn load(page: &Url, cache: &Path) -> Option<egui::ColorImage> {
    if let Some(bytes) = read_fresh(cache) {
        if bytes.is_empty() {
            return None;
        }
        if let Some(icon) = decode(&bytes) {
            return Some(icon);
        }
    }
    let fetched = fetch(page);
    if let Some(bytes) = &fetched {
        write_cache(cache, bytes);
    } else {
        // Briefly cache an absent icon without making a transient outage last a month.
        write_cache(cache, &[]);
    }
    fetched.and_then(|bytes| decode(&bytes))
}

#[cfg(windows)]
fn cache_home() -> Option<PathBuf> {
    Some(
        crate::storage::data_home()
            .ok()?
            .join(crate::APP_DIRECTORY)
            .join(".cache")
            .join("favicons"),
    )
}
#[cfg(not(windows))]
fn cache_home() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".cache"))
        })?;
    Some(base.join(crate::APP_DIRECTORY).join("favicons"))
}

fn host_hash(host: &str) -> u64 {
    host.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn read_fresh(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > MAX_ICON as u64 {
        return None;
    }
    let age = SystemTime::now()
        .duration_since(metadata.modified().ok()?)
        .ok()?;
    if age
        > if metadata.len() == 0 {
            MISSING_RETRY
        } else {
            MONTH
        }
    {
        return None;
    }
    fs::read(path).ok()
}

fn write_cache(path: &Path, bytes: &[u8]) {
    let Some(parent) = path.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let temp = parent.join(format!(".{}.tmp", Uuid::new_v4()));
    if fs::write(&temp, bytes).is_ok() {
        let _ = fs::rename(&temp, path);
    }
    let _ = fs::remove_file(temp);
}

fn fetch(page: &Url) -> Option<Vec<u8>> {
    let response = download(page, MAX_HTML);
    let final_page = response.as_ref().map_or(page, |(_, final_page)| final_page);
    if let Some((html, _)) = &response {
        let html = String::from_utf8_lossy(html);
        for href in icon_hrefs(&html) {
            let href = href.replace("&amp;", "&").replace("&#38;", "&");
            let Ok(icon_url) = final_page.join(&href) else {
                continue;
            };
            if !matches!(icon_url.scheme(), "http" | "https") {
                continue;
            }
            if let Some((bytes, _)) = download(&icon_url, MAX_ICON)
                && decode(&bytes).is_some()
            {
                return Some(bytes);
            }
        }
    }
    let fallback = final_page.join("/favicon.ico").ok()?;
    let (bytes, _) = download(&fallback, MAX_ICON)?;
    decode(&bytes).map(|_| bytes)
}

fn download(url: &Url, limit: usize) -> Option<(Vec<u8>, Url)> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(6)))
        .max_redirects(5)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent.get(url.as_str()).call().ok()?;
    let final_url = Url::parse(&response.get_uri().to_string()).ok()?;
    if !matches!(final_url.scheme(), "http" | "https") {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > limit {
        return None;
    }
    Some((bytes, final_url))
}

fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
            | image::ImageFormat::Ico
    ) {
        return None;
    }
    let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let (width, height) = reader.into_dimensions().ok()?;
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || u64::from(width) * u64::from(height) > 4_000_000
    {
        return None;
    }
    let rgba = image::load_from_memory_with_format(bytes, format)
        .ok()?
        .thumbnail(128, 128)
        .to_rgba8();
    let side = rgba.width().max(rgba.height()) as usize;
    let mut square = image::RgbaImage::new(side as u32, side as u32);
    image::imageops::overlay(
        &mut square,
        &rgba,
        ((side as u32 - rgba.width()) / 2) as i64,
        ((side as u32 - rgba.height()) / 2) as i64,
    );
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [side, side],
        square.as_raw(),
    ))
}

fn icon_hrefs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut result = Vec::new();
    let mut from = 0;
    while let Some(relative) = lower[from..].find("<link") {
        let start = from + relative + 5;
        if !lower
            .as_bytes()
            .get(start)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            from = start;
            continue;
        }
        let Some(end) = tag_end(html, start) else {
            break;
        };
        let attrs = attributes(&html[start..end]);
        if let (Some(rel), Some(href)) = (
            attrs.iter().find(|(name, _)| name == "rel"),
            attrs.iter().find(|(name, _)| name == "href"),
        ) && rel.1.split_ascii_whitespace().any(|word| {
            word.eq_ignore_ascii_case("icon") || word.to_ascii_lowercase().ends_with("-icon")
        }) && !href.1.is_empty()
        {
            result.push(href.1.clone());
            if result.len() == 12 {
                break;
            }
        }
        from = end + 1;
    }
    result
}

fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, byte) in html.as_bytes()[start..].iter().enumerate() {
        match (quote, byte) {
            (None, b'\'' | b'"') => quote = Some(*byte),
            (Some(current), byte) if current == *byte => quote = None,
            (None, b'>') => return Some(start + offset),
            _ => {}
        }
    }
    None
}

fn attributes(tag: &str) -> Vec<(String, String)> {
    let bytes = tag.as_bytes();
    let mut attrs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        if i == start {
            break;
        }
        let name = tag[start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            attrs.push((name, String::new()));
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = bytes.get(i).copied().filter(|c| matches!(c, b'\'' | b'"'));
        if quote.is_some() {
            i += 1;
        }
        let start = i;
        while i < bytes.len()
            && if let Some(quote) = quote {
                bytes[i] != quote
            } else {
                !bytes[i].is_ascii_whitespace()
            }
        {
            i += 1;
        }
        let value = tag[start..i].to_owned();
        if quote.is_some() && i < bytes.len() {
            i += 1;
        }
        attrs.push((name, value));
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[test]
    fn parses_icon_link_attributes_and_ignores_other_links() {
        assert_eq!(
            icon_hrefs(
                "<link rel='stylesheet' href='/a.css'><LINK HREF=\"/icons/a.ico?x=1&amp;y=2\" REL='shortcut ICON'><link rel=icon href=/b.png>"
            ),
            ["/icons/a.ico?x=1&amp;y=2", "/b.png"]
        );
    }

    #[test]
    fn cached_icons_survive_for_a_month_and_missing_icons_retry_sooner() {
        let root = std::env::temp_dir().join(format!("pantry-favicon-cache-{}", Uuid::new_v4()));
        let icon = root.join("domain.icon");
        write_cache(&icon, b"test");
        assert_eq!(read_fresh(&icon), Some(b"test".to_vec()));
        write_cache(&icon, b"");
        assert_eq!(read_fresh(&icon), Some(Vec::new()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn loads_page_icon_and_reuses_it_for_another_path_on_the_same_host() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[20, 80, 220, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while server_hits.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < deadline {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let mut request = [0; 4096];
                let count = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..count]);
                let body: &[u8] = if request.starts_with("GET /icon.png ") {
                    &png
                } else {
                    b"<html><head><link rel='shortcut icon' href='/icon.png'></head></html>"
                };
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                stream.write_all(body).unwrap();
                server_hits.fetch_add(1, Ordering::SeqCst);
            }
        });
        let root = std::env::temp_dir().join(format!("pantry-favicon-test-{}", Uuid::new_v4()));
        let cache = root.join("host.icon");
        let first = Url::parse(&format!("http://{address}/watch?v=one")).unwrap();
        let icon = load(&first, &cache).unwrap();
        assert_eq!(icon.pixels[0].to_srgba_unmultiplied()[..3], [20, 80, 220]);
        let second = Url::parse(&format!("http://{address}/other?v=two")).unwrap();
        assert!(load(&second, &cache).is_some());
        server.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let _ = fs::remove_dir_all(root);
    }
}
