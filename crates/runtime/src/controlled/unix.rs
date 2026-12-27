use super::*;
use rustix::fs::{Mode, OFlags, open as root_dir, openat};

fn open_file(path: &Path) -> Result<File, RuntimeError> {
    let root = if path.is_absolute() { "/" } else { "." };
    let common = OFlags::CLOEXEC | OFlags::NOFOLLOW;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let directory = common | OFlags::DIRECTORY | OFlags::PATH;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let directory = common | OFlags::DIRECTORY | OFlags::RDONLY;
    let mut current = root_dir(root, directory, Mode::empty()).map_err(|_| INVALID)?;
    let mut components = path.components();
    let Some(Component::Normal(name)) = components.next_back() else {
        return Err(INVALID);
    };
    for component in components {
        match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(part) => {
                current = openat(&current, part, directory, Mode::empty()).map_err(|_| INVALID)?;
            }
            _ => return Err(INVALID),
        }
    }
    let flags = common | OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY;
    let fd = openat(&current, name, flags, Mode::empty()).map_err(|_| INVALID)?;
    Ok(File::from(fd))
}

pub(super) fn open(path: &Path) -> Result<Handle, RuntimeError> {
    Ok(Handle {
        file: open_file(path)?,
    })
}
