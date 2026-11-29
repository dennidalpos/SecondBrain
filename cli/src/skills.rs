//! Skills kept in SecondBrain: `<data folder>/skills/<name>/SKILL.md`, read by agents on demand.

use crate::store::{Home, write_atomic};
use anyhow::{Result, anyhow, bail};
use std::fs;
use std::path::PathBuf;

/// Skills shipped with `sb`, taken from this repository's skill folder at build time.
const BUNDLED: &[(&str, &str)] = &[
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
        "dotnet-wpf-checks",
        include_str!("../../.claude/skills/dotnet-wpf-checks/SKILL.md"),
    ),
    ("ecc", include_str!("../../.claude/skills/ecc/SKILL.md")),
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

/// Bundled skills that are missing from the data folder or differ from this build's text.
pub fn outdated(home: &Home) -> Vec<&'static str> {
    BUNDLED
        .iter()
        .filter(|(name, text)| {
            dir(home, name)
                .ok()
                .and_then(|d| fs::read_to_string(d.join("SKILL.md")).ok())
                .is_none_or(|stored| normalized(&stored) != normalized(text))
        })
        .map(|(name, _)| *name)
        .collect()
}

/// Installs or refreshes the bundled skills; a changed stored copy is kept as `SKILL.md.bak`.
pub fn update(home: &Home, check: bool) -> Result<String> {
    if !check {
        home.require()?;
    }
    let stale = outdated(home);
    if stale.is_empty() {
        return Ok("Bundled skills are up to date.\n".into());
    }
    let mut s = String::new();
    for name in stale {
        if check {
            s.push_str(&format!("outdated: {name}\n"));
            continue;
        }
        let text = BUNDLED.iter().find(|(n, _)| *n == name).map_or("", |b| b.1);
        let file = dir(home, name)?.join("SKILL.md");
        if let Ok(old) = fs::read_to_string(&file) {
            write_atomic(&file.with_file_name("SKILL.md.bak"), &old)?;
        }
        write_atomic(&file, &normalized(text))?;
        s.push_str(&format!("updated: {name}\n"));
    }
    if check {
        s.push_str("Run `sb skill update` to refresh them.\n");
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

/// Stores or replaces a skill; the text should be a SKILL.md with `name` and `description` front matter.
pub fn add(home: &Home, name: &str, text: &str) -> Result<String> {
    home.require()?;
    let d = dir(home, name)?;
    let text = text.replace("\r\n", "\n");
    if text.trim().is_empty() {
        bail!("the skill text is empty");
    }
    let existed = d.join("SKILL.md").exists();
    write_atomic(&d.join("SKILL.md"), &format!("{}\n", text.trim_end()))?;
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
    if !d.join("SKILL.md").is_file() {
        bail!("unknown skill '{name}'; see `sb skill list`");
    }
    fs::remove_dir_all(&d)?;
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
