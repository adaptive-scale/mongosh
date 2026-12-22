//! Atomic persistence for shell-owned state files.

use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) fn home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn shell_directory() -> Option<PathBuf> {
    Some(home_directory()?.join(".mongodb").join("mongo-sh"))
}

pub(crate) fn legacy_directory() -> Option<PathBuf> {
    Some(home_directory()?.join(".mongodb").join("mongosh"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Permissions {
    Preserve,
    Private,
}

// Replace a complete snapshot while retaining the existing last-writer-wins policy.
pub(crate) fn replace(path: &Path, contents: &[u8], policy: Permissions) -> io::Result<()> {
    use std::{
        fs,
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => return Err(io::ErrorKind::IsADirectory.into()),
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if metadata.as_ref().is_some_and(|metadata| !metadata.is_file()) {
        // Preserve the explicitly configured destination for symlinks and special files.
        return fs::write(path, contents);
    }
    let permissions = if metadata.is_some() {
        Some(fs::OpenOptions::new().write(true).open(path)?.metadata()?.permissions())
    } else {
        None
    };
    let (temporary, mut file) = loop {
        let index = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = path.with_extension(format!("{}.{index}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if policy == Permissions::Private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        if let Some(permissions) = permissions.filter(|_| policy == Permissions::Preserve) {
            file.set_permissions(permissions)?;
        }
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
