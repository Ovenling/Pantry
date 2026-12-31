//! Settings drafts, source resolution, conflict handling and scope-level results.

use crate::{
    config::{self, Changes, Fields, GlobalConfig, Setting},
    settings_data::{self, ShelfOverrides},
    storage,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub enum ShelfAction {
    Add(String),
    Rename { name: String, new_name: String },
    Delete(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Application,
    Global,
    Shelf(String),
}

impl Scope {
    pub fn label(&self) -> &str {
        match self {
            Self::Application => "Application Settings",
            Self::Global => "Shelf Defaults",
            Self::Shelf(name) => name,
        }
    }
    pub fn keys(&self) -> &[&str] {
        match self {
            Self::Application => &config::APPLICATION_KEYS,
            Self::Global => &config::SHELF_DEFAULT_KEYS,
            Self::Shelf(_) => &settings_data::SHELF_KEYS,
        }
    }
}

#[derive(Clone, Debug)]
struct Identity(
    Arc<fs::File>,
    // Windows may stop resolving the old path through a handle after a rename.
    // Retain both the handle (to prevent ID reuse) and the ID captured at open.
    #[cfg(windows)] (u64, [u8; 16]),
);

#[cfg(windows)]
impl Identity {
    fn open(path: &Path) -> Result<Self, String> {
        let file = pantry_windows::open_directory(path).map_err(|error| error.to_string())?;
        let id = pantry_windows::file_id(&file).map_err(|error| error.to_string())?;
        Ok(Self(Arc::new(file), id))
    }

    fn matches(&self, path: &Path) -> bool {
        pantry_windows::directory_id(path).is_ok_and(|current| self.1 == current)
    }
}

#[cfg(unix)]
impl Identity {
    fn open(path: &Path) -> Result<Self, String> {
        let file = {
            use rustix::fs::{Mode, OFlags, open};
            fs::File::from(
                open(
                    path,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )
                .map_err(|error| format!("{}: {error}", path.display()))?,
            )
        };
        storage::check_private(&file.metadata().map_err(|error| error.to_string())?)?;
        Ok(Self(Arc::new(file)))
    }

    fn matches(&self, path: &Path) -> bool {
        let Ok(current) = fs::symlink_metadata(path) else {
            return false;
        };
        if !current.is_dir() {
            return false;
        }
        let Ok(original) = self.0.metadata() else {
            return false;
        };
        use std::os::unix::fs::MetadataExt;
        original.dev() == current.dev() && original.ino() == current.ino()
    }
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub current: Option<String>,
    pub proposed: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub baseline: Fields,
    pub edits: Changes,
    pub conflicts: BTreeMap<String, Conflict>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub deleted: bool,
    identity: Option<Identity>,
    persistence_failed: bool,
}

impl Draft {
    pub fn dirty(&self) -> bool {
        !self.edits.is_empty()
    }

    pub fn desired(&self) -> Fields {
        let mut fields = self.baseline.clone();
        for (key, value) in &self.edits {
            if let Some(value) = value {
                fields.insert(key.clone(), value.clone());
            } else {
                fields.remove(key);
            }
        }
        fields
    }

    fn rebase(&mut self, current: Fields) {
        let previous = std::mem::replace(&mut self.baseline, current.clone());
        self.conflicts.clear();
        for (key, proposed) in self.edits.clone() {
            let old = previous.get(&key).cloned();
            let now = current.get(&key).cloned();
            if equivalent(&key, &proposed, &now) && !self.persistence_failed {
                self.edits.remove(&key);
            } else if !equivalent(&key, &old, &now) {
                if !equivalent(&key, &proposed, &now) {
                    self.conflicts.insert(
                        key.clone(),
                        Conflict {
                            current: now,
                            proposed,
                        },
                    );
                }
                if let Some(old) = old {
                    self.baseline.insert(key, old);
                } else {
                    self.baseline.remove(&key);
                }
            }
        }
        self.error = None;
    }

    fn saved(&mut self, fields: Fields) {
        self.baseline = fields;
        self.edits.clear();
        self.conflicts.clear();
        self.error = None;
        self.persistence_failed = false;
        self.notice = Some("Saved".into());
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedField {
    pub value: String,
    pub source: String,
    pub unsaved: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ApplyReport {
    pub saved: Vec<Scope>,
    pub failures: Vec<(Scope, String)>,
    pub restart_required: bool,
}

#[derive(Clone, Debug)]
pub struct SettingsModel {
    pub config_directory: PathBuf,
    pub data_home: PathBuf,
    pub scopes: BTreeMap<Scope, Draft>,
    pub selected: Scope,
    pub discovery_error: Option<String>,
    managed: Result<Fields, String>,
    named: Result<(config::Pantries, config::Pantries), String>,
}

impl SettingsModel {
    pub fn new(config_directory: PathBuf, data_home: PathBuf) -> Self {
        let mut model = Self {
            config_directory,
            data_home,
            scopes: BTreeMap::new(),
            selected: Scope::Global,
            discovery_error: None,
            managed: Ok(Fields::new()),
            named: Ok(Default::default()),
        };
        model.refresh();
        model
    }

    pub fn dirty(&self) -> bool {
        self.scopes.values().any(Draft::dirty)
    }

    /// Immediate shelf actions run on the Settings worker, separate from Apply.
    pub fn manage_shelf(&mut self, action: ShelfAction) -> Result<(), String> {
        if let ShelfAction::Add(name) = action {
            crate::resident::validate_name(&name)?;
            let warning = storage::create_shelf(&self.data_home, &name)?;
            self.refresh();
            self.selected = Scope::Shelf(name);
            return warning.map_or(Ok(()), |warning| {
                Err(format!(
                    "Shelf was created, but durability could not be confirmed: {warning}"
                ))
            });
        }
        let (name, target) = match &action {
            ShelfAction::Rename { name, new_name } => (name, Some(new_name)),
            ShelfAction::Delete(name) => (name, None),
            ShelfAction::Add(_) => unreachable!(),
        };
        if name == "Main Shelf" {
            return Err("The main shelf cannot be renamed or deleted.".into());
        }
        crate::resident::validate_name(name)?;
        if let Some(target) = target {
            crate::resident::validate_name(target)?;
            if fs::symlink_metadata(self.data_home.join(crate::APP_DIRECTORY).join(target)).is_ok()
            {
                return Err("A shelf with that name already exists.".into());
            }
        }
        let scope = Scope::Shelf(name.clone());
        let draft = self.scopes.get(&scope).ok_or("Shelf no longer exists.")?;
        let identity = draft
            .identity
            .as_ref()
            .ok_or("Shelf identity is unavailable; refresh Settings.")?
            .clone();
        let directory = self.data_home.join(crate::APP_DIRECTORY).join(name);
        if draft.deleted || !identity.matches(&directory) {
            return Err(
                "This shelf was deleted or replaced. Its replacement was left unchanged.".into(),
            );
        }
        let paused = crate::settings_shelves::pause(&self.data_home, name)?;
        let result =
            storage::mutate_shelf(&self.data_home, name, target.map(String::as_str), || {
                if identity.matches(&directory) {
                    Ok(())
                } else {
                    Err(
                        "This shelf was deleted or replaced. Its replacement was left unchanged."
                            .into(),
                    )
                }
            });
        let warning = match result {
            Ok(warning) => warning,
            Err(error) => {
                if let Some(paused) = paused {
                    if identity.matches(&directory) {
                        let _ = paused.resume(name);
                    } else {
                        // Do not start a same-name replacement after a stale action failed.
                        paused.discard();
                    }
                }
                return Err(error);
            }
        };
        if let Some(target) = target {
            let renamed = Scope::Shelf(target.clone());
            if let Some(draft) = self.scopes.remove(&scope) {
                self.scopes.insert(renamed.clone(), draft);
            }
            // Selecting the action result also keeps a context-menu rename visible.
            self.selected = renamed;
            self.refresh();
            if let Some(paused) = paused {
                paused.resume(target)?;
            }
        } else {
            self.scopes.remove(&scope);
            if self.selected == scope {
                self.selected = Scope::Global;
            }
            self.refresh();
            if let Some(paused) = paused {
                paused.discard();
            }
        }
        warning.map_or(Ok(()), |warning| {
            Err(format!(
                "Shelf was changed, but cleanup or durability needs attention: {warning}"
            ))
        })
    }

    /// Merge a worker's refreshed disk snapshot with edits made since it started.
    /// This performs no filesystem I/O on the UI thread.
    pub fn retain_current_drafts(&mut self, current: &Self) {
        for (scope, previous) in &current.scopes {
            let Some(fresh) = self.scopes.get(scope) else {
                if previous.dirty() {
                    let mut draft = previous.clone();
                    draft.deleted = true;
                    draft.error = None;
                    self.scopes.insert(scope.clone(), draft);
                }
                continue;
            };
            let replaced = match (&previous.identity, &fresh.identity) {
                (Some(previous), Some(fresh)) => !Arc::ptr_eq(&previous.0, &fresh.0),
                _ => false,
            };
            if replaced {
                if previous.dirty() {
                    let mut draft = previous.clone();
                    draft.deleted = true;
                    draft.error = None;
                    self.scopes.insert(scope.clone(), draft);
                }
                continue;
            }
            let mut committed = fresh.baseline.clone();
            for (key, conflict) in &fresh.conflicts {
                if let Some(value) = &conflict.current {
                    committed.insert(key.clone(), value.clone());
                } else {
                    committed.remove(key);
                }
            }
            let mut draft = previous.clone();
            draft.rebase(committed);
            draft.error = fresh.error.clone();
            draft.deleted = fresh.deleted;
            if draft.identity.is_none() {
                draft.identity = fresh.identity.clone();
            }
            self.scopes.insert(scope.clone(), draft);
        }
    }

    pub fn edit(&mut self, scope: &Scope, key: &str, value: Option<String>) -> Result<(), String> {
        if !scope.keys().contains(&key) {
            return Err(format!("Unknown setting in {}: {key}", scope.label()));
        }
        let draft = self
            .scopes
            .get_mut(scope)
            .ok_or("Scope no longer exists.")?;
        if draft.deleted {
            return Err("Shelf deleted; re-create or discard its draft.".into());
        }
        if let Some(error) = &draft.error {
            return Err(error.clone());
        }
        if draft.baseline.get(key) == value.as_ref() {
            draft.edits.remove(key);
        } else {
            draft.edits.insert(key.into(), value);
        }
        draft.conflicts.remove(key);
        draft.notice = None;
        Ok(())
    }

    pub fn refresh(&mut self) {
        self.managed = config::layer_fields_at(&self.config_directory, "config.nix.toml");
        self.named = (|| {
            Ok((
                config::pantry_fields_at(&self.config_directory, "config.nix.toml")?,
                config::pantry_fields_at(&self.config_directory, "config.toml")?,
            ))
        })();
        let names = match storage::saved_names(&self.data_home) {
            Ok(names) => {
                self.discovery_error = None;
                names
            }
            Err(error) => {
                self.discovery_error = Some(error);
                Vec::new()
            }
        };
        let mut scopes: BTreeSet<Scope> = self.scopes.keys().cloned().collect();
        scopes.insert(Scope::Global);
        scopes.insert(Scope::Application);
        scopes.extend(names.into_iter().map(Scope::Shelf));
        for scope in scopes {
            if let Scope::Shelf(name) = &scope {
                let path = self.data_home.join(crate::APP_DIRECTORY).join(name);
                let replaced = self
                    .scopes
                    .get(&scope)
                    .and_then(|draft| draft.identity.as_ref())
                    .is_some_and(|identity| !identity.matches(&path));
                if replaced {
                    if let Some(draft) = self.scopes.get_mut(&scope).filter(|draft| draft.dirty()) {
                        draft.deleted = true;
                        draft.error = None;
                        draft.notice = Some("Shelf deleted".into());
                        continue;
                    }
                    self.scopes.remove(&scope);
                }
                if !path.exists() {
                    if self.scopes.get(&scope).is_some_and(Draft::dirty) {
                        let draft = self.scopes.get_mut(&scope).unwrap();
                        draft.deleted = true;
                        draft.notice = Some("Shelf deleted".into());
                    } else {
                        self.scopes.remove(&scope);
                    }
                    continue;
                }
            }
            let snapshot = self.read_scope(&scope);
            let draft = self.scopes.entry(scope).or_default();
            match snapshot {
                Ok((fields, identity)) => {
                    draft.rebase(fields);
                    if draft.identity.is_none() {
                        draft.identity = identity;
                    }
                    // A deleted draft must never attach itself to a same-name replacement.
                }
                Err(error) => draft.error = Some(error),
            }
        }
        if !self.scopes.contains_key(&self.selected) {
            self.selected = Scope::Global;
        }
    }

    fn read_scope(&self, scope: &Scope) -> Result<(Fields, Option<Identity>), String> {
        match scope {
            Scope::Application | Scope::Global => {
                config::load_from(&self.config_directory)?;
                let mut fields = config::layer_fields_at(&self.config_directory, "config.toml")?;
                fields.retain(|key, _| scope.keys().contains(&key.as_str()));
                Ok((fields, None))
            }
            Scope::Shelf(name) => {
                let path = self.data_home.join(crate::APP_DIRECTORY).join(name);
                let identity = Identity::open(&path)?;
                Ok((shelf_fields(&settings_data::load(&path)?), Some(identity)))
            }
        }
    }

    fn globals(&self) -> Result<GlobalConfig, String> {
        let mut config = GlobalConfig::default();
        for (key, value) in self.managed.as_ref().map_err(Clone::clone)? {
            if key != config::SHORTCUT_KEY {
                Setting::parse(key, value)?.apply(&mut config);
            }
        }
        for scope in [Scope::Application, Scope::Global] {
            let draft = self
                .scopes
                .get(&scope)
                .ok_or_else(|| format!("{} are unavailable.", scope.label()))?;
            if let Some(error) = &draft.error {
                return Err(error.clone());
            }
            for (key, value) in draft.desired() {
                if key != config::SHORTCUT_KEY {
                    Setting::parse(&key, &value)?.apply(&mut config);
                }
            }
        }
        config.view.validate()?;
        config.behavior.validate()?;
        Ok(config)
    }

    pub fn effective(&self, scope: &Scope, key: &str) -> Result<ResolvedField, String> {
        let draft = self.scopes.get(scope).ok_or("Scope no longer exists.")?;
        if let Some(error) = &draft.error {
            return Err(error.clone());
        }
        if let Some(value) = draft.desired().get(key) {
            return Ok(ResolvedField {
                value: value.clone(),
                source: match scope {
                    Scope::Application => "Application override",
                    Scope::Global => "Shelf defaults override",
                    Scope::Shelf(_) => "Shelf override",
                }
                .into(),
                unsaved: draft.edits.contains_key(key),
            });
        }
        self.inherited(scope, key)
    }
    pub fn inherited(&self, scope: &Scope, key: &str) -> Result<ResolvedField, String> {
        let draft = self.scopes.get(scope).ok_or("Scope no longer exists.")?;
        if let Scope::Shelf(name) = scope {
            let (managed, overlay) = self.named.as_ref().map_err(Clone::clone)?;
            for (pantries, source) in [
                (overlay, "Pantry config override"),
                (managed, "Nix-managed"),
            ] {
                if let Some(value) = pantries.get(name).and_then(|fields| fields.get(key)) {
                    return Ok(ResolvedField {
                        value: value.clone(),
                        source: source.into(),
                        unsaved: draft.edits.contains_key(key),
                    });
                }
            }
            if key == config::SHELF_TOGGLE {
                let mut field = if name == "Main Shelf" {
                    self.effective(&Scope::Application, config::SHORTCUT_KEY)?
                } else {
                    ResolvedField {
                        value: "[]".into(),
                        source: "Built-in".into(),
                        unsaved: false,
                    }
                };
                field.unsaved |= draft.edits.contains_key(key);
                return Ok(field);
            }
            let mut resolved = self.effective(&Scope::Global, key)?;
            resolved.source = format!("Shelf defaults → {}", resolved.source);
            resolved.unsaved |= draft.edits.contains_key(key);
            return Ok(resolved);
        }
        let managed = self.managed.as_ref().map_err(Clone::clone)?;
        Ok(ResolvedField {
            value: managed
                .get(key)
                .cloned()
                .unwrap_or_else(|| GlobalConfig::default().field(key)),
            source: if managed.contains_key(key) {
                "Nix-managed"
            } else {
                "Built-in"
            }
            .into(),
            unsaved: draft.edits.contains_key(key),
        })
    }

    // The live listener keeps the last applied keys while this draft is open.
    pub fn registered_shortcuts(&self) -> Result<Vec<ovenling_hotkeys::KeyChord>, String> {
        let managed = self.managed.as_ref().map_err(Clone::clone)?;
        let field = self.scopes[&Scope::Application]
            .baseline
            .get(config::SHORTCUT_KEY)
            .or_else(|| managed.get(config::SHORTCUT_KEY))
            .cloned()
            .unwrap_or_else(|| GlobalConfig::default().field(config::SHORTCUT_KEY));
        let mut keys = config::decode_keys(&field)?;
        for (scope, draft) in &self.scopes {
            let Scope::Shelf(name) = scope else { continue };
            let configured = self.named.as_ref().ok().and_then(|(managed, user)| {
                [user, managed]
                    .into_iter()
                    .find_map(|m| m.get(name)?.get(config::SHELF_TOGGLE))
            });
            if let Some(value) = draft.baseline.get(config::SHELF_TOGGLE).or(configured)
                && let Ok(others) = config::decode_keys(value)
            {
                keys.extend(others);
            }
        }
        Ok(keys)
    }

    pub fn validation_error(&self) -> Option<String> {
        for (scope, draft) in &self.scopes {
            if !draft.dirty() || draft.deleted {
                continue;
            }
            for (key, value) in &draft.edits {
                if let Some(value) = value
                    && let Err(error) = if key == config::SHELF_TOGGLE {
                        config::validate_toggle(value)
                    } else if key == config::SHORTCUT_KEY {
                        config::decode_keys(value).map(|_| ())
                    } else {
                        Setting::parse(key, value).map(|_| ())
                    }
                {
                    return Some(format!("{}: {error}", scope.label()));
                }
            }
            if *scope == Scope::Global
                && draft.error.is_none()
                && let Err(error) = self.globals()
            {
                return Some(error);
            }
        }
        None
    }

    pub fn constrained_mode(&self, scope: &Scope) -> Result<String, String> {
        let preferred = self.effective(scope, "view.mode")?;
        let mut config = self.globals()?;
        Setting::parse("view.mode", &preferred.value)?.apply(&mut config);
        for key in ["view.allow_rows", "view.allow_squares"] {
            Setting::parse(key, &self.effective(scope, key)?.value)?.apply(&mut config);
        }
        config.behavior.validate()?;
        let mode = config.behavior.constrain_mode(config.view.mode);
        Ok(if mode == pantry_ui::ViewMode::Rows {
            "rows"
        } else {
            "squares"
        }
        .into())
    }

    pub fn resolve_conflict(
        &mut self,
        scope: &Scope,
        key: &str,
        keep_mine: bool,
    ) -> Result<(), String> {
        let draft = self
            .scopes
            .get_mut(scope)
            .ok_or("Scope no longer exists.")?;
        let conflict = draft
            .conflicts
            .remove(key)
            .ok_or("Conflict no longer exists.")?;
        if let Some(value) = conflict.current {
            draft.baseline.insert(key.into(), value);
        } else {
            draft.baseline.remove(key);
        }
        if !keep_mine {
            draft.edits.remove(key);
        }
        Ok(())
    }

    pub fn discard(&mut self) {
        self.scopes.clear();
        self.refresh();
    }

    pub fn discard_scope(&mut self, scope: &Scope) {
        self.scopes.remove(scope);
        self.refresh();
    }

    pub fn apply(&mut self) -> Result<ApplyReport, String> {
        self.refresh();
        if let Some(error) = self.validation_error() {
            return Err(error);
        }
        let dirty: Vec<_> = self
            .scopes
            .iter()
            .filter(|(_, draft)| draft.dirty())
            .map(|(scope, _)| scope.clone())
            .collect();
        let mut report = ApplyReport::default();
        for scope in dirty {
            let draft = &self.scopes[&scope];
            let error = if draft.deleted {
                Some("Shelf deleted; re-create or discard its draft.".into())
            } else if !draft.conflicts.is_empty() {
                Some("Resolve field conflicts before applying this scope.".into())
            } else {
                draft.error.clone()
            };
            if let Some(error) = error {
                report.failures.push((scope, error));
                continue;
            }
            let renderer_edited = scope == Scope::Global && draft.edits.contains_key("renderer");
            match self.commit_scope(&scope) {
                Ok(fields) => {
                    self.scopes.get_mut(&scope).unwrap().saved(fields);
                    report.restart_required |= renderer_edited;
                    report.saved.push(scope);
                }
                Err(error) => {
                    let draft = self.scopes.get_mut(&scope).unwrap();
                    draft.persistence_failed = draft.conflicts.is_empty();
                    draft.notice = Some(error.clone());
                    report.failures.push((scope, error));
                }
            }
        }
        Ok(report)
    }

    fn commit_scope(&mut self, scope: &Scope) -> Result<Fields, String> {
        match scope {
            Scope::Application | Scope::Global => {
                fs::create_dir_all(&self.config_directory).map_err(|error| error.to_string())?;
                let directory = self.config_directory.clone();
                settings_data::with_lock(&directory, || {
                    let mut current = config::layer_fields_at(&directory, "config.toml")?;
                    current.retain(|key, _| scope.keys().contains(&key.as_str()));
                    let draft = self.scopes.get_mut(scope).unwrap();
                    draft.rebase(current);
                    if !draft.conflicts.is_empty() {
                        return Err("Resolve field conflicts before applying this scope.".into());
                    }
                    config::patch_unlocked_at(&directory, &draft.edits)?;
                    let mut saved = config::layer_fields_at(&directory, "config.toml")?;
                    saved.retain(|key, _| scope.keys().contains(&key.as_str()));
                    Ok(saved)
                })
            }
            Scope::Shelf(name) => {
                let directory = self.data_home.join(crate::APP_DIRECTORY).join(name);
                let draft = self.scopes.get_mut(scope).unwrap();
                let saved = settings_data::update(&directory, |saved| {
                    if !draft
                        .identity
                        .as_ref()
                        .is_some_and(|identity| identity.matches(&directory))
                    {
                        draft.deleted = true;
                        return Err(
                            "Shelf deleted or its name was reused; draft was not applied.".into(),
                        );
                    }
                    draft.rebase(shelf_fields(saved));
                    if !draft.conflicts.is_empty() {
                        return Err("Resolve field conflicts before applying this scope.".into());
                    }
                    for (key, value) in &draft.edits {
                        saved.set(key, value.as_deref())?;
                    }
                    Ok(())
                })?;
                Ok(shelf_fields(&saved))
            }
        }
    }

    /// The caller must first obtain explicit confirmation of empty-shelf creation.
    pub fn recreate(&mut self, scope: &Scope) -> Result<(), String> {
        let Scope::Shelf(name) = scope else {
            return Err("Only a deleted shelf can be re-created.".into());
        };
        storage::private_directory(&self.data_home.join(crate::APP_DIRECTORY))?;
        let root = self.data_home.join(crate::APP_DIRECTORY);
        let target = root.join(name);
        let draft = self
            .scopes
            .get(scope)
            .ok_or("Deleted draft is unavailable.")?;
        if !draft.deleted {
            return Err("This shelf has not been deleted.".into());
        }
        if fs::symlink_metadata(&target).is_ok() {
            return Err(
                "This shelf name has been reused. The replacement was left unchanged.".into(),
            );
        }
        let mut overrides = ShelfOverrides::default();
        for (key, value) in draft.desired() {
            overrides.set(&key, Some(&value))?;
        }
        if let Some(warning) =
            storage::create_with_settings(&self.data_home, name, Some(&overrides))?
        {
            return Err(format!(
                "Shelf was created but durability could not be confirmed: {warning}"
            ));
        }
        self.scopes.remove(scope);
        self.refresh();
        Ok(())
    }
}

fn equivalent(key: &str, left: &Option<String>, right: &Option<String>) -> bool {
    let canonical = |value: &Option<String>| {
        value.as_ref().map(|value| {
            Setting::parse(key, value)
                .map(Setting::text)
                .unwrap_or_else(|_| value.clone())
        })
    };
    canonical(left) == canonical(right)
}

fn shelf_fields(saved: &ShelfOverrides) -> Fields {
    settings_data::SHELF_KEYS
        .into_iter()
        .filter_map(|key| saved.get(key).map(|value| (key.into(), value)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config, settings_data,
        storage::{Store, tests::Directory},
    };
    use std::fs;

    fn model(shelves: &[&str]) -> (Directory, SettingsModel) {
        let root = Directory::new();
        let config = root.0.join("config");
        fs::create_dir(&config).unwrap();
        for name in shelves {
            let (store, _) = Store::open(&root.0, name).unwrap();
            drop(store);
        }
        let model = SettingsModel::new(config, root.0.clone());
        (root, model)
    }

    #[test]
    fn shelf_bindings_and_shakes_apply_restore_and_share() {
        let (root, mut settings) = model(&["One", "Two"]);
        let scope = Scope::Shelf("One".into());
        let key = config::SHELF_TOGGLE;
        for label in ["One", "Two"] {
            settings
                .edit(
                    &Scope::Shelf(label.into()),
                    key,
                    Some(r#"["Ctrl+Alt+O"]"#.into()),
                )
                .unwrap();
        }
        assert!(settings.apply().unwrap().failures.is_empty());
        settings.refresh();
        assert_eq!(
            settings.effective(&scope, key).unwrap().value,
            r#"["Ctrl+Alt+O"]"#
        );
        assert!(
            settings
                .registered_shortcuts()
                .unwrap()
                .contains(&"Ctrl+Alt+O".parse().unwrap())
        );
        settings
            .edit(&scope, key, Some(r#"["Alt+Shift+Shake"]"#.into()))
            .unwrap();
        assert!(settings.apply().unwrap().failures.is_empty());
        let saved = storage::shelf_overrides(&root.0, "One").unwrap();
        assert_eq!(saved.toggle.unwrap(), ["Alt+Shift+Shake"]);
        settings.edit(&scope, key, None).unwrap();
        assert!(settings.apply().unwrap().failures.is_empty());
        assert_eq!(settings.effective(&scope, key).unwrap().value, "[]");
    }

    #[test]
    fn duplicate_preference_inherits_overrides_and_refreshes_without_freezing_shelves() {
        let (root, mut model) = model(&["Work", "Other"]);
        let key = "imports.avoid_duplicates";
        let work = Scope::Shelf("Work".into());
        let other = Scope::Shelf("Other".into());
        assert_eq!(model.effective(&work, key).unwrap().value, "false");
        fs::write(
            root.0.join("config/config.nix.toml"),
            "[imports]\navoid_duplicates = true\n[pantries.Work]\navoid_duplicates = false\n",
        )
        .unwrap();
        model.refresh();
        assert_eq!(model.effective(&work, key).unwrap().value, "false");
        assert_eq!(model.effective(&work, key).unwrap().source, "Nix-managed");
        assert_eq!(model.effective(&other, key).unwrap().value, "true");
        model.edit(&work, key, Some("true".into())).unwrap();
        let report = model.apply().unwrap();
        assert!(report.failures.is_empty());
        assert_eq!(report.saved.as_slice(), std::slice::from_ref(&work));
        assert!(!report.restart_required);
        assert_eq!(
            model.effective(&work, key).unwrap().source,
            "Shelf override"
        );
        model.edit(&work, key, None).unwrap();
        assert_eq!(model.effective(&work, key).unwrap().value, "false");
        assert!(model.apply().unwrap().failures.is_empty());
        assert_eq!(
            settings_data::load(&root.0.join("ing.ovenl.pantry/Work"))
                .unwrap()
                .get(key),
            None
        );
        fs::write(
            root.0.join("config/config.nix.toml"),
            "[imports]\navoid_duplicates = false\n[pantries.Work]\navoid_duplicates = true\n",
        )
        .unwrap();
        model.refresh();
        assert_eq!(model.effective(&work, key).unwrap().value, "true");
        assert_eq!(model.effective(&other, key).unwrap().value, "false");
        model
            .edit(&Scope::Global, key, Some("true".into()))
            .unwrap();
        assert_eq!(model.effective(&other, key).unwrap().value, "true");
        assert!(model.effective(&other, key).unwrap().unsaved);
        assert!(model.apply().unwrap().failures.is_empty());
        assert!(!root.0.join("config/shelves/Other.toml").exists());
    }

    #[test]
    fn named_nix_defaults_have_their_own_source_and_reset_target() {
        let (root, mut model) = model(&["Work", "Other"]);
        fs::write(root.0.join("config/config.nix.toml"),
            "theme = 'nord'\n[view]\nrow_width = 240\n[pantries.Work]\ntheme = 'Dracula'\nmode = 'rows'\nrow_width = 320\nallow_squares = false\n").unwrap();
        model.refresh();
        let work = Scope::Shelf("Work".into());
        assert_eq!(model.effective(&work, "theme").unwrap().value, "dracula");
        assert_eq!(
            model.effective(&work, "theme").unwrap().source,
            "Nix-managed"
        );
        assert_eq!(
            model.effective(&work, "view.row_width").unwrap().value,
            "320"
        );
        assert_eq!(model.constrained_mode(&work).unwrap(), "rows");
        assert_eq!(
            model
                .effective(&Scope::Shelf("Other".into()), "theme")
                .unwrap()
                .value,
            "nord"
        );
        model.edit(&work, "theme", Some("darcula".into())).unwrap();
        assert!(model.apply().unwrap().failures.is_empty());
        model.edit(&work, "theme", None).unwrap();
        assert_eq!(model.effective(&work, "theme").unwrap().value, "dracula");
        assert!(model.apply().unwrap().failures.is_empty());
        assert!(
            settings_data::load(&root.0.join("ing.ovenl.pantry/Work"))
                .unwrap()
                .get("theme")
                .is_none()
        );
    }

    #[test]
    fn application_and_shelf_defaults_apply_disjoint_drafts_to_one_overlay() {
        let (root, mut model) = model(&["work"]);
        let application = model
            .scopes
            .keys()
            .find(|scope| scope.label() == "Application Settings")
            .cloned()
            .expect("application settings scope");
        assert_eq!(model.selected.label(), "Shelf Defaults");
        assert_eq!(
            application.keys(),
            &["integrations.rolling_pin", config::SHORTCUT_KEY]
        );
        assert!(
            model
                .edit(
                    &Scope::Global,
                    "integrations.rolling_pin",
                    Some("true".into())
                )
                .is_err()
        );
        model
            .edit(
                &application,
                "integrations.rolling_pin",
                Some("true".into()),
            )
            .unwrap();
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        assert!(model.validation_error().is_none());
        let report = model.apply().unwrap();
        assert_eq!(report.saved.len(), 2);
        assert!(!model.dirty());
        let saved = config::load_from(&root.0.join("config")).unwrap();
        assert_eq!(saved.field("integrations.rolling_pin"), "true");
        assert_eq!(saved.theme, pantry_ui::Theme::Nord);
        assert!(
            !model.scopes[&Scope::Global]
                .baseline
                .contains_key("integrations.rolling_pin")
        );
        assert!(!model.scopes[&application].baseline.contains_key("theme"));
        assert!(
            model
                .edit(&application, "theme", Some("dracula".into()))
                .is_err()
        );
    }

    #[test]
    fn application_apply_preserves_external_defaults_and_detects_own_conflicts() {
        let (root, mut model) = model(&[]);
        let application = model
            .scopes
            .keys()
            .find(|scope| scope.label() == "Application Settings")
            .cloned()
            .expect("application settings scope");
        let directory = root.0.join("config");
        model
            .edit(
                &application,
                "integrations.rolling_pin",
                Some("true".into()),
            )
            .unwrap();
        fs::write(directory.join("config.toml"), "theme = 'nord'\n").unwrap();
        assert!(model.apply().unwrap().failures.is_empty());
        assert_eq!(
            config::load_from(&directory).unwrap().theme,
            pantry_ui::Theme::Nord
        );
        model
            .edit(&application, "integrations.rolling_pin", None)
            .unwrap();
        config::patch_at(
            &directory,
            &[("integrations.rolling_pin".into(), Some("false".into()))].into(),
        )
        .unwrap();
        let report = model.apply().unwrap();
        assert_eq!(report.failures.len(), 1);
        assert!(
            model.scopes[&application]
                .conflicts
                .contains_key("integrations.rolling_pin")
        );
        assert_eq!(
            config::load_from(&directory)
                .unwrap()
                .field("integrations.rolling_pin"),
            "false"
        );
    }

    #[test]
    fn shelf_actions_create_hidden_rename_contents_and_keep_pending_draft() {
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        let (store, mut history) = storage::Store::open(&root.0, "work").unwrap();
        let item = pantry_core::Item::new(pantry_core::Content::Text("managed payload".into()));
        let item_id = item.id;
        history.insert(vec![item]).unwrap();
        store.save(&history).unwrap();
        store.save_theme(pantry_ui::Theme::Dracula).unwrap();
        drop(store);
        model.refresh();
        let manifest = fs::read(root.0.join("ing.ovenl.pantry/work/manifest.json")).unwrap();
        let settings = fs::read(root.0.join("config/shelves/work.toml")).unwrap();
        model.edit(&work, "theme", Some("nord".into())).unwrap();
        model.selected = work.clone();
        model
            .manage_shelf(ShelfAction::Add("new shelf".into()))
            .unwrap();
        assert!(model.scopes.contains_key(&Scope::Shelf("new shelf".into())));
        assert_eq!(
            storage::Store::open(&root.0, "new shelf")
                .unwrap()
                .1
                .items()
                .len(),
            0
        );
        model
            .manage_shelf(ShelfAction::Rename {
                name: "work".into(),
                new_name: "renamed".into(),
            })
            .unwrap();
        let renamed = Scope::Shelf("renamed".into());
        assert!(!root.0.join("ing.ovenl.pantry/work").exists());
        assert_eq!(
            fs::read(root.0.join("ing.ovenl.pantry/renamed/manifest.json")).unwrap(),
            manifest
        );
        assert_eq!(
            fs::read(root.0.join("config/shelves/renamed.toml")).unwrap(),
            settings
        );
        let (store, history) = storage::Store::open(&root.0, "renamed").unwrap();
        assert_eq!(history.items()[0].id, item_id);
        assert_eq!(history.items()[0].title, "managed payload");
        drop(store);
        assert!(model.scopes[&renamed].dirty());
        assert_eq!(model.effective(&renamed, "theme").unwrap().value, "nord");
        let report = model.apply().unwrap();
        assert!(report.saved.contains(&renamed), "{report:?}");
        model
            .manage_shelf(ShelfAction::Delete("renamed".into()))
            .unwrap();
        assert!(!model.scopes.contains_key(&renamed));
        assert!(!root.0.join("ing.ovenl.pantry/renamed").exists());
        assert!(root.0.join("ing.ovenl.pantry/new shelf").exists());
    }

    #[test]
    fn shelf_actions_reject_invalid_duplicate_main_and_replaced_sources() {
        let (root, mut model) = model(&["Main Shelf", "work", "other"]);
        assert!(model.manage_shelf(ShelfAction::Add("work".into())).is_err());
        assert!(
            model
                .manage_shelf(ShelfAction::Add("../escape".into()))
                .is_err()
        );
        assert!(
            model
                .manage_shelf(ShelfAction::Rename {
                    name: "Main Shelf".into(),
                    new_name: "main".into()
                })
                .is_err()
        );
        assert!(
            model
                .manage_shelf(ShelfAction::Delete("Main Shelf".into()))
                .is_err()
        );
        assert!(
            model
                .manage_shelf(ShelfAction::Rename {
                    name: "work".into(),
                    new_name: "other".into()
                })
                .is_err()
        );
        storage::delete_shelf(&root.0, "work").unwrap();
        let (replacement, _) = storage::Store::open(&root.0, "work").unwrap();
        replacement.save_theme(pantry_ui::Theme::Dracula).unwrap();
        drop(replacement);
        assert!(
            model
                .manage_shelf(ShelfAction::Delete("work".into()))
                .is_err()
        );
        assert!(
            model
                .manage_shelf(ShelfAction::Rename {
                    name: "work".into(),
                    new_name: "renamed".into()
                })
                .is_err()
        );
        assert_eq!(
            settings_data::load(&root.0.join("ing.ovenl.pantry/work"))
                .unwrap()
                .theme,
            Some(pantry_ui::Theme::Dracula)
        );
        assert!(root.0.join("ing.ovenl.pantry/Main Shelf").exists());
        assert!(root.0.join("ing.ovenl.pantry/other").exists());
    }

    #[test]
    fn shelf_action_revalidates_identity_after_waiting_for_settings_lock() {
        use std::sync::mpsc;
        let (root, mut model) = model(&["work"]);
        let directory = root.0.join("ing.ovenl.pantry/work");
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let settings_directory = directory.clone();
        let locker = std::thread::spawn(move || {
            settings_data::with_shelf_lock(&settings_directory, || {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        });
        locked_rx.recv().unwrap();
        let worker =
            std::thread::spawn(move || model.manage_shelf(ShelfAction::Delete("work".into())));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let lock = storage::ShelfLock::open(&directory, "store.lock").unwrap();
            match lock.file.try_lock() {
                Err(std::fs::TryLockError::WouldBlock) => break,
                Ok(()) => drop(lock),
                Err(error) => panic!("unexpected lock error: {error}"),
            }
            assert!(
                std::time::Instant::now() < deadline,
                "mutation did not reach settings lock"
            );
        }
        fs::rename(
            &directory,
            root.0.join("ing.ovenl.pantry/retained-original"),
        )
        .unwrap();
        let (replacement, _) = storage::Store::open(&root.0, "work").unwrap();
        replacement.save_theme(pantry_ui::Theme::Dracula).unwrap();
        drop(replacement);
        release_tx.send(()).unwrap();
        locker.join().unwrap();
        assert!(worker.join().unwrap().is_err());
        assert_eq!(
            settings_data::load(&directory).unwrap().theme,
            Some(pantry_ui::Theme::Dracula)
        );
        assert!(root.0.join("ing.ovenl.pantry/retained-original").exists());
    }

    #[test]
    fn drafts_resolve_pending_globals_and_apply_all_scopes_without_flattening() {
        let (root, mut model) = model(&["work", "personal"]);
        let work = Scope::Shelf("work".into());
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        model
            .edit(&work, "view.square_size", Some("96".into()))
            .unwrap();
        let field = model.effective(&work, "theme").unwrap();
        assert_eq!(field.value, "nord");
        assert!(field.unsaved);
        let report = model.apply().unwrap();
        assert_eq!(report.saved, [Scope::Global, work.clone()]);
        assert!(!model.dirty());
        let saved = settings_data::load(&root.0.join("ing.ovenl.pantry/work")).unwrap();
        assert_eq!(saved.get("theme"), None);
        assert_eq!(saved.get("view.square_size"), Some("96".into()));
        assert_eq!(
            config::load_from(&root.0.join("config")).unwrap().theme,
            pantry_ui::Theme::Nord
        );
    }

    #[test]
    fn unrelated_external_edits_merge_and_same_field_conflicts_need_resolution() {
        let (root, mut model) = model(&[]);
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        config::patch_at(
            &root.0.join("config"),
            &[("view.row_width".into(), Some("240".into()))].into(),
        )
        .unwrap();
        assert_eq!(model.apply().unwrap().saved, [Scope::Global]);
        assert_eq!(
            config::load_from(&root.0.join("config"))
                .unwrap()
                .view
                .row_width,
            240.0
        );
        model
            .edit(&Scope::Global, "theme", Some("dracula".into()))
            .unwrap();
        config::patch_at(
            &root.0.join("config"),
            &[("theme".into(), Some("gruvbox".into()))].into(),
        )
        .unwrap();
        let report = model.apply().unwrap();
        assert!(report.saved.is_empty());
        assert!(model.scopes[&Scope::Global].conflicts.contains_key("theme"));
        assert!(model.dirty());
        model
            .resolve_conflict(&Scope::Global, "theme", true)
            .unwrap();
        // A second external edit invalidates the first overwrite approval.
        config::patch_at(
            &root.0.join("config"),
            &[("theme".into(), Some("darcula".into()))].into(),
        )
        .unwrap();
        assert!(model.apply().unwrap().saved.is_empty());
        model
            .resolve_conflict(&Scope::Global, "theme", false)
            .unwrap();
        assert!(!model.dirty());
        assert_eq!(
            model.effective(&Scope::Global, "theme").unwrap().value,
            "darcula"
        );
    }

    #[test]
    fn equal_numeric_changes_are_not_false_conflicts() {
        let (root, mut model) = model(&[]);
        model
            .edit(&Scope::Global, "view.row_width", Some("240.0".into()))
            .unwrap();
        config::patch_at(
            &root.0.join("config"),
            &[("view.row_width".into(), Some("240".into()))].into(),
        )
        .unwrap();
        model.apply().unwrap();
        assert!(model.scopes[&Scope::Global].conflicts.is_empty());
        assert!(!model.dirty());
    }

    #[test]
    fn invalid_draft_preflight_prevents_every_scope_write() {
        let (root, mut model) = model(&["work"]);
        model
            .edit(&Scope::Global, "view.allow_rows", Some("false".into()))
            .unwrap();
        model
            .edit(&Scope::Global, "view.allow_squares", Some("false".into()))
            .unwrap();
        model
            .edit(&Scope::Shelf("work".into()), "theme", Some("nord".into()))
            .unwrap();
        assert!(model.apply().is_err());
        assert!(!root.0.join("config/config.toml").exists());
        assert!(!root.0.join("config/shelves/work.toml").exists());
        assert!(model.dirty());
    }

    #[test]
    fn failed_scope_keeps_draft_while_other_scopes_save_and_discard_keeps_successes() {
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        model
            .edit(&work, "view.square_size", Some("96".into()))
            .unwrap();
        fs::create_dir_all(root.0.join("config/shelves/work.toml")).unwrap();
        let report = model.apply().unwrap();
        assert_eq!(report.saved, [Scope::Global]);
        assert!(model.scopes[&work].dirty());
        assert!(!model.scopes[&Scope::Global].dirty());
        model.discard();
        assert!(!model.dirty());
        assert_eq!(
            config::load_from(&root.0.join("config")).unwrap().theme,
            pantry_ui::Theme::Nord
        );
    }

    #[test]
    fn ambiguous_save_keeps_draft_and_retry_writes_only_remaining_scope() {
        use settings_data::tests::{SaveStage, with_failure};
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        model
            .edit(&work, "view.square_size", Some("96".into()))
            .unwrap();
        let directory = root.0.join("ing.ovenl.pantry/work");
        let report = with_failure(&directory, SaveStage::AfterSync, || model.apply()).unwrap();
        assert_eq!(report.saved, [Scope::Global]);
        assert_eq!(report.failures.len(), 1);
        assert!(model.scopes[&work].dirty());
        // The replacement exists but the reported error must not silently clear its draft.
        assert_eq!(
            settings_data::load(&directory).unwrap().view.square_size,
            Some(96.0)
        );
        let global = root.0.join("config/config.toml");
        let committed = fs::File::open(&global).unwrap();
        #[cfg(unix)]
        let before = committed.metadata().unwrap();
        #[cfg(windows)]
        let before = committed.metadata().unwrap().modified().unwrap();
        model.refresh();
        assert!(model.scopes[&work].dirty());
        let report = model.apply().unwrap();
        assert_eq!(report.saved, [work]);
        assert!(report.failures.is_empty());
        assert!(!model.dirty());
        #[cfg(windows)]
        assert_eq!(before, fs::metadata(&global).unwrap().modified().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                before.ino(),
                fs::metadata(&global).unwrap().ino(),
                "retry rewrote an already saved scope"
            );
        }
    }

    #[test]
    fn failed_globals_do_not_flatten_pending_defaults_into_successful_shelf() {
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        model
            .edit(&work, "view.square_size", Some("96".into()))
            .unwrap();
        fs::create_dir(root.0.join("config/config.toml")).unwrap();
        let report = model.apply().unwrap();
        assert_eq!(report.saved.as_slice(), std::slice::from_ref(&work));
        assert!(model.scopes[&Scope::Global].dirty());
        assert!(!model.scopes[&work].dirty());
        let saved = settings_data::load(&root.0.join("ing.ovenl.pantry/work")).unwrap();
        assert_eq!(saved.get("theme"), None);
        assert_eq!(saved.get("view.square_size"), Some("96".into()));
    }

    #[test]
    fn deleted_draft_is_retained_and_name_reuse_cannot_receive_it() {
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model.edit(&work, "theme", Some("nord".into())).unwrap();
        crate::storage::delete_shelf(&root.0, "work").unwrap();
        assert!(model.apply().unwrap().saved.is_empty());
        assert!(model.scopes[&work].deleted);
        let (replacement, _) = Store::open(&root.0, "work").unwrap();
        replacement.save_theme(pantry_ui::Theme::Dracula).unwrap();
        drop(replacement);
        assert!(model.recreate(&work).is_err());
        assert!(model.apply().unwrap().saved.is_empty());
        let saved = settings_data::load(&root.0.join("ing.ovenl.pantry/work")).unwrap();
        assert_eq!(saved.get("theme"), Some("dracula".into()));
    }

    #[test]
    #[cfg(unix)]
    fn changed_data_root_cannot_redirect_a_cached_draft_through_a_symlink() {
        let (root, mut model) = model(&["work"]);
        model
            .edit(&Scope::Shelf("work".into()), "theme", Some("nord".into()))
            .unwrap();
        fs::rename(root.0.join(crate::APP_DIRECTORY), root.0.join("relocated")).unwrap();
        std::os::unix::fs::symlink(root.0.join("relocated"), root.0.join(crate::APP_DIRECTORY))
            .unwrap();
        let report = model.apply().unwrap();
        assert!(report.saved.is_empty());
        assert!(model.dirty());
        assert!(!root.0.join("config/shelves/work.toml").exists());
    }

    #[test]
    fn confirmed_recreation_is_empty_and_uses_only_draft_settings() {
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model.edit(&work, "theme", Some("nord".into())).unwrap();
        crate::storage::delete_shelf(&root.0, "work").unwrap();
        model.refresh();
        model.recreate(&work).unwrap();
        let (store, history) = Store::open(&root.0, "work").unwrap();
        assert!(history.items().is_empty());
        assert_eq!(
            store.load_theme_or(pantry_ui::Theme::Plain).unwrap(),
            pantry_ui::Theme::Nord
        );
        assert!(!model.scopes[&work].dirty());
        assert!(!model.scopes[&work].deleted);
    }

    #[test]
    fn disabled_mode_is_presented_as_a_constraint_without_replacing_preference() {
        let (_root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model.edit(&work, "view.mode", Some("rows".into())).unwrap();
        model
            .edit(&Scope::Global, "view.allow_rows", Some("false".into()))
            .unwrap();
        assert_eq!(model.constrained_mode(&work).unwrap(), "squares");
        assert_eq!(model.effective(&work, "view.mode").unwrap().value, "rows");
        model.apply().unwrap();
        model
            .edit(&Scope::Global, "view.allow_rows", Some("true".into()))
            .unwrap();
        assert_eq!(model.constrained_mode(&work).unwrap(), "rows");
    }

    #[test]
    fn worker_refresh_merges_new_edits_against_external_changes_and_retains_conflicts() {
        let (root, mut current) = model(&[]);
        let mut worker = current.clone();
        config::patch_at(
            &root.0.join("config"),
            &[("theme".into(), Some("nord".into()))].into(),
        )
        .unwrap();
        worker.refresh();
        current
            .edit(&Scope::Global, "theme", Some("dracula".into()))
            .unwrap();
        worker.retain_current_drafts(&current);
        let conflict = &worker.scopes[&Scope::Global].conflicts["theme"];
        assert_eq!(conflict.current.as_deref(), Some("nord"));
        assert_eq!(conflict.proposed.as_deref(), Some("dracula"));
        assert!(worker.apply().unwrap().saved.is_empty());
    }

    #[test]
    fn worker_refresh_does_not_resurrect_cancelled_edits_or_attach_new_edits_to_a_replacement() {
        let (root, mut current) = model(&["work"]);
        current
            .edit(&Scope::Global, "theme", Some("nord".into()))
            .unwrap();
        let mut worker = current.clone();
        current.edit(&Scope::Global, "theme", None).unwrap();
        let work = Scope::Shelf("work".into());
        current.edit(&work, "theme", Some("nord".into())).unwrap();
        storage::delete_shelf(&root.0, "work").unwrap();
        let (replacement, _) = Store::open(&root.0, "work").unwrap();
        replacement.save_theme(pantry_ui::Theme::Dracula).unwrap();
        drop(replacement);
        worker.refresh();
        worker.retain_current_drafts(&current);
        assert!(!worker.scopes[&Scope::Global].dirty());
        assert!(worker.scopes[&work].deleted);
        assert!(worker.apply().unwrap().saved.is_empty());
        assert_eq!(
            settings_data::load(&root.0.join("ing.ovenl.pantry/work"))
                .unwrap()
                .theme,
            Some(pantry_ui::Theme::Dracula)
        );
    }

    #[test]
    fn inherited_source_change_is_not_an_override_conflict() {
        let (root, mut model) = model(&["work"]);
        let work = Scope::Shelf("work".into());
        model
            .edit(&work, "view.square_size", Some("96".into()))
            .unwrap();
        fs::write(root.0.join("config/config.nix.toml"), "theme = 'nord'\n").unwrap();
        model.refresh();
        assert_eq!(model.effective(&work, "theme").unwrap().value, "nord");
        assert!(model.scopes[&work].conflicts.is_empty());
        assert_eq!(model.apply().unwrap().saved, [work]);
    }
}
