use super::*;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{PathBuf, Prefix};

const SHARE_READ: u32 = 1;
const SHARE_DELETE: u32 = 4;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const REPARSE_POINT: u32 = 0x400;

fn regular_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.contains([':', '/', '\\'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return false;
    }
    !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|suffix| {
            suffix.chars().count() == 1
                && suffix
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
        })
    })
}

fn pin(path: &Path, directory: bool) -> Result<File, RuntimeError> {
    let mut options = OpenOptions::new();
    options.read(true);
    if directory {
        options
            .share_mode(SHARE_READ)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    } else {
        options
            .share_mode(SHARE_READ | SHARE_DELETE)
            .custom_flags(OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| INVALID)?;
    verify(&file, directory)?;
    Ok(file)
}

fn verify(file: &File, directory: bool) -> Result<(), RuntimeError> {
    let meta = file.metadata().map_err(|_| INVALID)?;
    if meta.file_attributes() & REPARSE_POINT != 0 || meta.is_dir() != directory {
        return Err(INVALID);
    }
    Ok(())
}

pub(super) fn reopen(path: &Path, first: &Handle) -> Result<File, RuntimeError> {
    let absolute = std::path::absolute(path).map_err(|_| INVALID)?;
    if absolute != first.pinned {
        return Err(INVALID);
    }
    for parent in &first.parents {
        verify(parent, true)?;
    }
    let _directory = pin(first.pinned.parent().ok_or(INVALID)?, true)?;
    pin(&first.pinned, false)
}

pub(super) fn open(path: &Path) -> Result<Handle, RuntimeError> {
    if (!path.is_absolute() && path.has_root())
        || path.components().any(|part| match part {
            Component::Prefix(prefix) => {
                !path.is_absolute()
                    || !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            }
            Component::Normal(name) => !regular_name(name),
            Component::ParentDir => true,
            _ => false,
        })
    {
        return Err(INVALID);
    }
    let absolute = std::path::absolute(path).map_err(|_| INVALID)?;
    let mut parts = absolute.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(INVALID);
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || parts.next() != Some(Component::RootDir)
        || absolute.as_os_str().len() > 4096
        || absolute.components().count() > 64
    {
        return Err(INVALID);
    }
    let Some(Component::Normal(name)) = parts.next_back() else {
        return Err(INVALID);
    };
    let mut current = PathBuf::from(prefix.as_os_str());
    current.push("\\");
    let mut parents = vec![pin(&current, true)?];
    for part in parts {
        let Component::Normal(segment) = part else {
            return Err(INVALID);
        };
        if !regular_name(segment) {
            return Err(INVALID);
        }
        current.push(segment);
        parents.push(pin(&current, true)?);
    }
    if !regular_name(name) {
        return Err(INVALID);
    }
    current.push(name);
    Ok(Handle {
        file: pin(&current, false)?,
        parents,
        pinned: current,
    })
}
