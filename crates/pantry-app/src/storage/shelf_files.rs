//! The data directory owns the shelf identity and its locks. Preferences and
//! window position live on potentially different filesystems from that directory.
use super::{
    check_private, io_error, private_directory, private_directory_metadata, rename_exclusive,
    sync_directory,
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Kind {
    Preferences,
    Placement,
}

fn name(directory: &Path) -> Result<&str, String> {
    let name = directory
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Missing shelf name")?;
    crate::resident::validate_name(name)?;
    Ok(name)
}

#[cfg(not(test))]
fn roots(kind: Kind, _directory: &Path) -> Result<PathBuf, String> {
    match kind {
        Kind::Preferences => Ok(crate::config::config_home()?.join(crate::APP_DIRECTORY)),
        #[cfg(windows)]
        Kind::Placement => Ok(super::data_home()?
            .join(crate::APP_DIRECTORY)
            .join(".state")),
        #[cfg(unix)]
        Kind::Placement => std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(".local/state"))
            })
            .map(|p| p.join(crate::APP_DIRECTORY))
            .ok_or_else(|| {
                "Set an absolute XDG_STATE_HOME or HOME to remember shelf placement.".into()
            }),
    }
}

// Every unit-test store has a private home. Never touch a real desktop profile.
#[cfg(test)]
fn roots(kind: Kind, directory: &Path) -> Result<PathBuf, String> {
    let home = directory
        .parent()
        .and_then(Path::parent)
        .ok_or("Missing test home")?;
    Ok(home.join(match kind {
        Kind::Preferences => "config",
        Kind::Placement => "state",
    }))
}

fn path(kind: Kind, directory: &Path, create: bool) -> Result<PathBuf, String> {
    let name = name(directory)?;
    let base = roots(kind, directory)?;
    let (parent, file) = match kind {
        Kind::Preferences => (base.join("shelves"), format!("{name}.toml")),
        Kind::Placement => (base.join(name), "window.json".to_owned()),
    };
    // A config root containing Home Manager symlinks may be readable by
    // others. Keep the actual shelf directories and files private.
    match fs::symlink_metadata(&base) {
        Ok(m) => {
            if !m.is_dir() {
                return Err(format!("{} must be a directory.", base.display()));
            }
            #[cfg(windows)]
            check_private(&m)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.uid() != rustix::process::geteuid().as_raw() || m.mode() & 0o022 != 0 {
                    return Err(format!(
                        "{} must be owned and writable only by you.",
                        base.display()
                    ));
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if !create {
                return Ok(parent.join(file));
            }
            fs::create_dir_all(base.parent().ok_or("Missing parent directory")?)
                .map_err(io_error)?;
            private_directory(&base)?;
        }
        Err(e) => return Err(io_error(e)),
    }
    if create {
        private_directory(&parent)?;
    } else {
        match fs::symlink_metadata(&parent) {
            Ok(_) => {
                private_directory_metadata(&parent)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(parent.join(file))
}

pub(super) fn placement(directory: &Path, create: bool) -> Result<PathBuf, String> {
    path(Kind::Placement, directory, create)
}
pub(crate) fn preferences(directory: &Path, create: bool) -> Result<PathBuf, String> {
    path(Kind::Preferences, directory, create)
}

fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            if !m.is_file() {
                return Err(format!("Expected a regular file at {}", path.display()));
            }
            check_private(&m)?;
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(e)),
    }
}

/// Called under the shelf and data-root locks. Rename files within their own
/// filesystems, then publish the data rename. Roll back if any step fails.
pub(super) fn relocate(
    directory: &Path,
    target: Option<&Path>,
    commit: impl FnOnce() -> Result<(), String>,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let mut moves = Vec::new();
    for kind in [Kind::Preferences, Kind::Placement] {
        let source = path(kind, directory, false)?;
        let present = exists(&source)?;
        let destination = if let Some(new) = target {
            let dst = path(kind, new, present)?;
            if exists(&dst)? {
                return Err(format!("Shelf file already exists at {}.", dst.display()));
            }
            dst
        } else {
            source.with_file_name(format!(".deleting-{}", Uuid::new_v4().simple()))
        };
        if present {
            moves.push((kind, source, destination));
        }
    }
    let mut moved = 0;
    let result = (|| {
        for (_, source, dest) in &moves {
            rename_exclusive(source, dest)?;
            moved += 1;
        }
        commit()
    })();
    if let Err(mut error) = result {
        for (_, source, dest) in moves[..moved].iter().rev() {
            if let Err(e) = rename_exclusive(dest, source) {
                error.push_str(&format!(
                    " Restore {} from {}: {e}",
                    source.display(),
                    dest.display()
                ));
            }
        }
        return Err(error);
    }
    for (kind, source, dest) in moves {
        if target.is_none()
            && let Err(e) = fs::remove_file(&dest)
        {
            warnings.push(format!("Could not remove {}: {e}", dest.display()));
        }
        for parent in [source.parent(), dest.parent()].into_iter().flatten() {
            if let Err(e) = sync_directory(parent) {
                warnings.push(e);
            }
        }
        if matches!(kind, Kind::Placement)
            && let Some(parent) = source.parent()
        {
            // Never remove unrelated files, even when deleting a shelf.
            let _ = fs::remove_dir(parent);
        }
    }
    Ok(())
}
