//! `sb import` and `sb export`: bring a repository's existing agent instructions into the
//! dossier, and write a dossier out in plain formats.
//!
//! Import only reads. It never changes a file in the repository, skips the SecondBrain block and
//! files that only point at AGENTS.md, refuses text that looks like a secret or personal data, and
//! adds each file's text to the repository rules once. Export never writes into a repository.

use crate::block;
use crate::check::{self, Kind, Scope};
use crate::store::{Dossier, Home};
use anyhow::{Context as _, Result, bail};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// Instruction files an import looks at, relative to the repository root.
const FILES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    ".github/copilot-instructions.md",
    ".cursorrules",
];

/// Rule files of Cursor (`.cursor/rules/*.md|mdc`), newest layout first.
fn cursor_rules(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(root.join(".cursor").join("rules"))
        .map(|d| {
            d.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e == "md" || e == "mdc")
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// Which lines of `text` are bare `@file` pointers. A line inside a fenced code block is code, such
/// as `@Override`, and never a pointer.
fn pointer_lines(text: &str) -> Vec<bool> {
    // The character and length of the fence that is open.
    let mut open: Option<(char, usize)> = None;
    text.lines()
        .map(|line| {
            let t = line.trim();
            let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'));
            let fence = mark.map(|c| (c, t.chars().take_while(|x| *x == c).count()));
            if let Some((c, n)) = fence.filter(|(_, n)| *n >= 3) {
                match open {
                    None => open = Some((c, n)),
                    Some((o, len)) if o == c && n >= len && t.len() == n => open = None,
                    Some(_) => {}
                }
            }
            open.is_none() && t.starts_with('@') && !t.contains(' ')
        })
        .collect()
}

/// `raw` without the UTF-8 byte order mark that some Windows editors write: with it the first
/// line would be neither a pointer nor the start of a front matter.
fn without_mark(raw: &str) -> &str {
    raw.strip_prefix('\u{feff}').unwrap_or(raw)
}

/// The text worth importing: the file without the SecondBrain block, bare `@file` pointers and
/// the front matter of a Cursor rule; empty when nothing but headings and blank lines is left.
fn useful_text(raw: &str) -> String {
    let text = without_mark(raw).replace("\r\n", "\n");
    let text = block::remove(&text).unwrap_or(text);
    let kept: Vec<&str> = text
        .lines()
        .zip(pointer_lines(&text))
        .filter(|(_, pointer)| !pointer)
        .map(|(line, _)| line)
        .collect();
    let body = kept.join("\n");
    // Front matter of a Cursor rule (`---` ... `---`) is not content.
    let body = match body
        .strip_prefix("---\n")
        .and_then(|r| r.split_once("\n---\n"))
    {
        Some((_, rest)) => rest.to_string(),
        None => body,
    };
    let has_words = body
        .lines()
        .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    if has_words {
        body.trim().to_string()
    } else {
        String::new()
    }
}

/// For each line of `useful_text(raw)`, its line number in `raw`. The kept lines appear in `raw`
/// in the same order; the lines dropped in between are the SecondBrain block and `@file` pointers
/// (both skipped here) and the front matter at the top, so matching from the end assigns every
/// kept line to its own place.
fn original_line_numbers(raw: &str, text: &str) -> Vec<usize> {
    let raw = without_mark(raw).replace("\r\n", "\n");
    let line_of = |at: usize| raw[..at].matches('\n').count();
    let block = raw.find(block::BEGIN).and_then(|start| {
        raw[start..]
            .find(block::END)
            .map(|end| line_of(start)..=line_of(start + end))
    });
    let source: Vec<&str> = raw.lines().collect();
    let pointers = pointer_lines(&raw);
    let kept: Vec<&str> = text.lines().collect();
    let mut out: Vec<usize> = (1..=kept.len()).collect();
    let mut cursor = source.len();
    for (i, line) in kept.iter().enumerate().rev() {
        let want = line.trim();
        if want.is_empty() {
            continue;
        }
        let found = (0..cursor).rev().find(|&j| {
            !block.as_ref().is_some_and(|b| b.contains(&j))
                && !pointers[j]
                && source[j].trim() == want
        });
        if let Some(j) = found {
            out[i] = j + 1;
            cursor = j;
        }
    }
    out
}

/// Imports what the repository at `root` already tells agents, as repository rules.
pub fn import(d: &Dossier, root: &Path, dry_run: bool) -> Result<String> {
    let import = || import_instructions(d, root, dry_run);
    if dry_run {
        import()
    } else {
        d.with_lock(import)
    }
}

fn import_instructions(d: &Dossier, root: &Path, dry_run: bool) -> Result<String> {
    let mut candidates: Vec<PathBuf> = FILES.iter().map(|f| root.join(f)).collect();
    candidates.extend(cursor_rules(root));
    let mut rules = d.rules()?;
    let mut out = String::new();
    let mut imported = 0;
    for path in candidates.into_iter().filter(|p| p.is_file()) {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let raw = fs::read_to_string(&path).with_context(|| format!("reading {rel}"))?;
        let text = useful_text(&raw);
        if text.is_empty() {
            out.push_str(&format!("- {rel}: nothing to import\n"));
            continue;
        }
        if rules.contains(&text) {
            out.push_str(&format!("- {rel}: already in the rules\n"));
            continue;
        }
        let scope = Scope::default();
        let lines = original_line_numbers(&raw, &text);
        let flagged: Vec<String> = text
            .lines()
            .enumerate()
            .flat_map(|(i, l)| check::scan_line(&rel, lines[i], l, "working", &scope))
            .filter(|f| matches!(f.kind, Kind::Secret | Kind::Personal))
            .map(|f| format!("line {} ({})", f.line, f.rule))
            .collect();
        if !flagged.is_empty() {
            out.push_str(&format!(
                "- {rel}: skipped, it looks like it holds secrets or personal data ({}); clean it and import again\n",
                flagged.join(", ")
            ));
            continue;
        }
        imported += 1;
        out.push_str(&format!(
            "- {rel}: {} line(s) {}\n",
            text.lines().count(),
            if dry_run {
                "would be imported"
            } else {
                "imported"
            }
        ));
        // A dry run keeps the same local copy, so a later identical file is reported the same
        // way as in a real run.
        if !rules.trim().is_empty() {
            rules = format!("{}\n\n", rules.trim_end());
        }
        rules.push_str(&format!("## Imported from {rel}\n\n{text}\n"));
    }
    if out.is_empty() {
        out.push_str("No instruction files found (AGENTS.md, CLAUDE.md, GEMINI.md, .cursorrules, .cursor/rules, copilot-instructions.md).\n");
    }
    if imported > 0 && !dry_run {
        d.write_rules(&rules)?;
        out.push_str(&format!(
            "Added to the rules of {}; nothing in the repository changed.\n",
            d.meta.identity
        ));
    }
    Ok(out)
}

fn dossier_json(d: &Dossier) -> Result<serde_json::Value> {
    let mut obj = json!({
        "identity": d.meta.identity,
        "greenfield": d.meta.greenfield,
        "context": d.context()?,
        "rules": d.rules()?,
        "decisions": d.decisions()?,
        "tasks": d.tasks()?,
    });
    if let Some(map) = obj.as_object_mut() {
        for (key, value) in [
            ("context_updated_by", &d.meta.context_updated_by),
            ("rules_updated_by", &d.meta.rules_updated_by),
            ("greenfield_updated_by", &d.meta.greenfield_updated_by),
        ] {
            if let Some(by) = value {
                map.insert(key.to_string(), json!(by));
            }
        }
    }
    Ok(obj)
}

fn dossier_markdown(d: &Dossier) -> Result<String> {
    let mut s = format!("# {}\n\n", d.meta.identity);
    if d.meta.greenfield {
        let by = d
            .meta
            .greenfield_updated_by
            .as_deref()
            .and_then(crate::actor::normalize)
            .map(|actor| format!(" (by {actor})"))
            .unwrap_or_default();
        s.push_str(&format!(
            "Mode: greenfield (migrations paused; existing migrations stay untouched){by}\n\n"
        ));
    }
    s.push_str("## Context\n\n");
    if let Some(by) = d
        .meta
        .context_updated_by
        .as_deref()
        .and_then(crate::actor::normalize)
    {
        s.push_str(&format!("Updated by: {by}\n\n"));
    }
    let context = d.context()?;
    s.push_str(if context.trim().is_empty() {
        "(empty)"
    } else {
        context.trim()
    });
    s.push('\n');
    let rules = d.rules()?;
    if !rules.trim().is_empty() {
        s.push_str("\n## Rules\n\n");
        if let Some(by) = d
            .meta
            .rules_updated_by
            .as_deref()
            .and_then(crate::actor::normalize)
        {
            s.push_str(&format!("Updated by: {by}\n\n"));
        }
        s.push_str(&format!("{}\n", rules.trim()));
    }
    let decisions = d.decisions()?;
    if !decisions.is_empty() {
        s.push_str("\n## Decisions\n\n");
        for line in decisions {
            s.push_str(&format!("{line}\n"));
        }
    }
    s.push_str("\n## Tasks\n");
    for t in d.tasks()? {
        s.push_str(&format!("\n### {}\n\n", t.summary()));
        let created = match &t.created_by {
            Some(by) => format!("{} (by {by})", t.created),
            None => t.created.clone(),
        };
        let updated = match &t.updated_by {
            Some(by) => format!("{} (by {by})", t.updated),
            None => t.updated.clone(),
        };
        s.push_str(&format!("created {created}, updated {updated}\n"));
        if !t.blocked_by.is_empty() {
            let ids: Vec<String> = t.blocked_by.iter().map(|b| format!("#{b}")).collect();
            s.push_str(&format!("waits for {}\n", ids.join(", ")));
        }
        if !t.body.trim().is_empty() {
            s.push_str(&format!("\n{}\n", t.body.trim()));
        }
    }
    Ok(s)
}

/// Refuses a path inside a Git repository (the data folder itself excepted), and any other path
/// while Git cannot say whether it is in one.
pub fn ensure_outside_repo(home: &Home, path: &Path) -> Result<()> {
    let target = resolved(path);
    if target.starts_with(resolved(&home.root)) {
        return Ok(());
    }
    // The path as given counts only when Git finds a repository there: it can have a form that
    // Git does not accept. The resolved path, where `missing/../../repo/x` really lands, decides.
    let inside = in_repo(path).unwrap_or(false) || in_repo(&plain(&target)).with_context(|| {
        format!(
            "could not determine whether {} is inside a Git repository, so nothing was exported",
            path.display()
        )
    })?;
    if inside {
        bail!(
            "{} is inside a Git repository; the dossier must not be written there",
            path.display()
        );
    }
    Ok(())
}

/// Whether the nearest existing folder of `path` is inside a Git work tree; an error when Git
/// cannot answer.
fn in_repo(path: &Path) -> Result<bool> {
    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(p) if !p.as_os_str().is_empty() => probe = p,
            _ => break,
        }
    }
    let folder = if probe.is_dir() {
        Some(probe)
    } else {
        probe.parent()
    };
    match folder {
        Some(folder) => Ok(crate::git::work_tree(folder)?.is_some()),
        None => Ok(false),
    }
}

/// `path` without the Windows `\\?\` prefix, which Git does not accept and which reads badly in
/// messages: `\\?\C:\x` becomes `C:\x` and `\\?\UNC\server\share\x` becomes `\\server\share\x`.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// `path` made absolute with links and `..` resolved: the nearest existing ancestor is
/// canonicalized and the missing rest is appended, `.` and `..` applied by hand. Both sides of
/// a comparison go through here, so the same canonical form (`\\?\` on Windows) is compared.
fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut base = absolute.as_path();
    let mut rest = Vec::new();
    let canonical = loop {
        if let Ok(c) = fs::canonicalize(base) {
            break c;
        }
        match (base.parent(), base.components().next_back()) {
            (Some(parent), Some(last)) => {
                rest.push(last.as_os_str().to_os_string());
                base = parent;
            }
            _ => break base.to_path_buf(),
        }
    };
    let mut out = canonical;
    for part in rest.into_iter().rev() {
        match part.to_str() {
            Some(".") | Some("") => {}
            Some("..") => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out
}

/// What an export of `dossiers` does not contain: a line with the number of archived tasks and
/// decisions and one with the number of findings, empty when there are none. An archive that cannot be read is named in the line and
/// does not stop the export, which holds nothing from it.
pub fn left_out_note(dossiers: &[Dossier]) -> String {
    let count = || -> Result<(usize, usize)> {
        let (mut tasks, mut decisions) = (0, 0);
        for d in dossiers {
            tasks += d.archived_tasks()?.len();
            decisions += d.archived_decisions()?.len();
        }
        Ok((tasks, decisions))
    };
    let findings: Result<usize> = dossiers.iter().map(Dossier::finding_count).sum();
    let findings = match findings {
        Ok(0) => String::new(),
        Ok(n) => format!("Left out {n} finding(s); read them with `sb finding list`.\n"),
        Err(e) => format!("Left out the findings; they could not be counted: {e:#}\n"),
    };
    let archived = match count() {
        Ok((0, 0)) => String::new(),
        Ok((tasks, decisions)) => {
            format!("Left out {tasks} archived task(s) and {decisions} archived decision(s).\n")
        }
        Err(e) => {
            format!("Left out the archived tasks and decisions; they could not be counted: {e:#}\n")
        }
    };
    archived + &findings
}

/// A dossier (or several) as Markdown or JSON.
pub fn export(dossiers: &[Dossier], format: &str) -> Result<String> {
    match format.to_ascii_lowercase().as_str() {
        "md" | "markdown" => {
            let parts: Result<Vec<String>> = dossiers.iter().map(dossier_markdown).collect();
            Ok(parts?.join("\n---\n\n"))
        }
        "json" => {
            let all: Result<Vec<serde_json::Value>> = dossiers.iter().map(dossier_json).collect();
            let all = all?;
            let value = if all.len() == 1 {
                all.into_iter().next().unwrap_or_default()
            } else {
                json!(all)
            };
            Ok(serde_json::to_string_pretty(&value)? + "\n")
        }
        other => bail!("unknown format '{other}' (use md or json)"),
    }
}

#[cfg(test)]
mod tests {
    use super::{original_line_numbers, plain, resolved, useful_text};
    use std::path::{Path, PathBuf};

    #[test]
    fn plain_strips_the_verbatim_prefix() {
        assert_eq!(plain(Path::new(r"\\?\C:\x\y")), PathBuf::from(r"C:\x\y"));
        assert_eq!(
            plain(Path::new(r"\\?\UNC\server\share\x")),
            PathBuf::from(r"\\server\share\x")
        );
        // Other verbatim forms and ordinary paths are left as they are.
        assert_eq!(
            plain(Path::new(r"\\?\Volume{1}\x")),
            PathBuf::from(r"\\?\Volume{1}\x")
        );
        assert_eq!(plain(Path::new("/tmp/x")), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn kept_lines_map_to_their_lines_in_the_file() {
        // Split so the pointer line does not read as an address to the publication scan.
        let raw = concat!(
            "---\nRun tests.\n---\n",
            "@AGENTS.md\nRun tests.\n\nShip.\n"
        );
        let text = useful_text(raw);
        assert_eq!(text, "Run tests.\n\nShip.");
        // The front matter repeats the first kept line; the blank line keeps its own index.
        assert_eq!(original_line_numbers(raw, &text), vec![5, 2, 7]);
    }

    #[test]
    fn resolved_paths_apply_dot_dot_after_the_existing_ancestor() {
        let base = crate::temp::folder("portable", "resolved");
        std::fs::create_dir_all(base.join("a")).unwrap();
        std::fs::create_dir_all(base.join("b")).unwrap();
        let canonical = std::fs::canonicalize(&base).unwrap();
        assert_eq!(
            resolved(&base.join("a").join("..").join("b").join("new.sbkb")),
            canonical.join("b").join("new.sbkb")
        );
        assert_eq!(
            resolved(
                &base
                    .join("a")
                    .join("missing")
                    .join("..")
                    .join("..")
                    .join("b")
            ),
            canonical.join("b")
        );
        assert!(
            !resolved(&base.join("a").join("..").join("b")).starts_with(resolved(&base.join("a")))
        );
    }

    #[test]
    fn useful_text_drops_the_block_pointers_and_front_matter() {
        assert_eq!(useful_text("@AGENTS.md\n"), "");
        let with_block = format!(
            "Be brief.\n\n{}\n## SecondBrain\nx\n{}\n",
            crate::block::BEGIN,
            crate::block::END
        );
        assert_eq!(useful_text(&with_block), "Be brief.");
        assert_eq!(useful_text("# Title only\n"), "");
        assert_eq!(
            useful_text("---\nalwaysApply: true\n---\nUse tabs.\n"),
            "Use tabs."
        );
    }

    #[test]
    fn a_line_with_an_at_sign_in_a_code_block_is_kept() {
        let raw = concat!(
            "@",
            "Override\nUse it:\n````java\n```\n@",
            "Override\n````\n@",
            "Override\n~~~\n@",
            "Test\n"
        );
        let text = useful_text(raw);
        assert_eq!(text, "Use it:\n````java\n```\n@Override\n````\n~~~\n@Test");
        // The pointers with the same text as a kept line are not taken for it.
        assert_eq!(original_line_numbers(raw, &text), vec![2, 3, 4, 5, 6, 8, 9]);
    }
}
