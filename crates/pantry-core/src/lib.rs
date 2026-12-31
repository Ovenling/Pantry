//! Portable items, ordered shelves, resource accounting and session Undo/Redo.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::{path::PathBuf, str::FromStr, sync::Arc};
use thiserror::Error;
use url::Url;
use uuid::Uuid;

pub const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_IMPORT_ITEMS: usize = 256;
pub const MAX_SESSION_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    File,
    Folder,
    Image,
    Text,
    Link,
}

impl ItemKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Folder => "Folder",
            Self::Image => "Image",
            Self::Text => "Text",
            Self::Link => "Link",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileExtension(String);

impl FileExtension {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn file_name(&self) -> String {
        format!("text.{}", self.0)
    }
}

impl FromStr for FileExtension {
    type Err = ItemError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let input = input.trim();
        let extension = input.strip_prefix('.').unwrap_or(input);
        if extension.len() > 32
            || extension.split('.').any(|part| {
                part.is_empty()
                    || !part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        {
            return Err(ItemError::InvalidFileExtension);
        }
        Ok(Self(extension.into()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Jxl,
    Avif,
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Jxl => "jxl",
            Self::Avif => "avif",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Content {
    Text(Arc<str>),
    TextFile {
        text: Arc<str>,
        extension: FileExtension,
    },
    Link(Arc<str>),
    Reference {
        path: PathBuf,
        directory: bool,
    },
    Png(Arc<[u8]>),
    Jpeg(Arc<[u8]>),
    Webp(Arc<[u8]>),
    Jxl(Arc<[u8]>),
    Avif(Arc<[u8]>),
    LinkedImage {
        format: ImageFormat,
        bytes: Arc<[u8]>,
        source: Arc<str>,
    },
}

impl PartialEq for Content {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(left), Self::Text(right)) | (Self::Link(left), Self::Link(right)) => {
                left == right
            }
            (
                Self::TextFile {
                    text: left,
                    extension: left_extension,
                },
                Self::TextFile {
                    text: right,
                    extension: right_extension,
                },
            ) => left == right && left_extension == right_extension,
            (Self::Png(left), Self::Png(right))
            | (Self::Jpeg(left), Self::Jpeg(right))
            | (Self::Webp(left), Self::Webp(right))
            | (Self::Jxl(left), Self::Jxl(right))
            | (Self::Avif(left), Self::Avif(right)) => left == right,
            (
                Self::LinkedImage {
                    format,
                    bytes,
                    source,
                },
                Self::LinkedImage {
                    format: other_format,
                    bytes: other_bytes,
                    source: other_source,
                },
            ) => format == other_format && source == other_source && bytes == other_bytes,
            (
                Self::Reference {
                    path: left,
                    directory: left_directory,
                },
                Self::Reference {
                    path: right,
                    directory: right_directory,
                },
            ) => {
                // Path equality normalizes some components; shelf contents retain
                // the exact supplied path, including repeated separators and dots.
                left.as_os_str() == right.as_os_str() && left_directory == right_directory
            }
            _ => false,
        }
    }
}
impl Eq for Content {}

impl Content {
    pub fn plain_text(text: impl Into<String>) -> Result<Self, ItemError> {
        let text = text.into();
        if text.len() > MAX_TEXT_BYTES {
            return Err(ItemError::TooLarge);
        }
        if text.is_empty() {
            return Err(ItemError::Empty);
        }
        Ok(Self::Text(text.into()))
    }

    pub fn text(text: impl Into<String>) -> Result<Self, ItemError> {
        let text = text.into();
        if text.len() > MAX_TEXT_BYTES {
            return Err(ItemError::TooLarge);
        }
        if text.is_empty() {
            return Err(ItemError::Empty);
        }
        let trimmed = text.trim();
        let is_link = !trimmed.chars().any(char::is_whitespace)
            && Url::parse(trimmed).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
            });
        Ok(if is_link {
            Self::Link(text.into())
        } else {
            Self::Text(text.into())
        })
    }

    pub fn with_file_extension(&self, extension: Option<FileExtension>) -> Result<Self, ItemError> {
        let text = match self {
            Self::Text(text) | Self::TextFile { text, .. } => text.clone(),
            _ => return Err(ItemError::NotText),
        };
        Ok(match extension {
            Some(extension) => Self::TextFile { text, extension },
            None => Self::Text(text),
        })
    }

    pub fn kind(&self) -> ItemKind {
        match self {
            Self::Text(_) | Self::TextFile { .. } => ItemKind::Text,
            Self::Link(_) => ItemKind::Link,
            Self::Reference {
                directory: true, ..
            } => ItemKind::Folder,
            Self::Reference { .. } => ItemKind::File,
            Self::Png(_)
            | Self::Jpeg(_)
            | Self::Webp(_)
            | Self::Jxl(_)
            | Self::Avif(_)
            | Self::LinkedImage { .. } => ItemKind::Image,
        }
    }

    pub fn resident_bytes(&self) -> usize {
        match self {
            Self::Text(text) | Self::TextFile { text, .. } | Self::Link(text) => text.len(),
            Self::Reference { path, .. } => path.as_os_str().as_encoded_bytes().len(),
            Self::Png(bytes)
            | Self::Jpeg(bytes)
            | Self::Webp(bytes)
            | Self::Jxl(bytes)
            | Self::Avif(bytes) => bytes.len(),
            Self::LinkedImage { bytes, source, .. } => bytes.len() + source.len(),
        }
    }

    pub fn title(&self) -> String {
        let raw = match self {
            Self::Text(text) | Self::TextFile { text, .. } | Self::Link(text) => text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("Text")
                .trim()
                .to_owned(),
            Self::Reference { path, .. } => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            Self::Png(_) | Self::Jpeg(_) | Self::Webp(_) | Self::Jxl(_) | Self::Avif(_) => {
                "Pasted image".to_owned()
            }
            Self::LinkedImage { .. } => "Downloaded image".to_owned(),
        };
        raw.chars().filter(|c| !c.is_control()).take(96).collect()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Violet,
    Pink,
}

impl GroupColor {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Violet,
        Self::Pink,
    ];
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: Uuid,
    pub title: String,
    pub content: Content,
    pub group_color: Option<GroupColor>,
}

impl Item {
    pub fn new(content: Content) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: content.title(),
            content,
            group_color: None,
        }
    }
}

/// Neighbors of an insertion point as shown when a drop was accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InsertionAnchor {
    previous: Option<Uuid>,
    next: Option<Uuid>,
}

impl InsertionAnchor {
    pub fn at(items: &[Item], index: usize) -> Self {
        let index = index.min(items.len());
        Self {
            previous: index.checked_sub(1).map(|index| items[index].id),
            next: items.get(index).map(|item| item.id),
        }
    }

    pub fn resolve(self, items: &[Item]) -> usize {
        let find = |id| items.iter().position(|item| item.id == id);
        self.next
            .and_then(find)
            .or_else(|| self.previous.and_then(find).map(|index| index + 1))
            .unwrap_or(if self.previous.is_none() && self.next.is_some() {
                0
            } else {
                items.len()
            })
    }
}

/// Prototype store: imports are atomic within this session; nothing is persisted.
#[derive(Clone, Default)]
pub struct Shelf {
    items: Vec<Item>,
    bytes: usize,
}

pub mod history;
impl Shelf {
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn insert(&mut self, items: Vec<Item>) -> Result<(), ItemError> {
        self.insert_at(self.items.len(), items)
    }
    fn insert_at(&mut self, index: usize, items: Vec<Item>) -> Result<(), ItemError> {
        let bytes = items
            .iter()
            .try_fold(0_usize, |sum, item| {
                sum.checked_add(item.content.resident_bytes())
            })
            .ok_or(ItemError::TooLarge)?;
        if bytes > MAX_SESSION_BYTES.saturating_sub(self.bytes) {
            return Err(ItemError::ShelfFull);
        }
        self.bytes += bytes;
        self.items.splice(index..index, items);
        Ok(())
    }
    pub fn remove(&mut self, id: Uuid) {
        if let Some(index) = self.items.iter().position(|item| item.id == id) {
            let item = self.items.remove(index);
            self.bytes -= item.content.resident_bytes();
        }
    }
    pub fn reorder(&mut self, id: Uuid, destination: usize) {
        if let Some(source) = self.items.iter().position(|item| item.id == id) {
            self.move_item(source, destination.min(self.items.len() - 1));
        }
    }
    fn move_item(&mut self, from: usize, to: usize) {
        if from < to {
            self.items[from..=to].rotate_left(1);
        } else if from > to {
            self.items[to..=from].rotate_right(1);
        }
    }
}

#[derive(Debug, Error)]
pub enum ItemError {
    #[error("The item exceeds the prototype's size limit.")]
    TooLarge,
    #[error("There is no content to add.")]
    Empty,
    #[error("Enter up to 32 letters, digits, hyphens, or underscores, with dots between parts.")]
    InvalidFileExtension,
    #[error("Only text items can be used as files.")]
    NotText,
    #[error("The pantry has reached its 128 MiB content budget. Remove some items and retry.")]
    ShelfFull,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_equality_keeps_kind_and_original_bytes_exact() {
        let url = "https://example.org/a";
        assert_eq!(Content::text(url).unwrap(), Content::text(url).unwrap());
        assert_ne!(
            Content::text(url).unwrap(),
            Content::plain_text(url).unwrap()
        );
        assert_ne!(
            Content::text(url).unwrap(),
            Content::text(format!("{url}\n")).unwrap()
        );
        assert_eq!(
            Content::Png(vec![1, 2, 3].into()),
            Content::Png(vec![1, 2, 3].into())
        );
        assert_ne!(
            Content::Png(vec![1, 2, 3].into()),
            Content::Png(vec![1, 2, 4].into())
        );
        let reference = |path: &str, directory| Content::Reference {
            path: path.into(),
            directory,
        };
        assert_eq!(reference("/tmp/a", false), reference("/tmp/a", false));
        assert_ne!(reference("/tmp/a", false), reference("/tmp/a", true));
        assert_ne!(reference("/tmp/a", false), reference("/tmp/./a", false));
        assert_ne!(reference("/tmp/a", false), reference("/tmp//a", false));
    }

    #[test]
    fn link_detection_preserves_exact_input() {
        let original = "  https://example.org/a?q=1#fragment\n";
        assert!(
            matches!(Content::text(original).unwrap(), Content::Link(text) if text.as_ref() == original)
        );
    }

    #[test]
    fn unsupported_schemes_remain_text() {
        for text in [
            "javascript:alert(1)",
            "file:///tmp/private",
            "mailto:person@example.org",
            "just a note",
        ] {
            assert!(matches!(Content::text(text).unwrap(), Content::Text(_)));
        }
    }

    #[test]
    fn a_url_followed_by_a_note_is_plain_text() {
        assert!(matches!(
            Content::text("https://example.org/\nImportant note").unwrap(),
            Content::Text(_)
        ));
    }

    #[test]
    fn plain_text_keeps_an_url_as_unformatted_text() {
        let original = "https://youtu.be/foobar?foo=bar#foobar";
        assert!(
            matches!(Content::plain_text(original).unwrap(), Content::Text(text) if text.as_ref() == original)
        );
        assert!(matches!(Content::plain_text(""), Err(ItemError::Empty)));
    }

    #[test]
    fn text_limits_are_byte_limits() {
        assert!(matches!(Content::text(""), Err(ItemError::Empty)));
        assert!(matches!(
            Content::text("я".repeat(MAX_TEXT_BYTES / 2 + 1)),
            Err(ItemError::TooLarge)
        ));
    }

    #[test]
    fn new_items_keep_existing_shelf_positions() {
        let mut shelf = Shelf::default();
        shelf
            .insert(vec![Item::new(Content::text("first").unwrap())])
            .unwrap();
        let id = shelf.items()[0].id;
        shelf
            .insert(vec![Item::new(Content::text("second").unwrap())])
            .unwrap();
        assert_eq!(shelf.items()[0].id, id);
        assert_eq!(shelf.items()[1].title, "second");
    }

    #[test]
    fn overflowing_import_is_rejected_as_a_whole() {
        let mut shelf = Shelf::default();
        shelf
            .insert(vec![Item::new(Content::text("existing").unwrap())])
            .unwrap();
        // Simulate a nearly exhausted byte budget without allocating 128 MiB.
        shelf.bytes = MAX_SESSION_BYTES - 5;
        let batch = vec![
            Item::new(Content::text("four").unwrap()),
            Item::new(Content::text("more").unwrap()),
        ];
        assert!(matches!(shelf.insert(batch), Err(ItemError::ShelfFull)));
        assert_eq!(shelf.items().len(), 1);
        assert_eq!(shelf.items()[0].title, "existing");
        assert_eq!(shelf.bytes, MAX_SESSION_BYTES - 5);
    }

    #[test]
    fn more_than_256_items_can_create_additional_levels() {
        let mut shelf = Shelf::default();
        for _ in 0..3 {
            let items = (0..100)
                .map(|_| Item::new(Content::text("note").unwrap()))
                .collect();
            shelf.insert(items).unwrap();
        }
        assert_eq!(shelf.items().len(), 300);
    }

    #[test]
    fn removing_an_item_releases_its_session_budget() {
        let mut shelf = Shelf::default();
        let item = Item::new(Content::text("content").unwrap());
        let id = item.id;
        shelf.insert(vec![item]).unwrap();
        shelf.remove(id);
        assert_eq!(shelf.bytes, 0);
        assert!(shelf.items().is_empty());
    }
    #[test]
    fn sorting_preserves_identity_content_and_budget() {
        let mut shelf = Shelf::default();
        shelf
            .insert(
                ["one", "two", "three"]
                    .map(|s| Item::new(Content::text(s).unwrap()))
                    .to_vec(),
            )
            .unwrap();
        let first = shelf.items()[0].id;
        let bytes = shelf.bytes;
        shelf.reorder(first, 2);
        assert_eq!(
            shelf
                .items()
                .iter()
                .map(|i| i.title.as_str())
                .collect::<Vec<_>>(),
            ["two", "three", "one"]
        );
        assert_eq!(shelf.items()[2].id, first);
        shelf.reorder(first, 0);
        assert_eq!(shelf.items()[0].id, first);
        assert_eq!(shelf.bytes, bytes);
    }
}
