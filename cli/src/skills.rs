//! Skills kept in SecondBrain: `<data folder>/skills/<name>/SKILL.md`, read by agents on demand.

use crate::store::{Home, unique_token, with_dossier_lock, write_atomic, write_atomic_bytes};
use anyhow::{Context as _, Result, anyhow, bail};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Skills shipped with `sb`, taken from this repository's skill folder at build time.
const BUNDLED: &[(&str, &str)] = &[
    (
        "android-kotlin-checks",
        include_str!("../../.claude/skills/android-kotlin-checks/SKILL.md"),
    ),
    (
        "anthropic-skills",
        include_str!("../../.claude/skills/anthropic-skills/SKILL.md"),
    ),
    (
        "billion-context",
        include_str!("../../.claude/skills/billion-context/SKILL.md"),
    ),
    (
        "ci-failure-triage",
        include_str!("../../.claude/skills/ci-failure-triage/SKILL.md"),
    ),
    (
        "code-audit",
        include_str!("../../.claude/skills/code-audit/SKILL.md"),
    ),
    (
        "database-work",
        include_str!("../../.claude/skills/database-work/SKILL.md"),
    ),
    (
        "docker-checks",
        include_str!("../../.claude/skills/docker-checks/SKILL.md"),
    ),
    (
        "dotnet-wpf-checks",
        include_str!("../../.claude/skills/dotnet-wpf-checks/SKILL.md"),
    ),
    ("ecc", include_str!("../../.claude/skills/ecc/SKILL.md")),
    (
        "file-to-markdown",
        include_str!("../../.claude/skills/file-to-markdown/SKILL.md"),
    ),
    (
        "github-hardening",
        include_str!("../../.claude/skills/github-hardening/SKILL.md"),
    ),
    (
        "go-checks",
        include_str!("../../.claude/skills/go-checks/SKILL.md"),
    ),
    (
        "human-writing",
        include_str!("../../.claude/skills/human-writing/SKILL.md"),
    ),
    (
        "node-ts-checks",
        include_str!("../../.claude/skills/node-ts-checks/SKILL.md"),
    ),
    (
        "php-web-checks",
        include_str!("../../.claude/skills/php-web-checks/SKILL.md"),
    ),
    (
        "powershell-scripts",
        include_str!("../../.claude/skills/powershell-scripts/SKILL.md"),
    ),
    (
        "python-checks",
        include_str!("../../.claude/skills/python-checks/SKILL.md"),
    ),
    (
        "repo-map",
        include_str!("../../.claude/skills/repo-map/SKILL.md"),
    ),
    (
        "review-checklist",
        include_str!("../../.claude/skills/review-checklist/SKILL.md"),
    ),
    (
        "rust-checks",
        include_str!("../../.claude/skills/rust-checks/SKILL.md"),
    ),
    (
        "secondbrain-context",
        include_str!("../../.claude/skills/secondbrain-context/SKILL.md"),
    ),
    (
        "security-review",
        include_str!("../../.claude/skills/security-review/SKILL.md"),
    ),
    (
        "ui-ux-review",
        include_str!("../../.claude/skills/ui-ux-review/SKILL.md"),
    ),
    (
        "web-site-management",
        include_str!("../../.claude/skills/web-site-management/SKILL.md"),
    ),
    (
        "web-ui-audit",
        include_str!("../../.claude/skills/web-ui-audit/SKILL.md"),
    ),
];

fn normalized(text: &str) -> String {
    format!("{}\n", text.replace("\r\n", "\n").trim_end())
}

fn matches_bundle(bytes: &[u8], bundled: &str) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|stored| normalized(stored) == normalized(bundled))
}

/// Managed updates accept real files and directories within the configured skills folder.
fn ordinary_path(path: &Path, directory: bool) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("inspecting {}", path.display())),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            bail!("{} is a reparse point", path.display());
        }
    }
    let kind = metadata.file_type();
    if (directory && !kind.is_dir()) || (!directory && !kind.is_file()) {
        let expected = if directory {
            "a directory"
        } else {
            "a regular file"
        };
        bail!("{} must be {expected}", path.display());
    }
    Ok(true)
}

fn stored_skill(root: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let dir = root.join(name);
    let file = dir.join("SKILL.md");
    if ordinary_path(&dir, true)? && ordinary_path(&file, false)? {
        Ok(Some(
            fs::read(&file).with_context(|| format!("reading {}", file.display()))?,
        ))
    } else {
        Ok(None)
    }
}

/// Bundled skills that are missing from the data folder or differ from this build's text.
pub fn outdated(home: &Home) -> Vec<&'static str> {
    let root = home.skills_dir();
    let available = ordinary_path(&root, true).unwrap_or(false);
    BUNDLED
        .iter()
        .filter(|(name, text)| {
            !available
                || !stored_skill(&root, name)
                    .is_ok_and(|stored| stored.is_some_and(|stored| matches_bundle(&stored, text)))
        })
        .map(|(name, _)| *name)
        .collect()
}

/// An otherwise empty home can adopt a remote when its skills are regenerable defaults.
pub(crate) fn only_bundled_defaults(root: &Path) -> Result<bool> {
    if !ordinary_path(root, true).unwrap_or(false) {
        return Ok(false);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name() == ".lock" && entry.file_type()?.is_file() {
            continue;
        }
        let Some((name, text)) = BUNDLED.iter().find(|(name, _)| entry.file_name() == *name) else {
            return Ok(false);
        };
        if !stored_skill(root, name)
            .is_ok_and(|stored| stored.is_some_and(|stored| matches_bundle(&stored, text)))
            || fs::read_dir(entry.path())?.count() != 1
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Default)]
pub(crate) struct Refresh {
    pub updated: Vec<&'static str>,
    pub failed: Vec<(&'static str, String)>,
}

fn with_skills_lock<T>(home: &Home, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let root = home.skills_dir();
    ordinary_path(&root, true)?;
    ordinary_path(&root.join(".lock"), false)?;
    with_dossier_lock(&root, || f(&root))
}

pub(crate) fn refresh(home: &Home) -> Result<Refresh> {
    home.require()?;
    with_skills_lock(home, |root| {
        let mut result = Refresh::default();
        for &(name, text) in BUNDLED {
            match refresh_one(root, name, text) {
                Ok(true) => result.updated.push(name),
                Ok(false) => {}
                Err(error) => result.failed.push((name, format!("{error:#}"))),
            }
        }
        Ok(result)
    })
}

fn refresh_one(root: &Path, name: &str, bundled: &str) -> Result<bool> {
    let file = root.join(name).join("SKILL.md");
    if let Some(old) = stored_skill(root, name)? {
        if matches_bundle(&old, bundled) {
            return Ok(false);
        }
        let backup = file.with_file_name("SKILL.md.bak");
        if !ordinary_path(&backup, false)? {
            write_atomic_bytes(&backup, &old)?;
        } else if fs::read(&backup)? != old {
            write_atomic_bytes(
                &file.with_file_name(format!("SKILL.md.bak.{}", unique_token())),
                &old,
            )?;
        }
    }
    write_atomic(&file, &normalized(bundled))?;
    Ok(true)
}

/// Installs or refreshes bundled skills, preserving changed copies as backups.
pub fn update(home: &Home, check: bool) -> Result<String> {
    let mut s = String::new();
    if check {
        for name in outdated(home) {
            s.push_str(&format!("outdated: {name}\n"));
        }
        if !s.is_empty() {
            s.push_str("Run `sb skill update` to refresh them.\n");
        }
    } else {
        let result = refresh(home)?;
        for name in result.updated {
            s.push_str(&format!("updated: {name}\n"));
        }
        if !result.failed.is_empty() {
            for (name, error) in result.failed {
                s.push_str(&format!("could not update {name}: {error}\n"));
            }
            return Err(crate::cli::Exit { code: 2, text: s }.into());
        }
    }
    if s.is_empty() {
        s.push_str("Bundled skills are up to date.\n");
    }
    Ok(s)
}

pub struct Skill {
    pub name: String,
    pub description: String,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

fn dir(home: &Home, name: &str) -> Result<PathBuf> {
    if !valid_name(name) {
        bail!("invalid skill name '{name}': use lowercase letters, digits and hyphens");
    }
    Ok(home.skills_dir().join(name))
}

/// The `description:` value of the front matter, if any.
fn description(text: &str) -> String {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return String::new();
    }
    for line in lines {
        let line = line.trim();
        if line == "---" {
            break;
        }
        if let Some(v) = line.strip_prefix("description:") {
            return v.trim().trim_matches(['"', '\'']).to_string();
        }
    }
    String::new()
}

pub fn list(home: &Home) -> Result<Vec<Skill>> {
    let mut out = Vec::new();
    let root = home.skills_dir();
    if !root.is_dir() {
        return Ok(out);
    }
    for entry in fs::read_dir(&root)? {
        let path = entry?.path();
        let file = path.join("SKILL.md");
        if let (Some(name), Ok(text)) = (
            path.file_name().and_then(|n| n.to_str()),
            fs::read_to_string(&file),
        ) {
            out.push(Skill {
                name: name.to_string(),
                description: description(&text),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn list_text(home: &Home) -> Result<String> {
    let all = list(home)?;
    if all.is_empty() {
        return Ok("No skills yet: add one with `sb skill add <name> --file SKILL.md`.\n".into());
    }
    Ok(all
        .iter()
        .map(|s| format!("{}  {}\n", s.name, s.description))
        .collect())
}

pub fn show(home: &Home, name: &str) -> Result<String> {
    let file = dir(home, name)?.join("SKILL.md");
    fs::read_to_string(&file).map_err(|_| anyhow!("unknown skill '{name}'; see `sb skill list`"))
}

pub(crate) fn is_bundled(name: &str) -> bool {
    BUNDLED.iter().any(|(bundled, _)| *bundled == name)
}

/// Refuses to change a skill shipped with `sb`: `sb start` and `sb skill update` reinstall
/// them, so a removal or replacement would be undone without notice.
pub fn ensure_not_bundled(name: &str, action: &str) -> Result<()> {
    if is_bundled(name) {
        bail!(
            "'{name}' is a skill shipped with sb and cannot be {action}: `sb start` and `sb skill update` reinstall it from this build. Store your own version under another name, for example `sb skill add my-{name} --file SKILL.md`"
        );
    }
    Ok(())
}

/// Stores or replaces a skill; the text should be a SKILL.md with `name` and `description` front matter.
pub fn add(home: &Home, name: &str, text: &str) -> Result<String> {
    home.require()?;
    let d = dir(home, name)?;
    ensure_not_bundled(name, "replaced")?;
    let text = text.replace("\r\n", "\n");
    if text.trim().is_empty() {
        bail!("the skill text is empty");
    }
    let file = d.join("SKILL.md");
    let existed = with_skills_lock(home, |_| {
        ordinary_path(&d, true)?;
        let existed = ordinary_path(&file, false)?;
        write_atomic(&file, &format!("{}\n", text.trim_end()))?;
        Ok(existed)
    })?;
    let mut s = format!(
        "{} skill {name}\n",
        if existed { "Replaced" } else { "Added" }
    );
    if description(&text).is_empty() {
        s.push_str("Note: no `description:` in the front matter; agents list skills by it.\n");
    }
    Ok(s)
}

pub fn remove(home: &Home, name: &str) -> Result<String> {
    let d = dir(home, name)?;
    ensure_not_bundled(name, "removed")?;
    if !d.join("SKILL.md").is_file() {
        bail!("unknown skill '{name}'; see `sb skill list`");
    }
    with_skills_lock(home, |_| {
        ordinary_path(&d, true)?;
        fs::remove_dir_all(&d)?;
        Ok(())
    })?;
    Ok(format!("Removed skill {name}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_skills_are_valid() {
        for (name, text) in BUNDLED {
            assert!(valid_name(name));
            assert!(!description(text).is_empty(), "{name} needs a description");
        }
    }

    #[test]
    fn bundled_names_are_refused() {
        let error = ensure_not_bundled("review-checklist", "removed").unwrap_err();
        assert!(
            format!("{error:#}").contains("shipped with sb"),
            "{error:#}"
        );
        assert!(ensure_not_bundled("my-review", "removed").is_ok());
    }

    #[test]
    fn names_and_descriptions() {
        assert!(valid_name("review-checklist"));
        assert!(!valid_name("../x"));
        assert!(!valid_name("Up"));
        assert!(!valid_name("-a"));
        assert_eq!(
            description("---\nname: a\ndescription: \"Does a thing\"\n---\nbody"),
            "Does a thing"
        );
        assert_eq!(description("no front matter"), "");
    }
}
