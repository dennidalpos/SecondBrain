//! `sb doctor [--fix]`: finds what drifted and puts it back in line.
//!
//! Checks the data folder, every dossier (identity, recorded checkout folders, tasks), the
//! SecondBrain block and pointer files in each linked checkout, and the MCP registrations.
//! Without `--fix` nothing is written. With it, only safe repairs are made; anything that needs a
//! decision (a repository that moved to another remote, a broken file) is reported.

use crate::block;
use crate::executable;
use crate::git;
use crate::index;
use crate::mcp_install::{self, Dirs, Launch};
use crate::ops;
use crate::store::{Dossier, Home, Outdated, path_key, same_path, slug};
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Repaired by this run.
    Fixed,
    /// `--fix` would repair it.
    Fixable,
    /// Needs a person.
    Manual,
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub scope: String,
    pub text: String,
    pub state: State,
}

pub struct Options<'a> {
    pub fix: bool,
    /// What a registration should start; used to repair the MCP entries.
    pub launch: &'a Launch,
    pub dirs: &'a Dirs,
    /// Also ask `claude mcp get` about Claude Code (spawns a process).
    pub external: bool,
}

struct Ctx {
    fix: bool,
    out: Vec<Finding>,
}

impl Ctx {
    /// Records a repairable problem; `repair` runs only with `--fix`.
    fn repairable(&mut self, scope: &str, text: String, repair: impl FnOnce() -> Result<()>) {
        let state = if self.fix {
            match repair() {
                Ok(()) => State::Fixed,
                Err(e) => {
                    self.manual(scope, format!("{text} (repair failed: {e:#})"));
                    return;
                }
            }
        } else {
            State::Fixable
        };
        self.out.push(Finding {
            scope: scope.into(),
            text,
            state,
        });
    }

    fn manual(&mut self, scope: &str, text: String) {
        self.out.push(Finding {
            scope: scope.into(),
            text,
            state: State::Manual,
        });
    }
}

pub fn run(home: &Home, opts: &Options) -> Result<Vec<Finding>> {
    let mut cx = Ctx {
        fix: opts.fix,
        out: Vec::new(),
    };
    if !check_home(home, &mut cx) {
        return Ok(cx.out);
    }
    dossiers(home, &mut cx)?;
    search_index(home, &mut cx);
    source_databases(home, &mut cx);
    let (_, checked_claude_settings) = mcp(home, opts, None, &mut cx);
    profiles(home, opts, checked_claude_settings.as_deref(), &mut cx);
    Ok(cx.out)
}

pub(crate) struct StartupHealth {
    pub findings: Vec<Finding>,
    pub checkouts: usize,
    pub instruction_issues: usize,
    pub current_instructions: Range<usize>,
    pub task_issues: usize,
    pub current_tasks: Range<usize>,
    pub mcp_issues: usize,
    pub has_block: bool,
    /// The names of the registered clients, with a remark for an entry that does not start.
    pub agents: Vec<String>,
}

/// Check managed files in recorded checkouts and the task files of the current repository.
pub(crate) fn startup_health(
    home: &Home,
    dirs: &Dirs,
    launch: &Launch,
    checkout: Option<(&Path, &Dossier)>,
    executable: &executable::Status,
) -> StartupHealth {
    let opts = Options {
        fix: false,
        launch,
        dirs,
        external: false,
    };
    let mut cx = Ctx {
        fix: false,
        out: Vec::new(),
    };
    let mut health = StartupHealth {
        findings: Vec::new(),
        checkouts: 0,
        instruction_issues: 0,
        current_instructions: 0..0,
        task_issues: 0,
        current_tasks: 0..0,
        mcp_issues: 0,
        has_block: false,
        agents: Vec::new(),
    };
    if check_home(home, &mut cx) {
        startup_checkouts(
            home,
            checkout,
            executable.may_repair(),
            &mut health,
            &mut cx,
        );
        if let Some((_, dossier)) = checkout {
            let before = cx.out.len();
            tasks(dossier, &mut cx);
            health.current_tasks = before..cx.out.len();
            health.task_issues = health.current_tasks.len();
        }
        let before = cx.out.len();
        health.agents = mcp(home, &opts, Some(executable), &mut cx).0;
        health.mcp_issues = cx.out.len() - before;
    }
    health.findings = cx.out;
    health
}

fn startup_checkouts(
    home: &Home,
    current: Option<(&Path, &Dossier)>,
    repair: bool,
    health: &mut StartupHealth,
    cx: &mut Ctx,
) {
    let rules = match fs::read_to_string(home.rules_path()) {
        Ok(rules) => rules,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            cx.manual(
                "home",
                format!("cannot read shared rules ({error}); restore access and rerun `sb start`"),
            );
            return;
        }
    };
    let body = block::body(&rules);
    let entries = match fs::read_dir(home.repos_dir()) {
        Ok(entries) => entries,
        Err(error) => {
            cx.manual(
                "home",
                format!(
                    "cannot list recorded checkouts ({error}); restore access and rerun `sb start`"
                ),
            );
            return;
        }
    };
    let mut directories = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) if entry.path().join("repo.json").is_file() => directories.push(entry.path()),
            Ok(_) => {}
            Err(error) => cx.manual("home", format!("could not read a dossier directory entry ({error}); check access and rerun `sb start`")),
        }
    }
    directories.sort();
    let mut checked = HashSet::new();
    for dir in directories {
        let dossier = match Dossier::load(&dir) {
            Ok(dossier) => dossier,
            Err(error) => {
                cx.manual(
                    "dossier",
                    format!(
                        "cannot read {} ({error:#}); review it with `sb doctor`",
                        dir.display()
                    ),
                );
                continue;
            }
        };
        let identity = &dossier.meta.identity;
        for path in &dossier.meta.paths {
            let root = Path::new(path);
            let is_current = current.is_some_and(|(active, d)| {
                d.dir == dossier.dir && path_key(&active.to_string_lossy()) == path_key(path)
            });
            if !is_current
                && !matches!(ops::checkout(root), Ok((actual, id)) if path_key(&actual) == path_key(path) && dossier.matches_checkout(&id, root))
            {
                cx.manual(identity, format!("{path} is unavailable or its Git identity changed; restore the checkout or review it with `sb doctor`"));
                continue;
            }
            if !checked.insert(path_key(path)) {
                continue;
            }
            health.checkouts += 1;
            let before = cx.out.len();
            let has_block = startup_files(root, &dossier, &body, repair, cx);
            if is_current {
                health.has_block = has_block;
                health.current_instructions = before..cx.out.len();
                health.instruction_issues = cx.out[before..]
                    .iter()
                    .filter(|finding| finding.state != State::Fixed)
                    .count();
            }
        }
    }
}

fn startup_files(root: &Path, dossier: &Dossier, body: &str, repair: bool, cx: &mut Ctx) -> bool {
    let identity = &dossier.meta.identity;
    let mut local = Ctx {
        fix: false,
        out: Vec::new(),
    };
    let mut has_block = linked_files(identity, root, body, &mut local);
    if repair
        && local
            .out
            .iter()
            .any(|finding| finding.state == State::Fixable)
    {
        match dossier.with_lock(|| {
            let mut repair = Ctx {
                fix: true,
                out: Vec::new(),
            };
            let has_block = linked_files(identity, root, body, &mut repair);
            Ok((has_block, repair.out))
        }) {
            Ok((block, findings)) => {
                has_block = block;
                local.out = findings;
            }
            Err(error) => local.manual(
                identity,
                format!("could not repair agent files ({error:#}); retry `sb start`"),
            ),
        }
    }
    for mut finding in local.out {
        if finding.state == State::Fixed {
            finding.scope = root.display().to_string();
        }
        cx.out.push(finding);
    }
    has_block
}

fn check_home(home: &Home, cx: &mut Ctx) -> bool {
    let scope = "home";
    if !home.is_initialized() || !home.rules_path().exists() {
        let text = if home.is_initialized() {
            "rules.md is missing; restore it from a known-good copy or run `sb init` to recreate the template".to_string()
        } else {
            format!("{} is not set up", home.root.display())
        };
        cx.repairable(scope, text, || home.init().map(|_| ()));
    }
    home.is_initialized()
}

fn dossiers(home: &Home, cx: &mut Ctx) -> Result<()> {
    // Without the rules the managed blocks cannot be compared, and must not be rewritten.
    let body = match home.rules() {
        Ok(rules) => Some(block::body(&rules)),
        Err(error) => {
            cx.manual(
                "home",
                format!(
                    "cannot read shared rules ({error:#}); restore access and rerun `sb doctor`"
                ),
            );
            None
        }
    };
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut entries: Vec<_> = fs::read_dir(home.repos_dir())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();
    for dir in entries {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !dir.join("repo.json").is_file() {
            cx.manual(&name, "no repo.json: not a dossier".into());
            continue;
        }
        let mut d = match Dossier::load(&dir) {
            Ok(d) => d,
            Err(e) => {
                cx.manual(&name, format!("repo.json cannot be read: {e:#}"));
                continue;
            }
        };
        let identity = d.meta.identity.clone();
        let modern = home.repos_dir().join(slug(&identity));
        if slug(&identity) == name {
        } else if !name.starts_with('~') && !modern.exists() {
            let text = "the dossier folder has an old name".to_string();
            cx.manual(&identity, Outdated::new(text).to_string());
        } else {
            cx.manual(
                &name,
                format!(
                    "the folder should be named {} for {identity}; rename it by hand",
                    slug(&identity)
                ),
            );
        }
        if let Some(other) = seen.insert(identity.to_lowercase(), name.clone()) {
            cx.manual(
                &name,
                format!("same identity as {other}: merge the two dossiers by hand"),
            );
        }
        for root in paths(home, &mut d, cx)? {
            if let Some(body) = &body {
                linked_files(&identity, &root, body, cx);
            }
        }
        tasks(&d, cx);
        let context = match d.context() {
            Ok(context) => context,
            Err(error) => {
                cx.manual(&identity, format!("{error:#}"));
                continue;
            }
        };
        let size = crate::ops::tokens(&context);
        if size > crate::ops::CONTEXT_WARN_TOKENS {
            cx.manual(
                &identity,
                format!(
                    "context.md is about {size} tokens (over {}); shorten it with `sb context --set` or read it trimmed with `sb context --compact`",
                    crate::ops::CONTEXT_WARN_TOKENS
                ),
            );
        }
    }
    Ok(())
}

/// Drops recorded checkout folders that are gone, not repositories any more, or listed twice.
fn paths(home: &Home, d: &mut Dossier, cx: &mut Ctx) -> Result<Vec<std::path::PathBuf>> {
    let identity = d.meta.identity.clone();
    let mut reused: Vec<(String, String)> = Vec::new();
    let mut keep: Vec<String> = Vec::new();
    let mut verified = Vec::new();
    let mut known = HashSet::new();
    let mut changed = false;
    for p in d.meta.paths.clone() {
        if !known.insert(path_key(&p)) {
            changed = true;
            cx.out.push(Finding {
                scope: identity.clone(),
                text: format!("{p} is recorded twice"),
                state: if cx.fix { State::Fixed } else { State::Fixable },
            });
            continue;
        }
        let path = Path::new(&p);
        if !path.is_dir() && volume_unavailable(path) {
            cx.manual(
                &identity,
                format!(
                    "{p} is on a drive or network share that is not available now, so it was kept: reconnect it and rerun `sb doctor`; if the folder is really gone once the drive is back, `sb doctor --fix` forgets the checkout"
                ),
            );
            keep.push(p);
            continue;
        }
        if !path.is_dir() {
            changed = true;
            cx.out.push(Finding {
                scope: identity.clone(),
                text: if identity.starts_with("local/") {
                    format!(
                        "{p} no longer exists: if the folder moved, run `sb relink {identity}` inside it; otherwise forget this checkout"
                    )
                } else {
                    format!("{p} no longer exists: forget this checkout")
                },
                state: if cx.fix { State::Fixed } else { State::Fixable },
            });
            continue;
        }
        let root = match git::work_tree(path) {
            Ok(root) => root,
            Err(error) => {
                cx.manual(
                    &identity,
                    format!(
                        "Git could not read {p} ({error:#}), so the checkout was kept: make `git status` work there and rerun `sb doctor`"
                    ),
                );
                keep.push(p);
                continue;
            }
        };
        match root {
            None => {
                changed = true;
                cx.out.push(Finding {
                    scope: identity.clone(),
                    text: format!("{p} is not a Git repository any more: forget this checkout"),
                    state: if cx.fix { State::Fixed } else { State::Fixable },
                });
                continue;
            }
            Some(root) => {
                let actual = git::identity(&root);
                if !d.matches_checkout(&actual, &root)
                    && recorded_by(home, &actual, &[p.as_str(), &ops::native_path(&root)])
                {
                    // Reported once every folder is known, since the advice depends on them all.
                    reused.push((p.clone(), actual));
                } else if path_key(&ops::native_path(&root)) == path_key(&p)
                    && identity.starts_with("local/")
                    && !actual.starts_with("local/")
                    && d.same_history(&root)
                {
                    cx.manual(
                        &identity,
                        format!(
                            "{p} now has the remote {actual}: run `sb relink {identity}` inside it so the dossier, with its context, decisions and tasks, takes that identity"
                        ),
                    );
                } else if path_key(&ops::native_path(&root)) != path_key(&p)
                    || !d.matches_checkout(&actual, &root)
                {
                    cx.manual(
                        &identity,
                        format!(
                            "{p} no longer matches the recorded checkout for {identity} (found {actual}); verify the Git root and remote before relinking"
                        ),
                    );
                } else {
                    verified.push(root);
                }
            }
        }
        keep.push(p);
    }
    // The folders `sb forget` will see: this run drops the stale ones only with --fix.
    let remaining = if changed && cx.fix {
        &keep
    } else {
        &d.meta.paths
    };
    let (live, _) = ops::existing_checkouts(d, remaining);
    for (p, actual) in reused {
        let text = if live.is_empty() {
            format!(
                "{p} is now a checkout of {actual}, whose dossier records it too, and {identity} has no other checkout: if {identity} is no longer used, `sb forget {identity}` deletes its dossier after a backup and leaves the folder and the {actual} dossier untouched (preview with `--dry-run`)"
            )
        } else {
            format!(
                "{p} no longer matches the recorded checkout for {identity} (found {actual}); verify the Git root and remote before relinking"
            )
        };
        cx.manual(&identity, text);
    }
    if changed && cx.fix {
        save_kept_paths(d, keep)?;
    }
    Ok(verified)
}

/// Saves `keep` as the checkouts of the dossier. `d` holds the list that was checked; the file
/// may be newer by now, so it is read again under the lock.
fn save_kept_paths(d: &mut Dossier, keep: Vec<String>) -> Result<()> {
    let checked = std::mem::replace(&mut d.meta.paths, keep);
    d.with_lock(|| {
        // Keep a checkout that another command recorded while this one was looking.
        let mut stored = Dossier::load(&d.dir)?;
        let added = stored.meta.paths.iter().filter(|p| !checked.contains(p));
        let paths = d.meta.paths.iter().chain(added).cloned().collect();
        stored.meta.paths = paths;
        stored.save_meta()
    })
}

/// True when the dossier of `identity` records one of `folders`.
fn recorded_by(home: &Home, identity: &str, folders: &[&str]) -> bool {
    match home.find(identity) {
        Ok(Some(other)) => folders.iter().any(|f| other.has_path(f)),
        _ => false,
    }
}

/// True when `path` cannot be checked because the drive or share holding it is not there, so a
/// missing folder may only be offline (an unplugged disk, a disconnected network share).
fn volume_unavailable(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(_) => false,
        // Any error other than "not found" (an offline share, a timeout, no access) means the
        // folder's state is unknown: keep it.
        Err(error)
            if !matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            true
        }
        Err(_) => volume_missing(path, |p| p.exists()),
    }
}

/// The volume test behind [`volume_unavailable`], with `exists` injected for tests.
///
/// - Windows: the root of the drive (`D:\`) or of the UNC share (`\\server\share\`) does not
///   exist.
/// - Unix: the nearest existing ancestor is `/`, a common mount folder (`/mnt`, `/media`,
///   `/Volumes`, `/net`, `/run/media`) or a per-user folder directly inside `/media` or
///   `/run/media`. A folder missing below such a place is most likely an unmounted volume; a
///   folder missing inside an ordinary existing folder is treated as deleted.
fn volume_missing(path: &Path, exists: impl Fn(&Path) -> bool) -> bool {
    if cfg!(windows) {
        let mut components = path.components();
        let Some(std::path::Component::Prefix(prefix)) = components.next() else {
            return false;
        };
        let mut root = prefix.as_os_str().to_owned();
        root.push("\\");
        !exists(Path::new(&root))
    } else {
        const MOUNTS: [&str; 5] = ["/mnt", "/media", "/Volumes", "/net", "/run/media"];
        if !path.is_absolute() {
            return false;
        }
        let Some(ancestor) = path.ancestors().skip(1).find(|a| exists(a)) else {
            return true;
        };
        let per_user = ancestor.parent().is_some_and(|parent| {
            parent == Path::new("/media") || parent == Path::new("/run/media")
        });
        ancestor == Path::new("/") || MOUNTS.iter().any(|m| ancestor == Path::new(m)) || per_user
    }
}

/// The pre-push hook that runs `sb check`: on by default in every recorded checkout.
fn pre_push(identity: &str, root: &Path, cx: &mut Ctx) {
    use crate::check::HookState;
    let state = crate::check::hook_state(root);
    match state {
        HookState::Installed => {}
        HookState::Missing | HookState::Foreign => {
            let text = if state == HookState::Missing {
                format!(
                    "{} has no pre-push hook running `sb check`; install it",
                    root.display()
                )
            } else {
                format!(
                    "the pre-push hook of {} does not run `sb check`; add it (the old hook is kept as pre-push.sb-backup)",
                    root.display()
                )
            };
            let root = root.to_path_buf();
            cx.repairable(identity, text, move || {
                crate::check::install_hook(&root, false).map(|_| ())
            });
        }
        HookState::InWorkTree
        | HookState::Shared
        | HookState::OtherInterpreter
        | HookState::Unknown => cx.manual(
            identity,
            format!(
                "pre-push hook of {}: {}",
                root.display(),
                crate::check::hook_status(root)
            ),
        ),
    }
}

/// The block in AGENTS.md and the pointer file of a checkout that is linked.
fn linked_files(identity: &str, root: &Path, body: &str, cx: &mut Ctx) -> bool {
    pre_push(identity, root, cx);
    let agents = root.join("AGENTS.md");
    let old = match ops::read_link_file(&agents) {
        Ok(Some(text)) => text,
        Ok(None) => return false,
        Err(error) => {
            cx.manual(
                identity,
                format!("cannot read {}: {error}", agents.display()),
            );
            return false;
        }
    };
    let begins = old.matches(block::BEGIN).count();
    let ends = old.matches(block::END).count();
    if (begins != 0 || ends != 0) && (begins != 1 || ends != 1 || !block::has_block(&old)) {
        cx.manual(
            identity,
            format!("{} has ambiguous SecondBrain markers; restore one complete managed block and rerun `sb start`", agents.display()),
        );
        return false;
    }
    if !block::has_block(&old) {
        return false;
    }
    let updated = block::upsert(&old, body);
    if updated != old {
        let text = format!("update the SecondBrain block in {}", agents.display());
        let agents = agents.clone();
        cx.repairable(identity, text, move || {
            anyhow::ensure!(
                ops::read_link_file(&agents)?.as_deref() == Some(&old),
                "{} changed during the check; retry `sb start`",
                agents.display()
            );
            crate::store::write_atomic(&agents, &updated)
        });
    }
    for (name, filename) in [("claude", "CLAUDE.md"), ("gemini", "GEMINI.md")] {
        let pointer = root.join(filename);
        match ops::read_link_file(&pointer) {
            // A missing pointer file may be a choice (`sb add --files agents`) or a deliberate
            // removal, so it is reported, never recreated on its own.
            Ok(None) => cx.manual(
                identity,
                format!(
                    "{} is missing; if this agent should read AGENTS.md, run `sb add \"{}\" --files {name}` (ignore this if you left it out on purpose)",
                    pointer.display(),
                    root.display()
                ),
            ),
            Ok(Some(t)) if !t.contains("@AGENTS.md") => cx.manual(
                identity,
                format!(
                    "{} does not import AGENTS.md: add a line `@AGENTS.md`",
                    pointer.display()
                ),
            ),
            Ok(Some(_)) => {}
            Err(error) => cx.manual(identity, format!("check {} ({error:#})", pointer.display())),
        }
    }
    true
}

fn tasks(d: &Dossier, cx: &mut Ctx) {
    let identity = d.meta.identity.clone();
    let unreadable = |cx: &mut Ctx, e: anyhow::Error| {
        cx.manual(&identity, format!("a task file cannot be read ({e:#}); restore it from a known-good copy and rerun `sb start`"))
    };
    let read = || -> Result<_> {
        let files = d.task_files()?;
        let archived = d.archived_task_files()?;
        Ok((files, archived, d.finding_files()?))
    };
    let (mut files, archived, findings) = match read() {
        Ok(found) => found,
        Err(e) => return unreadable(cx, e),
    };
    // The checks below need stable task keys. An archived task may keep dependencies by number:
    // nothing reads them.
    let outdated = files
        .iter()
        .chain(archived.iter().filter(|(_, task)| task.key.is_none()))
        .find_map(|(_, task)| Some((task.id, task.outdated()?)));
    if let Some((id, reason)) = outdated {
        let text = format!("task #{id} {reason}");
        cx.manual(&identity, Outdated::new(text).to_string());
        return;
    }
    let mut keys = HashSet::new();
    if files
        .iter()
        .chain(&findings)
        .any(|(_, task)| !keys.insert(task.key.as_deref()))
    {
        cx.manual(&identity, "multiple task files share the same task identity; compare the files and resolve the duplicate".into());
        return;
    }
    if let Err(e) = d.round() {
        cx.manual(&identity, format!("{e:#}"));
    }
    let needed = crate::store::needed_from_archive(&files, &archived);
    let wanted = crate::store::needed_findings(&files, findings.clone()).len();
    files.extend(findings);
    let archived: Vec<_> = archived.into_iter().map(|(_, task)| task).collect();
    let duplicates = crate::store::duplicate_numbers(&files, &archived);
    if !needed.is_empty() || wanted > 0 || !duplicates.is_empty() {
        let mut text = Vec::new();
        if !needed.is_empty() {
            text.push(format!(
                "{} archived task(s) that are open or that another task depends on; run `sb doctor --fix` to take them out of the archive",
                needed.len()
            ));
        }
        if wanted > 0 {
            text.push(format!(
                "{wanted} finding(s) that an open task depends on; run `sb doctor --fix` to make them tasks again"
            ));
        }
        if !duplicates.is_empty() {
            text.push(format!(
                "{} duplicate task number(s); run `sb doctor --fix` to reassign the numbers",
                duplicates.len()
            ));
        }
        cx.repairable(&identity, text.join("; "), || d.reconcile().map(|_| ()));
    } else if let Err(error) = d
        .tasks()
        .and_then(|tasks| crate::store::validate_graph(&tasks))
    {
        cx.manual(
            &identity,
            format!(
                "task dependencies need attention ({error:#}); review them with `sb task list`"
            ),
        );
    }
}

/// The search index is disposable: a damaged one, or one that still holds text of dossiers that
/// were deleted, is removed and rebuilt by the next search. So are the WAL files of one that is
/// gone.
fn search_index(home: &Home, cx: &mut Ctx) {
    let scope = "search index";
    match index::leftovers(home) {
        Ok(left) if left.is_empty() => {}
        Ok(left) => {
            let (are, they) = if left.len() == 1 {
                ("is", "it")
            } else {
                ("are", "they")
            };
            let names = left.join(" and ");
            cx.repairable(
                scope,
                format!(
                    "index.db is gone but {names} {are} left; {they} can still hold text of dossiers and will be removed"
                ),
                || index::reset(home),
            );
            return;
        }
        Err(e) => {
            cx.manual(scope, format!("not checked: {e:#}"));
            return;
        }
    }
    let indexed = match index::check(home) {
        Ok(indexed) => indexed,
        Err(e) if index::is_not_locked(&e) => {
            cx.manual(scope, format!("not checked: {e:#}"));
            return;
        }
        Err(e) => {
            cx.repairable(
                scope,
                format!("index.db does not answer ({e:#}); it will be rebuilt"),
                || index::reset(home),
            );
            return;
        }
    };
    let Some(known) = stored_identities(home) else {
        return;
    };
    let unknown = indexed.iter().filter(|id| !known.contains(*id)).count();
    if unknown > 0 {
        cx.repairable(
            scope,
            format!(
                "index.db still holds text of {unknown} dossier(s) that no longer exist or have another identity now; it will be rebuilt"
            ),
            || index::reset(home),
        );
    }
}

/// The identities of all dossiers, or None when a `repo.json` cannot be read: its identity is then
/// unknown, and its text in the index would look like that of a deleted dossier. A folder without
/// `repo.json` is no dossier, for example what Git leaves of one deleted on another machine.
fn stored_identities(home: &Home) -> Option<HashSet<String>> {
    let mut known = HashSet::new();
    for entry in fs::read_dir(home.repos_dir()).ok()? {
        let dir = entry.ok()?.path();
        if dir.join("repo.json").try_exists().ok()? {
            known.insert(Dossier::load(&dir).ok()?.meta.identity);
        }
    }
    Some(known)
}

/// A source database holds the only copy of its extracts: a damaged one is reported, not removed.
fn source_databases(home: &Home, cx: &mut Ctx) {
    let Ok(entries) = fs::read_dir(home.repos_dir()) else {
        return;
    };
    let mut dirs: Vec<_> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    dirs.sort();
    // One by one: a dossier that cannot be read is reported by `dossiers` and does not keep the
    // others from being checked.
    for d in dirs.iter().filter_map(|dir| Dossier::load(dir).ok()) {
        if let Err(e) = crate::kb::check(&d) {
            if let Some(outdated) = e.downcast_ref::<Outdated>() {
                cx.manual(&d.meta.identity, outdated.to_string());
                continue;
            }
            cx.manual(
                &d.meta.identity,
                format!(
                    "kb.db does not answer ({e:#}); restore it from a backup or an export pack, or move it away to start over"
                ),
            );
        }
    }
}

/// Registrations that start a binary or a data folder that is not there.
/// Also returns the active Claude Code `settings.json` path when its allow rules were checked.
fn mcp(
    home: &Home,
    opts: &Options,
    executable: Option<&executable::Status>,
    cx: &mut Ctx,
) -> (Vec<String>, Option<PathBuf>) {
    let mut agents = Vec::new();
    let mut checked_claude_settings = None;
    for client in mcp_install::CLIENTS {
        let scope = format!("mcp {}", client.id);
        let found = match mcp_install::registration(client, opts.dirs, opts.external) {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            Err(error) => {
                cx.manual(
                    &scope,
                    format!("whether SecondBrain is registered is not known: {error:#}"),
                );
                continue;
            }
        };
        let command = found.command.clone();
        let name = client.name.split(" (").next().unwrap_or(client.name);
        agents.push(if found.disabled {
            format!("{name} (disabled)")
        } else {
            name.to_string()
        });
        if found.disabled {
            cx.manual(&scope, DISABLED.into());
        }
        let mut problems = Vec::new();
        let bare = !command.contains(['/', '\\']);
        let bad_command = !bare && !Path::new(&command).is_file();
        if bad_command {
            problems.push(format!("the command {command} does not exist"));
        }
        let older = executable.is_some_and(|status| status.older_registration(Path::new(&command)));
        if older && found.scope.is_some() {
            problems.push(format!("{command} is an older SecondBrain build"));
        } else if older {
            cx.manual(&scope, format!("{command} points to an older SecondBrain build; run `sb mcp install --client {}` using the newer executable and restart the client", client.id));
        }
        let mut bad_home = false;
        match data_folder_problem(home, &found) {
            Some(problem) if problem.broken && problem.repairable => {
                bad_home = true;
                problems.push(problem.text);
            }
            // Only the person knows which of two data folders the client should read.
            Some(problem) => cx.manual(
                &scope,
                format!(
                    "{}; if it should not, run `sb mcp install --client {}` and restart the client",
                    problem.text, client.id
                ),
            ),
            None => {}
        }
        if let Some(place) = found.scope
            && !problems.is_empty()
        {
            cx.manual(&scope, other_scope(&problems, place));
        }
        // A new entry of the user would leave the broken one, which comes first, as it is.
        let repairs = !problems.is_empty() && found.scope.is_none();
        if repairs {
            let text = format!(
                "{}; run `sb mcp install --client {}` and restart the client",
                problems.join("; "),
                client.id
            );
            let mut backup = None;
            cx.repairable(&scope, text, || {
                backup =
                    mcp_install::repair(client, opts.dirs, opts.launch, bad_command, bad_home)?;
                Ok(())
            });
            if let (Some(backup), Some(finding)) = (backup, cx.out.last_mut()) {
                finding
                    .text
                    .push_str(&format!(" (backup: {})", backup.display()));
            }
        }
        if client.id == "claude-code" {
            claude_allow(opts.dirs, repairs, cx);
            checked_claude_settings = Some(mcp_install::claude_settings_path(opts.dirs));
        }
        if client.id == "gemini" {
            let instructions = mcp_install::gemini_instructions_path(opts.dirs);
            match crate::profiles::instructions(home, &instructions) {
                Ok(Some(text)) => cx.manual(&scope, text),
                Ok(None) => {}
                Err(error) => cx.manual(
                    &scope,
                    format!("the global instructions cannot be checked: {error:#}"),
                ),
            }
        }
        if client.id == "antigravity" {
            let instructions = mcp_install::antigravity_instructions_path(opts.dirs);
            match crate::profiles::instructions(home, &instructions) {
                Ok(Some(text)) => cx.manual(&scope, text),
                Ok(None) => {}
                Err(error) => cx.manual(
                    &scope,
                    format!("the global instructions cannot be checked: {error:#}"),
                ),
            }
        }
    }
    (agents, checked_claude_settings)
}

pub(crate) struct DataFolderProblem {
    /// No SecondBrain folder at all, rather than another one.
    pub broken: bool,
    /// `sb doctor --fix` can put `SB_HOME` right; it does not change arguments that work.
    pub repairable: bool,
    pub text: String,
}

/// Why a client with this entry does not use SecondBrain, although it is registered.
pub(crate) const DISABLED: &str = "the entry has enabled = false, so the client does not start it; set it to true to use SecondBrain there";

/// What is wrong with the data folder that a registration reads, compared with the one in use.
/// As in `Home::resolve`, `--home` comes before `SB_HOME`, and that before the folder next to
/// the program.
pub(crate) fn data_folder_problem(
    home: &Home,
    found: &mcp_install::Registration,
) -> Option<DataFolderProblem> {
    let used = home.root.display().to_string();
    let (folder, name) = match (found.home_argument(), &found.home) {
        (Some(folder), _) => (folder.to_string(), format!("--home {folder}")),
        (None, Some(folder)) => (folder.clone(), format!("SB_HOME={folder}")),
        (None, None) => {
            let command = Path::new(&found.command);
            if !command.is_absolute() || !command.is_file() {
                return None;
            }
            let folder = crate::store::data_dir(command).display().to_string();
            return (!same_path(&folder, &used)).then(|| DataFolderProblem {
                broken: false,
                repairable: false,
                text: format!(
                    "the entry names no data folder, so the client reads {folder}, not the folder in use ({used})"
                ),
            });
        }
    };
    if !Path::new(&folder).join("repos").is_dir() {
        return Some(DataFolderProblem {
            broken: true,
            repairable: found.home_argument().is_none(),
            text: format!("{name} is not a SecondBrain folder"),
        });
    }
    (!same_path(&folder, &used)).then(|| DataFolderProblem {
        broken: false,
        repairable: false,
        text: format!(
            "{name} differs from the folder in use ({used}): the client reads other data"
        ),
    })
}

/// The client profiles recorded with `sb mcp profile add`. Only reported, also with `--fix`:
/// they can belong to other accounts.
fn profiles(home: &Home, opts: &Options, active_claude_settings: Option<&Path>, cx: &mut Ctx) {
    let list = match crate::profiles::load(home) {
        Ok(list) => list,
        Err(error) => {
            cx.manual(
                "profiles",
                format!("the recorded client profiles were not checked: {error:#}"),
            );
            return;
        }
    };
    for profile in list {
        let scope = format!("profile {} {}", profile.client, profile.folder);
        for text in crate::profiles::problems_for_doctor(
            home,
            &profile,
            opts.dirs,
            &opts.launch.command,
            active_claude_settings,
        ) {
            cx.manual(&scope, text);
        }
    }
}

/// The finding for a broken entry in the `place` configuration of Claude Code.
fn other_scope(problems: &[String], place: mcp_install::Scope) -> String {
    let problems = problems.join("; ");
    let name = match place {
        mcp_install::Scope::Project => "project",
        mcp_install::Scope::Local => "local",
        mcp_install::Scope::Other => {
            return format!(
                "{problems}; Claude Code has this entry outside the user configuration, the only one sb changes: `claude mcp get {}` shows where to correct it",
                mcp_install::SERVER
            );
        }
    };
    format!(
        "{problems}; Claude Code has this entry in its {name} configuration, which sb does not change: correct it there, or run `claude mcp remove {} -s {name}` in that folder",
        mcp_install::SERVER
    )
}

/// Reports missing Claude Code allow rules; never writes them, since they are permission
/// settings and `--no-allow` leaves them out on purpose. With no rule at all the finding comes
/// only beside a broken registration, which `sb mcp install` (and its rules) would repair; a
/// partial set means an older install that lacks newer tools. Settings that cannot be read are
/// reported as well: nothing is known about their rules.
fn claude_allow(dirs: &Dirs, repairs: bool, cx: &mut Ctx) {
    let text = match mcp_install::claude_allow_missing(dirs) {
        Ok((path, missing, total)) => claude_allow_finding(&path, missing, total, repairs),
        Err(error) => Some(format!("the allow rules cannot be checked: {error:#}")),
    };
    if let Some(text) = text {
        cx.manual("mcp claude-code", text);
    }
}

fn claude_allow_finding(
    path: &Path,
    missing: usize,
    total: usize,
    repairs: bool,
) -> Option<String> {
    if missing == 0 || (missing == total && !repairs) {
        return None;
    }
    let what = if missing == total {
        "the SecondBrain allow rules are missing".to_string()
    } else {
        format!("{missing} of {total} SecondBrain allow rules are missing")
    };
    Some(format!(
        "{what} in {}, so Claude Code asks before each tool call; `sb doctor --fix` does not change permissions: run `sb mcp install --client claude-code` to add them, or leave them out on purpose",
        path.display()
    ))
}

pub fn text(findings: &[Finding], fix: bool) -> String {
    if findings.is_empty() {
        return "No problems found.\n".into();
    }
    let mut s = String::new();
    for f in findings {
        let tag = match f.state {
            State::Fixed => "fixed",
            State::Fixable => "fixable",
            State::Manual => "manual",
        };
        s.push_str(&format!("[{tag}] {}: {}\n", f.scope, f.text));
    }
    let count = |st| findings.iter().filter(|f| f.state == st).count();
    let (fixed, fixable, manual) = (
        count(State::Fixed),
        count(State::Fixable),
        count(State::Manual),
    );
    if fix {
        s.push_str(&format!("{fixed} fixed, {manual} need you.\n"));
    } else {
        s.push_str(&format!(
            "{fixable} can be fixed with `sb doctor --fix`, {manual} need you.\n"
        ));
    }
    s
}

/// True when something is still wrong after the run.
pub fn unresolved(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.state != State::Fixed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_entry_outside_the_user_configuration_names_its_place() {
        use mcp_install::Scope;
        let problems = ["the command gone does not exist".to_string()];
        for (place, command) in [
            (Scope::Project, "claude mcp remove secondbrain -s project`"),
            (Scope::Local, "claude mcp remove secondbrain -s local`"),
            (Scope::Other, "claude mcp get secondbrain`"),
        ] {
            let text = other_scope(&problems, place);
            assert!(
                text.starts_with("the command gone does not exist; ") && text.contains(command),
                "{text}"
            );
        }
    }

    #[test]
    fn missing_claude_allow_rules_are_reported_not_written() {
        let path = Path::new("settings.json");
        assert_eq!(claude_allow_finding(path, 0, 20, true), None);
        // No rule at all is a choice (`--no-allow`) unless the registration is being repaired.
        assert_eq!(claude_allow_finding(path, 20, 20, false), None);
        let repaired = claude_allow_finding(path, 20, 20, true).unwrap();
        assert!(
            repaired.contains("the SecondBrain allow rules are missing")
                && repaired.contains("sb mcp install --client claude-code")
                && repaired.contains("does not change permissions"),
            "{repaired}"
        );
        let partial = claude_allow_finding(path, 3, 20, false).unwrap();
        assert!(partial.contains("3 of 20"), "{partial}");
    }

    #[test]
    fn fixing_checkouts_keeps_one_recorded_meanwhile() {
        let root = crate::temp::folder("doctor", "paths");
        let dir = root.join("dossier");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("repo.json"),
            r#"{"identity": "local/kept", "name": "kept"}"#,
        )
        .unwrap();
        fs::write(dir.join("paths.json"), r#"["/work/kept", "/work/gone"]"#).unwrap();
        let mut checked = Dossier::load(&dir).unwrap();
        let mut other = Dossier::load(&dir).unwrap();
        other.add_path("/work/new");
        other.save_meta().unwrap();

        save_kept_paths(&mut checked, vec!["/work/kept".into()]).unwrap();

        let stored = Dossier::load(&dir).unwrap();
        assert_eq!(stored.meta.paths, ["/work/kept", "/work/new"]);
    }

    fn only(existing: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<std::path::PathBuf> = existing.iter().map(Into::into).collect();
        move |p| set.contains(p)
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_drive_or_share_is_not_a_deleted_folder() {
        assert!(volume_missing(Path::new(r"E:\work\repo"), only(&[])));
        assert!(!volume_missing(Path::new(r"E:\work\repo"), only(&[r"E:\"])));
        assert!(volume_missing(Path::new(r"\\server\share\repo"), only(&[])));
        assert!(!volume_missing(
            Path::new(r"\\server\share\repo"),
            only(&[r"\\server\share\"])
        ));
        assert!(!volume_missing(Path::new(r"relative\repo"), only(&[])));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_mount_is_not_a_deleted_folder() {
        assert!(volume_missing(
            Path::new("/mnt/usb/repo"),
            only(&["/", "/mnt"])
        ));
        assert!(volume_missing(
            Path::new("/Volumes/Disk/repo"),
            only(&["/", "/Volumes"])
        ));
        assert!(volume_missing(
            Path::new("/media/user/Disk/repo"),
            only(&["/", "/media", "/media/user"])
        ));
        assert!(volume_missing(Path::new("/data/repo"), only(&["/"])));
        assert!(!volume_missing(
            Path::new("/home/user/gone"),
            only(&["/", "/home", "/home/user"])
        ));
        assert!(!volume_missing(Path::new("relative/repo"), only(&[])));
    }

    #[test]
    fn an_existing_folder_is_available() {
        assert!(!volume_unavailable(&std::env::temp_dir()));
    }
}
