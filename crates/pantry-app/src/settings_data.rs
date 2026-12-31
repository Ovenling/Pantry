//! Per-field shelf overrides and atomic scope writes.

use crate::{
    config::{GlobalConfig, Setting},
    storage,
};
use pantry_core::{GroupColor, ItemKind};
use pantry_ui::{CloseButtonPosition, GroupOrder, ShelfGrouping, Theme, ViewMode, ViewSettings};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const SHELF_KEYS: [&str; 10] = [
    crate::config::SHELF_TOGGLE,
    "theme",
    "view.mode",
    "view.grouping",
    "view.square_size",
    "view.row_width",
    "view.hide_shelf_name",
    "view.show_close_button",
    "view.close_button_position",
    "imports.avoid_duplicates",
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ViewOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<ViewMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grouping: Option<ShelfGrouping>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_group_order: Option<[GroupColor; 7]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncolored_group_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_group_order: Option<[ItemKind; 5]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub square_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_shelf_name: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_close_button: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_button_position: Option<CloseButtonPosition>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShelfOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    pub view: ViewOverrides,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avoid_duplicates: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    toggle: Option<Vec<String>>,
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<Theme>,
    #[serde(default)]
    view: ViewOverrides,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avoid_duplicates: Option<bool>,
}

impl ShelfOverrides {
    pub fn get(&self, key: &str) -> Option<String> {
        match key {
            crate::config::SHELF_TOGGLE => self
                .toggle
                .as_ref()
                .map(|v| serde_json::to_string(v).unwrap()),
            "theme" => self.theme.map(|value| value.id().into()),
            "view.mode" => self.view.mode.map(|mode| {
                match mode {
                    ViewMode::Squares => "squares",
                    ViewMode::Rows => "rows",
                }
                .into()
            }),
            "view.grouping" => self.view.grouping.map(|grouping| grouping.as_str().into()),
            "view.square_size" => self.view.square_size.map(|value| value.to_string()),
            "view.row_width" => self.view.row_width.map(|value| value.to_string()),
            "view.hide_shelf_name" => self.view.hide_shelf_name.map(|value| value.to_string()),
            "view.show_close_button" => self.view.show_close_button.map(|value| value.to_string()),
            "view.close_button_position" => self
                .view
                .close_button_position
                .map(|position| position.as_str().into()),
            "imports.avoid_duplicates" => self.avoid_duplicates.map(|value| value.to_string()),
            _ => None,
        }
    }

    pub fn set(&mut self, key: &str, text: Option<&str>) -> Result<(), String> {
        if !SHELF_KEYS.contains(&key) {
            return Err(format!("{key} is not a shelf setting."));
        }
        if key == crate::config::SHELF_TOGGLE {
            if let Some(value) = text {
                crate::config::validate_toggle(value)?;
            }
            self.toggle = text
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        let setting = text.map(|text| Setting::parse(key, text)).transpose()?;
        match (key, setting) {
            ("theme", None) => self.theme = None,
            ("view.mode", None) => self.view.mode = None,
            ("view.grouping", None) => self.view.grouping = None,
            ("view.square_size", None) => self.view.square_size = None,
            ("view.row_width", None) => self.view.row_width = None,
            ("view.hide_shelf_name", None) => self.view.hide_shelf_name = None,
            ("view.show_close_button", None) => self.view.show_close_button = None,
            ("view.close_button_position", None) => self.view.close_button_position = None,
            ("imports.avoid_duplicates", None) => self.avoid_duplicates = None,
            (_, Some(Setting::Theme(value))) => self.theme = Some(value),
            (_, Some(Setting::Mode(value))) => self.view.mode = Some(value),
            (_, Some(Setting::Grouping(value))) => self.view.grouping = Some(value),
            (_, Some(Setting::SquareSize(value))) => self.view.square_size = Some(value),
            (_, Some(Setting::RowWidth(value))) => self.view.row_width = Some(value),
            (_, Some(Setting::HideShelfName(value))) => self.view.hide_shelf_name = Some(value),
            (_, Some(Setting::ShowCloseButton(value))) => self.view.show_close_button = Some(value),
            (_, Some(Setting::CloseButtonPosition(position))) => {
                self.view.close_button_position = Some(position)
            }
            (_, Some(Setting::AvoidDuplicates(value))) => self.avoid_duplicates = Some(value),
            _ => return Err(format!("{key} is not a shelf setting.")),
        }
        Ok(())
    }

    pub fn resolve(&self, defaults: GlobalConfig) -> (Theme, ViewSettings) {
        (
            self.theme.unwrap_or(defaults.theme),
            ViewSettings {
                mode: self.view.mode.unwrap_or(defaults.view.mode),
                grouping: self.view.grouping.unwrap_or(defaults.view.grouping),
                group_order: GroupOrder {
                    colors: self
                        .view
                        .color_group_order
                        .unwrap_or(defaults.view.group_order.colors),
                    uncolored_index: self
                        .view
                        .uncolored_group_index
                        .unwrap_or(defaults.view.group_order.uncolored_index),
                    types: self
                        .view
                        .type_group_order
                        .unwrap_or(defaults.view.group_order.types),
                },
                square_size: self.view.square_size.unwrap_or(defaults.view.square_size),
                row_width: self.view.row_width.unwrap_or(defaults.view.row_width),
                hide_shelf_name: self
                    .view
                    .hide_shelf_name
                    .unwrap_or(defaults.view.hide_shelf_name),
                show_close_button: self
                    .view
                    .show_close_button
                    .unwrap_or(defaults.view.show_close_button),
                close_button_position: self
                    .view
                    .close_button_position
                    .unwrap_or(defaults.view.close_button_position),
            },
        )
    }

    fn validate(&self) -> Result<(), String> {
        for key in SHELF_KEYS {
            if key == crate::config::SHELF_TOGGLE {
                continue;
            }
            if let Some(text) = self.get(key) {
                Setting::parse(key, &text)?;
            }
        }
        self.resolve(GlobalConfig::default())
            .1
            .group_order
            .validate()
            .map(|_| ())
    }
}

pub fn load(directory: &Path) -> Result<ShelfOverrides, String> {
    let parent = directory
        .parent()
        .ok_or("Shelf settings have no data root.")?;
    let metadata =
        fs::symlink_metadata(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    if !metadata.is_dir() {
        return Err(format!(
            "{}: shelf data root must be a real directory.",
            parent.display()
        ));
    }
    storage::check_private(&metadata)?;
    let metadata = fs::symlink_metadata(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    if !metadata.is_dir() {
        return Err(format!(
            "{}: shelf directory must be a real directory.",
            directory.display()
        ));
    }
    storage::check_private(&metadata)?;
    let path = storage::shelf_files::preferences(directory, false)?;
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            let result = (|| {
                let bytes = storage::read_bounded(&path, 4096)?;
                let record: Record =
                    toml_edit::de::from_slice(&bytes).map_err(|error| error.to_string())?;
                if record.version != 1 {
                    return Err("Unsupported settings version.".into());
                }
                let overrides = ShelfOverrides {
                    toggle: record.toggle,
                    theme: record.theme,
                    view: record.view,
                    avoid_duplicates: record.avoid_duplicates,
                };
                overrides.validate()?;
                Ok(overrides)
            })();
            result.map_err(|error: String| format!("{}: {error}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ShelfOverrides::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

#[cfg(test)]
pub fn save(directory: &Path, overrides: &ShelfOverrides) -> Result<(), String> {
    load(directory)?;
    with_shelf_lock(directory, || save_unlocked(directory, overrides))
}

/// Serialize all Pantry field writers so independent gestures cannot lose overrides.
pub fn update(
    directory: &Path,
    edit: impl FnOnce(&mut ShelfOverrides) -> Result<(), String>,
) -> Result<ShelfOverrides, String> {
    load(directory)?;
    with_shelf_lock(directory, || {
        let mut overrides = load(directory)?;
        edit(&mut overrides)?;
        save_unlocked(directory, &overrides)?;
        Ok(overrides)
    })
}

#[cfg(unix)]
pub(crate) use with_lock as with_shelf_lock;

#[cfg(windows)]
pub(crate) fn with_shelf_lock<T>(
    directory: &Path,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let lock = storage::ShelfLock::open(directory, ".settings.lock")?;
    lock.file.lock().map_err(|error| error.to_string())?;
    lock.verify(directory)?;
    operation()
}

pub fn with_lock<T>(
    directory: &Path,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let metadata = fs::symlink_metadata(directory).map_err(|error| error.to_string())?;
    if !metadata.is_dir() {
        return Err("Settings directory must be a real directory.".into());
    }
    #[cfg(unix)]
    let directory_handle = {
        use rustix::fs::{Mode, OFlags, open};
        fs::File::from(
            open(
                directory,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .map_err(|error| error.to_string())?,
        )
    };
    let lock = storage::open_file(&directory.join(".settings.lock"), true, false)?;
    lock.lock().map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let original = directory_handle
            .metadata()
            .map_err(|error| error.to_string())?;
        let current = fs::symlink_metadata(directory).map_err(|error| error.to_string())?;
        if !current.is_dir() || original.dev() != current.dev() || original.ino() != current.ino() {
            return Err(
                "Settings directory was deleted or replaced while waiting for its lock.".into(),
            );
        }
    }
    operation()
}

pub(crate) fn encode(overrides: &ShelfOverrides) -> Result<Vec<u8>, String> {
    overrides.validate()?;
    let record = Record {
        version: 1,
        toggle: overrides.toggle.clone(),
        theme: overrides.theme,
        view: overrides.view.clone(),
        avoid_duplicates: overrides.avoid_duplicates,
    };
    let text = toml_edit::ser::to_string_pretty(&record).map_err(|error| error.to_string())?;
    if text.len() > 4096 {
        return Err("Shelf settings exceed the size limit.".into());
    }
    Ok(text.into_bytes())
}

fn save_unlocked(directory: &Path, overrides: &ShelfOverrides) -> Result<(), String> {
    // Never replace a corrupt or unsupported record with defaults.
    load(directory)?;
    let bytes = encode(overrides)?;
    let path = storage::shelf_files::preferences(directory, true)?;
    let temporary = path.with_file_name(format!(".settings-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result: Result<(), String> = (|| {
        storage::write_new(&temporary, &bytes)?;
        #[cfg(test)]
        tests::fail_at(directory, tests::SaveStage::BeforeReplace)?;
        fs::rename(&temporary, &path).map_err(|error| error.to_string())?;
        #[cfg(test)]
        tests::fail_at(directory, tests::SaveStage::AfterReplace)?;
        storage::sync_directory(path.parent().unwrap())?;
        #[cfg(test)]
        tests::fail_at(directory, tests::SaveStage::AfterSync)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{config::GlobalConfig, storage::tests::Directory};
    use pantry_ui::{Theme, ViewMode};
    use std::{fs, path::Path};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum SaveStage {
        BeforeReplace,
        AfterReplace,
        AfterSync,
    }

    thread_local! {
        static FAILURE: std::cell::RefCell<Option<(std::path::PathBuf, SaveStage)>> = const { std::cell::RefCell::new(None) };
    }

    pub(crate) fn fail_at(directory: &Path, stage: SaveStage) -> Result<(), String> {
        FAILURE.with_borrow_mut(|failure| {
            if failure
                .as_ref()
                .is_some_and(|(path, point)| path == directory && *point == stage)
            {
                *failure = None;
                Err(format!("Injected persistence failure at {stage:?}"))
            } else {
                Ok(())
            }
        })
    }

    pub(crate) fn with_failure<T>(
        directory: &Path,
        stage: SaveStage,
        run: impl FnOnce() -> T,
    ) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAILURE.set(None);
            }
        }
        FAILURE.set(Some((directory.to_owned(), stage)));
        let _reset = Reset;
        run()
    }

    #[test]
    fn clear_and_same_name_creation_wait_for_an_inflight_settings_commit() {
        use std::{sync::mpsc, time::Duration};
        let (root, directory) = shelf();
        let (validated, wait_validated) = mpsc::channel();
        let (resume, wait_resume) = mpsc::channel();
        let writer_directory = directory.clone();
        let writer = std::thread::spawn(move || {
            update(&writer_directory, |saved| {
                saved.set("theme", Some("nord"))?;
                validated.send(()).unwrap();
                wait_resume.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(())
            })
        });
        wait_validated.recv_timeout(Duration::from_secs(3)).unwrap();
        let (deleted, wait_deleted) = mpsc::channel();
        let data_home = root.0.clone();
        let deleter = std::thread::spawn(move || {
            crate::storage::delete_shelf(&data_home, "work").unwrap();
            let (replacement, _) = crate::storage::Store::open(&data_home, "work").unwrap();
            replacement.save_theme(Theme::Dracula).unwrap();
            deleted.send(()).unwrap();
        });
        let deleted_while_commit_locked = wait_deleted
            .recv_timeout(Duration::from_millis(100))
            .is_ok();
        resume.send(()).unwrap();
        let result = writer.join().unwrap();
        deleter.join().unwrap();
        assert!(
            !deleted_while_commit_locked,
            "clear bypassed the in-flight settings lock"
        );
        assert!(result.is_ok());
        assert_eq!(
            load(&directory).unwrap().theme,
            Some(Theme::Dracula),
            "old draft reached the replacement shelf"
        );
    }

    #[test]
    fn atomic_save_failures_preserve_a_complete_record_and_remove_temporary_files() {
        for stage in [
            SaveStage::BeforeReplace,
            SaveStage::AfterReplace,
            SaveStage::AfterSync,
        ] {
            let (_root, directory) = shelf();
            let mut saved = ShelfOverrides::default();
            saved.set("theme", Some("nord")).unwrap();
            save(&directory, &saved).unwrap();
            saved.set("theme", Some("dracula")).unwrap();
            assert!(with_failure(&directory, stage, || save(&directory, &saved)).is_err());
            let expected = if stage == SaveStage::BeforeReplace {
                "nord"
            } else {
                "dracula"
            };
            assert_eq!(
                load(&directory).unwrap().get("theme").as_deref(),
                Some(expected)
            );
            assert!(
                !fs::read_dir(preferences(&directory).parent().unwrap())
                    .unwrap()
                    .any(|entry| {
                        entry
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .ends_with(".tmp")
                    })
            );
        }
    }

    fn preferences(directory: &Path) -> std::path::PathBuf {
        storage::shelf_files::preferences(directory, true).unwrap()
    }

    fn fixture(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn shelf() -> (Directory, std::path::PathBuf) {
        let root = Directory::new();
        let (store, _) = crate::storage::Store::open(&root.0, "work").unwrap();
        drop(store);
        let directory = root.0.join("ing.ovenl.pantry/work");
        (root, directory)
    }

    #[test]
    fn obsolete_shelf_files_are_ignored_and_left_untouched() {
        let (_root, directory) = shelf();
        for (name, bytes) in [
            ("settings.json", r#"{"version":1,"theme":"nord"}"#),
            ("appearance.json", r#"{"version":1,"theme":"nord"}"#),
            (
                "view.json",
                r#"{"version":1,"mode":"rows","square_size":96}"#,
            ),
        ] {
            fixture(&directory.join(name), bytes);
        }
        assert_eq!(load(&directory).unwrap(), ShelfOverrides::default());
        assert!(
            !storage::shelf_files::preferences(&directory, false)
                .unwrap()
                .exists()
        );
        let next = update(&directory, |s| s.set("theme", Some("darcula"))).unwrap();
        assert_eq!(next.theme, Some(Theme::Darcula));
        assert_eq!(next.view, ViewOverrides::default());
        assert_eq!(load(&directory).unwrap(), next);
        assert_eq!(
            fs::read_to_string(directory.join("appearance.json")).unwrap(),
            r#"{"version":1,"theme":"nord"}"#
        );
        assert_eq!(
            fs::read_to_string(directory.join("view.json")).unwrap(),
            r#"{"version":1,"mode":"rows","square_size":96}"#
        );
    }

    #[test]
    fn duplicate_preference_round_trips_and_unsets_without_changing_other_fields() {
        let (root, directory) = shelf();
        let (store, _) = crate::storage::Store::open(&root.0, "work").unwrap();
        let path = preferences(&directory);
        let original = r#"version = 1
theme = "nord"
[view]
row_width = 224"#;
        fixture(&path, original);
        let mut saved = load(&directory).unwrap();
        assert_eq!(saved.get("imports.avoid_duplicates"), None);
        assert!(!store.resolve_avoid_duplicates(false).unwrap());
        assert!(store.resolve_avoid_duplicates(true).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        for value in ["true", "false"] {
            saved.set("imports.avoid_duplicates", Some(value)).unwrap();
            save(&directory, &saved).unwrap();
            saved = load(&directory).unwrap();
            assert_eq!(
                saved.get("imports.avoid_duplicates").as_deref(),
                Some(value)
            );
            assert_eq!(
                store.resolve_avoid_duplicates(false).unwrap(),
                value == "true"
            );
            assert_eq!(
                store.resolve_avoid_duplicates(true).unwrap(),
                value == "true"
            );
            assert_eq!(saved.get("theme").as_deref(), Some("nord"));
            assert_eq!(saved.get("view.row_width").as_deref(), Some("224"));
        }
        saved.set("imports.avoid_duplicates", None).unwrap();
        save(&directory, &saved).unwrap();
        assert_eq!(
            load(&directory).unwrap().get("imports.avoid_duplicates"),
            None
        );
        assert!(!store.resolve_avoid_duplicates(false).unwrap());
        assert!(store.resolve_avoid_duplicates(true).unwrap());
        let document: serde_json::Value =
            toml_edit::de::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(document.get("avoid_duplicates").is_none());
    }

    #[test]
    fn shelf_name_visibility_override_round_trips_and_resets_to_inheritance() {
        let (_root, directory) = shelf();
        let mut overrides = ShelfOverrides::default();
        overrides.set("view.hide_shelf_name", Some("true")).unwrap();
        save(&directory, &overrides).unwrap();
        let saved = load(&directory).unwrap();
        assert_eq!(saved.get("view.hide_shelf_name").as_deref(), Some("true"));
        assert_eq!(saved.get("theme"), None);
        assert!(saved.resolve(GlobalConfig::default()).1.hide_shelf_name);
        overrides.set("view.hide_shelf_name", None).unwrap();
        save(&directory, &overrides).unwrap();
        let inherited = load(&directory).unwrap();
        assert_eq!(inherited.get("view.hide_shelf_name"), None);
        assert!(!inherited.resolve(GlobalConfig::default()).1.hide_shelf_name);
        let mut defaults = GlobalConfig::default();
        defaults.view.hide_shelf_name = true;
        assert!(inherited.resolve(defaults).1.hide_shelf_name);
        overrides
            .set("view.hide_shelf_name", Some("false"))
            .unwrap();
        save(&directory, &overrides).unwrap();
        assert!(
            !load(&directory)
                .unwrap()
                .resolve(defaults)
                .1
                .hide_shelf_name
        );
    }

    #[test]
    fn close_button_overrides_round_trip_independently() {
        let (_root, directory) = shelf();
        let mut overrides = ShelfOverrides::default();
        overrides
            .set("view.show_close_button", Some("false"))
            .unwrap();
        overrides
            .set("view.close_button_position", Some("left"))
            .unwrap();
        save(&directory, &overrides).unwrap();
        let mut saved = load(&directory).unwrap();
        assert_eq!(saved.get("view.show_close_button"), Some("false".into()));
        assert_eq!(saved.get("view.close_button_position"), Some("left".into()));
        let (_, resolved) = saved.resolve(GlobalConfig::default());
        assert!(!resolved.show_close_button);
        assert_eq!(resolved.close_button_position, CloseButtonPosition::Left);
        saved.set("view.show_close_button", None).unwrap();
        save(&directory, &saved).unwrap();
        let inherited = load(&directory).unwrap();
        assert_eq!(inherited.get("view.show_close_button"), None);
        assert_eq!(
            inherited.get("view.close_button_position"),
            Some("left".into())
        );
        let (_, resolved) = inherited.resolve(GlobalConfig::default());
        assert!(resolved.show_close_button);
        assert_eq!(resolved.close_button_position, CloseButtonPosition::Left);
    }

    #[test]
    fn resetting_one_field_does_not_freeze_inherited_siblings() {
        let (_root, directory) = shelf();
        let mut saved = ShelfOverrides::default();
        saved.set("theme", Some("nord")).unwrap();
        saved.set("view.square_size", Some("96")).unwrap();
        save(&directory, &saved).unwrap();
        let mut saved = load(&directory).unwrap();
        saved.set("theme", None).unwrap();
        save(&directory, &saved).unwrap();
        let defaults = GlobalConfig {
            theme: Theme::Dracula,
            view: pantry_ui::ViewSettings {
                mode: ViewMode::Rows,
                row_width: 200.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let saved = load(&directory).unwrap();
        let (theme, view) = saved.resolve(defaults);
        assert_eq!(theme, Theme::Dracula);
        assert_eq!(view.mode, ViewMode::Rows);
        assert_eq!(view.square_size, 96.0);
        assert_eq!(view.row_width, 200.0);
        assert_eq!(saved.get("view.mode"), None);
        assert_eq!(saved.get("view.row_width"), None);
    }

    #[test]
    fn damaged_or_unsupported_records_block_writes_and_preserve_bytes() {
        let (_root, directory) = shelf();
        for text in ["{", "version = 2", "version = 1\n[view]\nsquare_size = 1"] {
            fixture(&preferences(&directory), text);
            assert!(load(&directory).is_err());
            assert!(save(&directory, &ShelfOverrides::default()).is_err());
            assert_eq!(fs::read_to_string(preferences(&directory)).unwrap(), text);
        }
    }

    #[test]
    fn setting_global_fields_on_shelves_is_rejected() {
        let mut saved = ShelfOverrides::default();
        assert!(saved.set("renderer", Some("gpu")).is_err());
        assert!(saved.set("animation.items", None).is_err());
        assert!(saved.set("view.square_size", Some("NaN")).is_err());
    }

    #[test]
    fn group_order_record_preserves_sparse_orders_and_rejects_duplicates() {
        let (_root, directory) = shelf();
        let path = preferences(&directory);
        let colors =
            serde_json::json!(["pink", "red", "orange", "yellow", "green", "blue", "violet"]);
        let record = serde_json::json!({"version": 1, "view": {"color_group_order": colors}});
        fixture(&path, &toml_edit::ser::to_string_pretty(&record).unwrap());
        let saved = load(&directory).unwrap();
        assert_eq!(saved.view.grouping, None);
        assert_eq!(
            saved
                .resolve(GlobalConfig::default())
                .1
                .group_order
                .uncolored_index,
            7
        );
        update(&directory, |saved| saved.set("theme", Some("nord"))).unwrap();
        let written: serde_json::Value =
            toml_edit::de::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["view"], record["view"]);
        assert_eq!(written["theme"], "nord");
        let invalid = serde_json::json!({
            "version": 1,
            "view": {"color_group_order": ["red", "red", "orange", "yellow", "green", "blue", "violet"]},
        });
        fixture(&path, &toml_edit::ser::to_string_pretty(&invalid).unwrap());
        assert!(load(&directory).is_err());

        let reordered = serde_json::json!({
            "version": 1,
            "view": {"color_group_order": colors, "uncolored_group_index": 0},
        });
        fixture(
            &path,
            &toml_edit::ser::to_string_pretty(&reordered).unwrap(),
        );
        update(&directory, |saved| saved.set("theme", Some("nord"))).unwrap();
        let after_edit: serde_json::Value =
            toml_edit::de::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(after_edit["view"], reordered["view"]);
        assert_eq!(
            load(&directory)
                .unwrap()
                .resolve(GlobalConfig::default())
                .1
                .group_order
                .uncolored_index,
            0
        );

        let mut invalid_index = reordered;
        invalid_index["view"]["uncolored_group_index"] = 8.into();
        fixture(
            &path,
            &toml_edit::ser::to_string_pretty(&invalid_index).unwrap(),
        );
        assert!(load(&directory).is_err());
    }

    #[test]
    fn store_reads_authoritative_record_and_field_patch_keeps_inheritance() {
        let (root, directory) = shelf();
        let mut saved = ShelfOverrides::default();
        saved.set("theme", Some("nord")).unwrap();
        saved.set("view.square_size", Some("96")).unwrap();
        save(&directory, &saved).unwrap();
        let (store, _) = crate::storage::Store::open(&root.0, "work").unwrap();
        assert_eq!(store.load_theme_or(Theme::Plain).unwrap(), Theme::Nord);
        let defaults = pantry_ui::ViewSettings {
            mode: ViewMode::Rows,
            row_width: 200.0,
            ..Default::default()
        };
        let resolved = store.resolved_view(defaults).unwrap();
        assert_eq!(resolved.mode, ViewMode::Rows);
        assert_eq!(resolved.square_size, 96.0);
        assert_eq!(resolved.row_width, 200.0);
        store
            .patch_view(crate::resident::ViewPatch {
                row_width: Some(240.0),
                ..Default::default()
            })
            .unwrap();
        let saved = load(&directory).unwrap();
        assert_eq!(saved.get("view.mode"), None);
        assert_eq!(saved.get("view.square_size"), Some("96".into()));
        assert_eq!(saved.get("view.row_width"), Some("240".into()));
        assert_eq!(saved.get("theme"), Some("nord".into()));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_record_is_never_read_or_replaced() {
        let (root, directory) = shelf();
        let target = root.0.join("outside.toml");
        fixture(&target, "version = 1\ntheme = \"nord\"");
        std::os::unix::fs::symlink(&target, preferences(&directory)).unwrap();
        assert!(load(&directory).is_err());
        assert!(save(&directory, &ShelfOverrides::default()).is_err());
        assert!(
            fs::symlink_metadata(preferences(&directory))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(target).unwrap(),
            "version = 1\ntheme = \"nord\""
        );
    }
}
