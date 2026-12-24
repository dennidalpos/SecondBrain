//! Replaces client configuration files, with a backup of the previous text.

use crate::store::{read_optional, write_atomic};
use anyhow::{Context as _, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// The text without a leading UTF-8 byte order mark, and the mark to put back on write.
pub(super) fn split_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => (rest, "\u{feff}"),
        None => (text, ""),
    }
}

/// Refuses a client configuration that exists but is not a regular file: replacing a symbolic
/// link would turn it into a separate copy and leave its target unchanged.
pub(super) fn ensure_regular_or_missing(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.file_type().is_file(),
                "{} must be a regular file; edit the target of the link instead",
                path.display()
            );
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("inspecting {}", path.display())),
    }
}

/// Writes `new` over the `old` text of a client configuration after copying it to a new
/// `<file>.sb-backup.<token>`, whose path is returned; None when there was no file. A file
/// that changed since it was read is left alone.
pub(super) fn replace_with_backup(
    path: &Path,
    old: Option<&str>,
    new: &str,
) -> Result<Option<PathBuf>> {
    let backup = match old {
        None => None,
        Some(old) => {
            let metadata = fs::symlink_metadata(path)
                .with_context(|| format!("inspecting {}", path.display()))?;
            let mut backup = path.as_os_str().to_owned();
            backup.push(format!(".sb-backup.{}", crate::store::unique_token()));
            let backup = PathBuf::from(backup);
            write_backup(&backup, old, Some(&metadata))?;
            Some(backup)
        }
    };
    if read_optional(path)?.as_deref() != old {
        if let Some(backup) = &backup {
            let _ = fs::remove_file(backup);
        }
        bail!("{} changed meanwhile; retry", path.display());
    }
    write_atomic(path, new)?;
    Ok(backup)
}

/// Writes `new` over the `old` text and copies the file to `<file>.sb-backup` before the first
/// change only. A file that changed since it was read is left alone.
pub(super) fn write_with_backup(path: &Path, old: Option<&str>, new: &str) -> Result<()> {
    if read_optional(path)?.as_deref() != old {
        bail!("{} changed meanwhile; retry", path.display());
    }
    if path.exists() {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".sb-backup");
        let backup = PathBuf::from(backup);
        if !backup.exists() {
            fs::copy(path, &backup).with_context(|| format!("backing up {}", path.display()))?;
        }
    }
    write_atomic(path, new)
}

pub(super) fn backup_line(backup: Option<&Path>) -> String {
    backup.map_or_else(String::new, |path| format!("Backup: {}\n", path.display()))
}

/// Writes a new backup of a client configuration with the original file's permissions on Unix,
/// so credentials in the configuration are not exposed by a wider default mode. Without an
/// `original` only the owner can read it.
#[cfg(unix)]
pub(super) fn write_backup(
    backup: &Path,
    content: &str,
    original: Option<&fs::Metadata>,
) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(backup)
        .with_context(|| format!("creating {}", backup.display()))?;
    let mode = original.map_or(0o600, |file| file.permissions().mode() & 0o777);
    let written = file
        .set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|()| file.write_all(content.as_bytes()))
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(backup);
        return Err(error).with_context(|| format!("writing {}", backup.display()));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn write_backup(
    backup: &Path,
    content: &str,
    _original: Option<&fs::Metadata>,
) -> Result<()> {
    write_atomic(backup, content)
}
