//! Display-only labels. Original text, URLs and paths stay in the core item.
use egui::{Align, FontFamily, FontId, Rect, text::LayoutJob};
use pantry_core::{Content, Item};
use std::{collections::HashMap, path::Path, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    Text,
    Link,
    LinkedImage,
    File,
    Emoji,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Label {
    pub lid: String,
    pub primary: String,
    pub secondary: String,
    pub link_rest: String,
    pub row_link: String,
    pub style: Style,
}

impl Label {
    pub fn new(item: &Item) -> Self {
        let mut label = Self {
            lid: item.content.kind().label().into(),
            primary: item.title.clone(),
            secondary: String::new(),
            link_rest: String::new(),
            row_link: String::new(),
            style: Style::Text,
        };
        match &item.content {
            Content::Link(text) => {
                if let Ok(url) = Url::parse(text.trim()) {
                    label.style = Style::Link;
                    // Keep the full ASCII host, including subdomains, IPv6 and
                    // non-default ports. Userinfo is never the apparent host.
                    label.primary = url.host_str().unwrap_or_default().to_owned();
                    if let Some(port) = url.port() {
                        label.primary.push_str(&format!(":{port}"));
                    }
                    let rest = &url[url::Position::BeforePath..];
                    if rest != "/" {
                        label.link_rest = rest.to_owned();
                    }
                    label.row_link = text
                        .trim()
                        .split_once("://")
                        .map_or(text.trim(), |(_, remainder)| remainder)
                        .to_owned();
                }
            }
            Content::Reference { path, directory } => {
                label.style = Style::File;
                label.primary = clean(
                    &path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy(),
                );
                if !directory {
                    label.lid = file_type(path);
                }
            }
            Content::Text(_) => {
                if let Some(emoji) = single_emoji(&item.content) {
                    label.style = Style::Emoji;
                    label.lid = "Emoji".into();
                    // Keep a readable label if the worker has no matching artwork.
                    label.primary = emoji.name().into();
                }
            }
            Content::TextFile { extension, .. } => label.lid = extension.as_str().into(),
            Content::LinkedImage { .. } => {
                label.style = Style::LinkedImage;
                label.lid = "URL image".into();
            }
            Content::Png(_)
            | Content::Jpeg(_)
            | Content::Webp(_)
            | Content::Jxl(_)
            | Content::Avif(_) => {}
        }
        label
    }

    pub fn layout(&self, ui: &egui::Ui, rect: Rect, preview: bool) -> Arc<egui::Galley> {
        self.layout_text(ui, rect, preview, &self.primary, false)
    }

    /// Rows use the complete link text after the scheme; square links still
    /// split the host and remainder around the favicon.
    pub fn row_layout(&self, ui: &egui::Ui, rect: Rect, preview: bool) -> Arc<egui::Galley> {
        if self.style == Style::Link {
            self.layout_text(ui, rect, preview, &self.row_link, true)
        } else {
            self.layout(ui, rect, preview)
        }
    }

    fn layout_text(
        &self,
        ui: &egui::Ui,
        rect: Rect,
        preview: bool,
        text: &str,
        break_anywhere: bool,
    ) -> Arc<egui::Galley> {
        let rows =
            (if preview { 2 } else { 5 }).min((rect.height() / 16.0).floor().max(1.0) as usize);
        let primary = if self.style == Style::File {
            fit_filename(
                ui,
                &self.primary,
                rect.width(),
                rows.saturating_sub(usize::from(!self.secondary.is_empty()))
                    .max(1),
            )
        } else {
            text.to_owned()
        };
        let size = if self.style == Style::Link {
            // Keep ordinary hosts together instead of orphaning a short TLD.
            (0..=8)
                .map(|step| 13.25 - step as f32 * 0.25)
                .find(|&size| {
                    ui.painter()
                        .layout_no_wrap(primary.clone(), font(size), super::INK)
                        .size()
                        .x
                        <= rect.width() * super::mesh::TEXT_RASTER_SCALE
                })
                .unwrap_or(11.25)
        } else {
            12.25
        };
        let mut job = text_job(&primary, rect.width(), size);
        job.wrap.break_anywhere = break_anywhere;
        if self.style == Style::Link {
            job.sections[0].format.underline = egui::Stroke::new(1.0, super::INK);
        }
        if !self.secondary.is_empty() {
            job.append(
                &format!("\n{}", self.secondary),
                0.0,
                egui::TextFormat {
                    font_id: font(11.25),
                    color: super::INK,
                    ..Default::default()
                },
            );
        }
        job.wrap.max_rows = rows;
        ui.painter().layout_job(job)
    }

    pub fn small_square(&self, ui: &egui::Ui, width: f32) -> Arc<egui::Galley> {
        let mut job = text_job(&self.primary, width, 10.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        if self.style == Style::Link {
            job.sections[0].format.underline = egui::Stroke::new(1.0, super::INK);
        }
        ui.painter().layout_job(job)
    }

    pub fn link_rest(&self, ui: &egui::Ui, width: f32, small: bool) -> Option<Arc<egui::Galley>> {
        if self.link_rest.is_empty() {
            return None;
        }
        let mut job = text_job(&self.link_rest, width, if small { 9.0 } else { 10.5 });
        job.wrap.max_rows = if small { 1 } else { 2 };
        job.wrap.break_anywhere = true;
        job.sections[0].format.underline = egui::Stroke::new(1.0, super::INK);
        Some(ui.painter().layout_job(job))
    }
}

pub(crate) fn single_emoji(content: &Content) -> Option<&'static emojis::Emoji> {
    let Content::Text(text) = content else {
        return None;
    };
    let text = text.trim();
    // Exact Unicode sequence lookup also excludes ordinary digits, standalone
    // modifiers, multiple emoji, prose, and incomplete joiner sequences.
    (text.len() <= 128).then(|| emojis::get(text)).flatten()
}

pub(crate) fn for_items(items: &[Item]) -> HashMap<uuid::Uuid, Label> {
    let mut labels: HashMap<_, _> = items
        .iter()
        .map(|item| (item.id, Label::new(item)))
        .collect();
    let mut groups = HashMap::<_, Vec<_>>::new();
    for item in items {
        if let Content::Reference { path, .. } = &item.content {
            groups
                .entry(path.file_name().unwrap_or(path.as_os_str()))
                .or_default()
                .push((item.id, path));
        }
    }
    for group in groups.values() {
        for (id, path) in group {
            let others: Vec<_> = group.iter().filter(|(_, other)| other != path).collect();
            if others.is_empty() {
                continue;
            }
            let parent = path.parent().unwrap_or(Path::new("/"));
            let depth = (1..=parent.components().count())
                .find(|&depth| {
                    others.iter().all(|(_, other)| {
                        parent.components().rev().take(depth).ne(other
                            .parent()
                            .unwrap_or(Path::new("/"))
                            .components()
                            .rev()
                            .take(depth))
                    })
                })
                .unwrap_or(parent.components().count());
            let components: Vec<_> = parent.components().collect();
            let context: std::path::PathBuf = components[components.len().saturating_sub(depth)..]
                .iter()
                .collect();
            labels.get_mut(id).unwrap().secondary = tail(&clean(&context.to_string_lossy()), 40);
        }
    }
    labels
}

fn file_type(path: &Path) -> String {
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match extension.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "mpeg" | "mpg" | "ogv" => "Video".into(),
        "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "aiff" | "wma" => "Audio".into(),
        "gz" | "bz2" | "xz" | "zst"
            if path
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().to_ascii_lowercase().ends_with(".tar")) =>
        {
            "TAR".into()
        }
        _ if !extension.is_empty()
            && extension.len() <= 8
            && extension.bytes().all(|b| b.is_ascii_alphanumeric())
            && extension.bytes().any(|b| b.is_ascii_alphabetic()) =>
        {
            extension.to_ascii_uppercase()
        }
        _ => "File".into(),
    }
}

fn clean(text: &str) -> String {
    text.chars().map(|c| {
        if c.is_control() { ' ' }
        else if matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '\u{fffd}' }
        else { c }
    }).collect()
}

fn tail(text: &str, count: usize) -> String {
    let parts: Vec<_> = text.graphemes(true).collect();
    if parts.len() <= count {
        text.to_owned()
    } else {
        format!("…{}", parts[parts.len() - count..].concat())
    }
}
fn font(size: f32) -> FontId {
    FontId::new(
        size * super::mesh::TEXT_RASTER_SCALE,
        FontFamily::Name(super::fonts::CONTENT.into()),
    )
}
fn text_job(text: &str, width: f32, size: f32) -> LayoutJob {
    let mut job = LayoutJob::simple(
        text.into(),
        font(size),
        super::INK,
        width * super::mesh::TEXT_RASTER_SCALE,
    );
    job.halign = Align::Center;
    job.wrap.break_anywhere = false;
    job
}
fn fit_filename(ui: &egui::Ui, text: &str, width: f32, rows: usize) -> String {
    let fits = |text: &str| {
        ui.painter()
            .layout_job(text_job(text, width, 12.25))
            .rows
            .len()
            <= rows
    };
    if fits(text) {
        return text.into();
    }
    let suffix = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"]
        .into_iter()
        .find(|suffix| text.to_ascii_lowercase().ends_with(suffix))
        .map(|suffix| &text[text.len() - suffix.len()..])
        .or_else(|| text.rfind('.').filter(|&i| i > 0).map(|i| &text[i..]))
        .filter(|suffix| suffix.graphemes(true).count() <= 16)
        .map(str::to_owned)
        .unwrap_or_else(|| tail(text, 8).trim_start_matches('…').to_owned());
    let prefix = &text[..text.len() - suffix.len()];
    let pieces: Vec<_> = prefix.graphemes(true).collect();
    let (mut low, mut high) = (0, pieces.len());
    while low < high {
        let n = (low + high).div_ceil(2);
        if fits(&format!("{}…{suffix}", pieces[..n].concat())) {
            low = n;
        } else {
            high = n - 1;
        }
    }
    format!("{}…{suffix}", pieces[..low].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(path: &str) -> Item {
        Item::new(Content::Reference {
            path: path.into(),
            directory: false,
        })
    }

    #[test]
    fn links_separate_the_host_and_remainder_for_square_layout() {
        let text = "  https://user:secret@www.example.org:8443/a%20file?q=abcdefghijklmnopqrstuvwxyz0123456789#part\n";
        let item = Item::new(Content::text(text).unwrap());
        let label = Label::new(&item);
        assert_eq!(label.primary, "www.example.org:8443");
        assert_eq!(
            label.row_link,
            "user:secret@www.example.org:8443/a%20file?q=abcdefghijklmnopqrstuvwxyz0123456789#part"
        );
        assert!(label.secondary.is_empty());
        assert_eq!(
            label.link_rest,
            "/a%20file?q=abcdefghijklmnopqrstuvwxyz0123456789#part"
        );
        assert_eq!(
            Label::new(&Item::new(
                Content::text("https://youtu.be/foobar?foo=bar#foobar").unwrap()
            ))
            .primary,
            "youtu.be"
        );
        assert_eq!(
            Label::new(&Item::new(
                Content::text("https://youtu.be/foobar?foo=bar#foobar").unwrap()
            ))
            .link_rest,
            "/foobar?foo=bar#foobar"
        );
        assert!(matches!(&item.content, Content::Link(original) if original.as_ref() == text));
        assert_eq!(
            Label::new(&Item::new(Content::text("https://[::1]:8080/").unwrap())).primary,
            "[::1]:8080"
        );
        assert_eq!(
            Label::new(&Item::new(Content::text("https://example.com/").unwrap())).secondary,
            ""
        );
        assert_eq!(
            Label::new(&Item::new(
                Content::text("https://example.com/\nnotes").unwrap()
            ))
            .style,
            Style::Text
        );
    }

    #[test]
    fn file_types_preserve_references_and_distinguish_only_colliding_names() {
        for (path, lid) in [
            ("/x/paper.PDF", "PDF"),
            ("/x/a.tar.gz", "TAR"),
            ("/x/a.TAR.GZ", "TAR"),
            ("/x/a.mp4", "Video"),
            ("/x/a.flac", "Audio"),
            ("/x/a.png", "PNG"),
            ("/x/.bashrc", "File"),
            ("/x/a.unknownlong", "File"),
        ] {
            assert_eq!(Label::new(&file(path)).lid, lid);
        }
        let items = [
            file("/drafts/project/report.pdf"),
            file("/final/project/report.pdf"),
            file("/final/project/report.pdf"),
            file("/final/unique.pdf"),
        ];
        let labels = for_items(&items);
        for (item, parent) in items.iter().zip(["drafts", "final", "final"]) {
            assert_eq!(
                labels[&item.id].secondary,
                Path::new(parent).join("project").to_string_lossy()
            );
        }
        assert!(labels[&items[3].id].secondary.is_empty());
        assert!(for_items(&items[1..])[&items[1].id].secondary.is_empty());
        assert!(
            matches!(&items[0].content, Content::Reference { path, .. } if path == Path::new("/drafts/project/report.pdf"))
        );
    }

    #[test]
    fn only_complete_single_emoji_sequences_get_special_labels() {
        for text in ["😀", "  🍞\n", "👍🏽", "👩🏽‍💻", "🇷🇸", "1️⃣", "❤️", "👨‍👩‍👧‍👦", "🏳️‍🌈"]
        {
            let item = Item::new(Content::text(text).unwrap());
            assert_eq!(Label::new(&item).style, Style::Emoji, "{text}");
            assert!(matches!(&item.content, Content::Text(original) if original.as_ref() == text));
        }
        for text in [
            "1",
            "#",
            "a",
            "😀😀",
            "hello 😀",
            "😀\nnotes",
            "👩‍",
            "🏽",
            "❤\u{fe0e}",
        ] {
            assert!(
                single_emoji(&Content::text(text).unwrap()).is_none(),
                "{text}"
            );
        }
    }

    #[test]
    #[ignore = "Requires an installed system sans-serif font; run in the native test shell"]
    fn native_filename_layout_keeps_extensions_within_tile() {
        let ctx = egui::Context::default();
        crate::fonts::configure(&ctx).unwrap();
        let mut checked = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for filename in [
                format!("{}.pdf", "A very long document name ".repeat(8)),
                format!("{}.tar.gz", "long-backup-name-".repeat(12)),
                format!("{}.png", "文書👩🏽‍💻".repeat(20)),
            ] {
                for rows in [1, 2, 4] {
                    let fitted = fit_filename(ui, &filename, 109.0, rows);
                    assert!(fitted.ends_with(filename.rsplit_once('.').unwrap().1));
                    if filename.ends_with(".tar.gz") {
                        assert!(fitted.ends_with(".tar.gz"));
                    }
                    let layout = ui.painter().layout_job(text_job(&fitted, 109.0, 12.25));
                    assert!(layout.rows.len() <= rows);
                    assert!(layout.size().x <= 109.0 * super::super::mesh::TEXT_RASTER_SCALE + 1.0);
                }
            }
            checked = true;
        });
        output.textures_delta.clear();
        assert!(checked);
    }
}
