//! Windows-specific shell and per-user integration.
#![cfg(windows)]

pub mod dialog;
pub mod notice;
pub use ovenling_windows::registry;
pub mod surface;
pub mod tray;
pub use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

pub use ovenling_windows::session_id;
use std::{io, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::Storage::FileSystem::MoveFileW;

/// MoveFileW fails if another process already created the destination.
pub fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        units.push(0);
        Ok(units)
    }
    let from = wide(from)?;
    let to = wide(to)?;
    // SAFETY: both paths are NUL-terminated UTF-16 and outlive the call.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn local_path(variable: &str) -> Result<std::path::PathBuf, String> {
    std::env::var_os(variable)
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| format!("Set an absolute {variable} for Pantry."))
}

/// Keep a shelf handle alive while its draft is open. The default sharing
/// flags allow renames and deletes, but prevent reuse of the original ID.
pub fn open_directory(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a real directory.",
        ));
    }
    Ok(directory)
}

pub fn directory_id(path: &Path) -> io::Result<(u64, [u8; 16])> {
    file_id(&open_directory(path)?)
}

pub fn file_id(directory: &std::fs::File) -> io::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_ID_INFO::default();
    // SAFETY: directory owns the handle and FileIdInfo writes exactly FILE_ID_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            directory.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}
