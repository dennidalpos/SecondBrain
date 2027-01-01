//! Repository identity: the `origin` remote without protocol, user and `.git`
//! (for example `github.com/owner/name`), so the same dossier serves every clone.

use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Variables with which Git selects a repository for its own child processes, such as hooks and
/// `!` aliases. They win over `-C`.
const REPOSITORY_VARIABLES: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_SHALLOW_FILE",
];

/// A `git` command that never runs a file-system monitor configured in the repository. sb runs
/// Git on checkouts an agent has edited, and `core.fsmonitor` in `.git/config` would otherwise
/// run any program as sb on `git status`. Diffs pass `--no-ext-diff --no-textconv` for the same
/// reason.
///
/// It works on the folder it is given, also when a Git hook started sb: with an inherited
/// `GIT_DIR`, `sb sync` would commit the private data folder to the repository of the hook.
pub fn command() -> Command {
    let mut cmd = Command::new("git");
    for name in REPOSITORY_VARIABLES {
        cmd.env_remove(name);
    }
    cmd.args(["-c", "core.fsmonitor=false"]);
    cmd
}

pub fn available() -> bool {
    command()
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The top folder of the Git work tree that contains `path`.
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    work_tree(path).ok().flatten()
}

/// [`repo_root`] that tells "Git says this is not a repository" (`None`) from "Git could not
/// answer" (an error): Git is not installed, does not trust the owner of the folder, or cannot
/// read its configuration.
pub fn work_tree(path: &Path) -> Result<Option<PathBuf>> {
    let out = command()
        // The message below is translated in other locales.
        .env("LC_ALL", "C")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .context("running git")?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        if error.contains("not a git repository") {
            return Ok(None);
        }
        bail!("{}", error.lines().next().unwrap_or("git failed").trim());
    }
    let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((!root.is_empty()).then(|| PathBuf::from(root)))
}

/// A stable marker of the repository history: the oldest root commit id, when there is one.
pub fn root_commit(root: &Path) -> Option<String> {
    let out = command()
        .arg("-C")
        .arg(root)
        .args(["rev-list", "--max-parents=0", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut ids: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    ids.sort_unstable();
    ids.first().map(|id| id.to_string())
}

/// `host/owner/name` from `origin`, or a local identity scoped to the Git directory.
pub fn identity(root: &Path) -> String {
    let remote = command()
        .arg("-C")
        .arg(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    if let Some(id) = remote.as_deref().and_then(normalize_remote) {
        return id;
    }
    let common = command()
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
    let repo = common
        .as_deref()
        .and_then(|dir| (dir.file_name()? == ".git").then(|| dir.parent()).flatten())
        .unwrap_or(root);
    let name = repo
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "repository".into());
    let key = local_path_key(common.as_deref().unwrap_or(root));
    let hash = key.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("local/{name}@{hash:016x}")
}

/// Not `store::path_key`: the identity of a local repository is a hash of this text, so
/// changing how it is built would detach existing dossiers.
pub(crate) fn local_path_key(path: &Path) -> String {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if cfg!(windows) {
        path.to_string_lossy().replace('\\', "/").to_lowercase()
    } else {
        path.to_string_lossy().into_owned()
    }
}

/// Normalizes a remote URL; returns None for local paths and unparseable values.
pub fn normalize_remote(url: &str) -> Option<String> {
    let url = url.trim();
    let bytes = url.as_bytes();
    let looks_local = url.is_empty()
        || url.starts_with('/')
        || url.starts_with('.')
        || url.starts_with('\\')
        || url.starts_with("file:")
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic());
    if looks_local {
        return None;
    }
    let mut s = url.to_string();
    if let Some(i) = s.find("://") {
        s = s[i + 3..].to_string();
        // A password or user name can hold an unescaped '@', so the last one before the path
        // counts: nothing of them may stay in the identity.
        let host_end = s.find('/').unwrap_or(s.len());
        if let Some(at) = s[..host_end].rfind('@') {
            s = s[at + 1..].to_string();
        }
        if let Some(slash) = s.find('/')
            && let Some(colon) = s[..slash].find(':')
        {
            s = format!("{}{}", &s[..colon], &s[slash..]);
        }
    } else {
        // In `user@host:path` the user part ends before the first ':'; an '@' in the path stays.
        let host_end = s.find(':').unwrap_or(s.len());
        if let Some(at) = s[..host_end].rfind('@') {
            s = s[at + 1..].to_string();
        }
        let colon = s.find(':')?;
        s.replace_range(colon..colon + 1, "/");
    }
    let s = s.trim_end_matches('/');
    let s = s.strip_suffix(".git").unwrap_or(s).trim_end_matches('/');
    let s = s.to_lowercase();
    (s.contains('/') && !s.starts_with('/')).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::normalize_remote;

    #[test]
    fn remote_forms() {
        let want = Some("github.com/owner/name".to_string());
        assert_eq!(normalize_remote("https://github.com/Owner/Name.git"), want);
        assert_eq!(
            normalize_remote("https://user:tok@github.com/owner/name"),
            want
        );
        assert_eq!(normalize_remote("git@github.com:owner/name.git"), want);
        assert_eq!(
            normalize_remote("ssh://git@github.com:22/owner/name/"),
            want
        );
        assert_eq!(
            normalize_remote("git@example.com:team/tool@v2.git"),
            Some("example.com/team/tool@v2".to_string())
        );
        assert_eq!(
            normalize_remote("example.com:team/tool@v2"),
            Some("example.com/team/tool@v2".to_string())
        );
        // The user part ends at the last '@' of the host: nothing of it stays in the identity.
        for (user, rest) in [
            ("https://user:p@ss@", "github.com/owner/name.git"),
            ("https://me@example.com:tok@", "github.com/owner/name"),
            ("ssh://me@example.com@", "github.com:22/owner/name"),
            ("me@example.com@", "github.com:owner/name.git"),
        ] {
            assert_eq!(normalize_remote(&format!("{user}{rest}")), want, "{user}");
        }
        assert_eq!(
            normalize_remote("https://example.com/team/tool@v2").as_deref(),
            Some("example.com/team/tool@v2")
        );
        assert_eq!(normalize_remote("C:\\repos\\name"), None);
        assert_eq!(normalize_remote("/srv/git/name.git"), None);
        assert_eq!(normalize_remote("../name"), None);
    }
}
