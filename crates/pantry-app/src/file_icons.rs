//! File and folder icons from Material Icon Theme 5.38.1 (MIT).
//! The published association table is kept intact so aliases and compound
//! extensions resolve to the same icon as in the VS Code extension.
use pantry_core::Content;
use serde::Deserialize;
use std::{collections::HashMap, path::Path, sync::OnceLock};

mod assets {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/material-icons/icon_assets.rs"
    ));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mappings {
    file_extensions: HashMap<String, String>,
    file_names: HashMap<String, String>,
    language_ids: HashMap<String, String>,
    file: String,
    folder: String,
    #[serde(skip)]
    path_file_names: Vec<(String, String)>,
}

fn mappings() -> &'static Mappings {
    static MAPPINGS: OnceLock<Mappings> = OnceLock::new();
    MAPPINGS.get_or_init(|| {
        let mut maps: Mappings = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/material-icons/mappings.json"
        )))
        .expect("published Material Icon Theme associations");
        maps.file_extensions = maps
            .file_extensions
            .drain()
            .map(|(extension, icon)| (extension.to_ascii_lowercase(), icon))
            .collect();
        maps.file_names = maps
            .file_names
            .drain()
            .map(|(name, icon)| (name.to_ascii_lowercase(), icon))
            .collect();
        maps.path_file_names = maps
            .file_names
            .iter()
            .filter(|(name, _)| name.contains('/'))
            .map(|(name, icon)| (name.clone(), icon.clone()))
            .collect();
        maps.path_file_names
            .sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        maps
    })
}

fn icon_name(path: &Path, directory: bool) -> &'static str {
    let maps = mappings();
    if directory {
        return &maps.folder;
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Some upstream filename associations include parent directories.
    let normalized = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let named = maps
        .path_file_names
        .iter()
        .find_map(|(name, icon)| normalized.ends_with(&format!("/{name}")).then_some(icon))
        .or_else(|| maps.file_names.get(&filename));
    if let Some(icon) = named {
        return icon;
    }
    // Try compound suffixes before shorter extensions: `d.ts` wins over `ts`.
    for (index, byte) in filename.bytes().enumerate() {
        if byte == b'.' && index + 1 < filename.len() {
            let extension = &filename[index + 1..];
            if let Some(icon) = maps.file_extensions.get(extension) {
                return icon;
            }
        }
    }
    if let Some(icon) = maps.language_ids.get(&filename) {
        return icon;
    }
    &maps.file
}

pub(crate) fn thumbnail(content: &Content) -> Option<egui::ColorImage> {
    let Content::Reference { path, directory } = content else {
        return None;
    };
    let name = icon_name(path, *directory);
    let svg = assets::svg(name).or_else(|| assets::svg("file"))?;
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).ok()?;
    let size = tree.size();
    let (width, height) = (size.width(), size.height());
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let mut pixmap = resvg::tiny_skia::Pixmap::new(128, 128)?;
    let scale = (112.0 / width).min(112.0 / height);
    let dx = (128.0 - width * scale) * 0.5;
    let dy = (128.0 - height * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, dx, dy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(egui::ColorImage::from_rgba_premultiplied(
        [128, 128],
        pixmap.data(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_aliases_and_compound_names_resolve() {
        assert_eq!(icon_name(Path::new("document.pdf"), false), "pdf");
        assert_eq!(icon_name(Path::new("archive.tar.gz"), false), "zip");
        assert_eq!(
            icon_name(Path::new("component.d.ts"), false),
            "typescript-def"
        );
        assert_eq!(icon_name(Path::new("justfile"), false), "just");
        assert_eq!(
            icon_name(Path::new("project/.config/graphqlrc"), false),
            "graphql"
        );
        assert_eq!(icon_name(Path::new("mystery.unknown"), false), "file");
    }

    #[test]
    fn every_published_file_association_has_an_embedded_asset() {
        let maps = mappings();
        for name in maps
            .file_extensions
            .values()
            .chain(maps.file_names.values())
            .chain(maps.language_ids.values())
            .chain([&maps.file, &maps.folder])
        {
            assert!(assets::svg(name).is_some(), "missing {name}");
        }
    }

    #[test]
    fn svg_renders_to_transparent_icon_pixels() {
        let content = Content::Reference {
            path: Path::new("example.pdf").into(),
            directory: false,
        };
        let image = thumbnail(&content).unwrap();
        assert_eq!(image.size, [128, 128]);
        assert!(image.pixels.iter().any(|pixel| pixel.a() > 0));
        assert_eq!(image.pixels[0].a(), 0);
    }
}
