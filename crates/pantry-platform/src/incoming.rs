//! Prefer original browser images while keeping a fallback from the same offer.

use pantry_transfer::{
    MIME_AVIF, MIME_AVIF_FILE, MIME_JPEG, MIME_JPEG_FILE, MIME_JXL, MIME_JXL_FILE,
    MIME_PANTRY_ITEMS, MIME_PNG, MIME_PNG_FILE, MIME_TEXT, MIME_URI, MIME_WEBP, MIME_WEBP_FILE,
    preferred_drop_mime, preferred_mime, preferred_text_mime,
};

pub(super) use crate::Incoming;

pub(super) const MIME_HTML: &str = "text/html";
pub(super) const MIME_MOZ_NATIVE_IMAGE: &str = "application/x-moz-nativeimage";
const MIME_MOZ_FILE_PROMISE: &str = "application/x-moz-file-promise";
pub(super) const MIME_MOZ_FILE_PROMISE_URL: &str = "application/x-moz-file-promise-url";
pub(super) const MIME_MOZ_HTML_CONTEXT: &str = "text/_moz_htmlcontext";
pub(super) const MIME_CHROMIUM_SOURCE: &str = "chromium/x-source-url";
const NAMED_FILE_PREFIX: &str = "application/octet-stream;name=\"";

fn image_file(mime: &str) -> bool {
    mime.strip_prefix(NAMED_FILE_PREFIX)
        .and_then(|name| name.strip_suffix('"'))
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| {
            [
                "avif", "jxl", "jpg", "jpeg", "webp", "png", "gif", "ico", "bmp", "svg",
            ]
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

pub(super) fn preferred_mimes(formats: &[String], text_only: bool, drop: bool) -> Vec<String> {
    if text_only {
        return preferred_text_mime(formats).into_iter().collect();
    }
    let has = |mime: &str| formats.iter().any(|format| format == mime);
    // Rolling Pin owns its staged file only until the pin closes.
    if drop && has("application/x-rolling-pin-drag") && has(MIME_PNG) {
        return vec![MIME_PNG.into()];
    }
    let preferred = if drop {
        preferred_drop_mime
    } else {
        preferred_mime
    }(formats);
    if preferred.as_deref() == Some(MIME_PANTRY_ITEMS) {
        return preferred.into_iter().collect();
    }
    let gecko = has(MIME_MOZ_NATIVE_IMAGE) || has(MIME_MOZ_HTML_CONTEXT);
    let preferred = if gecko && preferred.as_deref() == Some(MIME_JPEG) && has(MIME_PNG) {
        // Gecko's image copy and drag can advertise JPEG generated from pixels.
        Some(MIME_PNG.into())
    } else {
        preferred
    };
    let mut result = Vec::new();
    let image = matches!(
        preferred.as_deref(),
        Some(MIME_JXL | MIME_AVIF | MIME_JPEG | MIME_WEBP | MIME_PNG)
    );
    if drop
        && has(MIME_MOZ_FILE_PROMISE_URL)
        && (has(MIME_MOZ_NATIVE_IMAGE) || has(MIME_MOZ_FILE_PROMISE))
    {
        result.push(MIME_MOZ_FILE_PROMISE_URL.into());
    } else if drop {
        // Chromium includes an encoded file even when it offers the enclosing
        // link as text/uri-list. Pantry also offers a named alias of its image.
        if let Some(mime) = formats.iter().find(|mime| image_file(mime))
            && !(image
                && matches!(
                    mime.as_str(),
                    MIME_PNG_FILE
                        | MIME_JPEG_FILE
                        | MIME_WEBP_FILE
                        | MIME_AVIF_FILE
                        | MIME_JXL_FILE
                ))
        {
            result.push(mime.clone());
        }
    }
    // A browser may only advertise the image's markup, for example for SVG.
    if result.is_empty()
        && has(MIME_HTML)
        && (preferred.as_deref() == Some(MIME_PNG)
            || preferred.is_none() && (gecko || has(MIME_CHROMIUM_SOURCE)))
    {
        result.push(MIME_HTML.into());
    }
    if !result.is_empty() && has(MIME_PNG) && !image {
        result.push(MIME_PNG.into());
    }
    result.extend(preferred);
    if image && has(MIME_PNG) && result.last().is_some_and(|mime| mime != MIME_PNG) {
        result.push(MIME_PNG.into());
    }
    result
}

/// Data-control clipboard negotiation only needs this finite set of formats.
pub(super) fn remember_clipboard_mime(formats: &mut Vec<String>, mime: String) {
    if matches!(
        mime.as_str(),
        MIME_PANTRY_ITEMS
            | MIME_URI
            | MIME_JXL
            | MIME_AVIF
            | MIME_JPEG
            | MIME_WEBP
            | MIME_PNG
            | MIME_HTML
            | MIME_MOZ_NATIVE_IMAGE
            | MIME_MOZ_HTML_CONTEXT
            | MIME_CHROMIUM_SOURCE
            | MIME_TEXT
            | "text/plain; charset=utf-8"
            | "text/plain"
            | "UTF8_STRING"
    ) && !formats.contains(&mime)
    {
        formats.push(mime);
    }
}

pub(super) fn limit_for(mime: &str) -> usize {
    pantry_transfer::limit_for(if image_file(mime) { MIME_PNG } else { mime })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_pin_drop_owns_pixels_instead_of_a_temporary_path() {
        let formats = [MIME_URI, MIME_PNG, "application/x-rolling-pin-drag"].map(str::to_owned);
        assert_eq!(preferred_mimes(&formats, false, true), [MIME_PNG]);
    }

    #[test]
    fn gecko_original_image_source_precedes_reencoded_pixels() {
        let formats = [
            MIME_URI,
            MIME_JPEG,
            MIME_PNG,
            MIME_MOZ_NATIVE_IMAGE,
            MIME_MOZ_FILE_PROMISE_URL,
        ]
        .map(str::to_owned);
        assert_eq!(
            preferred_mimes(&formats, false, true),
            [MIME_MOZ_FILE_PROMISE_URL, MIME_PNG]
        );
        let formats = [MIME_JPEG, MIME_PNG, MIME_HTML, MIME_MOZ_HTML_CONTEXT].map(str::to_owned);
        assert_eq!(
            preferred_mimes(&formats, false, false),
            [MIME_HTML, MIME_PNG]
        );
    }

    #[test]
    fn chromium_named_image_precedes_its_link_but_ordinary_links_stay_links() {
        let webp = "application/octet-stream;name=\"an image.webp\"";
        let formats = [MIME_URI, MIME_HTML, webp].map(str::to_owned);
        assert_eq!(preferred_mimes(&formats, false, true), [webp, MIME_URI]);
        assert_eq!(preferred_mimes(&formats[..2], false, true), [MIME_URI]);
        assert_eq!(preferred_mimes(&formats, false, false), [MIME_URI]);
    }

    #[test]
    fn paste_preserves_real_image_mimes_and_pantry_items() {
        let formats =
            [MIME_PANTRY_ITEMS, MIME_WEBP, MIME_PNG, MIME_HTML, MIME_TEXT].map(str::to_owned);
        assert_eq!(preferred_mimes(&formats, false, false), [MIME_PANTRY_ITEMS]);
        assert_eq!(
            preferred_mimes(&formats[1..], false, false),
            [MIME_WEBP, MIME_PNG]
        );
        assert_eq!(
            preferred_mimes(&formats[2..], false, false),
            [MIME_HTML, MIME_PNG]
        );
        assert_eq!(preferred_mimes(&formats, true, false), [MIME_TEXT]);
    }

    #[test]
    fn browser_image_markup_can_be_the_only_representation() {
        let formats = [MIME_HTML, MIME_CHROMIUM_SOURCE].map(str::to_owned);
        assert_eq!(preferred_mimes(&formats, false, false), [MIME_HTML]);
        assert!(preferred_mimes(&formats[..1], false, false).is_empty());
        assert!(preferred_mimes(&formats, true, false).is_empty());

        let formats =
            [MIME_MOZ_FILE_PROMISE, MIME_MOZ_FILE_PROMISE_URL, MIME_URI].map(str::to_owned);
        assert_eq!(
            preferred_mimes(&formats, false, true),
            [MIME_MOZ_FILE_PROMISE_URL, MIME_URI]
        );
    }
}
