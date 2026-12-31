//! Download the image itself and keep the saved link for a local reversal.
use pantry_core::{Content, ImageFormat, MAX_IMAGE_BYTES};
use std::{
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};
use url::Url;

const TOO_LARGE: &str = "The image exceeds Pantry's 64 MiB download limit.";
const UNSUPPORTED_IMAGE: &str =
    "The link must point directly to a PNG, JPEG, WebP, JPEG XL, or AVIF image.";
const TIMEOUT: &str = "The image download timed out.";

fn image_url(mut url: Url) -> Result<Url, String> {
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("An HTTP or HTTPS image link is required.".into());
    }
    url.set_fragment(None);
    Ok(url)
}

pub fn download(source: Arc<str>) -> Result<Content, String> {
    let bytes = download_bytes(&source, Duration::from_secs(20))?;
    decode(source, &bytes)
}

pub(super) fn download_bytes(source: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut url = image_url(Url::parse(source.trim()).map_err(|_| "The saved link is invalid.")?)?;
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let deadline = Instant::now() + timeout;
    let mut redirects = 0;
    let mut response = loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(TIMEOUT)?;
        let response = agent
            .get(url.as_str())
            .header(
                "Accept",
                "image/png, image/jpeg, image/webp, image/jxl, image/avif",
            )
            .config()
            .timeout_global(Some(remaining))
            .build()
            .call()
            .map_err(|error| match error {
                ureq::Error::Timeout(_) => TIMEOUT,
                _ => "Could not download the image from the saved link.",
            })?;
        if !response.status().is_redirection() || response.status().as_u16() == 304 {
            break response;
        }
        if redirects == 5 {
            return Err("The image link redirected more than five times.".into());
        }
        let location = response
            .headers()
            .get("Location")
            .and_then(|value| value.to_str().ok())
            .ok_or("The image redirect has no valid destination.")?;
        let target = url
            .join(location)
            .map_err(|_| "The image redirect has no valid destination.")?;
        url = image_url(target)?;
        redirects += 1;
    };
    if !response.status().is_success() {
        return Err(format!(
            "The server returned HTTP {}.",
            response.status().as_u16()
        ));
    }
    if response
        .body()
        .content_length()
        .is_some_and(|size| size > MAX_IMAGE_BYTES as u64)
    {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not finish reading the downloaded image.")?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

pub fn decode(source: Arc<str>, bytes: &[u8]) -> Result<Content, String> {
    Ok(Content::LinkedImage {
        format: decode_format(bytes)?,
        bytes: bytes.into(),
        source,
    })
}

pub(super) fn decode_format(bytes: &[u8]) -> Result<ImageFormat, String> {
    let format = detect_format(bytes)?;
    validate_format(bytes, format)?;
    Ok(format)
}

pub(super) fn detect_format(bytes: &[u8]) -> Result<ImageFormat, String> {
    if pantry_transfer::is_jpeg_xl(bytes) {
        return Ok(ImageFormat::Jxl);
    }
    if pantry_transfer::is_avif(bytes) {
        return Ok(ImageFormat::Avif);
    }
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => Ok(ImageFormat::Png),
        Ok(image::ImageFormat::Jpeg) => Ok(ImageFormat::Jpeg),
        Ok(image::ImageFormat::WebP) => Ok(ImageFormat::Webp),
        _ => Err(UNSUPPORTED_IMAGE.into()),
    }
}

pub(super) fn validate_format(bytes: &[u8], format: ImageFormat) -> Result<(), String> {
    match format {
        ImageFormat::Jxl => pantry_transfer::decode_jpeg_xl(bytes).map(drop),
        ImageFormat::Avif => pantry_transfer::decode_avif(bytes).map(drop),
        ImageFormat::Png => pantry_transfer::validate_image(bytes, image::ImageFormat::Png),
        ImageFormat::Jpeg => pantry_transfer::validate_image(bytes, image::ImageFormat::Jpeg),
        ImageFormat::Webp => pantry_transfer::validate_image(bytes, image::ImageFormat::WebP),
    }
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    #[test]
    fn extensionless_jpeg_xl_download_preserves_bytes_and_source_url() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let source: Arc<str> =
            format!("http://{}/photo#original", listener.local_addr().unwrap()).into();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut accepts_jxl = false;
            for line in BufReader::new(&socket).lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    accepts_jxl |= name.eq_ignore_ascii_case("accept")
                        && value.split(',').any(|mime| mime.trim() == "image/jxl");
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            socket.write_all(bytes).unwrap();
            accepts_jxl
        });
        let result = download(source.clone());
        let accepts_jxl = server.join().unwrap();
        let Content::LinkedImage {
            format,
            bytes: encoded,
            source: saved_source,
        } = result.unwrap()
        else {
            panic!("JPEG XL download did not produce a linked image");
        };
        assert_eq!(format.extension(), "jxl");
        assert_eq!(encoded.as_ref(), bytes);
        assert_eq!(saved_source, source);
        assert!(accepts_jxl);
    }

    #[test]
    fn avif_compatible_brand_identifies_extensionless_linked_image() {
        let mut bytes = *include_bytes!("../../../tests/fixtures/previews/avif-alpha-rotated.avif");
        // Identify this file through the compatible brands instead of its major brand.
        bytes[8..12].copy_from_slice(b"mif1");
        let source: Arc<str> = "https://example.org/photo".into();
        let content = decode(source.clone(), &bytes).unwrap();
        assert!(matches!(content, Content::LinkedImage {
            format: ImageFormat::Avif,
            bytes: encoded,
            source: saved_source,
        } if encoded.as_ref() == bytes && saved_source == source));
    }

    #[test]
    fn rejects_non_http_redirects_before_following_them() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/image", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert_ne!(socket.read(&mut request).unwrap(), 0);
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: file:///image.png\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        assert_eq!(
            download(url.into()).unwrap_err(),
            "An HTTP or HTTPS image link is required."
        );
        server.join().unwrap();
    }
}
