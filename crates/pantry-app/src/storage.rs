//! Versioned manifests and immutable payloads. Only app-owned objects are collected.
mod image_checks;
pub(crate) mod shelf_files;

use image_checks::ImageChecks;

use pantry_core::{
    Content, GroupColor, ImageFormat, Item, MAX_IMAGE_BYTES, MAX_SESSION_BYTES, MAX_TEXT_BYTES,
    history::History,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    items: Vec<Record>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    content: StoredContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_color: Option<GroupColor>,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum StoredContent {
    Text {
        bytes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
    },
    Link {
        bytes: usize,
    },
    Png {
        bytes: usize,
    },
    Jpeg {
        bytes: usize,
    },
    Webp {
        bytes: usize,
    },
    Jxl {
        bytes: usize,
    },
    Avif {
        bytes: usize,
    },
    LinkedImage {
        bytes: usize,
        link_bytes: usize,
    },
    Reference {
        path: NativePath,
        directory: bool,
    },
}
/// Native filenames are not necessarily Unicode. Never round-trip through lossy text.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NativePath {
    Unix(Vec<u8>),
    Windows(Vec<u16>),
}
impl NativePath {
    fn encode(path: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Self::Unix(path.as_os_str().as_bytes().to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::Windows(path.as_os_str().encode_wide().collect())
        }
    }
    fn decode(self) -> Result<PathBuf, String> {
        let path: PathBuf = match self {
            #[cfg(unix)]
            Self::Unix(bytes) => {
                use std::os::unix::ffi::OsStringExt;
                std::ffi::OsString::from_vec(bytes).into()
            }
            #[cfg(windows)]
            Self::Windows(units) => {
                use std::os::windows::ffi::OsStringExt;
                std::ffi::OsString::from_wide(&units).into()
            }
            _ => return Err("A reference uses another operating system's path format.".into()),
        };
        if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err("Stored reference is not a valid absolute path.".into());
        }
        Ok(path)
    }
}

#[cfg(windows)]
pub fn data_home() -> Result<PathBuf, String> {
    pantry_windows::local_path("LOCALAPPDATA")
}

#[cfg(not(windows))]
pub fn data_home() -> Result<PathBuf, String> {
    resolve_home(
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    created: Option<std::time::SystemTime>,
    #[cfg(windows)]
    id: (u64, [u8; 16]),
}

impl ShelfIdentity {
    pub(crate) fn open(directory: &Path) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = private_directory_metadata(directory)?;
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                created: metadata.created().ok(),
            })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                id: pantry_windows::directory_id(directory).map_err(io_error)?,
            })
        }
    }

    // Windows denies moving a directory with open files inside it. Keep locks
    // beside the shelf, keyed by identity so a rename keeps the same lock and
    // a replacement at the old name gets an independent one.
    #[cfg(windows)]
    fn lock_path(self, directory: &Path, kind: &str) -> PathBuf {
        let (volume, id) = self.id;
        directory.with_file_name(format!(
            ".{volume:016x}-{}-{kind}",
            Uuid::from_bytes(id).simple()
        ))
    }
}

pub(crate) struct ShelfLock {
    pub file: File,
    #[cfg(windows)]
    identity: ShelfIdentity,
}

impl ShelfLock {
    pub fn open(directory: &Path, kind: &str) -> Result<Self, String> {
        #[cfg(windows)]
        let identity = ShelfIdentity::open(directory)?;
        #[cfg(windows)]
        let path = identity.lock_path(directory, kind);
        #[cfg(unix)]
        let path = directory.join(kind);
        Ok(Self {
            file: open_file(&path, true, false)?,
            #[cfg(windows)]
            identity,
        })
    }

    pub fn verify(&self, directory: &Path) -> Result<(), String> {
        #[cfg(windows)]
        if self.identity != ShelfIdentity::open(directory)? {
            return Err(
                "Shelf directory was deleted or replaced while waiting for its lock.".into(),
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let locked = self.file.metadata().map_err(io_error)?;
            let current = fs::symlink_metadata(directory.join("store.lock")).map_err(io_error)?;
            if locked.dev() != current.dev() || locked.ino() != current.ino() {
                return Err("The destination shelf changed while opening it.".into());
            }
        }
        Ok(())
    }

    fn remove(&self, directory: &Path, removed: &Path) -> Result<(), String> {
        fs::rename(directory, removed).map_err(io_error)?;
        #[cfg(windows)]
        for kind in ["store.lock", ".settings.lock"] {
            // The directory is no longer reachable by its shelf name. Existing
            // waiters will fail identity revalidation before touching a replacement.
            let _ = fs::remove_file(self.identity.lock_path(directory, kind));
        }
        Ok(())
    }
}

pub fn shelf_identity(data_home: &Path, name: &str) -> Result<Option<ShelfIdentity>, String> {
    crate::resident::validate_name(name)?;
    let root = data_home.join(crate::APP_DIRECTORY);
    let directory = root.join(name);
    let metadata = match fs::symlink_metadata(&directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    private_directory_metadata(&root)?;
    if !metadata.is_dir() {
        return Ok(None);
    }
    check_private(&metadata)?;
    shelf_has_data(&directory)
        .then(|| ShelfIdentity::open(&directory))
        .transpose()
}

fn shelf_has_data(directory: &Path) -> bool {
    #[cfg(windows)]
    if fs::symlink_metadata(directory.join("objects")).is_ok_and(|m| m.is_dir()) {
        return true;
    }
    ["manifest.json", "store.lock"]
        .iter()
        .any(|file| fs::symlink_metadata(directory.join(file)).is_ok_and(|m| m.is_file()))
}

/// Discover saved names without opening, locking, or changing their stores.
pub fn saved_names(data_home: &Path) -> Result<Vec<String>, String> {
    let root = data_home.join(crate::APP_DIRECTORY);
    let metadata = match fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result.map_err(io_error)?,
    };
    if !metadata.is_dir() {
        return Err("Pantry data root must be a directory.".into());
    }
    check_private(&metadata)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(root).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        let Some(name) = name
            .to_str()
            .filter(|n| crate::resident::validate_name(n).is_ok())
        else {
            continue;
        };
        if entry.file_type().map_err(io_error)?.is_dir() && shelf_has_data(&entry.path()) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// Create an empty shelf without ever opening or modifying a reused name.
pub fn create_shelf(data_home: &Path, name: &str) -> Result<Option<String>, String> {
    create_with_settings(data_home, name, None)
}

pub fn create_with_settings(
    data_home: &Path,
    name: &str,
    initial: Option<&crate::settings_data::ShelfOverrides>,
) -> Result<Option<String>, String> {
    crate::resident::validate_name(name)?;
    fs::create_dir_all(data_home).map_err(io_error)?;
    let root = data_home.join(crate::APP_DIRECTORY);
    private_directory(&root)?;
    let temporary = root.join(format!(".creating-{}", Uuid::new_v4().simple()));
    private_directory(&temporary)?;
    let result = (|| {
        private_directory(&temporary.join("objects"))?;
        #[cfg(unix)]
        open_file(&temporary.join("store.lock"), true, true)?
            .sync_all()
            .map_err(io_error)?;
        sync_directory(&temporary)?;
        crate::settings_data::with_lock(&root, || {
            let target = root.join(name);
            if let Some(settings) = initial {
                let bytes = crate::settings_data::encode(settings)?;
                let path = shelf_files::preferences(&target, true)?;
                let temp = path.with_file_name(temporary_name());
                let result = (|| {
                    write_new(&temp, &bytes)?;
                    rename_exclusive(&temp, &path)?;
                    if let Err(e) = rename_exclusive(&temporary, &target) {
                        fs::remove_file(&path).map_err(|cleanup| {
                            format!("{e}. Cannot remove {}: {cleanup}", path.display())
                        })?;
                        return Err(e);
                    }
                    Ok(sync_directory(path.parent().unwrap())
                        .and_then(|_| sync_directory(&root))
                        .err())
                })();
                if result.is_err() {
                    let _ = fs::remove_file(temp);
                }
                result
            } else {
                rename_exclusive(&temporary, &target)?;
                Ok(sync_directory(&root).err())
            }
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temporary);
    }
    result
}

pub(crate) fn rename_exclusive(source: &Path, target: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return rustix::fs::renameat_with(
        rustix::fs::CWD,
        source,
        rustix::fs::CWD,
        target,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(|error| format!("Cannot create or rename shelf: {error}"));
    #[cfg(windows)]
    return pantry_windows::rename_exclusive(source, target)
        .map_err(|error| format!("Cannot create or rename shelf: {error}"));
    #[cfg(not(any(target_os = "linux", windows)))]
    Err("Exclusive shelf operations are unavailable on this platform.".into())
}

/// Mutate a cached shelf only after acquiring both locks and revalidating its
/// identity. None deletes; Some renames without replacing an existing target.
pub fn mutate_shelf(
    data_home: &Path,
    name: &str,
    new_name: Option<&str>,
    validate_identity: impl FnOnce() -> Result<(), String>,
) -> Result<Option<String>, String> {
    crate::resident::validate_name(name)?;
    if let Some(new_name) = new_name {
        crate::resident::validate_name(new_name)?;
    }
    let root = data_home.join(crate::APP_DIRECTORY);
    let root_metadata = fs::symlink_metadata(&root).map_err(io_error)?;
    if !root_metadata.is_dir() {
        return Err("Pantry data root must be a real directory.".into());
    }
    check_private(&root_metadata)?;
    let directory = root.join(name);
    let metadata = fs::symlink_metadata(&directory).map_err(io_error)?;
    if !metadata.is_dir() {
        return Err("Shelf storage must be a real directory.".into());
    }
    check_private(&metadata)?;
    let lock = ShelfLock::open(&directory, "store.lock")?;
    lock.file
        .try_lock()
        .map_err(|error| format!("Shelf data is still in use: {error}"))?;
    crate::settings_data::with_shelf_lock(&directory, || {
        lock.verify(&directory)?;
        validate_identity()?;
        let mut warnings = Vec::new();
        let target = new_name.map(|name| root.join(name));
        let removed = root.join(format!(".deleting-{}", Uuid::new_v4().simple()));
        crate::settings_data::with_lock(&root, || {
            shelf_files::relocate(
                &directory,
                target.as_deref(),
                || {
                    if let Some(target) = &target {
                        rename_exclusive(&directory, target)
                    } else {
                        lock.remove(&directory, &removed)
                    }
                },
                &mut warnings,
            )
        })?;
        if target.is_none()
            && let Err(error) = fs::remove_dir_all(&removed)
        {
            warnings.push(format!(
                "Some deleted shelf data remains at {}: {error}",
                removed.display()
            ));
        }
        if let Err(error) = sync_directory(&root) {
            warnings.push(error);
        }
        Ok((!warnings.is_empty()).then(|| warnings.join("; ")))
    })
}

/// Remove one confirmed shelf. Hold its store lock through an atomic rename so
/// a still-running resident cannot write into the directory being removed.
pub fn delete_shelf(data_home: &Path, name: &str) -> Result<(), String> {
    crate::resident::validate_name(name)?;
    let root = data_home.join(crate::APP_DIRECTORY);
    check_private(&fs::symlink_metadata(&root).map_err(io_error)?)?;
    let directory = root.join(name);
    let metadata = match fs::symlink_metadata(&directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result.map_err(io_error)?,
    };
    if !metadata.is_dir() {
        return Err("Shelf storage is not a directory; nothing was deleted.".into());
    }
    check_private(&metadata)?;
    let lock = ShelfLock::open(&directory, "store.lock")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match lock.file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => return Err(format!("Shelf data is still in use: {error}")),
        }
    }
    // Store writers may acquire the settings lock; keep the same store → settings order.
    crate::settings_data::with_shelf_lock(&directory, || {
        lock.verify(&directory)?;
        let removed = root.join(format!(".deleting-{}", Uuid::new_v4().simple()));
        let mut warnings = Vec::new();
        crate::settings_data::with_lock(&root, || {
            shelf_files::relocate(
                &directory,
                None,
                || lock.remove(&directory, &removed),
                &mut warnings,
            )
        })?;
        fs::remove_dir_all(&removed)
            .map_err(|error| format!("Could not remove {}: {error}", removed.display()))?;
        sync_directory(&root)?;
        if warnings.is_empty() {
            Ok(())
        } else {
            Err(warnings.join("; "))
        }
    })
}
#[cfg(not(windows))]
fn resolve_home(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Result<PathBuf, String> {
    xdg.filter(|p| p.is_absolute())
        .or_else(|| {
            home.filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })
        .ok_or_else(|| "Set an absolute XDG_DATA_HOME or HOME to store Pantry data.".into())
}

pub struct Store {
    directory: PathBuf,
    objects: PathBuf,
    _lock: File,
}
pub fn shelf_overrides(
    data_home: &Path,
    name: &str,
) -> Result<crate::settings_data::ShelfOverrides, String> {
    crate::resident::validate_name(name)?;
    let directory = data_home.join(crate::APP_DIRECTORY).join(name);
    match fs::symlink_metadata(&directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        _ => crate::settings_data::load(&directory),
    }
}

impl Store {
    #[cfg(test)]
    pub fn load_theme(&self) -> Result<pantry_ui::Theme, String> {
        self.load_theme_or(pantry_ui::Theme::default())
    }
    pub fn load_theme_or(&self, fallback: pantry_ui::Theme) -> Result<pantry_ui::Theme, String> {
        Ok(crate::settings_data::load(&self.directory)?
            .theme
            .unwrap_or(fallback))
    }
    pub fn save_theme(&self, theme: pantry_ui::Theme) -> Result<(), String> {
        crate::settings_data::update(&self.directory, |saved| {
            saved.set("theme", Some(theme.id()))
        })
        .map(|_| ())
    }
    pub fn resolve_settings(
        &self,
        defaults: crate::config::GlobalConfig,
    ) -> Result<(pantry_ui::Theme, pantry_ui::ViewSettings), String> {
        Ok(crate::settings_data::load(&self.directory)?.resolve(defaults))
    }
    pub fn resolve_avoid_duplicates(&self, default: bool) -> Result<bool, String> {
        Ok(crate::settings_data::load(&self.directory)?
            .avoid_duplicates
            .unwrap_or(default))
    }
    pub fn resolved_view(
        &self,
        defaults: pantry_ui::ViewSettings,
    ) -> Result<pantry_ui::ViewSettings, String> {
        Ok(crate::settings_data::load(&self.directory)?
            .resolve(crate::config::GlobalConfig {
                view: defaults,
                ..Default::default()
            })
            .1)
    }
    #[cfg(test)]
    pub fn load_view(&self) -> Result<Option<pantry_ui::ViewSettings>, String> {
        let saved = crate::settings_data::load(&self.directory)?;
        Ok((saved.view != Default::default())
            .then(|| saved.resolve(crate::config::GlobalConfig::default()).1))
    }
    #[cfg(test)]
    pub fn save_view(&self, settings: pantry_ui::ViewSettings) -> Result<(), String> {
        self.patch_view(crate::resident::ViewPatch {
            mode: Some(settings.mode),
            grouping: Some(settings.grouping),
            color_group_order: Some(settings.group_order.colors),
            uncolored_group_index: Some(settings.group_order.uncolored_index),
            type_group_order: Some(settings.group_order.types),
            square_size: Some(settings.square_size),
            row_width: Some(settings.row_width),
            hide_shelf_name: Some(settings.hide_shelf_name),
            show_close_button: Some(settings.show_close_button),
            close_button_position: Some(settings.close_button_position),
        })
    }
    pub fn patch_view(&self, patch: crate::resident::ViewPatch) -> Result<(), String> {
        crate::settings_data::update(&self.directory, |saved| {
            if let Some(mode) = patch.mode {
                saved.view.mode = Some(mode);
            }
            if let Some(grouping) = patch.grouping {
                saved.view.grouping = Some(grouping);
            }
            if let Some(order) = patch.color_group_order {
                saved.view.color_group_order = Some(order);
            }
            if let Some(index) = patch.uncolored_group_index {
                saved.view.uncolored_group_index = Some(index);
            }
            if let Some(order) = patch.type_group_order {
                saved.view.type_group_order = Some(order);
            }
            if let Some(size) = patch.square_size {
                saved.view.square_size = Some(size);
            }
            if let Some(width) = patch.row_width {
                saved.view.row_width = Some(width);
            }
            if let Some(hide) = patch.hide_shelf_name {
                saved.view.hide_shelf_name = Some(hide);
            }
            if let Some(show) = patch.show_close_button {
                saved.view.show_close_button = Some(show);
            }
            if let Some(position) = patch.close_button_position {
                saved.view.close_button_position = Some(position);
            }
            Ok(())
        })
        .map(|_| ())
    }

    pub fn load_placement(&self) -> Result<Option<crate::placement::Placement>, String> {
        let path = shelf_files::placement(&self.directory, false)?;
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(e)),
            Ok(_) => {}
        }
        let placement: crate::placement::Placement =
            serde_json::from_slice(&read_bounded(&path, 4096)?)
                .map_err(|e| format!("Invalid window placement: {e}"))?;
        placement.validate()?;
        Ok(Some(placement))
    }
    pub fn save_placement(&self, placement: &crate::placement::Placement) -> Result<(), String> {
        placement.validate()?;
        let bytes = serde_json::to_vec(placement).map_err(|e| e.to_string())?;
        let path = shelf_files::placement(&self.directory, true)?;
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if !metadata.is_file() {
                return Err("Expected a regular shelf placement file.".into());
            }
            check_private(&metadata)?;
        }
        let temporary = path.with_file_name(temporary_name());
        let result = (|| {
            write_new(&temporary, &bytes)?;
            fs::rename(&temporary, &path).map_err(io_error)?;
            sync_directory(path.parent().unwrap())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
    pub fn open(data_home: &Path, name: &str) -> Result<(Self, History), String> {
        Self::open_inner(data_home, name, None)
    }

    pub fn open_existing(
        data_home: &Path,
        name: &str,
        identity: ShelfIdentity,
    ) -> Result<(Self, History), String> {
        Self::open_inner(data_home, name, Some(identity))
    }

    fn open_inner(
        data_home: &Path,
        name: &str,
        expected: Option<ShelfIdentity>,
    ) -> Result<(Self, History), String> {
        crate::resident::validate_name(name)?;
        let root = data_home.join(crate::APP_DIRECTORY);
        let directory = root.join(name);
        let open = || -> Result<_, String> {
            if let Some(expected) = expected {
                private_directory_metadata(&root)?;
                if ShelfIdentity::open(&directory)? != expected {
                    return Err("The destination shelf was replaced.".into());
                }
            } else {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.create(data_home).map_err(io_error)?;
                private_directory(&root)?;
                crate::settings_data::with_lock(&root, || private_directory(&directory))?;
            }
            let lock = ShelfLock::open(&directory, "store.lock")?;
            lock.file.try_lock().map_err(|e| {
                format!("This pantry's data is already in use, or cannot be locked: {e}")
            })?;
            lock.verify(&directory)?;
            if let Some(expected) = expected
                && ShelfIdentity::open(&directory)? != expected
            {
                return Err("The destination shelf changed while opening it.".into());
            }
            let objects = directory.join("objects");
            private_directory(&objects)?;
            let store = Self {
                directory: directory.clone(),
                objects,
                _lock: lock.file,
            };
            let history = store.load()?;
            // A failed load never reaches cleanup and never replaces the manifest.
            if let Err(error) = store.collect(history.items().iter()) {
                eprintln!("pantry: Startup cleanup deferred: {error}");
            }
            Ok((store, history))
        };
        open().map_err(|error| {
            format!(
                "Cannot open saved pantry at {}: {error} Saved data was left in place.",
                directory.display()
            )
        })
    }

    fn load(&self) -> Result<History, String> {
        let path = self.directory.join("manifest.json");
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(History::default()),
            Err(e) => return Err(io_error(e)),
            Ok(_) => {}
        }
        let manifest: Manifest = serde_json::from_slice(&read_bounded(&path, MAX_MANIFEST_BYTES)?)
            .map_err(|e| format!("Invalid manifest: {e}"))?;
        if manifest.version != VERSION {
            return Err(format!("Unsupported storage version {}.", manifest.version));
        }
        let mut checks = ImageChecks::read(&self.directory);
        let mut ids = HashSet::new();
        let mut items = Vec::new();
        let mut budget = MAX_SESSION_BYTES;
        for record in manifest.items {
            let id = Uuid::parse_str(&record.id).map_err(|e| format!("Invalid item ID: {e}"))?;
            if !ids.insert(id) {
                return Err("Duplicate item ID in manifest.".into());
            }
            let content = match record.content {
                stored @ (StoredContent::Text { bytes, .. } | StoredContent::Link { bytes }) => {
                    if bytes == 0 || bytes > MAX_TEXT_BYTES || bytes > budget {
                        return Err("Stored text exceeds the content budget.".into());
                    }
                    let data = read_exact_blob(&self.objects.join(blob_name(id, "txt")), bytes)?;
                    let text = String::from_utf8(data).map_err(|_| "Stored text is not UTF-8.")?;
                    match stored {
                        StoredContent::Link { .. } => Content::text(text),
                        StoredContent::Text {
                            extension: Some(extension),
                            ..
                        } => {
                            let extension =
                                extension.parse().map_err(|e: pantry_core::ItemError| {
                                    format!("Invalid stored file extension. {e}")
                                })?;
                            Content::plain_text(text)
                                .and_then(|content| content.with_file_extension(Some(extension)))
                        }
                        _ => Content::plain_text(text),
                    }
                    .map_err(|e| e.to_string())?
                }
                stored @ (StoredContent::Png { bytes }
                | StoredContent::Jpeg { bytes }
                | StoredContent::Webp { bytes }
                | StoredContent::Jxl { bytes }
                | StoredContent::Avif { bytes }) => {
                    if bytes == 0 || bytes > MAX_IMAGE_BYTES || bytes > budget {
                        return Err("Stored image exceeds the content budget.".into());
                    }
                    let format = match stored {
                        StoredContent::Png { .. } => ImageFormat::Png,
                        StoredContent::Jpeg { .. } => ImageFormat::Jpeg,
                        StoredContent::Webp { .. } => ImageFormat::Webp,
                        StoredContent::Jxl { .. } => ImageFormat::Jxl,
                        StoredContent::Avif { .. } => ImageFormat::Avif,
                        _ => unreachable!(),
                    };
                    let data = read_exact_blob(
                        &self.objects.join(blob_name(id, format.extension())),
                        bytes,
                    )?;
                    pantry_transfer::owned_image(format, checks.queue(format, data))
                }
                StoredContent::LinkedImage { bytes, link_bytes } => {
                    if bytes == 0
                        || bytes > MAX_IMAGE_BYTES
                        || link_bytes == 0
                        || link_bytes > MAX_TEXT_BYTES
                        || bytes + link_bytes > budget
                    {
                        return Err("Stored linked image exceeds the content budget.".into());
                    }
                    let link =
                        read_exact_blob(&self.objects.join(blob_name(id, "txt")), link_bytes)?;
                    let text =
                        String::from_utf8(link).map_err(|_| "Stored source link is not UTF-8.")?;
                    let Ok(Content::Link(source)) = Content::text(text) else {
                        return Err("Stored source link is invalid.".into());
                    };
                    let data = read_exact_blob(&self.objects.join(blob_name(id, "img")), bytes)?;
                    let format = crate::linked_image::detect_format(&data)?;
                    Content::LinkedImage {
                        format,
                        source,
                        bytes: checks.queue(format, data),
                    }
                }
                StoredContent::Reference { path, directory } => Content::Reference {
                    path: path.decode()?,
                    directory,
                },
            };
            budget = budget
                .checked_sub(content.resident_bytes())
                .ok_or("Stored pantry exceeds the content budget.")?;
            let mut item = Item::new(content);
            item.id = id;
            item.group_color = record.group_color;
            items.push(item);
        }
        let history = History::restore(items).map_err(|e| e.to_string())?;
        checks.finish(&self.directory)?;
        Ok(history)
    }

    /// Err means the manifest was not replaced. A post-commit fsync/cleanup error
    /// is a warning: the caller must adopt the committed model, not roll it back.
    pub fn save(&self, history: &History) -> Result<Option<String>, String> {
        self.save_at(history, || Ok(()))
    }
    fn save_at(
        &self,
        history: &History,
        before_commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<String>, String> {
        let mut records = Vec::with_capacity(history.items().len());
        for item in history.items() {
            let content = match &item.content {
                Content::Text(text) | Content::TextFile { text, .. } | Content::Link(text) => {
                    self.write_blob(item.id, "txt", text.as_bytes())?;
                    let bytes = text.len();
                    match &item.content {
                        Content::Link(_) => StoredContent::Link { bytes },
                        Content::TextFile { extension, .. } => StoredContent::Text {
                            bytes,
                            extension: Some(extension.as_str().into()),
                        },
                        _ => StoredContent::Text {
                            bytes,
                            extension: None,
                        },
                    }
                }
                Content::Png(bytes) => {
                    self.write_blob(item.id, "png", bytes)?;
                    StoredContent::Png { bytes: bytes.len() }
                }
                Content::Jpeg(bytes) => {
                    self.write_blob(item.id, "jpg", bytes)?;
                    StoredContent::Jpeg { bytes: bytes.len() }
                }
                Content::Webp(bytes) => {
                    self.write_blob(item.id, "webp", bytes)?;
                    StoredContent::Webp { bytes: bytes.len() }
                }
                Content::Jxl(bytes) => {
                    self.write_blob(item.id, "jxl", bytes)?;
                    StoredContent::Jxl { bytes: bytes.len() }
                }
                Content::Avif(bytes) => {
                    self.write_blob(item.id, "avif", bytes)?;
                    StoredContent::Avif { bytes: bytes.len() }
                }
                Content::LinkedImage { bytes, source, .. } => {
                    self.write_blob(item.id, "img", bytes)?;
                    self.write_blob(item.id, "txt", source.as_bytes())?;
                    StoredContent::LinkedImage {
                        bytes: bytes.len(),
                        link_bytes: source.len(),
                    }
                }
                Content::Reference { path, directory } => StoredContent::Reference {
                    path: NativePath::encode(path),
                    directory: *directory,
                },
            };
            records.push(Record {
                id: item.id.to_string(),
                content,
                group_color: item.group_color,
            });
        }
        let bytes = serde_json::to_vec(&Manifest {
            version: VERSION,
            items: records,
        })
        .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err("The pantry exceeds its 16 MiB metadata budget.".into());
        }
        // Publish no metadata until every referenced payload has reached disk.
        sync_directory(&self.objects)?;
        let temporary = self.directory.join(temporary_name());
        write_new(&temporary, &bytes)?;
        before_commit()?;
        fs::rename(&temporary, self.directory.join("manifest.json")).map_err(io_error)?;
        if let Err(error) = sync_directory(&self.directory) {
            return Ok(Some(format!(
                "Saved, but disk durability could not be confirmed: {error}. Cleanup deferred."
            )));
        }
        Ok(self
            .collect(history.retained())
            .err()
            .map(|e| format!("Saved; unused payload cleanup deferred: {e}")))
    }
    fn write_blob(&self, id: Uuid, extension: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.objects.join(blob_name(id, extension));
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                let file = open_file(&path, false, false)?;
                if file.metadata().map_err(io_error)?.len() != bytes.len() as u64 {
                    return Err(
                        "An existing payload has changed size; saved data was left in place."
                            .into(),
                    );
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(e)),
        }
        let temporary = self.objects.join(temporary_name());
        write_new(&temporary, bytes)?;
        fs::rename(temporary, path).map_err(io_error)
    }

    pub fn collect<'a>(&self, retained: impl Iterator<Item = &'a Item>) -> Result<(), String> {
        // Also gates cleanup after a post-rename durability warning. Never delete
        // an old payload before the manifest removing its reference is durable.
        sync_directory(&self.directory)?;
        let mut keep = HashSet::new();
        for item in retained {
            let extension = match item.content {
                Content::Text(_) | Content::TextFile { .. } | Content::Link(_) => "txt",
                Content::Png(_) => "png",
                Content::Jpeg(_) => "jpg",
                Content::Webp(_) => "webp",
                Content::Jxl(_) => "jxl",
                Content::Avif(_) => "avif",
                Content::LinkedImage { .. } => {
                    keep.insert(blob_name(item.id, "txt"));
                    "img"
                }
                Content::Reference { .. } => continue,
            };
            keep.insert(blob_name(item.id, extension));
        }
        for directory in [&self.objects, &self.directory] {
            for entry in fs::read_dir(directory).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                let temporary = name.strip_prefix(".tmp-").is_some_and(valid_id);
                let object = directory == &self.objects
                    && name.rsplit_once('.').is_some_and(|(id, ext)| {
                        valid_id(id)
                            && matches!(
                                ext,
                                "txt" | "png" | "jpg" | "webp" | "jxl" | "avif" | "img"
                            )
                    });
                if (temporary || object && !keep.contains(name))
                    && entry.file_type().map_err(io_error)?.is_file()
                {
                    fs::remove_file(entry.path()).map_err(io_error)?;
                }
            }
            sync_directory(directory)?;
        }
        Ok(())
    }
}

fn blob_name(id: Uuid, extension: &str) -> String {
    format!("{}.{extension}", id.simple())
}
fn temporary_name() -> String {
    format!(".tmp-{}", Uuid::new_v4().simple())
}
fn valid_id(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
}
fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

pub(crate) fn private_directory(path: &Path) -> Result<(), String> {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let mut builder = builder;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {
            if let Some(parent) = path.parent() {
                sync_directory(parent)?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io_error(e)),
    }
    private_directory_metadata(path).map(|_| ())
}

fn private_directory_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    if !metadata.is_dir() {
        return Err("Storage path must be a directory, not a symlink.".into());
    }
    check_private(&metadata)?;
    Ok(metadata)
}
pub(crate) fn check_private(metadata: &fs::Metadata) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Pantry storage cannot be a reparse point.".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(
                "Pantry storage must be owned by you and private (0700 directories, 0600 files)."
                    .into(),
            );
        }
    }
    Ok(())
}
pub(crate) fn open_file(path: &Path, create: bool, exclusive: bool) -> Result<File, String> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        let mut flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        flags |= if create {
            OFlags::RDWR | OFlags::CREATE
        } else {
            OFlags::RDONLY
        };
        if exclusive {
            flags |= OFlags::EXCL;
        }
        File::from(open(path, flags, Mode::from_raw_mode(0o600)).map_err(|e| e.to_string())?)
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .custom_flags(pantry_windows::FILE_FLAG_OPEN_REPARSE_POINT)
            .read(true)
            .write(create)
            .create(create)
            .create_new(exclusive)
            .open(path)
            .map_err(io_error)?
    };
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() {
        return Err("Storage object must be a regular file.".into());
    }
    check_private(&metadata)?;
    Ok(file)
}
pub(crate) fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = open_file(path, false, false)?;
    if file.metadata().map_err(io_error)?.len() > limit as u64 {
        return Err("Storage object exceeds its size limit.".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > limit {
        return Err("Storage object exceeds its size limit.".into());
    }
    Ok(bytes)
}
fn read_exact_blob(path: &Path, size: usize) -> Result<Vec<u8>, String> {
    let bytes = read_bounded(path, size)?;
    if bytes.len() != size {
        return Err("Stored payload is truncated.".into());
    }
    Ok(bytes)
}
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = open_file(path, true, true)?;
    file.write_all(bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)
}
pub(crate) fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        File::open(path)
            .and_then(|f| f.sync_all())
            .map_err(io_error)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub struct Directory(pub PathBuf);
    impl Directory {
        pub fn new() -> Self {
            #[cfg(windows)]
            let path =
                std::env::temp_dir().join(format!("p{:016x}", Uuid::new_v4().as_u128() as u64));
            #[cfg(not(windows))]
            let path = std::env::temp_dir().join(format!("pantry-storage-test-{}", Uuid::new_v4()));
            private_directory(&path).unwrap();
            Self(path)
        }

        #[cfg(target_os = "linux")]
        pub fn session_bus_config(&self) -> PathBuf {
            // The Nix sandbox has no system session.conf.
            let config = self.0.join("bus.conf");
            let xml = r#"<busconfig>
                <type>session</type>
                <listen>unix:tmpdir=/tmp</listen>
                <auth>EXTERNAL</auth>
                <policy context="default">
                    <allow own="*"/>
                    <allow send_destination="*"/>
                    <allow receive_sender="*"/>
                </policy>
            </busconfig>"#;
            fs::write(&config, xml).unwrap();
            config
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn cached_images_reject_same_size_corruption_before_cleanup() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "images").unwrap();
        let mut items = Vec::new();
        for color in 0..6 {
            let mut encoded = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(8, 8, image::Rgb([color, 30, 60]))
                .write_to(&mut encoded, image::ImageFormat::Png)
                .unwrap();
            items.push(Item::new(Content::Png(encoded.into_inner().into())));
        }
        let blob = store.objects.join(blob_name(items[0].id, "png"));
        history.insert(items).unwrap();
        store.save(&history).unwrap();
        let first = store.load().unwrap();
        let cached = store.load().unwrap();
        for (a, b) in first.items().iter().zip(cached.items()) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.content, b.content);
        }
        let orphan = store.objects.join(blob_name(Uuid::new_v4(), "png"));
        write_new(&orphan, b"retain").unwrap();
        let mut data = fs::read(&blob).unwrap();
        let mid = data.len() / 2;
        data[mid] ^= 1;
        fs::write(blob, data).unwrap();
        drop(store);
        assert!(Store::open(&root.0, "images").is_err());
        assert!(orphan.exists());
    }

    fn note(text: &str) -> Item {
        Item::new(Content::text(text).unwrap())
    }

    #[test]
    fn group_color_manifest_field_is_optional_and_validated() {
        let id = Uuid::new_v4();
        let ungrouped =
            serde_json::json!({"id": id.to_string(), "content": {"kind": "text", "bytes": 1}});
        let record: Record = serde_json::from_value(ungrouped.clone()).unwrap();
        assert_eq!(serde_json::to_value(record).unwrap(), ungrouped);

        let mut grouped = ungrouped;
        grouped["group_color"] = "green".into();
        let record: Record = serde_json::from_value(grouped.clone()).unwrap();
        assert_eq!(serde_json::to_value(record).unwrap(), grouped);

        grouped["group_color"] = "custom".into();
        assert!(serde_json::from_value::<Record>(grouped).is_err());
    }

    #[test]
    fn existing_shelf_open_refuses_a_reused_name() {
        let root = Directory::new();
        create_shelf(&root.0, "Work").unwrap();
        let original = shelf_identity(&root.0, "Work").unwrap().unwrap();
        mutate_shelf(&root.0, "Work", Some("Renamed"), || Ok(())).unwrap();
        assert_eq!(shelf_identity(&root.0, "Renamed").unwrap(), Some(original));
        assert!(Store::open_existing(&root.0, "Work", original).is_err());
        assert!(!root.0.join("ing.ovenl.pantry/Work").exists());

        create_shelf(&root.0, "Work").unwrap();
        assert!(Store::open_existing(&root.0, "Work", original).is_err());
        let current = shelf_identity(&root.0, "Work").unwrap().unwrap();
        assert!(Store::open_existing(&root.0, "Work", current).is_ok());
    }

    #[test]
    fn text_file_extension_survives_reopen_with_the_original_bytes() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "text-files").unwrap();
        let plain = Content::plain_text("https://example.org/literal").unwrap();
        let file = Content::plain_text("  {\"name\": \"piñata\"}\r\n")
            .unwrap()
            .with_file_extension(Some(".json".parse().unwrap()))
            .unwrap();
        history
            .insert(vec![Item::new(plain.clone()), Item::new(file.clone())])
            .unwrap();
        store.save(&history).unwrap();
        drop(store);
        let (_store, loaded) = Store::open(&root.0, "text-files").unwrap();
        assert_eq!(loaded.items()[0].content, plain);
        assert_eq!(loaded.items()[1].content, file);
    }

    #[test]
    fn themes_persist_independently_of_items_and_named_pantries() {
        use pantry_ui::Theme;
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "work").unwrap();
        assert_eq!(store.load_theme().unwrap(), Theme::Plain);
        history.insert(vec![note("Original text")]).unwrap();
        store.save(&history).unwrap();
        let original = fs::read(store.directory.join("manifest.json")).unwrap();
        store.save_theme(Theme::Darcula).unwrap();
        store.collect(history.retained()).unwrap();
        assert_eq!(
            fs::read(store.directory.join("manifest.json")).unwrap(),
            original
        );
        let (other, empty) = Store::open(&root.0, "personal").unwrap();
        assert_eq!(other.load_theme().unwrap(), Theme::Plain);
        other.save_theme(Theme::Catppuccin).unwrap();
        assert!(empty.items().is_empty());
        assert_eq!(saved_names(&root.0).unwrap(), ["personal", "work"]);
        drop(store);
        let (store, restored) = Store::open(&root.0, "work").unwrap();
        assert_eq!(store.load_theme().unwrap(), Theme::Darcula);
        assert_eq!(restored.items()[0].title, "Original text");
        let path = shelf_files::preferences(&store.directory, false).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        }
        for invalid in [
            "version = 99\ntheme = 'plain'",
            "version = 1\ntheme = '../theme'",
            "version = 1\ntheme = 'plain'\nextra = true",
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(store.load_theme().is_err());
            assert_eq!(store.load().unwrap().items()[0].title, "Original text");
        }
    }

    #[test]
    fn saved_view_is_per_shelf_and_does_not_touch_contents() {
        use pantry_ui::{ViewMode, ViewSettings};
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "work").unwrap();
        assert_eq!(store.load_view().unwrap(), None);
        history.insert(vec![note("Keep")]).unwrap();
        store.save(&history).unwrap();
        let before = fs::read(store.directory.join("manifest.json")).unwrap();
        let view = ViewSettings {
            hide_shelf_name: true,
            mode: ViewMode::Rows,
            square_size: 96.0,
            row_width: 320.0,
            ..Default::default()
        };
        store.save_view(view).unwrap();
        assert_eq!(store.load_view().unwrap(), Some(view));
        assert_eq!(
            fs::read(store.directory.join("manifest.json")).unwrap(),
            before
        );
        let (other, _) = Store::open(&root.0, "other").unwrap();
        assert_eq!(other.load_view().unwrap(), None);
        drop(store);
        let (store, _) = Store::open(&root.0, "work").unwrap();
        assert_eq!(store.load_view().unwrap(), Some(view));
        assert!(
            store
                .save_view(ViewSettings {
                    square_size: 20.0,
                    ..view
                })
                .is_err()
        );
    }

    #[test]
    fn shelf_files_follow_rename_and_deletion_across_roots() {
        let root = Directory::new();
        let (store, _) = Store::open(&root.0, "First").unwrap();
        let placement = crate::placement::Placement {
            version: 1,
            monitor: "DP-1".into(),
            center: [401.0, 200.0],
        };
        store.save_theme(pantry_ui::Theme::Nord).unwrap();
        store.save_placement(&placement).unwrap();
        let prefs = root.0.join("config/shelves/First.toml");
        let position = root.0.join("state/First/window.json");
        let bytes = fs::read_to_string(&prefs).unwrap();
        assert!(bytes.contains("theme = \"nord\""));
        assert!(position.is_file());
        for file in ["settings.json", "window.json"] {
            assert!(!store.directory.join(file).exists());
        }
        drop(store);
        mutate_shelf(&root.0, "First", Some("Second"), || Ok(())).unwrap();
        assert!(!prefs.exists() && !position.exists());
        let (renamed, _) = Store::open(&root.0, "Second").unwrap();
        assert_eq!(renamed.load_theme().unwrap(), pantry_ui::Theme::Nord);
        assert_eq!(renamed.load_placement().unwrap(), Some(placement));
        drop(renamed);
        delete_shelf(&root.0, "Second").unwrap();
        assert!(!root.0.join("config/shelves/Second.toml").exists());
        assert!(!root.0.join("state/Second/window.json").exists());
        create_shelf(&root.0, "Second").unwrap();
        let (fresh, _) = Store::open(&root.0, "Second").unwrap();
        assert_eq!(fresh.load_theme().unwrap(), pantry_ui::Theme::Plain);
        assert_eq!(fresh.load_placement().unwrap(), None);
    }

    #[test]
    fn conflicting_destination_preserves_all_shelf_files() {
        let root = Directory::new();
        let (store, _) = Store::open(&root.0, "From").unwrap();
        store.save_theme(pantry_ui::Theme::Nord).unwrap();
        drop(store);
        let other = root.0.join("config/shelves/To.toml");
        write_new(&other, b"not mine").unwrap();
        assert!(mutate_shelf(&root.0, "From", Some("To"), || Ok(())).is_err());
        assert!(root.0.join("config/shelves/From.toml").is_file());
        assert_eq!(fs::read(&other).unwrap(), b"not mine");
        assert!(root.0.join("ing.ovenl.pantry/From").is_dir());
        assert!(!root.0.join("ing.ovenl.pantry/To").exists());
    }

    #[test]
    fn failed_data_rename_rolls_back_moved_preferences_and_position() {
        let root = Directory::new();
        let (store, _) = Store::open(&root.0, "Source").unwrap();
        store.save_theme(pantry_ui::Theme::Nord).unwrap();
        let placement = crate::placement::Placement {
            version: 1,
            monitor: "DP-1".into(),
            center: [401.0, 200.0],
        };
        store.save_placement(&placement).unwrap();
        drop(store);
        create_shelf(&root.0, "Occupied").unwrap();
        assert!(mutate_shelf(&root.0, "Source", Some("Occupied"), || Ok(())).is_err());
        assert!(!root.0.join("config/shelves/Occupied.toml").exists());
        assert!(!root.0.join("state/Occupied/window.json").exists());
        let (store, _) = Store::open(&root.0, "Source").unwrap();
        assert_eq!(store.load_theme().unwrap(), pantry_ui::Theme::Nord);
        assert_eq!(store.load_placement().unwrap(), Some(placement));
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_symlinked_preferences_or_state_directories() {
        let root = Directory::new();
        let (store, _) = Store::open(&root.0, "Source").unwrap();
        let outside = root.0.join("outside");
        private_directory(&outside).unwrap();
        fs::create_dir(root.0.join("config")).unwrap();
        fs::create_dir(root.0.join("state")).unwrap();
        for parent in ["config/shelves", "state/Source"] {
            std::os::unix::fs::symlink(&outside, root.0.join(parent)).unwrap();
        }
        assert!(store.save_theme(pantry_ui::Theme::Nord).is_err());
        assert!(store.load_placement().is_err());
        assert!(
            store
                .save_placement(&crate::placement::Placement {
                    version: 1,
                    monitor: "test".into(),
                    center: [20.0, 30.0],
                })
                .is_err()
        );
        drop(store);
        assert!(delete_shelf(&root.0, "Source").is_err());
        assert!(root.0.join("ing.ovenl.pantry/Source").is_dir());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }

    #[test]
    fn deleting_a_shelf_removes_only_its_private_directory() {
        let root = Directory::new();
        let (work, _) = Store::open(&root.0, "work").unwrap();
        work.save_theme(pantry_ui::Theme::Darcula).unwrap();
        let (other, _) = Store::open(&root.0, "other").unwrap();
        other.save_theme(pantry_ui::Theme::Nord).unwrap();
        drop(work);
        drop(other);
        delete_shelf(&root.0, "work").unwrap();
        assert!(!root.0.join("ing.ovenl.pantry/work").exists());
        assert!(root.0.join("config/shelves/other.toml").exists());
        assert!(delete_shelf(&root.0, "../other").is_err());
    }

    #[test]
    fn failed_theme_save_leaves_contents_and_previous_settings_intact() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "work").unwrap();
        history.insert(vec![note("Unchanged")]).unwrap();
        store.save(&history).unwrap();
        let target = shelf_files::preferences(&store.directory, true).unwrap();
        fs::create_dir(&target).unwrap();
        assert!(store.save_theme(pantry_ui::Theme::Darcula).is_err());
        assert!(target.is_dir());
        assert_eq!(store.load().unwrap().items()[0].title, "Unchanged");
        fs::remove_dir(target).unwrap();
        store.save_theme(pantry_ui::Theme::Darcula).unwrap();
        assert_eq!(store.load_theme().unwrap(), pantry_ui::Theme::Darcula);
    }

    #[test]
    fn placement_round_trips_separately_from_contents_history_and_cleanup() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "position").unwrap();
        assert!(store.load_placement().unwrap().is_none());
        history.insert(vec![note("Keep this jar")]).unwrap();
        store.save(&history).unwrap();
        let manifest = fs::read(root.0.join("ing.ovenl.pantry/position/manifest.json")).unwrap();
        let placement = crate::placement::Placement {
            version: 1,
            monitor: "DP-2".into(),
            center: [814.5, 312.0],
        };
        store.save_placement(&placement).unwrap();
        assert_eq!(store.load_placement().unwrap(), Some(placement.clone()));
        store.collect(history.retained()).unwrap();
        assert_eq!(
            manifest,
            fs::read(root.0.join("ing.ovenl.pantry/position/manifest.json")).unwrap()
        );
        drop(store);
        let (store, mut restored) = Store::open(&root.0, "position").unwrap();
        assert_eq!(store.load_placement().unwrap(), Some(placement));
        assert_eq!(restored.items()[0].title, "Keep this jar");
        assert!(!restored.undo());
        let path = root.0.join("state/position/window.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        }
        fs::write(path, br#"{"version":99,"monitor":"DP-2","center":[0,0]}"#).unwrap();
        assert!(store.load_placement().is_err());
        assert_eq!(store.load().unwrap().items()[0].title, "Keep this jar");
    }
    #[test]
    fn empty_pantry_with_only_placement_is_discoverable_after_quit() {
        let root = Directory::new();
        let (store, _) = Store::open(&root.0, "empty").unwrap();
        store
            .save_placement(&crate::placement::Placement {
                version: 1,
                monitor: "DP-1".into(),
                center: [500.0, 300.0],
            })
            .unwrap();
        drop(store);
        assert_eq!(saved_names(&root.0).unwrap(), ["empty"]);
        let (store, history) = Store::open(&root.0, "empty").unwrap();
        assert!(history.items().is_empty());
        assert_eq!(
            store.load_placement().unwrap().unwrap().center,
            [500.0, 300.0]
        );
    }

    #[test]
    fn empty_created_pantry_is_discoverable_after_quit() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "empty").unwrap();
        assert!(history.items().is_empty());
        drop(store);
        assert_eq!(saved_names(&root.0).unwrap(), ["empty"]);
        delete_shelf(&root.0, "empty").unwrap();
        assert!(saved_names(&root.0).unwrap().is_empty());
    }
    #[test]
    fn failed_placement_commit_preserves_contents_and_can_be_retried() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "position").unwrap();
        history.insert(vec![note("untouched")]).unwrap();
        store.save(&history).unwrap();
        let target = shelf_files::placement(&store.directory, true).unwrap();
        fs::create_dir(&target).unwrap();
        let placement = crate::placement::Placement {
            version: 1,
            monitor: "DP-1".into(),
            center: [500.0, 300.0],
        };
        assert!(store.save_placement(&placement).is_err());
        assert_eq!(store.load().unwrap().items()[0].title, "untouched");
        fs::remove_dir(target).unwrap();
        store.save_placement(&placement).unwrap();
        assert_eq!(store.load_placement().unwrap(), Some(placement));
    }

    #[cfg(windows)]
    #[test]
    fn data_home_uses_local_app_data() {
        let expected = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        assert!(expected.is_absolute());
        assert_eq!(data_home().unwrap(), expected);
    }

    #[cfg(not(windows))]
    #[test]
    fn data_home_follows_xdg_and_ignores_relative_values() {
        assert_eq!(
            resolve_home(Some("/custom".into()), None).unwrap(),
            PathBuf::from("/custom")
        );
        assert_eq!(
            resolve_home(Some("relative".into()), Some("/home/test".into())).unwrap(),
            PathBuf::from("/home/test/.local/share")
        );
        assert!(resolve_home(None, Some("relative".into())).is_err());
    }
    #[test]
    fn jpeg_and_webp_restart_preserve_the_encoded_bytes_and_preview() {
        for (mime, suffix, format) in [
            ("image/jpeg", "jpg", image::ImageFormat::Jpeg),
            ("image/webp", "webp", image::ImageFormat::WebP),
        ] {
            let root = Directory::new();
            let mut encoded = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(3, 2, image::Rgb([180, 30, 60]))
                .write_to(&mut encoded, format)
                .unwrap();
            let jpeg = encoded.into_inner();
            let content = pantry_transfer::decode(mime, &jpeg).unwrap().remove(0);
            let (store, mut history) = Store::open(&root.0, "jpeg").unwrap();
            history.insert(vec![Item::new(content.clone())]).unwrap();
            let id = history.items()[0].id;
            store.save(&history).unwrap();
            assert_eq!(
                fs::read(store.objects.join(blob_name(id, suffix))).unwrap(),
                jpeg
            );
            drop(store);
            let (_, loaded) = Store::open(&root.0, "jpeg").unwrap();
            assert_eq!(loaded.items()[0].id, id);
            assert_eq!(loaded.items()[0].content, content);
            assert!(crate::preview::thumbnail(&loaded.items()[0].content).is_some());
            assert_eq!(
                pantry_transfer::Offer::from_content(&loaded.items()[0].content)
                    .unwrap()
                    .bytes_for(mime)
                    .unwrap()
                    .as_ref(),
                jpeg
            );
        }
    }

    #[test]
    fn jpeg_xl_payload_survives_restart_and_is_retained_for_undo() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "main").unwrap();
        let content = Content::Jxl(bytes.as_slice().into());
        let item = Item::new(content.clone());
        let id = item.id;
        let blob = store.objects.join(blob_name(id, "jxl"));
        history.insert(vec![item]).unwrap();
        store.save(&history).unwrap();
        assert_eq!(fs::read(&blob).unwrap(), bytes);
        drop(store);

        let (store, mut loaded) = Store::open(&root.0, "main").unwrap();
        assert_eq!(loaded.items()[0].id, id);
        assert_eq!(loaded.items()[0].content, content);
        assert!(loaded.remove(id));
        store.save(&loaded).unwrap();
        assert!(blob.exists());
        assert!(loaded.undo());
        assert_eq!(loaded.items()[0].id, id);
        assert!(loaded.redo());
        store.save(&loaded).unwrap();
        drop(store);

        let (_, restarted) = Store::open(&root.0, "main").unwrap();
        assert!(restarted.items().is_empty());
        assert!(!blob.exists());
    }

    #[test]
    fn avif_bytes_survive_restart_and_are_collected_after_undo_expires() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/avif-alpha-rotated.avif");
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "main").unwrap();
        let content = pantry_transfer::decode(pantry_transfer::MIME_AVIF, bytes)
            .unwrap()
            .remove(0);
        let item = Item::new(content.clone());
        let id = item.id;
        let blob = store.objects.join(blob_name(id, "avif"));
        history.insert(vec![item]).unwrap();
        store.save(&history).unwrap();
        assert_eq!(fs::read(&blob).unwrap(), bytes);
        drop(store);

        let (store, mut loaded) = Store::open(&root.0, "main").unwrap();
        assert_eq!(loaded.items()[0].id, id);
        assert_eq!(loaded.items()[0].content, content);
        assert!(loaded.remove(id));
        store.save(&loaded).unwrap();
        assert!(blob.exists());
        assert!(loaded.undo());
        assert_eq!(loaded.items()[0].content, content);
        assert!(loaded.redo());
        store.save(&loaded).unwrap();
        drop(store);

        let (_, restarted) = Store::open(&root.0, "main").unwrap();
        assert!(restarted.items().is_empty());
        assert!(!blob.exists());
    }

    #[test]
    fn restart_preserves_bytes_order_ids_and_missing_nonunicode_references() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "main").unwrap();
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let png = encoded.into_inner();
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            root.0
                .join(std::ffi::OsString::from_vec(b"absent-\xff.png".to_vec()))
        };
        #[cfg(not(unix))]
        let path = root.0.join("absent.png");
        history
            .insert(vec![
                note("  rgb(1 2 3)\r\n\t"),
                note(" https://example.org/\n"),
                Item::new(Content::Png(png.clone().into())),
                Item::new(Content::Reference {
                    path: path.clone(),
                    directory: false,
                }),
            ])
            .unwrap();
        history.reorder(history.items()[0].id, 3);
        store.save(&history).unwrap();
        let ids: Vec<_> = history.items().iter().map(|i| i.id).collect();
        drop(store);
        let (_, mut loaded) = Store::open(&root.0, "main").unwrap();
        assert_eq!(loaded.items().iter().map(|i| i.id).collect::<Vec<_>>(), ids);
        assert!(
            matches!(&loaded.items()[0].content, Content::Link(t) if t.as_ref()==" https://example.org/\n")
        );
        assert!(matches!(&loaded.items()[1].content, Content::Png(b) if b.as_ref()==png));
        assert!(matches!(&loaded.items()[2].content, Content::Reference { path:p,.. } if p==&path));
        assert!(
            matches!(&loaded.items()[3].content, Content::Text(t) if t.as_ref()=="  rgb(1 2 3)\r\n\t")
        );
        assert!(!loaded.undo());
    }
    #[test]
    fn interrupted_save_recovers_last_manifest_and_collects_only_owned_orphans() {
        let root = Directory::new();
        let (store, mut history) = Store::open(&root.0, "main").unwrap();
        history.insert(vec![note("committed")]).unwrap();
        store.save(&history).unwrap();
        let committed = fs::read(store.directory.join("manifest.json")).unwrap();
        history.insert(vec![note("uncommitted")]).unwrap();
        assert!(
            store
                .save_at(&history, || Err("simulated crash before rename".into()))
                .is_err()
        );
        assert_eq!(
            fs::read(store.directory.join("manifest.json")).unwrap(),
            committed
        );
        assert_eq!(fs::read_dir(&store.objects).unwrap().count(), 2);
        let original = store.objects.join("original.txt");
        fs::write(&original, b"untouched").unwrap();
        drop(store);
        let (store, loaded) = Store::open(&root.0, "main").unwrap();
        assert_eq!(loaded.items().len(), 1);
        assert_eq!(loaded.items()[0].title, "committed");
        assert_eq!(fs::read_dir(&store.objects).unwrap().count(), 2);
        assert_eq!(fs::read(original).unwrap(), b"untouched");
        assert!(!fs::read_dir(&store.directory).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".tmp-")
        }));
    }
    #[test]
    fn deleted_payload_is_retained_for_undo_then_reclaimed_on_redo_invalidation_or_restart() {
        let root = Directory::new();
        let (store, mut h) = Store::open(&root.0, "main").unwrap();
        h.insert(vec![note("retain")]).unwrap();
        let id = h.items()[0].id;
        store.save(&h).unwrap();
        h.remove(id);
        store.save(&h).unwrap();
        let blob = store.objects.join(blob_name(id, "txt"));
        assert!(blob.exists());
        h.undo();
        store.save(&h).unwrap();
        assert_eq!(h.items()[0].id, id);
        h.undo();
        store.save(&h).unwrap();
        assert!(blob.exists());
        h.insert(vec![note("branch")]).unwrap();
        store.save(&h).unwrap();
        assert!(!blob.exists());
        let id = h.items()[0].id;
        h.remove(id);
        store.save(&h).unwrap();
        let blob = store.objects.join(blob_name(id, "txt"));
        assert!(blob.exists());
        drop(store);
        let (_, loaded) = Store::open(&root.0, "main").unwrap();
        assert!(loaded.items().is_empty());
        assert!(!blob.exists());
    }
    #[test]
    fn invalid_or_future_manifest_and_missing_blob_fail_without_cleanup_or_overwrite() {
        for manifest in [b"{broken".as_slice(), b"{\"version\":999,\"items\":[]}"] {
            let root = Directory::new();
            let (store, _) = Store::open(&root.0, "main").unwrap();
            write_new(&store.directory.join("manifest.json"), manifest).unwrap();
            let orphan = store.objects.join(blob_name(Uuid::new_v4(), "png"));
            write_new(&orphan, b"keep").unwrap();
            drop(store);
            assert!(Store::open(&root.0, "main").is_err());
            assert_eq!(
                fs::read(root.0.join("ing.ovenl.pantry/main/manifest.json")).unwrap(),
                manifest
            );
            assert!(orphan.exists());
        }
        let root = Directory::new();
        let (store, mut h) = Store::open(&root.0, "main").unwrap();
        h.insert(vec![note("missing")]).unwrap();
        store.save(&h).unwrap();
        fs::remove_file(store.objects.join(blob_name(h.items()[0].id, "txt"))).unwrap();
        drop(store);
        assert!(Store::open(&root.0, "main").is_err());
    }
    #[test]
    fn disk_lock_prevents_two_runtime_sessions_from_writing_the_same_pantry() {
        let root = Directory::new();
        let (first, _) = Store::open(&root.0, "main").unwrap();
        assert!(Store::open(&root.0, "main").is_err());
        assert!(Store::open(&root.0, "work").is_ok());
        drop(first);
        assert!(Store::open(&root.0, "main").is_ok());
    }
    #[cfg(unix)]
    #[test]
    fn storage_is_private_and_never_follows_or_collects_symlinks() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let root = Directory::new();
        let (store, mut h) = Store::open(&root.0, "main").unwrap();
        h.insert(vec![note("private")]).unwrap();
        store.save(&h).unwrap();
        assert_eq!(
            fs::metadata(&store.directory).unwrap().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(store.directory.join("manifest.json"))
                .unwrap()
                .mode()
                & 0o777,
            0o600
        );
        let original = root.0.join("original");
        write_new(&original, b"source").unwrap();
        let link = store.objects.join(blob_name(Uuid::new_v4(), "txt"));
        symlink(&original, &link).unwrap();
        store.collect(h.items().iter()).unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(&original).unwrap(), b"source");
        assert!(read_bounded(&link, 100).is_err());
        drop(store);
        symlink(&root.0, root.0.join("ing.ovenl.pantry/unsafe")).unwrap();
        assert!(Store::open(&root.0, "unsafe").is_err());
    }
}
