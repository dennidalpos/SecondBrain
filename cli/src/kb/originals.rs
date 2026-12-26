//! The copies of original files, which only the user reads.

use crate::store::{Dossier, Home};
use anyhow::{Context as _, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// Where the originals of a repository are kept: `SB_ORIGINALS` when set, else `<home>/originals`.
pub fn originals_dir(home: &Home, d: &Dossier) -> Result<PathBuf> {
    let name = d
        .dir
        .file_name()
        .ok_or_else(|| anyhow!("the dossier folder has no name"))?;
    match std::env::var_os("SB_ORIGINALS").filter(|v| !v.is_empty()) {
        Some(base) => {
            let base = PathBuf::from(base);
            let absolute = std::path::absolute(&base).unwrap_or(base);
            if absolute.ancestors().any(|p| p.join(".git").exists()) {
                bail!(
                    "SB_ORIGINALS points inside a Git repository ({}); choose a folder outside any repository",
                    absolute.display()
                );
            }
            Ok(absolute.join(name))
        }
        None => Ok(home.root.join("originals").join(name)),
    }
}

/// Linux limits a file name to 255 bytes, and one character can take four of them.
const MAX_NAME_BYTES: usize = 160;

pub(super) fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    let mut cleaned: String = cleaned.chars().take(80).collect();
    // The id in front and the end of a temporary name still have to fit into 255 bytes.
    let mut end = cleaned.len().min(MAX_NAME_BYTES);
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned.truncate(end);
    if cleaned.is_empty() {
        "original".into()
    } else {
        cleaned
    }
}

/// Copies the bytes of an original into the user's folder. The file is not read as text or
/// parsed; symlinks and files inside the data folder are refused.
pub(super) fn keep_original(
    home: &Home,
    d: &Dossier,
    id: i64,
    from: &Path,
) -> Result<(String, String, u64)> {
    let meta = fs::symlink_metadata(from).with_context(|| format!("reading {}", from.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("{} is not a regular file", from.display());
    }
    let absolute = fs::canonicalize(from).with_context(|| format!("reading {}", from.display()))?;
    let root = fs::canonicalize(&home.root).unwrap_or_else(|_| home.root.clone());
    if absolute.starts_with(&root) {
        bail!("the original is already inside the SecondBrain folder; pass a file from elsewhere");
    }
    let name = absolute
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let dir = originals_dir(home, d)?;
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let (stored, target) = claim_original_name(&dir, id, &safe_name(&name))?;
    let tmp = dir.join(format!(".{stored}.{}.tmp", crate::store::unique_token()));
    let saved = fs::copy(&absolute, &tmp)
        .with_context(|| format!("copying {}", from.display()))
        .and_then(|bytes| {
            // Replaces only the empty file claimed above, never an earlier original.
            fs::rename(&tmp, &target)
                .with_context(|| format!("saving {}", target.display()))
                .map(|()| bytes)
        });
    match saved {
        Ok(bytes) => Ok((name, stored, bytes)),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            let _ = fs::remove_file(&target);
            Err(e)
        }
    }
}

/// Reserves a name for a new original by creating it empty; an existing file is never reused,
/// so an original kept earlier (for example under an id that a database restore gave out
/// again) cannot be overwritten.
fn claim_original_name(dir: &Path, id: i64, safe: &str) -> Result<(String, PathBuf)> {
    for n in 0..1000u32 {
        let stored = if n == 0 {
            format!("{id}-{safe}")
        } else {
            format!("{id}-{n}-{safe}")
        };
        let target = dir.join(&stored);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(_) => return Ok((stored, target)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", target.display())),
        }
    }
    bail!(
        "could not find a free name for the original of source #{id} in {}",
        dir.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_names_are_made_safe() {
        assert_eq!(
            safe_name("../my report (final).pdf"),
            "_my_report__final_.pdf"
        );
        assert_eq!(safe_name("..."), "original");
        let long = safe_name(&"\u{6587}".repeat(80));
        assert_eq!(long, "\u{6587}".repeat(53));
    }
}
