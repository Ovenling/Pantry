//! System and Home Manager defaults with a writable per-user overlay.
use pantry_ui::{
    BehaviorSettings, CloseButtonPosition, ShelfGrouping, Theme, ViewMode, ViewSettings,
};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    str::FromStr,
};
use toml_edit::{DocumentMut, Item, Table, value};

pub const SHORTCUT_KEY: &str = "global_shortcuts.toggle";
pub const TOGGLE: ovenling_hotkeys::settings::Action = ovenling_hotkeys::settings::Action {
    name: "toggle",
    label: "Toggle Main Shelf",
    default: &["Ctrl+Alt+P"],
};
pub const APPLICATION_KEYS: [&str; 2] = ["integrations.rolling_pin", SHORTCUT_KEY];

pub fn shortcuts_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(ovenling_hotkeys::supported)
}

pub fn encode_keys(keys: &[ovenling_hotkeys::KeyChord]) -> String {
    serde_json::to_string(keys).expect("shortcut strings")
}

pub fn decode_keys(text: &str) -> Result<Vec<ovenling_hotkeys::KeyChord>, String> {
    let keys =
        serde_json::from_str::<Vec<ovenling_hotkeys::KeyChord>>(text).map_err(|e| e.to_string())?;
    ovenling_hotkeys::settings::check(&[TOGGLE], &[(TOGGLE.name.into(), keys.clone())].into())?;
    Ok(keys)
}

fn shortcut_field(document: &DocumentMut, enabled: bool) -> Result<Option<String>, String> {
    if !enabled {
        return Ok(None);
    }
    let Some(value) = document.get("global_shortcuts") else {
        return Ok(None);
    };
    let table = value
        .as_table_like()
        .ok_or("global_shortcuts must be a table")?;
    if let Some((key, _)) = table.iter().find(|(name, _)| *name != TOGGLE.name) {
        return Err(format!("Unknown global shortcut: {key}"));
    }
    let Some(value) = table.get(TOGGLE.name) else {
        return Ok(None);
    };
    let keys: Vec<_> = value
        .as_array()
        .ok_or("global_shortcuts.toggle must be an array")?
        .iter()
        .map(|v| {
            v.as_str()
                .ok_or_else(|| "Expected shortcut strings".to_owned())?
                .parse::<ovenling_hotkeys::KeyChord>()
        })
        .collect::<Result<_, _>>()?;
    let text = encode_keys(&keys);
    decode_keys(&text)?;
    Ok(Some(text))
}

pub const SHELF_TOGGLE: &str = "toggle";
pub const SHAKES: [&str; 7] = [
    "Ctrl+Shake",
    "Alt+Shake",
    "Shift+Shake",
    "Ctrl+Alt+Shake",
    "Ctrl+Shift+Shake",
    "Alt+Shift+Shake",
    "Ctrl+Alt+Shift+Shake",
];

pub fn shake_mask(text: &str) -> Option<u8> {
    let values = serde_json::from_str::<Vec<String>>(text).ok()?;
    if values.len() != 1 {
        return None;
    }
    let i = SHAKES.iter().position(|s| *s == values[0])?;
    Some([1, 2, 4, 3, 5, 6, 7][i])
}

pub fn validate_toggle(text: &str) -> Result<(), String> {
    if shake_mask(text).is_some() {
        return Ok(());
    }
    decode_keys(text).map(drop)
}

#[derive(Default)]
pub struct Triggers {
    pub keyboard: Vec<ovenling_hotkeys::Shortcut<Vec<String>>>,
    pub shakes: BTreeMap<u8, Vec<String>>,
}

impl Triggers {
    fn add(&mut self, name: &str, text: &str, keyboard: bool) -> Result<(), String> {
        if let Some(mask) = shake_mask(text) {
            self.shakes.entry(mask).or_default().push(name.into());
        } else if keyboard {
            for chord in decode_keys(text)? {
                if let Some(existing) = self.keyboard.iter_mut().find(|s| s.chord == chord) {
                    existing.action.push(name.to_owned());
                    existing.description = format!("Toggle {} shelves", existing.action.len());
                } else {
                    self.keyboard.push(ovenling_hotkeys::Shortcut {
                        action: vec![name.to_owned()],
                        chord,
                        description: format!("Toggle {name}"),
                    });
                }
            }
        }
        Ok(())
    }
}

pub fn shortcuts() -> Result<Triggers, String> {
    let mut result = Triggers::default();

    let directory = config_home()?.join(crate::APP_DIRECTORY);
    let mut main = GlobalConfig::default().field(SHORTCUT_KEY);
    let mut named = BTreeMap::new();
    for file in ["config.nix.toml", "config.toml"] {
        if let Some(value) = layer_fields_at(&directory, file)?.get(SHORTCUT_KEY) {
            main.clone_from(value);
        }
        for (name, fields) in pantry_fields_at(&directory, file)? {
            if let Some(value) = fields.get(SHELF_TOGGLE) {
                named.insert(name, value.clone());
            }
        }
    }
    named.entry("Main Shelf".into()).or_insert(main);
    let home = crate::storage::data_home()?;
    for name in crate::storage::saved_names(&home)? {
        match crate::storage::shelf_overrides(&home, &name) {
            Ok(saved) => {
                if let Some(value) = saved.get(SHELF_TOGGLE) {
                    named.insert(name, value);
                }
            }
            Err(error) => eprintln!("pantry: Cannot read shortcuts for {name}: {error}"),
        }
    }
    for (name, text) in named {
        result.add(&name, &text, shortcuts_supported())?;
    }
    Ok(result)
}

pub const SHELF_DEFAULT_KEYS: [&str; 14] = [
    "theme",
    "view.mode",
    "view.grouping",
    "view.square_size",
    "view.row_width",
    "view.hide_shelf_name",
    "view.show_close_button",
    "view.close_button_position",
    "imports.avoid_duplicates",
    "animation.shelf",
    "animation.items",
    "view.allow_rows",
    "view.allow_squares",
    "renderer",
];
pub const GLOBAL_KEYS: [&str; 15] = [
    "theme",
    "view.mode",
    "view.grouping",
    "view.square_size",
    "view.row_width",
    "view.hide_shelf_name",
    "view.show_close_button",
    "view.close_button_position",
    "imports.avoid_duplicates",
    "animation.shelf",
    "animation.items",
    "view.allow_rows",
    "view.allow_squares",
    "renderer",
    "integrations.rolling_pin",
];
pub type Fields = BTreeMap<String, String>;
pub type Changes = BTreeMap<String, Option<String>>;
pub type Pantries = BTreeMap<String, Fields>;

#[derive(Clone, Copy, Debug)]
pub enum Setting {
    Theme(Theme),
    Mode(ViewMode),
    Grouping(ShelfGrouping),
    SquareSize(f32),
    RowWidth(f32),
    HideShelfName(bool),
    ShowCloseButton(bool),
    CloseButtonPosition(CloseButtonPosition),
    AvoidDuplicates(bool),
    AnimateShelf(bool),
    AnimateItems(bool),
    AllowRows(bool),
    AllowSquares(bool),
    Renderer(RendererPreference),
    RollingPin(bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RendererPreference {
    #[cfg_attr(not(windows), default)]
    Cpu,
    #[cfg_attr(windows, default)]
    Gpu,
}

impl RendererPreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
}

fn bool_setting(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{key} must be true or false.")),
    }
}

impl Setting {
    pub fn key(self) -> &'static str {
        match self {
            Self::Theme(_) => "theme",
            Self::Mode(_) => "view.mode",
            Self::Grouping(_) => "view.grouping",
            Self::SquareSize(_) => "view.square_size",
            Self::RowWidth(_) => "view.row_width",
            Self::HideShelfName(_) => "view.hide_shelf_name",
            Self::ShowCloseButton(_) => "view.show_close_button",
            Self::CloseButtonPosition(_) => "view.close_button_position",
            Self::AvoidDuplicates(_) => "imports.avoid_duplicates",
            Self::AnimateShelf(_) => "animation.shelf",
            Self::AnimateItems(_) => "animation.items",
            Self::AllowRows(_) => "view.allow_rows",
            Self::AllowSquares(_) => "view.allow_squares",
            Self::Renderer(_) => "renderer",
            Self::RollingPin(_) => "integrations.rolling_pin",
        }
    }
    pub fn text(self) -> String {
        let mut config = GlobalConfig::default();
        self.apply(&mut config);
        config.field(self.key())
    }
    pub fn parse(key: &str, value: &str) -> Result<Self, String> {
        match key {
            "theme" => Theme::from_str(value)
                .map(Self::Theme)
                .map_err(|_| format!("Unknown theme: {value}.")),
            "view.mode" => match value {
                "squares" => Ok(Self::Mode(ViewMode::Squares)),
                "rows" => Ok(Self::Mode(ViewMode::Rows)),
                _ => Err("view.mode must be squares or rows.".into()),
            },
            "view.grouping" => match value {
                "flat" => Ok(Self::Grouping(ShelfGrouping::Flat)),
                "type" => Ok(Self::Grouping(ShelfGrouping::Type)),
                "color" => Ok(Self::Grouping(ShelfGrouping::Color)),
                _ => Err("view.grouping must be flat, type, or color.".into()),
            },
            "view.square_size" => {
                let size = value
                    .parse::<f32>()
                    .map_err(|_| "view.square_size must be a number.")?;
                ViewSettings {
                    square_size: size,
                    ..ViewSettings::default()
                }
                .validate()?;
                Ok(Self::SquareSize(size))
            }
            "view.row_width" => {
                let width = value
                    .parse::<f32>()
                    .map_err(|_| "view.row_width must be a number.")?;
                ViewSettings {
                    row_width: width,
                    ..ViewSettings::default()
                }
                .validate()?;
                Ok(Self::RowWidth(width))
            }
            "view.hide_shelf_name" => bool_setting(key, value).map(Self::HideShelfName),
            "view.show_close_button" => bool_setting(key, value).map(Self::ShowCloseButton),
            "view.close_button_position" => match value {
                "left" => Ok(Self::CloseButtonPosition(CloseButtonPosition::Left)),
                "right" => Ok(Self::CloseButtonPosition(CloseButtonPosition::Right)),
                _ => Err("view.close_button_position must be left or right.".into()),
            },
            "imports.avoid_duplicates" => bool_setting(key, value).map(Self::AvoidDuplicates),
            "animation.shelf" => bool_setting(key, value).map(Self::AnimateShelf),
            "animation.items" => bool_setting(key, value).map(Self::AnimateItems),
            "view.allow_rows" => bool_setting(key, value).map(Self::AllowRows),
            "view.allow_squares" => bool_setting(key, value).map(Self::AllowSquares),
            "integrations.rolling_pin" => bool_setting(key, value).map(Self::RollingPin),
            "renderer" => match value {
                "cpu" => Ok(Self::Renderer(RendererPreference::Cpu)),
                "gpu" => Ok(Self::Renderer(RendererPreference::Gpu)),
                _ => Err("renderer must be cpu or gpu.".into()),
            },
            _ => Err(format!("Unknown setting: {key}.")),
        }
    }
    pub fn global_only(self) -> bool {
        !matches!(
            self,
            Self::Theme(_)
                | Self::Mode(_)
                | Self::Grouping(_)
                | Self::SquareSize(_)
                | Self::RowWidth(_)
                | Self::HideShelfName(_)
                | Self::ShowCloseButton(_)
                | Self::CloseButtonPosition(_)
                | Self::AvoidDuplicates(_)
        )
    }
    pub fn apply(self, config: &mut GlobalConfig) {
        match self {
            Self::Theme(theme) => config.theme = theme,
            Self::Mode(mode) => config.view.mode = mode,
            Self::Grouping(grouping) => config.view.grouping = grouping,
            Self::SquareSize(size) => config.view.square_size = size,
            Self::RowWidth(width) => config.view.row_width = width,
            Self::HideShelfName(enabled) => config.view.hide_shelf_name = enabled,
            Self::ShowCloseButton(enabled) => config.view.show_close_button = enabled,
            Self::CloseButtonPosition(position) => config.view.close_button_position = position,
            Self::AvoidDuplicates(enabled) => config.avoid_duplicates = enabled,
            Self::AnimateShelf(enabled) => config.behavior.animate_shelf = enabled,
            Self::AnimateItems(enabled) => config.behavior.animate_items = enabled,
            Self::AllowRows(enabled) => config.behavior.allow_rows = enabled,
            Self::AllowSquares(enabled) => config.behavior.allow_squares = enabled,
            Self::Renderer(renderer) => config.renderer = renderer,
            Self::RollingPin(enabled) => config.behavior.rolling_pin = enabled,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GlobalConfig {
    pub theme: Theme,
    pub view: ViewSettings,
    pub behavior: BehaviorSettings,
    pub renderer: RendererPreference,
    pub avoid_duplicates: bool,
}

impl GlobalConfig {
    pub fn field(self, key: &str) -> String {
        match key {
            "theme" => self.theme.id().into(),
            "view.mode" => if self.view.mode == ViewMode::Rows {
                "rows"
            } else {
                "squares"
            }
            .into(),
            "view.grouping" => self.view.grouping.as_str().into(),
            "view.square_size" => self.view.square_size.to_string(),
            "view.row_width" => self.view.row_width.to_string(),
            "view.hide_shelf_name" => self.view.hide_shelf_name.to_string(),
            "view.show_close_button" => self.view.show_close_button.to_string(),
            "view.close_button_position" => self.view.close_button_position.as_str().into(),
            "imports.avoid_duplicates" => self.avoid_duplicates.to_string(),
            "animation.shelf" => self.behavior.animate_shelf.to_string(),
            "animation.items" => self.behavior.animate_items.to_string(),
            "view.allow_rows" => self.behavior.allow_rows.to_string(),
            "view.allow_squares" => self.behavior.allow_squares.to_string(),
            "renderer" => self.renderer.as_str().into(),
            "integrations.rolling_pin" => self.behavior.rolling_pin.to_string(),
            SHORTCUT_KEY => encode_keys(&TOGGLE.keys(&Default::default())),
            _ => String::new(),
        }
    }
}

#[cfg(windows)]
pub fn config_home() -> Result<PathBuf, String> {
    pantry_windows::local_path("APPDATA")
}
#[cfg(not(windows))]
pub fn config_home() -> Result<PathBuf, String> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .ok_or_else(|| {
            "Set an absolute XDG_CONFIG_HOME or HOME to read Pantry configuration.".into()
        })
}

pub fn load() -> Result<GlobalConfig, String> {
    load_from(&config_home()?.join(crate::APP_DIRECTORY))
}

pub fn load_pantry(name: &str) -> Result<GlobalConfig, String> {
    for_pantry(name, load()?)
}

pub fn for_pantry(name: &str, defaults: GlobalConfig) -> Result<GlobalConfig, String> {
    for_pantry_at(&config_home()?.join(crate::APP_DIRECTORY), name, defaults)
}

pub(crate) fn for_pantry_at(
    directory: &Path,
    name: &str,
    mut defaults: GlobalConfig,
) -> Result<GlobalConfig, String> {
    crate::resident::validate_name(name)?;
    for file in ["config.nix.toml", "config.toml"] {
        if let Some(fields) = pantry_fields_at(directory, file)?.get(name) {
            apply_fields(fields, &mut defaults)?;
        }
    }
    defaults.view.validate()?;
    defaults.behavior.validate()?;
    Ok(defaults)
}

fn apply_fields(fields: &Fields, config: &mut GlobalConfig) -> Result<(), String> {
    for (key, value) in fields {
        if key == SHELF_TOGGLE {
            continue;
        }
        Setting::parse(key, value)?.apply(config);
    }
    Ok(())
}

pub fn set_global(setting: Setting) -> Result<GlobalConfig, String> {
    set_global_at(&config_home()?.join(crate::APP_DIRECTORY), setting)
}

fn set_global_at(directory: &Path, setting: Setting) -> Result<GlobalConfig, String> {
    patch_at(
        directory,
        &[(setting.key().into(), Some(setting.text()))].into(),
    )
}

/// Commit a complete global draft once, including per-field reset-to-inherit.
pub fn patch_at(directory: &Path, changes: &Changes) -> Result<GlobalConfig, String> {
    // Validate before even creating a lock file for an invalid draft.
    prepare_patch(directory, changes)?;
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    crate::settings_data::with_lock(directory, || patch_unlocked_at(directory, changes))
}

pub(crate) fn patch_unlocked_at(
    directory: &Path,
    changes: &Changes,
) -> Result<GlobalConfig, String> {
    let (document, effective) = prepare_patch(directory, changes)?;
    let path = directory.join("config.toml");
    write_overlay(directory, &path, document.to_string().as_bytes())?;
    Ok(effective)
}

fn prepare_patch(
    directory: &Path,
    changes: &Changes,
) -> Result<(DocumentMut, GlobalConfig), String> {
    load_from(directory)?;
    let path = directory.join("config.toml");
    let mut document = document_at(&path)?;
    let mut orphan_comments = String::new();
    for (key, text) in changes {
        if key != SHORTCUT_KEY && !GLOBAL_KEYS.contains(&key.as_str()) {
            return Err(format!("Unknown setting: {key}."));
        }
        let item = text
            .as_deref()
            .map(|text| {
                if key == SHORTCUT_KEY {
                    let keys = decode_keys(text)?;
                    return Ok(value(
                        keys.iter()
                            .map(ToString::to_string)
                            .collect::<toml_edit::Array>(),
                    ));
                }
                let setting = Setting::parse(key, text)?;
                Ok::<Item, String>(match setting {
                    Setting::Theme(theme) => value(theme.id()),
                    Setting::Mode(mode) => value(if mode == ViewMode::Rows {
                        "rows"
                    } else {
                        "squares"
                    }),
                    Setting::Grouping(grouping) => value(grouping.as_str()),
                    Setting::SquareSize(number) | Setting::RowWidth(number) => value(number as f64),
                    Setting::HideShelfName(enabled)
                    | Setting::ShowCloseButton(enabled)
                    | Setting::AvoidDuplicates(enabled)
                    | Setting::AnimateShelf(enabled)
                    | Setting::AnimateItems(enabled)
                    | Setting::AllowRows(enabled)
                    | Setting::AllowSquares(enabled)
                    | Setting::RollingPin(enabled) => value(enabled),
                    Setting::CloseButtonPosition(position) => value(position.as_str()),
                    Setting::Renderer(renderer) => value(renderer.as_str()),
                })
            })
            .transpose()?;
        if let Some((section, field)) = key.split_once('.') {
            if item.is_some() && document.get(section).is_none() {
                document[section] = Item::Table(Table::new());
            }
            if let Some(table) = document.get_mut(section).and_then(Item::as_table_like_mut) {
                if let Some(mut item) = item {
                    if let Some(existing) = table.get_mut(field) {
                        if let (Some(old), Some(new)) = (existing.as_value(), item.as_value_mut()) {
                            *new.decor_mut() = old.decor().clone();
                        }
                        *existing = item;
                    } else {
                        table.insert(field, item);
                    }
                } else {
                    orphan_comments.push_str(&remove_field(table, field));
                }
            }
        } else if let Some(item) = item {
            document[key] = item;
        } else {
            orphan_comments.push_str(&remove_field(document.as_table_mut(), key));
        }
    }
    if !orphan_comments.is_empty() {
        document.set_trailing(format!(
            "{}\n{}",
            document.trailing().as_str().unwrap_or(""),
            orphan_comments
        ));
    }
    let effective = resolve_layers(directory, &document)?;
    Ok((document, effective))
}

fn remove_field(table: &mut dyn toml_edit::TableLike, field: &str) -> String {
    // TOML attaches leading comments to a key. Preserve them when inheritance removes it.
    let comments = table
        .get_key_value(field)
        .map(|(key, item)| {
            let prefix = key
                .leaf_decor()
                .prefix()
                .and_then(|text| text.as_str())
                .unwrap_or("");
            let suffix = item
                .as_value()
                .and_then(|value| value.decor().suffix())
                .and_then(|text| text.as_str())
                .unwrap_or("");
            [prefix, suffix]
                .into_iter()
                .filter(|text| text.contains('#'))
                .map(|text| format!("{}\n", text.trim_end()))
                .collect::<String>()
        })
        .unwrap_or_default();
    table.remove(field);
    comments
}

fn document_at(path: &Path) -> Result<DocumentMut, String> {
    if let Some(parent) = path.parent() {
        match fs::symlink_metadata(parent) {
            Ok(metadata) if !metadata.is_dir() => {
                return Err(format!(
                    "{}: Pantry config directory must be a real directory.",
                    parent.display()
                ));
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {error}", parent.display()));
            }
            _ => {}
        }
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(DocumentMut::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
        Ok(metadata)
            if metadata.file_type().is_symlink()
                && path.file_name().is_some_and(|name| name == "config.toml") =>
        {
            return Err(format!(
                "{}: writable config must be a regular file, not a symlink.",
                path.display()
            ));
        }
        Ok(_) => {}
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        if path.file_name().is_some_and(|name| name == "config.toml") {
            flags |= OFlags::NOFOLLOW;
        }
        fs::File::from(
            open(path, flags, Mode::empty())
                .map_err(|error| format!("{}: {error}", path.display()))?,
        )
    };
    #[cfg(not(unix))]
    let file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err(format!(
            "{}: configuration must be a regular file.",
            path.display()
        ));
    }
    if metadata.len() > 16 * 1024 {
        return Err(format!("{} exceeds 16 KiB.", path.display()));
    }
    let mut text = String::new();
    file.take(16 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if text.len() > 16 * 1024 {
        return Err(format!("{} exceeds 16 KiB.", path.display()));
    }
    let document: DocumentMut = text
        .parse()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(document)
}

// XDG lists the highest-priority directory first. Apply it last, before the
// user's managed file. Never read or write config.toml in a system directory.
fn layer_paths(directory: &Path, file: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if file == "config.nix.toml" {
        let dirs = std::env::var_os("XDG_CONFIG_DIRS")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "/etc/xdg".into());
        for base in std::env::split_paths(&dirs).filter(|base| base.is_absolute()) {
            let path = base.join(crate::APP_DIRECTORY).join(file);
            if !paths.contains(&path) && path != directory.join(file) {
                paths.push(path);
            }
        }
        paths.reverse();
    }
    paths.push(directory.join(file));
    paths
}

#[derive(Default)]
struct Layer {
    defaults: GlobalConfig,
    explicit: Fields,
    named: Pantries,
}

impl Layer {
    fn read(directory: &Path, file: &str) -> Result<Self, String> {
        let mut layer = Self::default();
        for path in layer_paths(directory, file) {
            layer
                .apply(&document_at(&path)?)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
        Ok(layer)
    }

    fn apply(&mut self, document: &DocumentMut) -> Result<(), String> {
        for (name, fields) in parse_layer(document, &mut self.defaults)? {
            self.named.entry(name).or_default().extend(fields);
        }
        // Keep only declared fields, so Settings can distinguish inheritance
        // from a managed value that happens to match a built-in default.
        for key in GLOBAL_KEYS {
            let present = if let Some((section, field)) = key.split_once('.') {
                document
                    .get(section)
                    .and_then(Item::as_table_like)
                    .is_some_and(|table| table.contains_key(field))
            } else {
                document.contains_key(key)
            };
            if present {
                self.explicit.insert(key.into(), self.defaults.field(key));
            }
        }
        Ok(())
    }
}

pub fn layer_fields_at(directory: &Path, file: &str) -> Result<Fields, String> {
    let mut fields = Layer::read(directory, file)?.explicit;
    if shortcuts_supported() {
        for path in layer_paths(directory, file) {
            if let Some(keys) = shortcut_field(&document_at(&path)?, true)? {
                fields.insert(SHORTCUT_KEY.to_owned(), keys);
            }
        }
    }
    Ok(fields)
}

fn write_overlay(directory: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let metadata = fs::symlink_metadata(directory).map_err(|error| error.to_string())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Pantry config directory must be a real directory.".into());
    }
    if let Ok(metadata) = fs::symlink_metadata(path)
        && !metadata.is_file()
    {
        return Err("Writable config.toml must be a regular file.".into());
    }
    let temporary = directory.join(format!(".config-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        fs::rename(&temporary, path).map_err(|error| error.to_string())?;
        crate::storage::sync_directory(directory)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub(crate) fn load_from(directory: &Path) -> Result<GlobalConfig, String> {
    resolve_layers(directory, &document_at(&directory.join("config.toml"))?)
}

fn resolve_layers(directory: &Path, overlay: &DocumentMut) -> Result<GlobalConfig, String> {
    let mut layer = Layer::read(directory, "config.nix.toml")?;
    layer
        .apply(overlay)
        .map_err(|error| format!("config.toml: {error}"))?;
    for (name, fields) in layer.named {
        let mut defaults = layer.defaults;
        apply_fields(&fields, &mut defaults)?;
        defaults
            .view
            .validate()
            .and_then(|_| defaults.behavior.validate().map(|_| ()))
            .map_err(|error| format!("pantries.{name}: {error}"))?;
    }
    Ok(layer.defaults)
}

pub(crate) fn pantry_fields_at(directory: &Path, file: &str) -> Result<Pantries, String> {
    Ok(Layer::read(directory, file)?.named)
}

fn pantry_fields(document: &DocumentMut) -> Result<Pantries, String> {
    let mut result = Pantries::new();
    let Some(pantries) = document.get("pantries") else {
        return Ok(result);
    };
    let pantries = pantries
        .as_table_like()
        .ok_or("pantries must be a table of pantry names.")?;
    for (name, pantry) in pantries.iter() {
        crate::resident::validate_name(name)
            .map_err(|error| format!("pantries.{name}: {error}"))?;
        let pantry = pantry
            .as_table_like()
            .ok_or_else(|| format!("pantries.{name} must be a table."))?;
        let mut fields = Fields::new();
        for (field, value) in pantry.iter() {
            if field == SHELF_TOGGLE {
                if shortcuts_supported()
                    || value.as_array().is_some_and(|v| {
                        v.iter()
                            .any(|x| x.as_str().is_some_and(|s| SHAKES.contains(&s)))
                    })
                {
                    let values = value
                        .as_array()
                        .ok_or("toggle must be an array")?
                        .iter()
                        .map(|v| v.as_str().ok_or("Expected a shortcut"))
                        .collect::<Result<Vec<_>, _>>()?;
                    let text = serde_json::to_string(&values).map_err(|e| e.to_string())?;
                    validate_toggle(&text)?;
                    fields.insert(SHELF_TOGGLE.into(), text);
                }
                continue;
            }
            let key = match field {
                "theme" => "theme".into(),
                "avoid_duplicates" => "imports.avoid_duplicates".into(),
                "mode"
                | "grouping"
                | "square_size"
                | "row_width"
                | "hide_shelf_name"
                | "show_close_button"
                | "close_button_position"
                | "allow_rows"
                | "allow_squares" => format!("view.{field}"),
                _ => return Err(format!("Unknown pantry setting: pantries.{name}.{field}.")),
            };
            let text = match field {
                "theme" | "mode" | "grouping" | "close_button_position" => {
                    value.as_str().map(str::to_owned)
                }
                "square_size" | "row_width" => value
                    .as_integer()
                    .map(|n| n.to_string())
                    .or_else(|| value.as_float().map(|n| n.to_string())),
                _ => value.as_bool().map(|b| b.to_string()),
            }
            .ok_or_else(|| format!("Invalid value for pantries.{name}.{field}."))?;
            let setting = Setting::parse(&key, &text)
                .map_err(|error| format!("pantries.{name}.{field}: {error}"))?;
            fields.insert(key, setting.text());
        }
        result.insert(name.to_owned(), fields);
    }
    Ok(result)
}

fn parse_layer(document: &DocumentMut, result: &mut GlobalConfig) -> Result<Pantries, String> {
    for (key, value) in document.iter() {
        match key {
            // Application-managed keys never participate in shelf settings.
            // Their separate reader checks the active desktop before parsing.
            "pantries" | "global_shortcuts" => {}
            "theme" => {
                let id = value.as_str().ok_or("theme must be a string.")?;
                result.theme = Theme::from_str(id).map_err(|_| format!("Unknown theme: {id}."))?;
            }
            "renderer" => {
                result.renderer = match value.as_str() {
                    Some("cpu") => RendererPreference::Cpu,
                    Some("gpu") => RendererPreference::Gpu,
                    _ => return Err("renderer must be 'cpu' or 'gpu'.".into()),
                };
            }
            "animation" => {
                let table = value.as_table_like().ok_or("animation must be a table.")?;
                for (field, value) in table.iter() {
                    let enabled = value
                        .as_bool()
                        .ok_or(format!("animation.{field} must be a boolean."))?;
                    match field {
                        "shelf" => result.behavior.animate_shelf = enabled,
                        "items" => result.behavior.animate_items = enabled,
                        other => return Err(format!("Unknown animation setting: {other}.")),
                    }
                }
            }
            "imports" => {
                let table = value.as_table_like().ok_or("imports must be a table.")?;
                for (field, value) in table.iter() {
                    match field {
                        "avoid_duplicates" => {
                            result.avoid_duplicates = value
                                .as_bool()
                                .ok_or("imports.avoid_duplicates must be a boolean.")?
                        }
                        other => return Err(format!("Unknown import setting: {other}.")),
                    }
                }
            }
            "integrations" => {
                let table = value
                    .as_table_like()
                    .ok_or("integrations must be a table.")?;
                for (field, value) in table.iter() {
                    match field {
                        "rolling_pin" => {
                            result.behavior.rolling_pin = value
                                .as_bool()
                                .ok_or("integrations.rolling_pin must be a boolean.")?
                        }
                        other => return Err(format!("Unknown integration: {other}.")),
                    }
                }
            }
            "view" => {
                let table = value.as_table_like().ok_or("view must be a table.")?;
                for (field, value) in table.iter() {
                    match field {
                        "mode" => {
                            result.view.mode = match value.as_str() {
                                Some("squares") => ViewMode::Squares,
                                Some("rows") => ViewMode::Rows,
                                _ => return Err("view.mode must be 'squares' or 'rows'.".into()),
                            };
                        }
                        "grouping" => Setting::parse(
                            "view.grouping",
                            value.as_str().ok_or("view.grouping must be a string.")?,
                        )?
                        .apply(result),
                        "square_size" => {
                            result.view.square_size = value
                                .as_integer()
                                .map(|value| value as f32)
                                .or_else(|| value.as_float().map(|value| value as f32))
                                .ok_or("view.square_size must be a number.")?;
                        }
                        "row_width" => {
                            result.view.row_width = value
                                .as_integer()
                                .map(|value| value as f32)
                                .or_else(|| value.as_float().map(|value| value as f32))
                                .ok_or("view.row_width must be a number.")?;
                        }
                        "hide_shelf_name" => {
                            result.view.hide_shelf_name = value
                                .as_bool()
                                .ok_or("view.hide_shelf_name must be a boolean.")?
                        }
                        "show_close_button" => {
                            result.view.show_close_button = value
                                .as_bool()
                                .ok_or("view.show_close_button must be a boolean.")?
                        }
                        "close_button_position" => Setting::parse(
                            "view.close_button_position",
                            value
                                .as_str()
                                .ok_or("view.close_button_position must be left or right.")?,
                        )?
                        .apply(result),
                        "allow_rows" => {
                            result.behavior.allow_rows = value
                                .as_bool()
                                .ok_or("view.allow_rows must be a boolean.")?
                        }
                        "allow_squares" => {
                            result.behavior.allow_squares = value
                                .as_bool()
                                .ok_or("view.allow_squares must be a boolean.")?
                        }
                        other => return Err(format!("Unknown view setting: {other}.")),
                    }
                }
            }
            other => return Err(format!("Unknown global setting: {other}.")),
        }
    }
    result.view.validate()?;
    result.behavior.validate()?;
    pantry_fields(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_preference_layers_and_reset_preserve_named_defaults() {
        let root = crate::storage::tests::Directory::new();
        assert_eq!(
            load_from(&root.0)
                .unwrap()
                .field("imports.avoid_duplicates"),
            "false"
        );
        let managed =
            "[imports]\navoid_duplicates = true\n[pantries.Work]\navoid_duplicates = false\n";
        fs::write(root.0.join("config.nix.toml"), managed).unwrap();
        let global = load_from(&root.0).unwrap();
        assert_eq!(global.field("imports.avoid_duplicates"), "true");
        assert_eq!(
            for_pantry_at(&root.0, "Work", global)
                .unwrap()
                .field("imports.avoid_duplicates"),
            "false"
        );
        assert_eq!(
            for_pantry_at(&root.0, "Other", global)
                .unwrap()
                .field("imports.avoid_duplicates"),
            "true"
        );
        fs::write(
            root.0.join("config.toml"),
            "[pantries.Work]\navoid_duplicates = true\n",
        )
        .unwrap();
        patch_at(
            &root.0,
            &[("imports.avoid_duplicates".into(), Some("false".into()))].into(),
        )
        .unwrap();
        let global = load_from(&root.0).unwrap();
        assert_eq!(global.field("imports.avoid_duplicates"), "false");
        assert_eq!(
            for_pantry_at(&root.0, "Work", global)
                .unwrap()
                .field("imports.avoid_duplicates"),
            "true"
        );
        patch_at(&root.0, &[("imports.avoid_duplicates".into(), None)].into()).unwrap();
        assert_eq!(
            load_from(&root.0)
                .unwrap()
                .field("imports.avoid_duplicates"),
            "true"
        );
        assert!(
            !layer_fields_at(&root.0, "config.toml")
                .unwrap()
                .contains_key("imports.avoid_duplicates")
        );
        assert_eq!(
            pantry_fields_at(&root.0, "config.toml").unwrap()["Work"]["imports.avoid_duplicates"],
            "true"
        );
        assert_eq!(
            fs::read_to_string(root.0.join("config.nix.toml")).unwrap(),
            managed
        );
    }

    #[test]
    fn duplicate_preference_requires_boolean_values_in_each_scope() {
        assert!(Setting::parse("imports.avoid_duplicates", "true").is_ok());
        assert!(Setting::parse("imports.avoid_duplicates", "false").is_ok());
        assert!(Setting::parse("imports.avoid_duplicates", "yes").is_err());
        for text in [
            "imports = true",
            "[imports]\navoid_duplicates = 'true'",
            "[imports]\nunknown = true",
            "[pantries.Work]\navoid_duplicates = 'true'",
        ] {
            assert!(
                parse_layer(&text.parse().unwrap(), &mut GlobalConfig::default()).is_err(),
                "{text}"
            );
        }
    }

    #[test]
    fn pantry_tables_are_valid_sparse_defaults_and_survive_global_edits() {
        let root = crate::storage::tests::Directory::new();
        let managed = "theme = 'nord'\n[view]\nrow_width = 240\n[pantries.'Main Shelf']\n[pantries.Work]\ntheme = 'Dracula'\nmode = 'rows'\nrow_width = 320\nallow_rows = true\nallow_squares = false\n";
        fs::write(root.0.join("config.nix.toml"), managed).unwrap();
        assert_eq!(load_from(&root.0).unwrap().theme, Theme::Nord);
        assert_eq!(
            layer_fields_at(&root.0, "config.nix.toml").unwrap()["view.row_width"],
            "240"
        );
        let overlay = "# retained pantry defaults\n[pantries.Work]\nsquare_size = 96\n";
        fs::write(root.0.join("config.toml"), overlay).unwrap();
        patch_at(&root.0, &[("theme".into(), Some("darcula".into()))].into()).unwrap();
        let saved = fs::read_to_string(root.0.join("config.toml")).unwrap();
        assert!(saved.contains("# retained pantry defaults"));
        assert!(saved.contains("[pantries.Work]"));
        assert!(saved.contains("square_size = 96"));
        assert_eq!(
            fs::read_to_string(root.0.join("config.nix.toml")).unwrap(),
            managed
        );
    }

    #[test]
    fn pantry_defaults_resolve_per_field_across_layers_without_materializing_overrides() {
        let root = crate::storage::tests::Directory::new();
        fs::write(root.0.join("config.nix.toml"),
            "theme = 'nord'\n[view]\nrow_width = 240\n[pantries.'Main Shelf']\n[pantries.Work]\ntheme = 'Dracula'\nmode = 'rows'\nrow_width = 320\nallow_squares = false\n").unwrap();
        fs::write(root.0.join("config.toml"),
            "theme = 'darcula'\n[view]\nsquare_size = 80\n[pantries.Work]\nrow_width = 224\nhide_shelf_name = true\n").unwrap();
        let global = load_from(&root.0).unwrap();
        let work = for_pantry_at(&root.0, "Work", global).unwrap();
        assert_eq!(work.theme, Theme::Dracula);
        assert_eq!(work.view.mode, ViewMode::Rows);
        assert_eq!(work.view.square_size, 80.0);
        assert_eq!(work.view.row_width, 224.0);
        assert!(work.view.hide_shelf_name);
        assert!(!work.behavior.allow_squares);
        let inherited = for_pantry_at(&root.0, "Main Shelf", global).unwrap();
        assert_eq!(inherited.theme, Theme::Darcula);
        assert_eq!(inherited.view.row_width, 240.0);
        assert!(!root.0.join("shelves/Work.toml").exists());
        // Removing one writable field exposes the named managed value again.
        fs::write(root.0.join("config.toml"), "theme = 'darcula'\n").unwrap();
        assert_eq!(
            for_pantry_at(&root.0, "Work", load_from(&root.0).unwrap())
                .unwrap()
                .view
                .row_width,
            320.0
        );
        assert!(
            patch_at(
                &root.0,
                &[("view.allow_rows".into(), Some("false".into()))].into()
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(root.0.join("config.toml")).unwrap(),
            "theme = 'darcula'\n"
        );
    }

    #[test]
    fn pantry_tables_reject_invalid_names_types_unknown_fields_and_bounds() {
        for text in [
            "pantries = ['Work']",
            "[pantries.'../escape']",
            "[pantries.'']",
            "[pantries.Work]\nview = { mode = 'rows' }",
            "[pantries.Work]\nrenderer = 'gpu'",
            "[pantries.Work]\nmode = 'tiles'",
            "[pantries.Work]\ntheme = 'missing'",
            "[pantries.Work]\nsquare_size = 63",
            "[pantries.Work]\nrow_width = 321",
            "[pantries.Work]\nhide_shelf_name = 'true'",
            "[pantries.Work]\nallow_rows = false\nallow_squares = false",
            "[view]\nallow_rows = false\n[pantries.Work]\nallow_squares = false",
        ] {
            let root = crate::storage::tests::Directory::new();
            fs::write(root.0.join("config.nix.toml"), text).unwrap();
            assert!(load_from(&root.0).is_err(), "Accepted {text}");
        }
    }

    #[test]
    fn obsolete_pin_preference_is_rejected_in_both_config_layers() {
        for file in ["config.nix.toml", "config.toml"] {
            for text in [
                "[integrations]\ncookie_cutter = true\n",
                "[integrations]\ncookie_cutter = false\nrolling_pin = true\n",
            ] {
                let root = crate::storage::tests::Directory::new();
                let path = root.0.join(file);
                fs::write(&path, text).unwrap();
                assert!(load_from(&root.0).is_err());
                assert!(layer_fields_at(&root.0, file).is_err());
                assert_eq!(fs::read_to_string(path).unwrap(), text);
            }
        }
    }

    #[test]
    fn grouping_defaults_can_be_overridden_per_shelf_and_reset() {
        let root = crate::storage::tests::Directory::new();
        assert_eq!(GlobalConfig::default().field("view.grouping"), "flat");
        fs::write(
            root.0.join("config.nix.toml"),
            "[view]\ngrouping = 'type'\n[pantries.Work]\ngrouping = 'color'\n",
        )
        .unwrap();
        let defaults = load_from(&root.0).unwrap();
        assert_eq!(defaults.field("view.grouping"), "type");
        assert_eq!(
            pantry_fields_at(&root.0, "config.nix.toml").unwrap()["Work"]["view.grouping"],
            "color"
        );
        assert_eq!(
            for_pantry_at(&root.0, "Work", defaults)
                .unwrap()
                .field("view.grouping"),
            "color"
        );
        assert_eq!(
            for_pantry_at(&root.0, "Personal", defaults)
                .unwrap()
                .field("view.grouping"),
            "type"
        );
        let flat = Setting::parse("view.grouping", "flat").unwrap();
        assert!(!flat.global_only());
        assert_eq!(
            set_global_at(&root.0, flat).unwrap().field("view.grouping"),
            "flat"
        );
        assert!(Setting::parse("view.grouping", "other").is_err());
        assert_eq!(
            patch_at(&root.0, &[("view.grouping".into(), None)].into())
                .unwrap()
                .field("view.grouping"),
            "type",
        );
    }

    #[test]
    fn rolling_pin_layers_override_and_reset_without_losing_shelf_defaults() {
        let root = crate::storage::tests::Directory::new();
        let directory = &root.0;
        assert_eq!(
            load_from(directory)
                .unwrap()
                .field("integrations.rolling_pin"),
            "false"
        );
        fs::write(
            directory.join("config.nix.toml"),
            "theme = 'nord'\n[integrations]\nrolling_pin = true\n",
        )
        .unwrap();
        assert_eq!(
            load_from(directory)
                .unwrap()
                .field("integrations.rolling_pin"),
            "true"
        );
        fs::write(
            directory.join("config.toml"),
            "# keep this preference\n[view]\nrow_width = 224\n",
        )
        .unwrap();
        patch_at(
            directory,
            &[("integrations.rolling_pin".into(), Some("false".into()))].into(),
        )
        .unwrap();
        let config = load_from(directory).unwrap();
        assert_eq!(config.field("integrations.rolling_pin"), "false");
        assert_eq!(config.theme, Theme::Nord);
        assert_eq!(config.view.row_width, 224.0);
        patch_at(
            directory,
            &[("integrations.rolling_pin".into(), None)].into(),
        )
        .unwrap();
        assert_eq!(
            load_from(directory)
                .unwrap()
                .field("integrations.rolling_pin"),
            "true"
        );
        let overlay = fs::read_to_string(directory.join("config.toml")).unwrap();
        assert!(overlay.contains("# keep this preference"));
        assert!(!overlay.contains("rolling_pin"));
    }

    #[test]
    fn rolling_pin_requires_a_boolean_and_rejects_unknown_integrations() {
        assert!(Setting::parse("integrations.rolling_pin", "true").is_ok());
        assert!(Setting::parse("integrations.rolling_pin", "yes").is_err());
        for text in [
            "integrations = true",
            "[integrations]\nrolling_pin = 'true'",
            "[integrations]\nunknown = true",
        ] {
            assert!(
                parse_layer(&text.parse().unwrap(), &mut GlobalConfig::default()).is_err(),
                "{text}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn writable_layer_rejects_symlinks_but_managed_layer_allows_them() {
        use std::os::unix::fs::symlink;
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        let managed = root.0.join("managed.toml");
        fs::write(&managed, "theme = 'nord'\n").unwrap();
        symlink(&managed, directory.join("config.nix.toml")).unwrap();
        assert_eq!(load_from(&directory).unwrap().theme, Theme::Nord);
        symlink(&managed, directory.join("config.toml")).unwrap();
        assert!(load_from(&directory).is_err());
        assert!(
            patch_at(
                &directory,
                &[("theme".into(), Some("dracula".into()))].into()
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(managed).unwrap(), "theme = 'nord'\n");
    }

    #[test]
    #[cfg(unix)]
    fn symlink_config_directory_is_reported_before_editing() {
        let root = crate::storage::tests::Directory::new();
        let real = root.0.join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("config.toml"), "theme = 'nord'\n").unwrap();
        let link = root.0.join(crate::APP_DIRECTORY);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(load_from(&link).is_err());
        assert!(layer_fields_at(&link, "config.toml").is_err());
        assert!(patch_at(&link, &[("theme".into(), Some("dracula".into()))].into()).is_err());
        assert_eq!(
            fs::read_to_string(real.join("config.toml")).unwrap(),
            "theme = 'nord'\n"
        );
    }

    #[test]
    fn global_writers_wait_for_shared_scope_lock() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        let lock =
            crate::storage::open_file(&directory.join(".settings.lock"), true, false).unwrap();
        lock.lock().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        let target = directory.clone();
        let worker = std::thread::spawn(move || {
            ready_tx.send(()).unwrap();
            tx.send(patch_at(
                &target,
                &[("theme".into(), Some("nord".into()))].into(),
            ))
            .unwrap();
        });
        ready_rx.recv().unwrap();
        let blocked = matches!(
            rx.recv_timeout(std::time::Duration::from_millis(100)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        drop(lock);
        worker.join().unwrap();
        assert!(blocked, "global writer bypassed shared settings lock");
        assert_eq!(rx.recv().unwrap().unwrap().theme, Theme::Nord);
    }

    #[test]
    fn reset_only_one_global_override_reveals_managed_value() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        let managed = "theme = 'nord'\n[view]\nsquare_size = 80\n";
        fs::write(directory.join("config.nix.toml"), managed).unwrap();
        fs::write(
            directory.join("config.toml"),
            "# Keep my comment\ntheme = 'dracula'\nrenderer = 'gpu'\n[view]\nrow_width = 240\n",
        )
        .unwrap();
        patch_at(&directory, &[("theme".into(), None)].into()).unwrap();
        let config = load_from(&directory).unwrap();
        assert_eq!(config.theme, Theme::Nord);
        assert_eq!(config.renderer, RendererPreference::Gpu);
        assert_eq!(config.view.square_size, 80.0);
        assert_eq!(config.view.row_width, 240.0);
        assert_eq!(
            fs::read_to_string(directory.join("config.nix.toml")).unwrap(),
            managed
        );
        assert!(
            fs::read_to_string(directory.join("config.toml"))
                .unwrap()
                .contains("# Keep my comment")
        );
        assert!(
            !layer_fields_at(&directory, "config.toml")
                .unwrap()
                .contains_key("theme")
        );
    }

    #[test]
    fn batch_global_validation_is_atomic_and_checks_final_combination() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("config.toml"),
            "[view]\nallow_rows = false\nallow_squares = true\n",
        )
        .unwrap();
        let old = fs::read(directory.join("config.toml")).unwrap();
        assert!(
            patch_at(
                &directory,
                &[("view.allow_squares".into(), Some("false".into()))].into()
            )
            .is_err()
        );
        assert_eq!(fs::read(directory.join("config.toml")).unwrap(), old);
        // Applying allow_squares first would be invalid; the complete patch is valid.
        patch_at(
            &directory,
            &[
                ("view.allow_squares".into(), Some("false".into())),
                ("view.allow_rows".into(), Some("true".into())),
            ]
            .into(),
        )
        .unwrap();
        let config = load_from(&directory).unwrap();
        assert!(!config.behavior.allow_squares);
        assert!(config.behavior.allow_rows);
    }
    #[test]
    fn managed_defaults_are_overlaid_by_writable_fields() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("config.nix.toml"),
            "theme = 'dracula'\n[view]\nmode = 'rows'\nsquare_size = 80\n",
        )
        .unwrap();
        fs::write(
            directory.join("config.toml"),
            "theme = 'darcula'\n[view]\nsquare_size = 120\n",
        )
        .unwrap();
        let loaded = load_from(&directory).unwrap();
        assert_eq!(loaded.theme, Theme::Darcula);
        assert_eq!(loaded.view.mode, ViewMode::Rows);
        assert_eq!(loaded.view.square_size, 120.0);
        assert_eq!(loaded.view.row_width, 320.0);
    }
    #[test]
    fn hidden_shelf_names_layer_and_reset_without_mutating_managed_defaults() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join("config");
        fs::create_dir(&directory).unwrap();
        let managed = "[view]\nhide_shelf_name = true\n";
        fs::write(directory.join("config.nix.toml"), managed).unwrap();
        assert_eq!(
            load_from(&directory).unwrap().field("view.hide_shelf_name"),
            "true"
        );
        patch_at(
            &directory,
            &[("view.hide_shelf_name".into(), Some("false".into()))].into(),
        )
        .unwrap();
        assert_eq!(
            load_from(&directory).unwrap().field("view.hide_shelf_name"),
            "false"
        );
        patch_at(&directory, &[("view.hide_shelf_name".into(), None)].into()).unwrap();
        assert_eq!(
            load_from(&directory).unwrap().field("view.hide_shelf_name"),
            "true"
        );
        assert_eq!(
            fs::read_to_string(directory.join("config.nix.toml")).unwrap(),
            managed
        );
        assert!(Setting::parse("view.hide_shelf_name", "yes").is_err());
    }

    #[test]
    fn close_button_preferences_layer_and_reset() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join("config");
        fs::create_dir(&directory).unwrap();
        let default = load_from(&directory).unwrap();
        assert_eq!(default.field("view.show_close_button"), "true");
        assert_eq!(default.field("view.close_button_position"), "right");

        let managed = "[view]\nshow_close_button = false\nclose_button_position = 'left'\n\
                       [pantries.Work]\nshow_close_button = true\nclose_button_position = 'right'\n";
        fs::write(directory.join("config.nix.toml"), managed).unwrap();
        let defaults = load_from(&directory).unwrap();
        assert_eq!(defaults.field("view.show_close_button"), "false");
        assert_eq!(defaults.field("view.close_button_position"), "left");
        let work = for_pantry_at(&directory, "Work", defaults).unwrap();
        assert_eq!(work.field("view.show_close_button"), "true");
        assert_eq!(work.field("view.close_button_position"), "right");

        let overridden = patch_at(
            &directory,
            &[
                ("view.show_close_button".into(), Some("true".into())),
                ("view.close_button_position".into(), Some("right".into())),
            ]
            .into(),
        )
        .unwrap();
        assert_eq!(overridden.field("view.show_close_button"), "true");
        assert_eq!(overridden.field("view.close_button_position"), "right");
        let inherited = patch_at(
            &directory,
            &[("view.close_button_position".into(), None)].into(),
        )
        .unwrap();
        assert_eq!(inherited.field("view.show_close_button"), "true");
        assert_eq!(inherited.field("view.close_button_position"), "left");
        assert!(Setting::parse("view.close_button_position", "center").is_err());
        assert!(Setting::parse("view.show_close_button", "yes").is_err());
    }

    #[test]
    fn invalid_values_report_their_file() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("config.toml"), "[view]\nsquare_size = 20\n").unwrap();
        assert!(load_from(&directory).unwrap_err().contains("config.toml"));
    }
    #[test]
    fn global_set_preserves_managed_file_and_other_overlay_fields() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        let managed = "theme = 'dracula'\n[view]\nmode = 'rows'\nsquare_size = 80\n";
        fs::write(directory.join("config.nix.toml"), managed).unwrap();
        fs::write(
            directory.join("config.toml"),
            "# keep this comment\n[view]\nsquare_size = 96\n",
        )
        .unwrap();
        set_global_at(&directory, Setting::Theme(Theme::Darcula)).unwrap();
        let loaded = set_global_at(&directory, Setting::Mode(ViewMode::Squares)).unwrap();
        assert_eq!(loaded.theme, Theme::Darcula);
        assert_eq!(
            loaded.view,
            ViewSettings {
                mode: ViewMode::Squares,
                square_size: 96.0,
                row_width: 320.0,
                hide_shelf_name: false,
                ..Default::default()
            }
        );
        assert_eq!(
            fs::read_to_string(directory.join("config.nix.toml")).unwrap(),
            managed
        );
        assert!(
            fs::read_to_string(directory.join("config.toml"))
                .unwrap()
                .contains("# keep this comment")
        );
    }
    #[test]
    fn inline_view_tables_can_be_updated() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("config.toml"), "view = { mode = 'rows' }\n").unwrap();
        let loaded = set_global_at(&directory, Setting::SquareSize(90.0)).unwrap();
        assert_eq!(
            loaded.view,
            ViewSettings {
                mode: ViewMode::Rows,
                square_size: 90.0,
                row_width: 320.0,
                hide_shelf_name: false,
                ..Default::default()
            }
        );
        assert_eq!(load_from(&directory).unwrap().view, loaded.view);
    }

    #[test]
    fn behavior_and_renderer_overlay_managed_defaults() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("config.nix.toml"),
            "renderer = 'gpu'\n[animation]\nshelf = false\nitems = false\n[view]\nmode = 'rows'\nallow_rows = true\nallow_squares = false\n",
        )
        .unwrap();
        fs::write(
            directory.join("config.toml"),
            "renderer = 'cpu'\n[animation]\nitems = true\n",
        )
        .unwrap();
        let loaded = load_from(&directory).unwrap();
        assert_eq!(loaded.renderer, RendererPreference::Cpu);
        assert!(!loaded.behavior.animate_shelf);
        assert!(loaded.behavior.animate_items);
        assert!(loaded.behavior.allow_rows);
        assert!(!loaded.behavior.allow_squares);
        assert_eq!(loaded.view.mode, ViewMode::Rows);

        set_global_at(&directory, Setting::AllowSquares(true)).unwrap();
        assert!(load_from(&directory).unwrap().behavior.allow_squares);
        assert!(
            fs::read_to_string(directory.join("config.nix.toml"))
                .unwrap()
                .contains("allow_squares = false")
        );
    }

    #[test]
    fn both_views_cannot_be_disabled() {
        let root = crate::storage::tests::Directory::new();
        let directory = root.0.join(crate::APP_DIRECTORY);
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("config.toml"),
            "[view]\nallow_rows = false\nallow_squares = false\n",
        )
        .unwrap();
        assert!(load_from(&directory).unwrap_err().contains("At least one"));
    }
}

#[cfg(test)]
mod global_shortcut_tests {
    use super::*;
    #[test]
    fn one_registration_dispatches_to_all_bound_shelves() {
        let mut triggers = Triggers::default();
        for name in ["Main Shelf", "Work"] {
            triggers.add(name, r#"["Ctrl+Alt+P"]"#, true).unwrap();
        }
        assert_eq!(triggers.keyboard.len(), 1);
        assert_eq!(triggers.keyboard[0].action, ["Main Shelf", "Work"]);
        for (mask, key) in [1, 2, 4, 3, 5, 6, 7].into_iter().zip(SHAKES) {
            let value = serde_json::to_string(&[key]).unwrap();
            assert_eq!(shake_mask(&value), Some(mask));
            triggers.add("Photos", &value, false).unwrap();
            triggers.add("Notes", &value, false).unwrap();
            assert_eq!(triggers.shakes[&mask], ["Photos", "Notes"]);
        }
        assert!(validate_toggle(r#"["Shift+Shake","Alt+P"]"#).is_err());
    }

    #[test]
    fn global_shortcut_parser_and_overlay_preserve_inheritance() {
        let invalid = "[global_shortcuts]\ntoggle=42"
            .parse::<DocumentMut>()
            .unwrap();
        assert!(shortcut_field(&invalid, true).is_err());
        assert_eq!(shortcut_field(&invalid, false).unwrap(), None);
        assert!(decode_keys(r#"["Ctrl+Alt+P","Alt+Ctrl+p"]"#).is_err());
        assert!(decode_keys(r#"["p"]"#).is_err());
        let root = crate::storage::tests::Directory::new();
        let file = root.0.join("config.toml");
        let default = GlobalConfig::default().field(SHORTCUT_KEY);
        assert_eq!(default, r#"["Ctrl+Alt+P"]"#);
        patch_at(
            &root.0,
            &[(SHORTCUT_KEY.into(), Some(default.clone()))].into(),
        )
        .unwrap();
        assert_eq!(
            shortcut_field(&document_at(&file).unwrap(), true).unwrap(),
            Some(default)
        );
        patch_at(&root.0, &[(SHORTCUT_KEY.into(), Some("[]".into()))].into()).unwrap();
        assert_eq!(
            shortcut_field(&document_at(&file).unwrap(), true)
                .unwrap()
                .as_deref(),
            Some("[]")
        );
        patch_at(&root.0, &[(SHORTCUT_KEY.into(), None)].into()).unwrap();
        assert_eq!(
            shortcut_field(&document_at(&file).unwrap(), true).unwrap(),
            None
        );
    }
    #[test]
    fn unsupported_sessions_preserve_shortcuts_during_other_edits() {
        let root = crate::storage::tests::Directory::new();
        let file = root.0.join("config.toml");
        fs::write(&file, "[global_shortcuts]\ntoggle = ['unknown key']\n").unwrap();
        patch_at(&root.0, &[("theme".into(), Some("nord".into()))].into()).unwrap();
        assert!(fs::read_to_string(file).unwrap().contains("unknown key"));
    }
}
