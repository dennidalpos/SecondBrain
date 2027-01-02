//! Operations shared by the command line and the MCP server; each returns the text to show.

use crate::block;
use crate::git;
use crate::index;
use crate::store::{Dossier, Home, write_atomic};
use crate::task::Task;
use anyhow::{Context as _, Result, anyhow, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const CONTEXT_TASK_LIMIT: usize = 30;
const SEARCH_LIMIT: usize = 50;

/// The first line of a search that was answered without the index.
const INDEX_BUSY: &str = "The search index could not be used because another sb process is using it, so the context, decisions and tasks were searched for the whole text of the query. Try again later.";
const INDEX_UNUSABLE: &str = "The search index could not be used, so the context, decisions and tasks were searched for the whole text of the query. Run `sb doctor` to check the index.";

/// `sb context --compact` without a budget.
pub const COMPACT_BUDGET: usize = 1500;
/// A state larger than this many tokens is worth compacting (doctor warns).
pub const CONTEXT_WARN_TOKENS: usize = 3000;

/// Open tasks in working order: in progress, then priority (unset last), then id.
pub fn sort_open(tasks: &mut [Task]) {
    tasks.sort_by_key(|t| (t.status.rank(), t.priority.unwrap_or(9), t.id));
}

pub fn context_text(home: &Home, d: &Dossier) -> Result<String> {
    context_with_budget(home, d, None)
}

/// A rough token count: one token per four characters.
pub fn tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Cuts a line to `max` characters, ending with an ellipsis.
fn clip(line: &str, max: usize) -> String {
    if line.chars().count() <= max {
        return line.to_string();
    }
    let mut s: String = line.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

/// The context of a repository. With `budget` (in tokens, estimated) it stays within that size:
/// the repository rules come in full and the state is trimmed by heading only when it is large; then open tasks (in progress
/// first), recent decisions (newest first, long ones clipped) and skills share what is left, and
/// each omission says how to read the rest. Without a budget the usual limits apply.
pub fn context_with_budget(home: &Home, d: &Dossier, budget: Option<usize>) -> Result<String> {
    context_with_options(home, d, budget, false)
}

/// Splits Markdown into a preamble and sections that start at a heading (outside code fences).
fn sections(text: &str) -> (String, Vec<(String, String)>) {
    let mut pre = String::new();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if !fenced && line.starts_with('#') && line.trim_start_matches('#').starts_with(' ') {
            out.push((
                line.trim_start_matches('#').trim().to_string(),
                String::new(),
            ));
        }
        let target = match out.last_mut() {
            Some((_, body)) => body,
            None => &mut pre,
        };
        target.push_str(line);
        target.push('\n');
    }
    (pre, out)
}

/// Keeps a Markdown state within `max` tokens by dropping whole sections (split by headings).
/// The preamble stays; sections about the current state, next steps, decisions or rules go
/// first, then the others in document order. Dropped sections are named in a pointer line.
pub fn trim_sections(text: &str, max: usize) -> String {
    if tokens(text) <= max {
        return text.to_string();
    }
    let (pre, secs) = sections(text);
    let urgent = |h: &str| {
        let h = h.to_lowercase();
        [
            "current",
            "state",
            "next",
            "open",
            "todo",
            "decision",
            "rule",
            "constraint",
        ]
        .iter()
        .any(|k| h.contains(k))
    };
    let mut order: Vec<usize> = (0..secs.len()).collect();
    order.sort_by_key(|i| (!urgent(&secs[*i].0), *i));
    let mut left = max.saturating_sub(tokens(&pre) + 40);
    let mut keep = vec![false; secs.len()];
    for i in order {
        let cost = tokens(&secs[i].1);
        if cost <= left {
            left -= cost;
            keep[i] = true;
        }
    }
    let mut s = pre;
    let mut omitted = Vec::new();
    for (i, (head, body)) in secs.iter().enumerate() {
        if keep[i] {
            s.push_str(body);
        } else {
            omitted.push(head.as_str());
        }
    }
    if !omitted.is_empty() {
        if !s.ends_with('\n') {
            s.push('\n');
        }
        s.push_str(&format!(
            "\n({} sections omitted: {}; read all with `sb context --budget 0`)\n",
            omitted.len(),
            omitted.join(", ")
        ));
    }
    s
}

/// Like `context_with_budget`; `compact` also trims to a default budget when none is set.
pub fn context_with_options(
    home: &Home,
    d: &Dossier,
    budget: Option<usize>,
    compact: bool,
) -> Result<String> {
    render_context(home, d, budget, compact, None)
}

pub(crate) fn context_at(
    home: &Home,
    d: &Dossier,
    budget: Option<usize>,
    compact: bool,
    checkout: &Path,
) -> Result<String> {
    render_context(home, d, budget, compact, Some(checkout))
}

fn render_context(
    home: &Home,
    d: &Dossier,
    budget: Option<usize>,
    compact: bool,
    checkout: Option<&Path>,
) -> Result<String> {
    let budget = budget.or(compact.then_some(COMPACT_BUDGET));
    let mut s = format!("# {}\n\n", d.meta.identity);
    if d.meta.greenfield {
        let by = d
            .meta
            .greenfield_updated_by
            .as_deref()
            .and_then(crate::actor::normalize)
            .map(|actor| format!(" (enabled by {actor})"))
            .unwrap_or_default();
        s.push_str(&format!(
            "## Greenfield mode\n\n\
             Greenfield mode is enabled for this repository{by}. Do not create or run new database \
             migrations; update the base schema directly and leave any existing migrations \
             untouched until the owner disables greenfield (`sb greenfield off`).\n\n"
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
    if context.trim().is_empty() {
        s.push_str(
            "(empty: follow `sb guide onboarding` or `get_guide` with topic `onboarding`)\n",
        );
    } else {
        let text = match budget {
            Some(b) => trim_sections(context.trim_end(), (b / 2).max(200)),
            None => context.trim_end().to_string(),
        };
        s.push_str(text.trim_end());
        s.push('\n');
    }
    let rules = d.rules()?;
    if !rules.trim().is_empty() {
        s.push_str("\n## Repository rules\n\n");
        if let Some(by) = d
            .meta
            .rules_updated_by
            .as_deref()
            .and_then(crate::actor::normalize)
        {
            s.push_str(&format!("Updated by: {by}\n\n"));
        }
        s.push_str(rules.trim_end());
        s.push('\n');
    }
    let fixed = tokens(&s);

    let (mut open, mut done): (Vec<Task>, Vec<Task>) =
        d.tasks()?.into_iter().partition(Task::is_open);
    sort_open(&mut open);
    let decisions = d.decisions()?;
    let skills = crate::skills::list(home)?;

    // What is left after the fixed part, split: tasks first, then decisions, then skills.
    let mut left = budget.map(|b| b.saturating_sub(fixed + 40));

    // Tasks (best first).
    let task_cap = left.map(|l| l / 2);
    let mut task_lines = Vec::new();
    let mut used = 0;
    let now = crate::date::now_secs();
    for t in open.iter().take(CONTEXT_TASK_LIMIT) {
        let claim = match (t.claimed_by.as_deref(), t.claimed_until) {
            (Some(holder), Some(until)) if until > now => {
                format!(" (claimed by {})", clip(holder, 80))
            }
            (_, Some(_)) if t.status == crate::task::Status::Doing => " (claim expired)".into(),
            _ if !t.interview_ready() => " (interview required)".into(),
            _ => String::new(),
        };
        let line = format!("- {}{claim}\n", clip(&t.summary(), 200));
        let cost = tokens(&line);
        // A tight budget still shows the first few tasks.
        if task_cap.is_some_and(|c| used + cost > c) && task_lines.len() >= 3 {
            break;
        }
        used += cost;
        task_lines.push(line);
    }
    left = left.map(|l| l.saturating_sub(used));
    s.push_str(&format!("\n## Open tasks ({})\n\n", open.len()));
    for l in &task_lines {
        s.push_str(l);
    }
    if open.len() > task_lines.len() {
        s.push_str(&format!(
            "- ... {} more: `sb task list`\n",
            open.len() - task_lines.len()
        ));
    }
    let round = crate::round::overview(d)?;
    if !round.is_empty() {
        left = left.map(|l| l.saturating_sub(tokens(&round)));
        s.push_str(&format!("\n{round}"));
    }

    if let Some(checkout) = checkout {
        let short = compact || budget.is_some_and(|budget| budget < 2_000);
        let recovery = crate::checkpoint::overview(d, checkout, short);
        if !recovery.is_empty() {
            s.push_str("\n## Repository recovery\n\n");
            s.push_str(&recovery);
        }
        if !done.is_empty() {
            done.sort_by(|a, b| (&b.updated, b.id).cmp(&(&a.updated, a.id)));
            s.push_str("\n## Recently completed tasks\n\n");
            for task in done.iter().take(if short { 3 } else { 6 }) {
                s.push_str(&format!("- {}\n", clip(&task.summary(), 200)));
            }
        }
    }

    // Decisions (newest first in the budget, printed oldest to newest).
    if !decisions.is_empty() {
        let cap = left.map(|l| l * 3 / 5);
        let mut kept: Vec<String> = Vec::new();
        let mut used = 0;
        for line in decisions.iter().rev().take(10) {
            // A line is kept whole when it fits, clipped when only a short form fits.
            let mut text = line.clone();
            let mut cost = tokens(&text) + 1;
            if cap.is_some_and(|c| used + cost > c) {
                text = clip(line, 240);
                cost = tokens(&text) + 1;
                if cap.is_some_and(|c| used + cost > c) && !kept.is_empty() {
                    break;
                }
            }
            used += cost;
            kept.push(text);
        }
        left = left.map(|l| l.saturating_sub(used));
        s.push_str("\n## Recent decisions\n\n");
        for line in kept.iter().rev() {
            s.push_str(line);
            s.push('\n');
        }
        if budget.is_some() && decisions.len() > kept.len() {
            s.push_str(&format!(
                "- ... {} older: `sb search <words>`\n",
                decisions.len() - kept.len()
            ));
        }
    }

    // Sources: counts per PARA group and the newest titles.
    if let Some(section) = crate::kb::overview(d, left)? {
        left = left.map(|l| l.saturating_sub(tokens(&section)));
        s.push_str(&section);
    }

    // Skills: with descriptions while they fit, then names only.
    if !skills.is_empty() {
        let full: Vec<String> = skills
            .iter()
            .map(|k| format!("- {}: {}\n", k.name, clip(&k.description, 90)))
            .collect();
        let names = format!(
            "- {}\n",
            skills
                .iter()
                .map(|k| k.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        s.push_str("\n## Skills (read one with `sb skill show <name>`)\n\n");
        let all_cost: usize = full.iter().map(|l| tokens(l)).sum();
        if budget.is_none() {
            for k in &skills {
                s.push_str(&format!("- {}: {}\n", k.name, k.description));
            }
        } else if left.is_none_or(|l| all_cost <= l) {
            full.iter().for_each(|l| s.push_str(l));
        } else {
            s.push_str(&names);
        }
    }
    Ok(s)
}

/// The general rules and, for a repository, its own rules.
pub fn rules_text(home: &Home, d: Option<&Dossier>) -> Result<String> {
    let general = home.rules()?;
    let mut s = String::from("## General rules\n\n");
    s.push_str(general.trim());
    s.push('\n');
    if let Some(d) = d {
        s.push_str(&format!("\n## Rules of {}\n\n", d.meta.identity));
        let r = d.rules()?;
        if r.trim().is_empty() {
            s.push_str("(none: set them with `sb rules set`)\n");
        } else {
            s.push_str(r.trim());
            s.push('\n');
        }
    }
    Ok(s)
}

/// One line per task of `tasks`. Blockers are looked up in `all`, so a filtered list still names
/// an open blocker it does not show.
pub fn task_list_text(tasks: &[Task], all: &[Task]) -> String {
    if tasks.is_empty() {
        return "No tasks.\n".into();
    }
    // Columns: number, status, priority when any task has one, then title and notes.
    let id_width = tasks
        .iter()
        .map(|t| t.id.to_string().len())
        .max()
        .unwrap_or(1);
    let status_width = tasks
        .iter()
        .map(|t| t.status.as_str().len())
        .max()
        .unwrap_or(4);
    let priorities = tasks.iter().any(|t| t.priority.is_some());
    let now = crate::date::now_secs();
    tasks
        .iter()
        .map(|t| {
            let mut line = format!(
                "#{:<id_width$}  {:<status_width$}  ",
                t.id,
                t.status.as_str()
            );
            if priorities {
                let priority = t.priority.map(|p| format!("P{p}")).unwrap_or_default();
                line.push_str(&format!("{priority:<2}  "));
            }
            line.push_str(&t.title);
            if t.needs_user {
                line.push_str(" · needs input");
            }
            let waits: Vec<String> = t
                .blocked_by
                .iter()
                .filter(|b| all.iter().any(|x| x.id == **b && x.is_open()))
                .map(|b| format!("#{b}"))
                .collect();
            if !waits.is_empty() {
                line.push_str(&format!(" · waits for {}", waits.join(", ")));
            }
            if let (Some(by), true) = (&t.claimed_by, t.is_claimed(now)) {
                line.push_str(&format!(" · held by {by}"));
            }
            line.push('\n');
            line
        })
        .collect()
}

pub fn task_text(t: &Task) -> String {
    let created = match &t.created_by {
        Some(by) => format!("{} (by {by})", t.created),
        None => t.created.clone(),
    };
    let updated = match &t.updated_by {
        Some(by) => format!("{} (by {by})", t.updated),
        None => t.updated.clone(),
    };
    let mut rows: Vec<(&str, String)> = vec![("Created", created), ("Updated", updated)];
    if !t.blocked_by.is_empty() {
        let ids: Vec<String> = t.blocked_by.iter().map(|id| format!("#{id}")).collect();
        rows.push(("Blocked by", ids.join(", ")));
    }
    if let (Some(by), true) = (&t.claimed_by, t.is_claimed(crate::date::now_secs())) {
        rows.push(("Held by", by.clone()));
    }
    let interview = if t.interview_ready() {
        "confirmed"
    } else {
        "required before starting"
    };
    rows.push(("Interview", interview.into()));
    if t.interview_ready() {
        let commits = if t.interview_allows_commit() {
            "authorized"
        } else {
            "not authorized"
        };
        rows.push(("Runner commits", commits.into()));
    }
    if let Some(accept) = &t.accept {
        rows.push(("Acceptance command", accept.clone()));
    }
    rows.push(("Interview revision", t.interview_revision()));
    let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0) + 1;
    let mut s = format!("{}\n\n", t.summary());
    for (label, value) in rows {
        s.push_str(&format!("{:<width$} {value}\n", format!("{label}:")));
    }
    if !t.body.is_empty() {
        s.push('\n');
        s.push_str(&t.body);
        s.push('\n');
    }
    s
}

pub fn greenfield_status(d: &Dossier) -> String {
    if d.meta.greenfield {
        format!(
            "{}: greenfield is enabled (migrations paused; existing migrations stay untouched).\n",
            d.meta.identity
        )
    } else {
        format!(
            "{}: greenfield is disabled (normal versioned migrations).\n",
            d.meta.identity
        )
    }
}

pub fn set_greenfield(d: &Dossier, enabled: bool) -> Result<String> {
    set_greenfield_by(d, enabled, crate::actor::DEFAULT)
}

pub fn set_greenfield_by(d: &Dossier, enabled: bool, by: &str) -> Result<String> {
    let changed = d.set_greenfield_by(enabled, by)?;
    Ok(match (enabled, changed) {
        (true, true) => format!(
            "{}: greenfield enabled (migrations paused; existing migrations stay untouched).\n",
            d.meta.identity
        ),
        (true, false) => format!(
            "{}: greenfield is already enabled (migrations paused; existing migrations stay untouched).\n",
            d.meta.identity
        ),
        (false, true) => format!(
            "{}: greenfield disabled (normal versioned migrations resumed).\n",
            d.meta.identity
        ),
        (false, false) => format!(
            "{}: greenfield is already disabled (normal versioned migrations).\n",
            d.meta.identity
        ),
    })
}

pub fn repos_text(home: &Home) -> Result<String> {
    let all = home.dossiers()?;
    if all.is_empty() {
        return Ok("No repositories yet: run `sb add` inside one.\n".into());
    }
    let mut rows = Vec::new();
    for d in all {
        let open = d.tasks()?.iter().filter(|t| t.is_open()).count();
        let state = if d.meta.greenfield {
            format!("{open} open, greenfield")
        } else {
            format!("{open} open")
        };
        let path = d
            .meta
            .paths
            .first()
            .cloned()
            .unwrap_or_else(|| "no checkout recorded".into());
        rows.push((d.meta.identity.clone(), state, path));
    }
    let name_width = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
    let open_width = rows.iter().map(|r| r.1.len()).max().unwrap_or(0);
    let mut s = String::new();
    for (name, open, path) in rows {
        s.push_str(&format!(
            "{name:<name_width$}  {open:>open_width$}  {path}\n"
        ));
    }
    Ok(s)
}

pub fn search_text(dossiers: &[Dossier], query: &str) -> Result<String> {
    Ok(format_hits(plain_hits(dossiers, query)?, query))
}

fn plain_hits(dossiers: &[Dossier], query: &str) -> Result<Vec<String>> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Err(anyhow!("the search text is empty"));
    }
    let mut hits = Vec::new();
    for d in dossiers.iter().filter(|d| d.is_stored()) {
        match text_hits(d, &q) {
            Ok(found) => hits.extend(found),
            // Forgotten by another process while it was read.
            Err(_) if !d.is_stored() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(hits)
}

/// The best sources of each dossier. They have an index of their own, in the dossier's `kb.db`,
/// so this needs no index lock. The second value is a line for each dossier whose sources cannot
/// be searched: without it the answer would look complete.
fn source_hits(dossiers: &[Dossier], query: &str) -> (Vec<String>, String) {
    let (mut hits, mut notice) = (Vec::new(), String::new());
    for d in dossiers.iter().filter(|d| d.is_stored()) {
        let found = crate::kb::search(d, query, None, 3);
        // Forgotten by another process while it was searched.
        if !d.is_stored() {
            continue;
        }
        let id = &d.meta.identity;
        match found {
            Ok(found) => hits.extend(
                found
                    .iter()
                    .map(|h| format!("{id} {}", crate::kb::hit_line(h))),
            ),
            Err(error) => notice.push_str(&format!(
                "The sources of {id} could not be searched ({error:#}); run `sb doctor`.\n"
            )),
        }
    }
    (hits, notice)
}

/// The lines of one dossier that contain `q`, which is in lower case.
fn text_hits(d: &Dossier, q: &str) -> Result<Vec<String>> {
    let mut hits = Vec::new();
    let id = &d.meta.identity;
    for line in d
        .context()?
        .lines()
        .filter(|l| l.to_lowercase().contains(q))
    {
        hits.push(format!("{id} context: {}", line.trim()));
    }
    for line in d
        .decisions()?
        .iter()
        .filter(|l| l.to_lowercase().contains(q))
    {
        hits.push(format!("{id} decision {}", line.trim_start_matches("- ")));
    }
    for line in d
        .archived_decisions()?
        .iter()
        .filter(|l| l.to_lowercase().contains(q))
    {
        let line = line.trim_start_matches("- ");
        hits.push(format!("{id} decision (archived) {line}"));
    }
    let found = |t: &Task| t.title.to_lowercase().contains(q) || t.body.to_lowercase().contains(q);
    for t in d.tasks()?.iter().filter(|t| found(t)) {
        hits.push(format!("{id} {}", t.summary()));
    }
    for t in d.archived_tasks()?.iter().filter(|t| found(t)) {
        hits.push(format!("{id} {} (archived)", t.summary()));
    }
    for f in d.findings()?.iter().filter(|f| found(f)) {
        hits.push(format!("{id} {}", crate::findings::summary(f)));
    }
    Ok(hits)
}

fn format_hits(hits: Vec<String>, query: &str) -> String {
    if hits.is_empty() {
        return format!(
            "Nothing found for '{query}'.
"
        );
    }
    let total = hits.len();
    let mut s: String = hits
        .into_iter()
        .take(SEARCH_LIMIT)
        .map(|h| {
            h + "
"
        })
        .collect();
    if total > SEARCH_LIMIT {
        s.push_str(&format!(
            "... {} more results; narrow the search
",
            total - SEARCH_LIMIT
        ));
    }
    s
}

/// Ranked search (SQLite FTS5, BM25). If the index is damaged it is rebuilt once; if it still
/// fails, the plain substring search and the sources answer instead, after a line that says so.
/// An index that cannot be locked is not damaged: it is left alone and the plain search answers
/// without a second wait.
pub fn search(home: &Home, dossiers: &[Dossier], query: &str) -> Result<String> {
    search_within(home, dossiers, query, index::LOCK_WAIT)
}

pub(crate) fn search_within(
    home: &Home,
    dossiers: &[Dossier],
    query: &str,
    wait: Duration,
) -> Result<String> {
    if query.trim().is_empty() {
        return Err(anyhow!("the search text is empty"));
    }
    // Only punctuation: no index can look for it, so nothing is wrong with this one.
    if index::terms(query).is_empty() {
        return search_text(dossiers, query);
    }
    let mut busy = false;
    for attempt in 0..2 {
        match index::search_within(home, dossiers, query, wait) {
            Ok(mut hits) => {
                let (sources, notice) = source_hits(dossiers, query);
                hits.extend(sources);
                return Ok(notice + &format_hits(hits, query));
            }
            Err(error) if attempt == 0 && !index::is_not_locked(&error) => {
                if let Err(error) = index::reset_within(home, wait)
                    && index::is_not_locked(&error)
                {
                    busy = index::is_busy(&error);
                    break;
                }
            }
            Err(error) => {
                busy = index::is_busy(&error);
                break;
            }
        }
    }
    let mut hits = plain_hits(dossiers, query)?;
    let (sources, unsearched) = source_hits(dossiers, query);
    hits.extend(sources);
    let notice = if busy { INDEX_BUSY } else { INDEX_UNUSABLE };
    Ok(format!(
        "{notice}\n{unsearched}{}",
        format_hits(hits, query)
    ))
}

pub(crate) fn read_link_file(path: &Path) -> Result<Option<String>> {
    if path.is_symlink() {
        return Err(anyhow!(
            "refusing to replace symbolic link {}",
            path.display()
        ));
    }
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Refuses a file whose block has no clear start and end: replacing or removing it could take
/// text a person wrote between the markers.
fn ensure_markers(path: &Path, text: &str) -> Result<()> {
    if block::markers_valid(text) {
        return Ok(());
    }
    Err(anyhow!(
        "{} has ambiguous SecondBrain markers; restore one complete managed block, or remove the markers, and try again",
        path.display()
    ))
}

/// Writes the SecondBrain block into AGENTS.md and the pointer files that are asked for.
pub fn link_files(root: &Path, rules: &str, files: &[String]) -> Result<Vec<String>> {
    let mut msgs = Vec::new();
    for f in files {
        match f.trim().to_lowercase().as_str() {
            "agents" => {
                let path = root.join("AGENTS.md");
                let old = read_link_file(&path)?.unwrap_or_default();
                ensure_markers(&path, &old)?;
                let new = block::upsert(&old, &block::body(rules));
                if new != old {
                    write_atomic(&path, &new)?;
                    msgs.push(format!("updated {}", path.display()));
                }
            }
            name @ ("claude" | "gemini") => {
                let file = if name == "claude" {
                    "CLAUDE.md"
                } else {
                    "GEMINI.md"
                };
                let path = root.join(file);
                match read_link_file(&path)? {
                    None => {
                        write_atomic(&path, "@AGENTS.md\n")?;
                        msgs.push(format!("created {} (points to AGENTS.md)", path.display()));
                    }
                    Some(text) if text.contains("@AGENTS.md") => {}
                    Some(_) => msgs.push(format!(
                        "{file} exists and does not import AGENTS.md: add a line `@AGENTS.md` so the agent reads the SecondBrain block"
                    )),
                }
            }
            "" => {}
            other => {
                return Err(anyhow!(
                    "unknown file kind '{other}' (use agents, claude, gemini)"
                ));
            }
        }
    }
    Ok(msgs)
}

/// Records a checkout without replacing its existing dossier or private notes.
pub fn link_checkout(
    home: &Home,
    folder: &Path,
    files: &[String],
    init_home: bool,
    greenfield: bool,
    by: Option<&str>,
) -> Result<String> {
    let (root, identity) = checkout(folder)?;
    if init_home && !home.is_initialized() {
        home.init()?;
    }
    home.require()?;
    // Read before anything is written, so unreadable rules leave no half-linked checkout.
    let rules = if files.is_empty() {
        String::new()
    } else {
        home.rules()?
    };
    let root_path = Path::new(&root);
    let (dossier, created) = match home.find_checkout(&identity, root_path)? {
        Some(dossier) => (dossier, false),
        None => home.find_or_create(&identity)?,
    };
    dossier.with_lock(|| {
        let mut dossier = Dossier::load(&dossier.dir)?;
        let context_is_empty = dossier.context()?.trim().is_empty();
        let mut meta_changed = dossier.add_path(&root);
        if greenfield && !dossier.meta.greenfield {
            dossier.meta.greenfield = true;
            dossier.meta.greenfield_updated_by = Some(crate::actor::from_cli(by));
            meta_changed = true;
        }
        if meta_changed {
            dossier.save_meta()?;
        }
        let own = dossier.meta.identity.clone();
        let mut result = format!("{} {own}\n", if created { "Added" } else { "Already added:" });
        if dossier.meta.greenfield {
            result.push_str(
                "- Greenfield: enabled (migrations paused; existing migrations stay untouched)\n",
            );
        }
        if own.starts_with("local/") && !identity.starts_with("local/") {
            result.push_str(&format!(
                "This checkout now has the remote {identity}: run `sb relink {own}` here so the dossier takes that identity.\n"
            ));
        }
        if !files.is_empty() {
            for message in link_files(root_path, &rules, files)? {
                result.push_str(&format!("- {message}\n"));
            }
        }
        // The pre-push hook that runs `sb check` is on by default in every added checkout.
        match crate::check::install_hook(root_path, false) {
            Ok(message) => result.push_str(&format!("- {message}")),
            Err(error) => result.push_str(&format!("- Pre-push hook not installed: {error:#}\n")),
        }
        result.push_str(&format!("Dossier: {}\n", dossier.dir.display()));
        if context_is_empty {
            result.push_str("Initial context is empty. Use `sb guide onboarding` or `get_guide` with topic `onboarding` to analyze the checkout and save a starting dossier.\n");
        }
        Ok(result)
    })
}

/// Points a dossier at the folder it moved to, or renames it when the checkout gained, lost or
/// changed its GitHub remote. The identity of a local repository follows its folder, so a moved or renamed
/// checkout would otherwise get a new, empty dossier, and so would a second clone of a repository
/// published after it was added. Folders that no longer exist are forgotten.
pub fn relink(home: &Home, spec: &str, folder: &Path) -> Result<String> {
    relink_within(home, spec, folder, index::LOCK_WAIT, || ())
}

/// What a relink will do, decided from the state on disk.
struct RelinkPlan {
    root: String,
    identity: String,
    marker: Option<String>,
    target: Dossier,
    /// Where the dossier goes when it takes the checkout's identity.
    new_dir: Option<PathBuf>,
    /// Another dossier that records this folder.
    current: Option<Dossier>,
}

fn plan_relink(home: &Home, spec: &str, folder: &Path) -> Result<RelinkPlan> {
    let (root, identity) = checkout(folder)?;
    let root_path = Path::new(&root);
    let target = home.resolve_repo(Some(spec), folder)?;
    // The dossier takes the checkout's identity when exactly one of the two has a GitHub remote:
    // the remote was removed, or it was added after the repository. Two different GitHub
    // identities need the same root commit as well, two equal ones have nothing to relink, and
    // two local ones keep the dossier's.
    let from_local = target.meta.identity.starts_with("local/");
    let publish = from_local && !identity.starts_with("local/");
    let replace = !from_local && !identity.starts_with("local/");
    let migrate = publish || !from_local;
    if replace && target.meta.identity == identity {
        bail!(
            "{} has a GitHub remote; its dossier follows the remote, so there is nothing to relink",
            target.meta.identity
        );
    }
    let marker = git::root_commit(root_path);
    // Only a relink records the root commit. Before the first one, a checkout that is still
    // available supplies it.
    let mut recorded = target.meta.root.clone();
    if recorded.is_none() {
        for path in target.meta.paths.iter().map(Path::new) {
            if path != root_path && recorded_work_tree(path)?.as_deref() == Some(path) {
                recorded = git::root_commit(path);
            }
            if recorded.is_some() {
                break;
            }
        }
    }
    if let (Some(recorded), Some(actual)) = (&recorded, &marker)
        && recorded != actual
    {
        bail!(
            "this folder has a different Git history than the one recorded for {}; it looks like another repository",
            target.meta.identity
        );
    }
    if replace && (recorded.is_none() || marker.is_none()) {
        bail!(
            "{old} and this checkout ({identity}) have different remotes, and {unknown}, so sb cannot tell whether they are the same repository; if they are, go through the local identity: run `git remote remove origin`, then `sb relink {old}`, add the new remote again and run `sb relink` with the local/ identity that `sb repos` then shows",
            old = target.meta.identity,
            unknown = if marker.is_none() {
                "this checkout has no commit"
            } else {
                "no root commit is recorded for the dossier"
            },
        );
    }
    // Once renamed, the dossier is found by its remote only, so a recorded checkout without that
    // remote would lose it.
    if publish || replace {
        for path in target.meta.paths.iter().map(Path::new) {
            if path == root_path {
                continue;
            }
            if let Some(other) = recorded_work_tree(path)?
                && git::identity(&other) != identity
            {
                bail!(
                    "{} also records {}, which does not have the remote {identity}; add that remote there or run `sb unlink` in it first",
                    target.meta.identity,
                    path.display()
                );
            }
        }
    }
    let new_dir = migrate.then(|| home.repos_dir().join(crate::store::slug(&identity)));
    if let Some(new_dir) = &new_dir
        && new_dir.exists()
    {
        // Without repo.json no command can find the folder, `sb forget` included.
        if !new_dir.join("repo.json").is_file() {
            bail!(
                "the folder {} for {identity} already exists and is not a dossier (no repo.json); look into it, then move or delete it by hand before relinking",
                new_dir.display()
            );
        }
        bail!(
            "a dossier for {identity} already exists; resolve it before relinking (`sb forget {identity}` deletes one that is not used, after a backup)"
        );
    }
    let current = home
        .find_checkout(&identity, root_path)?
        .filter(|dossier| dossier.dir != target.dir && dossier.has_path(&root));
    Ok(RelinkPlan {
        root,
        identity,
        marker,
        target,
        new_dir,
        current,
    })
}

/// `after_rename` runs right after the dossier folder was renamed: a test acts there as another
/// program that still writes to the old folder.
pub(crate) fn relink_within(
    home: &Home,
    spec: &str,
    folder: &Path,
    wait: Duration,
    after_rename: impl FnOnce(),
) -> Result<String> {
    home.require()?;
    let mut plan = plan_relink(home, spec, folder)?;
    // A new identity leaves the text under the old one in the index, so the index goes too. The
    // lock is held to the end, so that no search indexes the old identity between the renaming
    // and the reset. The plan is made again under it: nothing it says is older than the wait.
    let lock = if plan.new_dir.is_some() {
        let lock = index::lock_exclusive(home, wait).context("nothing was changed")?;
        plan = plan_relink(home, spec, folder)?;
        Some(lock)
    } else {
        None
    };
    let RelinkPlan {
        root,
        identity,
        marker,
        mut target,
        new_dir,
        current,
    } = plan;
    let old_dir = target.dir.clone();
    let mut renamed = false;
    let link_target = || {
        if let Some(new_dir) = new_dir {
            let old = target.meta.identity.clone();
            fs::rename(&target.dir, &new_dir)
                .with_context(|| format!("moving the dossier of {old} to {}", new_dir.display()))?;
            renamed = true;
            after_rename();
            target.dir = new_dir;
            target.meta.identity = identity.clone();
            target.save_meta()?;
        }
        target.with_lock(|| {
            let mut dossier = Dossier::load(&target.dir)?;
            if marker.is_some() {
                dossier.meta.root = marker.clone();
            }
            dossier.meta.paths.retain(|old| Path::new(old).is_dir());
            dossier.add_path(&root);
            dossier.save_meta()?;
            Ok(format!(
                "Relinked {} to {root}. Its context, decisions and tasks follow this folder; run `sb start` to check.\n",
                dossier.meta.identity
            ))
        })
    };
    let result = if let Some(current) = current {
        current.with_lock(|| {
            let mut other = Dossier::load(&current.dir)?;
            if !other.context()?.trim().is_empty()
                || !other.tasks()?.is_empty()
                || !other.findings()?.is_empty()
            {
                bail!(
                    "this folder already belongs to {} and that dossier holds work; run `sb unlink` here first, or relink that one",
                    other.meta.identity
                );
            }
            let result = link_target()?;
            other.remove_path(&root);
            other.save_meta()?;
            Ok(result)
        })
    } else {
        link_target()
    };
    let Some(lock) = lock.filter(|_| renamed) else {
        return result;
    };
    // Also when a step after the renaming failed: the old identity is gone by then.
    let indexed = index::path(home).exists();
    let reset = index::reset_locked(home, &lock);
    // The renaming cannot hold the dossier's lock: its file lies in the folder, and Windows does
    // not rename a folder with an open file. A program that loaded the dossier before creates the
    // old folder again when it writes. Checked last, to see as much of that as possible.
    let returned = old_dir.exists().then(|| {
        format!(
            "Another program wrote to the old dossier folder {} during the relink. Look at what is in it, take over what is missing into the dossier of {identity}, then delete that folder.",
            old_dir.display()
        )
    });
    let mut text = match &returned {
        Some(note) => result
            .with_context(|| format!("{note} The relink failed after the dossier was renamed"))?,
        None => result?,
    };
    match reset {
        Ok(()) if indexed => {
            text.push_str("The search index was removed; the next search rebuilds it.\n");
        }
        Ok(()) => {}
        Err(error) => text.push_str(&format!(
            "Text under the old identity may still be in the search index ({error:#}). Close the programs that use sb, then run `sb doctor --fix`.\n"
        )),
    }
    if let Some(note) = returned {
        text.push_str(&note);
        text.push('\n');
    }
    Ok(text)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// The existing folders among `paths`, recorded for `d`, split the way `sb forget` sees them:
/// those that still hold the dossier (a checkout of it, or a folder that is not a Git
/// repository) and those that are now a checkout of another repository, with its identity.
/// A recorded folder that is gone is in neither list.
pub(crate) fn existing_checkouts<'a>(
    d: &Dossier,
    paths: &'a [String],
) -> (Vec<&'a String>, Vec<(&'a String, String)>) {
    // A recorded folder that is now a checkout of another repository (its remote changed, or
    // the path was reused) is stale: it no longer belongs to this dossier, so it does not hold
    // the forget back, and neither that checkout nor its dossier is touched.
    let mut live = Vec::new();
    let mut reused = Vec::new();
    for p in paths.iter().filter(|p| Path::new(p).is_dir()) {
        match git::repo_root(Path::new(p)) {
            Some(root) => {
                let actual = git::identity(&root);
                if d.matches_checkout(&actual, &root) {
                    live.push(p);
                } else {
                    reused.push((p, actual));
                }
            }
            None => live.push(p),
        }
    }
    (live, reused)
}

/// Deletes a dossier after copying it to `<home>/backups/<dossier>-<time>/`. A dossier that
/// still records an existing folder is refused: `sb unlink` it there first.
pub fn forget(home: &Home, spec: &str, cwd: &Path, dry_run: bool) -> Result<String> {
    forget_within(home, spec, cwd, dry_run, index::LOCK_WAIT)
}

pub(crate) fn forget_within(
    home: &Home,
    spec: &str,
    cwd: &Path,
    dry_run: bool,
    wait: Duration,
) -> Result<String> {
    home.require()?;
    // Held to the end, so that no search indexes the dossier between its deletion and the
    // reset. Taken before the dossier is looked up: nothing seen here is older than the wait.
    let lock = if dry_run {
        None
    } else {
        Some(index::lock_exclusive(home, wait).context("nothing was deleted")?)
    };
    let target = home.resolve_repo(Some(spec), cwd)?;
    let identity = &target.meta.identity;
    let (live, reused) = existing_checkouts(&target, &target.meta.paths);
    if !live.is_empty() {
        bail!(
            "{identity} is still linked to {}; run `sb unlink` there first (the dossier stays), then forget it",
            live.iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let name = target
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("the dossier folder has no name"))?
        .to_string();
    let open = target.tasks()?.iter().filter(|t| t.is_open()).count();
    let backup = home
        .root
        .join("backups")
        .join(format!("{name}-{}", crate::date::now_secs()));
    let mut notes = String::new();
    for (p, actual) in &reused {
        notes.push_str(&format!(
            "{p} is now a checkout of {actual}, not {identity}; left it and its dossier untouched.\n"
        ));
    }
    let Some(lock) = lock else {
        return Ok(format!(
            "{notes}Would delete the dossier of {identity} ({open} open task(s)) after copying it to {}.\nNothing was changed.\n",
            backup.display()
        ));
    };
    copy_tree(&target.dir, &backup)?;
    let deleted = remove_dossier(&target.dir);
    // After the deletion, so that no later search can index the text again, and also when only
    // a part was deleted: the dossier may no longer be found by a second `sb forget`.
    let reset = index::reset_locked(home, &lock);
    deleted.with_context(|| {
        format!(
            "deleting {} (a copy is in {}; delete what is left by hand)",
            target.dir.display(),
            backup.display()
        )
    })?;
    let index = match reset {
        Ok(()) => "The search index was removed; the next search rebuilds it.".to_string(),
        Err(error) => format!(
            "The text of the deleted dossier may still be in the search index ({error:#}). Close the programs that use sb, then delete whichever of index.db, index.db-wal and index.db-shm are still in {}.",
            home.root.display()
        ),
    };
    Ok(format!(
        "{notes}Deleted the dossier of {identity} ({open} open task(s)). A copy is in {}.\n{index}\n",
        backup.display()
    ))
}

/// Deletes a dossier folder. On Windows a file that a search has open for a moment, such as
/// `kb.db`, stops the deletion halfway, so it is tried again while a file is in use.
fn remove_dossier(dir: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        crate::store::retry_in_use(crate::store::IN_USE_WAIT, || fs::remove_dir_all(dir))
    }
    #[cfg(not(windows))]
    fs::remove_dir_all(dir)
}

/// Removes the block and the pointer files that contain nothing else. An AGENTS.md with damaged
/// markers is left as it is and named in the messages, so the checkout can still be unlinked.
pub fn unlink_files(root: &Path) -> Result<Vec<String>> {
    let mut msgs = Vec::new();
    let agents = root.join("AGENTS.md");
    let text = read_link_file(&agents)?.unwrap_or_default();
    if !block::markers_valid(&text) {
        msgs.push(format!(
            "left {} unchanged: its SecondBrain markers are ambiguous, so remove the block by hand",
            agents.display()
        ));
    } else if let Some(rest) = block::remove(&text) {
        if rest.trim().is_empty() {
            fs::remove_file(&agents)?;
            msgs.push(format!("removed {}", agents.display()));
        } else {
            write_atomic(&agents, &rest)?;
            msgs.push(format!("removed the block from {}", agents.display()));
        }
    }
    for file in ["CLAUDE.md", "GEMINI.md"] {
        let path = root.join(file);
        // A symbolic link is left alone: it points somewhere sb does not manage.
        if !path.is_symlink()
            && fs::read_to_string(&path)
                .map(|t| t.trim() == "@AGENTS.md")
                .unwrap_or(false)
        {
            fs::remove_file(&path)?;
            msgs.push(format!("removed {}", path.display()));
        }
    }
    Ok(msgs)
}

/// Rewrites the block in every recorded checkout that already has one. A file that cannot be
/// written does not keep the others from being updated; the command then ends with an error.
pub fn sync_rules(home: &Home) -> Result<String> {
    let rules = home.rules()?;
    let body = block::body(&rules);
    let mut s = String::new();
    let mut updated = 0;
    let mut failed = 0;
    for d in home.dossiers()? {
        for p in &d.meta.paths {
            let agents = Path::new(p).join("AGENTS.md");
            let old = match read_link_file(&agents) {
                Ok(Some(old)) => old,
                Ok(None) => continue,
                Err(error) => {
                    s.push_str(&format!(
                        "skipped {}: {error:#}
",
                        agents.display()
                    ));
                    continue;
                }
            };
            if let Err(error) = ensure_markers(&agents, &old) {
                s.push_str(&format!("skipped: {error:#}\n"));
                continue;
            }
            if !block::has_block(&old) {
                continue;
            }
            let new = block::upsert(&old, &body);
            if new != old {
                if let Err(error) = write_atomic(&agents, &new) {
                    s.push_str(&format!("not updated: {error:#}\n"));
                    failed += 1;
                    continue;
                }
                s.push_str(&format!("updated {}\n", agents.display()));
                updated += 1;
            }
        }
    }
    s.push_str(&format!("{updated} file(s) updated.\n"));
    if failed > 0 {
        s.push_str(&format!(
            "{failed} file(s) could not be written; restore access and run `sb rules sync` again.\n"
        ));
        return Err(crate::cli::Exit { code: 1, text: s }.into());
    }
    Ok(s)
}

/// Compare or refresh the managed block in explicit user-level instruction files.
pub fn sync_agent_rules(home: &Home, files: &[PathBuf], check: bool) -> Result<(String, bool)> {
    let body = block::body(&home.rules()?);
    let expected = block::directive_version(&body).unwrap_or("unknown");
    let mut text = format!("Expected directive version: {expected}\n");
    let mut mismatch = false;
    for path in files {
        let old = read_link_file(path)?;
        let current = old.as_deref().unwrap_or_default();
        if !block::markers_valid(current) {
            return Err(anyhow!("invalid SecondBrain markers in {}", path.display()));
        }
        let updated = block::upsert(current, &body);
        if updated == current {
            text.push_str(&format!("Aligned {} [{expected}]\n", path.display()));
        } else if check {
            mismatch = true;
            let actual = block::directive_version(current).unwrap_or("unversioned");
            text.push_str(&format!("Out of sync {} [{actual}]\n", path.display()));
        } else {
            if let Some(old) = old {
                let mut backup = path.as_os_str().to_os_string();
                backup.push(".sb-backup");
                let backup = PathBuf::from(backup);
                if read_link_file(&backup)?.is_none() {
                    write_atomic(&backup, &old)?;
                }
            }
            write_atomic(path, &updated)?;
            text.push_str(&format!("Updated {} [{expected}]\n", path.display()));
        }
    }
    Ok((text, mismatch))
}

/// The checkout root of `path` and its identity.
pub fn checkout(path: &Path) -> Result<(String, String)> {
    find_checkout(path)?.ok_or_else(|| anyhow!("{} is not inside a Git repository", path.display()))
}

/// [`checkout`], where None means that Git found no repository; an error when it cannot answer.
pub(crate) fn find_checkout(path: &Path) -> Result<Option<(String, String)>> {
    let root = git::work_tree(path).with_context(|| unreadable(path))?;
    Ok(root.map(|root| (native_path(&root), git::identity(&root))))
}

/// The message for a folder that Git cannot answer about; its reason follows.
pub(crate) fn unreadable(path: &Path) -> String {
    format!("Git could not read {}", path.display())
}

/// The work tree of a folder recorded for a dossier; None when the folder is gone or no longer
/// in a repository.
fn recorded_work_tree(path: &Path) -> Result<Option<PathBuf>> {
    if !path.is_dir() {
        return Ok(None);
    }
    git::work_tree(path).with_context(|| {
        format!(
            "{}, a recorded checkout, so nothing was relinked; make `git status` work there and try again",
            unreadable(path)
        )
    })
}

/// The path as text with the platform's separator (Git reports forward slashes on Windows).
pub fn native_path(path: &Path) -> String {
    let s = path.display().to_string();
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        crate::temp::folder("ops", name)
    }

    /// A checkout whose AGENTS.md is a symbolic link to a file holding a SecondBrain block.
    fn linked_checkout(name: &str) -> (PathBuf, PathBuf, String) {
        let root = temp(name);
        let target = temp(&format!("{name}-target")).join("shared.md");
        let text = block::upsert("# Shared\n", &block::body("old rules"));
        fs::write(&target, &text).unwrap();
        std::os::unix::fs::symlink(&target, root.join("AGENTS.md")).unwrap();
        (root, target, text)
    }

    #[test]
    fn unlink_refuses_a_symlinked_agents_file() {
        let (root, target, text) = linked_checkout("unlink");
        let error = unlink_files(&root).unwrap_err();
        assert!(error.to_string().contains("symbolic link"), "{error:#}");
        assert!(root.join("AGENTS.md").is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
    }

    #[test]
    fn sync_rules_skips_a_symlinked_agents_file() {
        let (root, target, text) = linked_checkout("sync");
        let home = Home::resolve(Some(&temp("sync-home"))).unwrap();
        home.init().unwrap();
        home.set_rules("new rules").unwrap();
        let (mut dossier, _) = home.find_or_create("example.invalid/owner/linked").unwrap();
        dossier.add_path(&root.display().to_string());
        dossier.save_meta().unwrap();

        let out = sync_rules(&home).unwrap();
        assert!(
            out.contains("skipped") && out.contains("symbolic link"),
            "{out}"
        );
        assert!(out.contains("0 file(s) updated"), "{out}");
        assert!(root.join("AGENTS.md").is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
    }
}
