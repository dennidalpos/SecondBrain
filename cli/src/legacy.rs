//! Names from older data layouts, kept only to migrate them.
//!
//! `sb doctor --fix` renames dossier folders that still use the original folder name and writes a
//! `task_key` into task files written before stable task keys. A source pack exported by such a
//! build gets the same keys when it is imported. Nothing else reads these names.

use std::path::Path;

/// The original dossier folder name: `/` became `--`, other unusual characters `_`. It is lossy,
/// so a folder with this name is only taken as a dossier whose `repo.json` names the identity.
pub fn folder_name(identity: &str) -> String {
    let mut s = String::new();
    for c in identity.chars() {
        match c {
            '/' => s.push_str("--"),
            c if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') => s.push(c),
            _ => s.push('_'),
        }
    }
    s
}

/// The key a task file without `task_key` had: derived from its file name, which never changes,
/// so dependencies recorded against it (`blocker_keys`) keep pointing at the same task.
pub fn task_key(path: &Path) -> String {
    use std::fmt::Write as _;
    let mut key = String::from("legacy-");
    for byte in path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .bytes()
    {
        write!(key, "{byte:02x}").expect("writing to a String");
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_the_older_builds() {
        assert_eq!(
            folder_name("github.com/acme/web app"),
            "github.com--acme--web_app"
        );
        assert_eq!(
            task_key(Path::new("tasks/01-a.md")),
            "legacy-30312d612e6d64"
        );
    }
}
