//! The allow rules of Claude Code for the tools of SecondBrain.

use super::files::{ensure_regular_or_missing, split_bom, write_with_backup};
use super::json::rewritten;
use super::{Dirs, SERVER, claude_settings_path};
use crate::store::read_optional;
use anyhow::{Context as _, Result, anyhow};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Tools that grant authority (confirm a handoff or a commit, claim work, write files into a
/// checkout, rewrite the rules later agents follow, open or close the list of a round): Claude Code keeps asking before these, so
/// text an agent reads cannot approve them.
pub const CLAUDE_ASK_TOOLS: &[&str] = &[
    "prepare_task",
    "prepare_queue",
    "claim_task",
    "promote_finding",
    "start_round",
    "close_round",
    "link_repo",
    "set_repo_rules",
    "set_greenfield",
];

/// The Claude Code permission rules sb manages: one per SecondBrain tool, except
/// [`CLAUDE_ASK_TOOLS`].
pub fn claude_allow_rules() -> Vec<String> {
    crate::mcp::tool_names()
        .into_iter()
        .filter(|name| !CLAUDE_ASK_TOOLS.contains(&name.as_str()))
        .map(|name| format!("mcp__{SERVER}__{name}"))
        .collect()
}

/// Adds (`add`) the missing `rules` to `permissions.allow` of a Claude Code settings text, or
/// removes them; None when nothing changes. Other settings and rules are kept in order.
/// A UTF-8 byte order mark is accepted and kept.
pub fn claude_allow_edit(text: &str, rules: &[String], add: bool) -> Result<Option<String>> {
    let (text, bom) = split_bom(text);
    if text.trim().is_empty() && !add {
        return Ok(None);
    }
    let mut root: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).context(
            "the file is not plain JSON (comments or trailing commas?); edit permissions.allow by hand",
        )?
    };
    let old = root.clone();
    let obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("the file is not a JSON object"))?;
    if !add && !obj.contains_key("permissions") {
        return Ok(None);
    }
    let permissions = obj
        .entry("permissions".to_string())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow!("'permissions' is not a JSON object"))?;
    if !add && !permissions.contains_key("allow") {
        return Ok(None);
    }
    let allow = permissions
        .entry("allow".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| anyhow!("'permissions.allow' is not a JSON array"))?;
    let managed = |rule: &Value| rules.iter().any(|r| rule == r.as_str());
    let before = allow.len();
    if add {
        for rule in rules {
            if !allow.iter().any(|r| r == rule.as_str()) {
                allow.push(json!(rule));
            }
        }
    } else {
        allow.retain(|rule| !managed(rule));
    }
    if allow.len() == before {
        return Ok(None);
    }
    Ok(Some(format!("{bom}{}", rewritten(text, &old, &root)?)))
}

/// How many of `rules` a Claude Code settings text lacks in `permissions.allow`. An empty
/// text lacks them all.
pub fn claude_allow_missing_in(text: &str, rules: &[String]) -> Result<usize> {
    let (text, _) = split_bom(text);
    if text.trim().is_empty() {
        return Ok(rules.len());
    }
    let root: Value = serde_json::from_str(text).context("the file is not plain JSON")?;
    let allow = root
        .get("permissions")
        .and_then(|p| p.get("allow"))
        .and_then(Value::as_array);
    Ok(rules
        .iter()
        .filter(|rule| !allow.is_some_and(|a| a.iter().any(|r| r == rule.as_str())))
        .count())
}

/// The Claude Code user settings file, how many SecondBrain allow rules it lacks and how many
/// sb manages. Reads only: `sb doctor` reports, and only `sb mcp install` adds them.
pub fn claude_allow_missing(dirs: &Dirs) -> Result<(PathBuf, usize, usize)> {
    let path = claude_settings_path(dirs);
    let text = read_optional(&path)?.unwrap_or_default();
    let rules = claude_allow_rules();
    let missing =
        claude_allow_missing_in(&text, &rules).with_context(|| format!("{}", path.display()))?;
    Ok((path, missing, rules.len()))
}

/// The rules of the user in `permissions.allow` that cover some of [`CLAUDE_ASK_TOOLS`], and
/// those tools. A bare `mcp__secondbrain` covers the whole server, and `*` stands for any text
/// after `mcp__secondbrain__` (https://code.claude.com/docs/en/permissions, read 2026-12-24).
fn claude_broad_rules(text: &str) -> (Vec<String>, Vec<&'static str>) {
    let root: Value = serde_json::from_str(split_bom(text).0).unwrap_or_default();
    let server = format!("mcp__{SERVER}");
    let covers = |rule: &str, tool: &str| {
        rule == server
            || rule
                .strip_prefix(&server)
                .and_then(|rest| rest.strip_prefix("__"))
                .is_some_and(|pattern| matches_wildcard(pattern, tool))
    };
    let rules: Vec<String> = root["permissions"]["allow"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|rule| CLAUDE_ASK_TOOLS.iter().any(|tool| covers(rule, tool)))
        .map(String::from)
        .collect();
    let tools = CLAUDE_ASK_TOOLS
        .iter()
        .copied()
        .filter(|tool| rules.iter().any(|rule| covers(rule, tool)))
        .collect();
    (rules, tools)
}

/// Whether `pattern`, where `*` stands for any text, matches all of `text`.
fn matches_wildcard(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut text) = text
        .strip_prefix(start)
        .and_then(|text| text.strip_suffix(end))
    else {
        return false;
    };
    // The first place of each part leaves the most text for the next ones.
    middle.split('*').all(|part| match text.split_once(part) {
        Some((_, left)) => {
            text = left;
            true
        }
        None => false,
    })
}

/// Pre-approves (`add`) or stops pre-approving the SecondBrain tools in Claude Code, so it
/// no longer asks before each call; [`CLAUDE_ASK_TOOLS`] still ask, unless a rule of the user
/// covers them, which the text then names. The settings file is backed up before the first
/// change.
pub fn claude_allow(dirs: &Dirs, add: bool) -> Result<String> {
    claude_allow_in(&claude_settings_path(dirs), add)
}

pub(super) fn claude_allow_in(path: &Path, add: bool) -> Result<String> {
    ensure_regular_or_missing(path)?;
    let old = read_optional(path)?;
    let text = old.as_deref().unwrap_or_default();
    let new = claude_allow_edit(text, &claude_allow_rules(), add)
        .with_context(|| format!("{}", path.display()))?;
    let (rules, covered) = claude_broad_rules(text);
    let asks: Vec<&str> = CLAUDE_ASK_TOOLS
        .iter()
        .copied()
        .filter(|tool| !covered.contains(tool))
        .collect();
    let asks = if asks.is_empty() {
        "none".to_string()
    } else {
        asks.join(", ")
    };
    let mut out = match (new, add) {
        (Some(new), true) => {
            write_with_backup(path, old.as_deref(), &new)?;
            format!(
                "Pre-approved the {SERVER} tools in Claude Code, except {asks}: {}\n",
                path.display()
            )
        }
        (Some(new), false) => {
            write_with_backup(path, old.as_deref(), &new)?;
            format!(
                "Removed the {SERVER} rules from permissions.allow: {}\n",
                path.display()
            )
        }
        (None, true) => format!(
            "Claude Code already pre-approves the {SERVER} tools, except {asks}: {}\n",
            path.display()
        ),
        (None, false) => String::new(),
    };
    if !rules.is_empty() {
        out.push_str(&format!(
            "Your own rule(s) in permissions.allow stay: {}. They also approve {}, which confirm work, claim it or write into a checkout; remove them there if Claude Code should ask first.\n",
            rules.join(", "),
            covered.join(", ")
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::SERVER;
    use super::*;

    #[test]
    fn a_wildcard_stands_for_any_text() {
        for (pattern, text, expected) in [
            ("claim_task", "claim_task", true),
            ("claim", "claim_task", false),
            ("*", "claim_task", true),
            ("*", "", true),
            ("claim_*", "claim_task", true),
            ("*_task", "claim_task", true),
            ("*_task", "claim_tasks", false),
            ("c*m*s*k", "claim_task", true),
            ("c*s*m*k", "claim_task", false),
            ("claim_*_task", "claim_task", false),
            ("*a*a*a*", "claim_task", false),
            ("**claim**task**", "claim_task", true),
        ] {
            assert_eq!(matches_wildcard(pattern, text), expected, "{pattern}");
        }
        // Trying every split of the text would take years here.
        let many = format!("{}!", "*".repeat(200));
        assert!(!matches_wildcard(&many, "set_repo_rules"));
    }

    #[test]
    fn claude_allow_rules_skip_the_tools_that_grant_authority() {
        let rules = claude_allow_rules();
        assert!(rules.contains(&"mcp__secondbrain__get_context".to_string()));
        assert!(rules.contains(&"mcp__secondbrain__add_task".to_string()));
        for name in CLAUDE_ASK_TOOLS {
            assert!(crate::mcp::tool_names().iter().any(|t| t == name), "{name}");
            assert!(!rules.iter().any(|r| r.ends_with(&format!("__{name}"))));
        }
        // A rule of the whole server would approve those tools too.
        assert!(!rules.contains(&format!("mcp__{SERVER}")));
    }

    #[test]
    fn claude_allow_missing_counts_absent_rules() {
        let rules = claude_allow_rules();
        assert_eq!(claude_allow_missing_in("", &rules).unwrap(), rules.len());
        assert_eq!(
            claude_allow_missing_in(r#"{"model": "x"}"#, &rules).unwrap(),
            rules.len()
        );
        let all = claude_allow_edit("", &rules, true).unwrap().unwrap();
        assert_eq!(claude_allow_missing_in(&all, &rules).unwrap(), 0);
        let some = json!({"permissions": {"allow": [rules[0], "Bash(ls)"]}}).to_string();
        assert_eq!(
            claude_allow_missing_in(&some, &rules).unwrap(),
            rules.len() - 1
        );
        assert!(claude_allow_missing_in("{ // c\n}", &rules).is_err());
    }

    #[test]
    fn claude_allow_rules_are_added_once_and_removed_alone() {
        let rules = vec![
            "mcp__secondbrain__a".to_string(),
            "mcp__secondbrain__b".to_string(),
        ];
        let added = claude_allow_edit("", &rules, true).unwrap().unwrap();
        let value: Value = serde_json::from_str(&added).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(rules));
        assert!(claude_allow_edit(&added, &rules, true).unwrap().is_none());

        let existing = concat!(
            "\u{feff}{\"model\": \"x\", \"permissions\": {\"allow\": [\"Bash(ls:*)\", ",
            "\"mcp__secondbrain__b\"], \"deny\": [\"Read(.env)\"]}, \"env\": {\"A\": \"1\"}}"
        );
        let added = claude_allow_edit(existing, &rules, true).unwrap().unwrap();
        let value: Value = serde_json::from_str(added.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(
            value["permissions"]["allow"],
            json!(["Bash(ls:*)", "mcp__secondbrain__b", "mcp__secondbrain__a"])
        );
        assert_eq!(value["permissions"]["deny"], json!(["Read(.env)"]));
        assert_eq!(value["model"], "x");
        assert_eq!(value["env"]["A"], "1");
        let keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["model", "permissions", "env"]);

        let removed = claude_allow_edit(&added, &rules, false).unwrap().unwrap();
        let value: Value = serde_json::from_str(removed.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(["Bash(ls:*)"]));
        assert!(
            claude_allow_edit(&removed, &rules, false)
                .unwrap()
                .is_none()
        );
        assert!(claude_allow_edit("", &rules, false).unwrap().is_none());
        assert!(
            claude_allow_edit(r#"{"model": "x"}"#, &rules, false)
                .unwrap()
                .is_none()
        );

        assert!(claude_allow_edit("{\"a\": 1, // c\n}", &rules, true).is_err());
        assert!(claude_allow_edit(r#"{"permissions": {"allow": "x"}}"#, &rules, true).is_err());
        assert!(claude_allow_edit("[]", &rules, true).is_err());
    }

    #[test]
    fn claude_allow_edit_keeps_a_byte_order_mark() {
        let rules = vec!["mcp__secondbrain__a".to_string()];
        let marked = "\u{feff}{\"model\": \"x\"}";
        let added = claude_allow_edit(marked, &rules, true).unwrap().unwrap();
        let removed = claude_allow_edit(&added, &rules, false).unwrap().unwrap();
        for (text, allow) in [(&added, json!(rules)), (&removed, json!([]))] {
            let rest = text.strip_prefix('\u{feff}').expect("the mark is kept");
            assert!(!rest.contains('\u{feff}'), "{text:?}");
            let value: Value = serde_json::from_str(rest).unwrap();
            assert_eq!(value["model"], "x");
            assert_eq!(value["permissions"]["allow"], allow);
        }

        let plain = claude_allow_edit("{\"model\": \"x\"}", &rules, true)
            .unwrap()
            .unwrap();
        assert!(!plain.contains('\u{feff}'));
        let plain = claude_allow_edit(&plain, &rules, false).unwrap().unwrap();
        assert!(!plain.contains('\u{feff}'));

        // A mark alone is an empty file.
        assert_eq!(claude_allow_missing_in("\u{feff}", &rules).unwrap(), 1);
        assert!(
            claude_allow_edit("\u{feff}", &rules, false)
                .unwrap()
                .is_none()
        );
        let added = claude_allow_edit("\u{feff}", &rules, true)
            .unwrap()
            .unwrap();
        let rest = added.strip_prefix('\u{feff}').expect("the mark is kept");
        let value: Value = serde_json::from_str(rest).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(rules));
    }
}
