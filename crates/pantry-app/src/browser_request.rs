//! Browser imports enter through the daemon so shelf operations share its ownership checks.

use crate::{
    resident::{self, BrowserImport, Operation},
    storage,
};
use pantry_browser::{Code, Item, MAX_REQUEST_BYTES, Reply, Request, read_frame};
use std::io;

pub fn run() -> io::Result<()> {
    let reply = read_frame(io::stdin().lock(), MAX_REQUEST_BYTES)
        .map_err(Code::from_frame_error)
        .and_then(|bytes| Request::decode(&bytes))
        .and_then(|mut request| {
            if let Request::Import {
                item: Item::ImageBytes { size, bytes, .. },
                ..
            } = &mut request
            {
                if *size > pantry_core::MAX_IMAGE_BYTES {
                    return Err(Code::TooLarge);
                }
                bytes.resize(*size, 0);
                io::Read::read_exact(&mut io::stdin().lock(), bytes)
                    .map_err(Code::from_frame_error)?;
            }
            handle(request)
        })
        .unwrap_or_else(Reply::error);
    reply.write(io::stdout().lock())
}

fn handle(request: Request) -> Result<Reply, Code> {
    match request {
        Request::ListShelves { .. } => crate::existing_shelves()
            .map(Reply::shelves)
            .map_err(|_| Code::Unavailable),
        Request::Import { shelf, item, .. } => {
            validate(&item)?;
            let shelf_identity = if let Some(name) = &shelf {
                resident::validate_name(name).map_err(|_| Code::InvalidRequest)?;
                let home = storage::data_home().map_err(|_| Code::Unavailable)?;
                Some(
                    storage::shelf_identity(&home, name)
                        .map_err(|_| Code::Unavailable)?
                        .ok_or(Code::MissingShelf)?,
                )
            } else {
                None
            };
            if !resident::daemon_running().map_err(|_| Code::Unavailable)? {
                crate::launch_daemon(true).map_err(|_| Code::Unavailable)?;
            }
            let mut request = crate::control_request(Operation::BrowserImport, shelf);
            request.browser_import = Some(BrowserImport {
                item,
                shelf_identity,
                completion: None,
            });
            resident::send_browser(&request)
        }
    }
}

pub fn validate(item: &Item) -> Result<(), Code> {
    let value = match item {
        Item::ImageBytes { url, size, bytes } => {
            if *size > pantry_core::MAX_IMAGE_BYTES {
                return Err(Code::TooLarge);
            }
            if *size == 0 || *size != bytes.len() {
                return Err(Code::InvalidRequest);
            }
            let Some(url) = url else { return Ok(()) };
            url
        }
        Item::Text { text } => text,
        Item::Link { url } | Item::ImageUrl { url } => url,
    };
    if value.len() > pantry_core::MAX_TEXT_BYTES {
        return Err(Code::TooLarge);
    }
    if value.is_empty() {
        return Err(Code::InvalidRequest);
    }
    if !matches!(item, Item::Text { .. })
        && (value.chars().any(char::is_whitespace)
            || !url::Url::parse(value)
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some()))
    {
        return Err(Code::UnsupportedUrl);
    }
    Ok(())
}
