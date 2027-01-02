//! Local Git checkpoints. The tracked dossier and portable exports omit the runs directory.

use crate::store::{Dossier, unique_token, write_atomic};
use crate::task::{Status, Task};
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

const PATCHES: &[&str] = &[
    "staged.patch",
    "unstaged.patch",
    "untracked.patch",
    "conflicts.patch",
];
const DIFF: &[&str] = &[
    "--binary",
    "--full-index",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-relative",
    "--unified=3",
    "--submodule=short",
    "--ignore-submodules=none",
];

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct State {
    checkout: String,
    branch: String,
    head: String,
    paths: Vec<String>,
    commits: Vec<String>,
    stashes: Vec<String>,
    #[serde(default)]
    reflog: Vec<String>,
    unmerged: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<(u32, String)>,
    #[serde(default)]
    observed_at: String,
}

fn git(root: &Path) -> Command {
    let mut cmd = crate::git::command();
    cmd.current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(root)
        .args(args)
        .output()
        .context("running Git for the checkpoint")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

fn lines(root: &Path, args: &[&str]) -> Result<Vec<String>> {
    Ok(String::from_utf8_lossy(&bytes(root, args)?)
        .lines()
        .map(str::to_owned)
        .collect())
}

impl State {
    fn collect(root: &Path) -> Result<Self> {
        let out = git(root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .output()?;
        let head = match out.status.code() {
            Some(0) => String::from_utf8_lossy(&out.stdout).trim().to_owned(),
            Some(1) => String::new(),
            _ => bail!("could not read checkout HEAD"),
        };
        let branch = lines(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .and_then(|mut lines| lines.pop())
            .filter(|branch| branch != "HEAD");
        let branch = match branch {
            Some(branch) => branch,
            None if head.is_empty() => lines(root, &["symbolic-ref", "--short", "HEAD"])?
                .pop()
                .unwrap_or_default(),
            None => "(detached HEAD)".into(),
        };
        let commits = if head.is_empty() {
            Vec::new()
        } else {
            lines(
                root,
                &[
                    "log",
                    "-8",
                    "--no-show-signature",
                    "--format=%h %s",
                    "HEAD",
                    "--",
                ],
            )?
        };
        Ok(Self {
            checkout: crate::git::local_path_key(root),
            branch,
            paths: lines(
                root,
                &[
                    "-c",
                    "core.quotePath=true",
                    "status",
                    "--porcelain=v1",
                    "--untracked-files=all",
                    "--ignore-submodules=none",
                ],
            )?,
            commits,
            stashes: lines(root, &["stash", "list", "--format=%H %gd %gs"])?,
            reflog: if head.is_empty() {
                Vec::new()
            } else {
                lines(
                    root,
                    &[
                        "reflog",
                        "-8",
                        "--no-show-signature",
                        "--format=%h %gs",
                        "HEAD",
                    ],
                )?
            },
            unmerged: lines(root, &["ls-files", "--unmerged"])?,
            head,
            task: None,
            observed_at: String::new(),
        })
    }

    pub(crate) fn changed_paths(&self) -> usize {
        self.paths.len()
    }
}

fn dir(dossier: &Dossier) -> PathBuf {
    dossier.dir.join("runs").join("checkpoints")
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut result = Vec::new();
    for file in files {
        let file = file?;
        if file.file_type()?.is_dir()
            && file.file_name().to_str().is_some_and(|name| {
                name.len() == 20 && name.bytes().all(|byte| byte.is_ascii_digit())
            })
        {
            result.push(file.path());
        }
    }
    result.sort_unstable();
    Ok(result)
}

fn saved(path: &Path) -> Result<State> {
    let manifest = path.join("state.json");
    let file = File::open(&manifest).with_context(|| format!("opening {}", manifest.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("reading {}", manifest.display()))
}

fn patch(mut command: Command, file: &File, differences_return_one: bool) -> Result<()> {
    let out = command.stdout(Stdio::from(file.try_clone()?)).output()?;
    if out.status.success() || (differences_return_one && out.status.code() == Some(1)) {
        return Ok(());
    }
    bail!(
        "Git could not capture a patch: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
}

fn tracked_patch(root: &Path, path: &Path, cached: bool) -> Result<()> {
    let mut cmd = git(root);
    cmd.args(["diff", "--no-renames"]).args(DIFF);
    if cached {
        cmd.arg("--cached");
    }
    cmd.arg("--");
    patch(cmd, &File::create(path)?, false)
}

#[cfg(unix)]
fn git_path(bytes: &[u8]) -> Result<&OsStr> {
    use std::os::unix::ffi::OsStrExt;
    Ok(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn git_path(bytes: &[u8]) -> Result<&OsStr> {
    Ok(OsStr::new(std::str::from_utf8(bytes)?))
}

fn new_file_patch(root: &Path, paths: &[u8], dest: &Path, allow_missing: bool) -> Result<()> {
    let mut output = File::create(dest)?;
    for entry in paths
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let relative = Path::new(git_path(entry)?);
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            bail!("Git returned an invalid checkpoint path");
        }
        let full = root.join(relative);
        let mut parent = full.parent();
        while let Some(path) = parent.filter(|path| *path != root) {
            let kind = fs::symlink_metadata(path)?.file_type();
            if !kind.is_dir() || kind.is_symlink() {
                bail!("a checkpoint path has a non-directory or symbolic link parent");
            }
            parent = path.parent();
        }
        let kind = match fs::symlink_metadata(&full) {
            Ok(meta) => meta.file_type(),
            Err(error) if allow_missing && error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        // Git reports embedded repositories as directories. Their own checkout has its own files.
        if !kind.is_file() && !kind.is_symlink() {
            continue;
        }
        let mut cmd = git(root);
        cmd.args(["diff", "--no-index"])
            .args(DIFF)
            .args(["--", "/dev/null"]);
        if relative == Path::new("-") {
            // A bare "-" means standard input to Git. Normalize the resulting patch headers.
            let diff = cmd.arg("./-").output()?;
            if !matches!(diff.status.code(), Some(0 | 1)) {
                bail!("Git could not capture the file named '-'");
            }
            for line in diff.stdout.split_inclusive(|byte| *byte == b'\n') {
                output.write_all(match line {
                    b"diff --git a/./- b/./-\n" => b"diff --git a/- b/-\n",
                    b"+++ b/./-\n" => b"+++ b/-\n",
                    _ => line,
                })?;
            }
        } else {
            cmd.arg(relative);
            patch(cmd, &output, true)?;
        }
    }
    Ok(())
}

fn equal(left: &Path, right: &Path) -> Result<bool> {
    let left = File::open(left)?;
    let right = File::open(right)?;
    let size = left.metadata()?.len();
    if size != right.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (BufReader::new(left), BufReader::new(right));
    let (mut a, mut b) = ([0; 8192], [0; 8192]);
    let mut remaining = size;
    while remaining > 0 {
        let count = remaining.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..count])?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        remaining -= count as u64;
    }
    Ok(true)
}

fn record_patches(root: &Path, pending: &Path) -> Result<()> {
    tracked_patch(root, &pending.join(PATCHES[0]), true)?;
    tracked_patch(root, &pending.join(PATCHES[1]), false)?;
    new_file_patch(
        root,
        &bytes(root, &["ls-files", "--others", "--exclude-standard", "-z"])?,
        &pending.join(PATCHES[2]),
        false,
    )?;
    new_file_patch(
        root,
        &bytes(root, &["diff", "--name-only", "--diff-filter=U", "-z"])?,
        &pending.join(PATCHES[3]),
        true,
    )
}

fn private_dir(path: &Path) -> Result<()> {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == ErrorKind::AlreadyExists
                && fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir()) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn record_stashes(root: &Path, history: &Path, stashes: &[String]) -> Result<()> {
    for stash in stashes {
        let id = stash
            .split_whitespace()
            .next()
            .context("missing stash id")?;
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("Git returned an invalid stash id");
        }
        let stash_dir = history.join("stashes");
        private_dir(&stash_dir)?;
        let destination = stash_dir.join(format!("{id}.patch"));
        if destination.is_file() {
            continue;
        }
        let temp = stash_dir.join(format!(".{}.tmp", unique_token()));
        let mut cmd = git(root);
        cmd.args(["stash", "show", "--include-untracked", "--patch"])
            .args(DIFF)
            .arg(id);
        let result = patch(cmd, &File::create(&temp)?, false)
            .and_then(|()| fs::rename(&temp, destination).map_err(Into::into));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
    }
    Ok(())
}

/// Whether a dossier folder inside the checkout stays out of it: Git ignores the folder (and the
/// checkpoint folder below it) by its rules alone, and the index tracks nothing in it. Then the
/// checkpoints never show up in `git status` or in the captured patches. Any Git error counts as
/// not hidden.
fn hidden_from(root: &Path, dossier: &Path) -> bool {
    // `check-ignore` succeeds when any one path is ignored, so ask for each.
    let ignored = |path: &Path| {
        git(root)
            .args(["check-ignore", "-q", "--no-index", "--"])
            .arg(path)
            .output()
            .is_ok_and(|out| out.status.success())
    };
    ignored(dossier)
        && ignored(&dossier.join("runs").join("checkpoints"))
        && git(root)
            .args(["ls-files", "-z", "--"])
            .arg(dossier)
            .output()
            .is_ok_and(|out| out.status.success() && out.stdout.is_empty())
}

/// The form of `unique_token`.
/// How long a checkpoint is kept, and how many of the latest ones stay whatever their age.
const KEEP_DAYS: u64 = 30;
const KEEP_LATEST: usize = 100;

/// Removes the checkpoints older than [`KEEP_DAYS`] days, except the [`KEEP_LATEST`] last ones and
/// the last one of each checkout. One that cannot be read, has no valid time or holds a file that
/// no capture writes stays. A failure is ignored: a later capture tries again. The caller must
/// hold the lock of `history`.
fn prune(history: &Path, now: u64) {
    let Ok(found) = entries(history) else {
        return;
    };
    let limit = crate::date::stamp_at(now.saturating_sub(KEEP_DAYS * 86_400));
    let now = crate::date::stamp_at(now);
    let mut expired = Vec::new();
    for path in &found[..found.len().saturating_sub(KEEP_LATEST)] {
        // A time in the future comes from a wrong clock and says nothing about the next ones.
        let Ok(state) = saved(path) else { continue };
        if !crate::date::is_stamp(&state.observed_at) || state.observed_at > now {
            continue;
        }
        // The numbers follow the time, so the later ones are not older.
        if state.observed_at >= limit {
            break;
        }
        expired.push((path, state.checkout));
    }
    // From the latest back, until every checkout of an expired one was met.
    let mut open: std::collections::HashSet<&str> = expired
        .iter()
        .map(|(_, checkout)| checkout.as_str())
        .collect();
    let mut last = Vec::new();
    for path in found.iter().rev() {
        if open.is_empty() {
            break;
        }
        if let Ok(state) = saved(path)
            && open.remove(state.checkout.as_str())
        {
            last.push(path);
        }
    }
    for (path, _) in &expired {
        if last.contains(path) || !holds_only_ours(path) {
            continue;
        }
        // Under the name of a pending folder a removal that stops halfway is finished by the
        // next capture. Windows refuses the renaming while a file in it is open.
        let pending = history.join(format!(".pending-{}", unique_token()));
        if fs::rename(path, &pending).is_ok() {
            discard(&pending);
        }
    }
}

/// Whether a saved checkpoint holds nothing but files that a capture writes.
fn holds_only_ours(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut files| {
        files.all(|file| {
            file.is_ok_and(|file| {
                file.file_name().to_str().is_some_and(is_ours)
                    && file.file_type().is_ok_and(|kind| kind.is_file())
            })
        })
    })
}

/// Whether a capture writes a file of this name into its folder.
fn is_ours(name: &str) -> bool {
    PATCHES.contains(&name)
        || name == "state.json"
        // Left by `write_atomic` when it was stopped before its rename.
        || name
            .strip_prefix("state.json.")
            .and_then(|rest| rest.strip_suffix(".tmp"))
            .is_some_and(is_token)
}

fn is_token(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Removes what a capture writes into its pending folder, then the folder. Anything else in it
/// stays and keeps the folder. A failure is ignored: the next capture tries again.
fn discard(pending: &Path) {
    let Ok(files) = fs::read_dir(pending) else {
        return;
    };
    for file in files.flatten() {
        if file.file_name().to_str().is_some_and(is_ours) {
            let _ = fs::remove_file(file.path());
        }
    }
    let _ = fs::remove_dir(pending);
}

/// Removes the pending folders and the unfinished stash patches of captures that were killed.
/// The caller must hold the lock of `history`.
fn remove_leftovers(history: &Path) {
    remove_partial_stashes(&history.join("stashes"));
    let Ok(found) = fs::read_dir(history) else {
        return;
    };
    for entry in found.flatten() {
        let pending = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(".pending-"))
            .is_some_and(is_token);
        // The type of the entry itself: a link or junction is not a folder here.
        if pending && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            discard(&entry.path());
        }
    }
}

/// Removes the `.<token>.tmp` files of [`record_stashes`]; saved patches stay.
fn remove_partial_stashes(stashes: &Path) {
    // The type of the entry itself: a link or junction is not followed.
    if !fs::symlink_metadata(stashes).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(found) = fs::read_dir(stashes) else {
        return;
    };
    for entry in found.flatten() {
        let partial = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix('.')?.strip_suffix(".tmp"))
            .is_some_and(is_token);
        if partial && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Atomically publishes a distinct checkout observation and returns its live Git state.
pub(crate) fn record(dossier: &Dossier, root: &Path) -> Result<State> {
    record_for_task(dossier, root, None)
}

pub(crate) fn record_for_task(
    dossier: &Dossier,
    root: &Path,
    task: Option<(u32, Status)>,
) -> Result<State> {
    let history = dir(dossier);
    if Path::new(&crate::git::local_path_key(&dossier.dir))
        .starts_with(crate::git::local_path_key(root))
        && !hidden_from(root, &dossier.dir)
    {
        bail!("the private dossier is inside the checkout and not ignored by Git");
    }
    private_dir(&dossier.dir.join("runs"))?;
    private_dir(&history)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(history.join(".lock"))?;
    lock.lock()?;
    // Every capture holds this lock as long as its pending folder lives, so any found now is dead.
    remove_leftovers(&history);
    let mut state = State::collect(root)?;
    let history_entries = entries(&history)?;
    let mut previous = None;
    for saved_path in history_entries.iter().rev() {
        let Ok(mut old) = saved(saved_path) else {
            continue;
        };
        if old.checkout == state.checkout {
            let old_task = old.task.take();
            old.observed_at.clear();
            if old == state
                && PATCHES.iter().all(|patch| saved_path.join(patch).is_file())
                && task.is_none_or(|(id, status)| {
                    old_task.as_ref().is_some_and(|(old_id, old_status)| {
                        *old_id == id && old_status == status.as_str()
                    })
                })
            {
                previous = Some(saved_path);
            }
            break;
        }
    }
    if previous.is_some() && state.paths.is_empty() {
        return Ok(state);
    }
    let number = history_entries
        .last()
        .and_then(|path| path.file_name()?.to_str()?.parse::<u64>().ok())
        .unwrap_or(0)
        .checked_add(1)
        .context("checkpoint sequence exhausted")?;
    let pending = history.join(format!(".pending-{}", unique_token()));
    private_dir(&pending)?;
    let result = (|| {
        record_patches(root, &pending)?;
        if state != State::collect(root)? {
            bail!("the checkout changed during capture; retry to record a consistent checkpoint");
        }
        if let Some(previous) = previous {
            let mut same = true;
            for patch in PATCHES {
                same &= equal(&previous.join(patch), &pending.join(patch))?;
            }
            if same {
                return Ok(());
            }
        }
        record_stashes(root, &history, &state.stashes)?;
        state.task = task.map(|(id, status)| (id, status.as_str().to_string()));
        state.observed_at = crate::date::stamp();
        write_atomic(
            &pending.join("state.json"),
            &serde_json::to_string_pretty(&state)?,
        )?;
        fs::rename(&pending, history.join(format!("{number:020}")))?;
        prune(&history, crate::date::now_secs());
        Ok(())
    })();
    // After the rename there is nothing left under this name.
    discard(&pending);
    result?;
    Ok(state)
}

pub(crate) fn location<'a>(cwd: &'a Path, spec: Option<&'a str>) -> &'a Path {
    spec.map(str::trim)
        .map(Path::new)
        .filter(|path| path.is_dir())
        .unwrap_or(cwd)
}

/// The checkouts of `dossier` that Git can read, and the ones it cannot, with the reason.
struct Roots {
    readable: Vec<PathBuf>,
    unreadable: Vec<(PathBuf, String)>,
}

fn roots(dossier: &Dossier, cwd: &Path) -> Roots {
    let mut roots = Vec::new();
    let mut unreadable = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for candidate in std::iter::once(cwd).chain(dossier.meta.paths.iter().map(Path::new)) {
        let root = match crate::git::work_tree(candidate) {
            Ok(Some(root)) => root,
            Ok(None) => continue,
            Err(error) => {
                // A folder that is gone is no news here; `sb doctor` reports it. Neither is the
                // current folder when the dossier does not record it.
                if candidate.is_dir()
                    && dossier.has_path(&candidate.to_string_lossy())
                    && seen.insert(crate::git::local_path_key(candidate))
                {
                    unreadable.push((candidate.to_path_buf(), format!("{error:#}")));
                }
                continue;
            }
        };
        if !seen.insert(crate::git::local_path_key(&root))
            || !dossier.matches_checkout(&crate::git::identity(&root), &root)
        {
            continue;
        }
        roots.push(root);
    }
    let mut siblings = Vec::new();
    for root in &roots {
        let Ok(list) = bytes(root, &["worktree", "list", "--porcelain", "-z"]) else {
            continue;
        };
        for item in list.split(|byte| *byte == 0) {
            let Some(path) = item
                .strip_prefix(b"worktree ")
                .and_then(|path| git_path(path).ok())
            else {
                continue;
            };
            let path = PathBuf::from(path);
            if !path.is_absolute() || !path.is_dir() {
                continue;
            }
            if !seen.insert(crate::git::local_path_key(&path)) {
                continue;
            }
            match crate::git::work_tree(&path) {
                Ok(Some(actual))
                    if crate::git::local_path_key(&actual) == crate::git::local_path_key(&path)
                        && dossier.matches_checkout(&crate::git::identity(&actual), &actual) =>
                {
                    siblings.push(path);
                }
                Ok(_) => {}
                Err(error) => unreadable.push((path, format!("{error:#}"))),
            }
        }
    }
    roots.extend(siblings);
    Roots {
        readable: roots,
        unreadable,
    }
}

/// A checkout of `dossier` that Git can read: the one of `cwd` first.
pub(crate) fn checkout(dossier: &Dossier, cwd: &Path) -> Option<PathBuf> {
    roots(dossier, cwd).readable.into_iter().next()
}

/// A task mutation is already durable when this runs. Report capture errors separately.
pub(crate) fn after_task(dossier: &Dossier, cwd: &Path, task: &Task, output: &mut String) {
    let roots = roots(dossier, cwd);
    for root in roots.readable {
        if let Err(error) = record_for_task(dossier, &root, Some((task.id, task.status))) {
            let _ = writeln!(
                output,
                "Checkpoint unavailable for {} ({error:#})",
                root.display()
            );
        }
    }
    for (path, error) in roots.unreadable {
        let _ = writeln!(
            output,
            "Checkpoint unavailable for {} ({error})",
            path.display()
        );
    }
}

pub(crate) fn overview(dossier: &Dossier, cwd: &Path, compact: bool) -> String {
    let mut out = String::new();
    let roots = roots(dossier, cwd);
    for (path, error) in roots.unreadable {
        let _ = writeln!(
            out,
            "- Checkpoint unavailable for {} ({error})",
            path.display()
        );
    }
    for root in roots.readable {
        match record(dossier, &root) {
            Ok(state) => {
                let head = if state.head.is_empty() {
                    "unborn"
                } else {
                    &state.head[..state.head.len().min(12)]
                };
                let _ = writeln!(
                    out,
                    "- {} ({head}), {} changed path(s), {} stash(es)",
                    state.branch,
                    state.paths.len(),
                    state.stashes.len()
                );
                if !compact {
                    let _ = writeln!(out, "  Checkout {}", root.display());
                }
                for line in state.paths.iter().take(if compact { 4 } else { 20 }) {
                    let _ = writeln!(out, "      {line}");
                }
                for line in state.commits.iter().take(if compact { 2 } else { 8 }) {
                    let _ = writeln!(out, "      commit {line}");
                }
                for line in state.stashes.iter().take(if compact { 2 } else { 8 }) {
                    let _ = writeln!(out, "      stash {line}");
                }
                if !compact {
                    for line in state.reflog.iter().take(4) {
                        let _ = writeln!(out, "      reflog {line}");
                    }
                }
            }
            Err(error) => {
                let _ = writeln!(
                    out,
                    "- Checkpoint unavailable for {} ({error:#})",
                    root.display()
                );
            }
        }
    }
    match entries(&dir(dossier)) {
        Ok(entries) if !entries.is_empty() => {
            let _ = writeln!(
                out,
                "\n{} local checkpoint(s) in {}",
                entries.len(),
                dir(dossier).display()
            );
            for entry in entries.iter().rev().take(if compact { 2 } else { 5 }) {
                match saved(entry) {
                    Ok(state) => {
                        let number = entry.file_name().unwrap_or_default().to_string_lossy();
                        let task = state
                            .task
                            .map(|(id, status)| format!(", task #{id} [{status}]"))
                            .unwrap_or_default();
                        let _ = writeln!(
                            out,
                            "- {number}, {}, {}, {} changed path(s){task}",
                            state.observed_at,
                            state.branch,
                            state.paths.len()
                        );
                    }
                    Err(error) => {
                        let _ = writeln!(out, "- Unreadable checkpoint ({error:#})");
                    }
                }
            }
        }
        Ok(_) => {}
        Err(error) => {
            let _ = writeln!(out, "- Could not list local checkpoints ({error:#})");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Home;

    /// An empty checkout and its dossier, outside of it.
    fn fixture(name: &str) -> (Dossier, PathBuf) {
        let root = crate::temp::folder("checkpoint", name);
        let checkout = root.join("checkout");
        fs::create_dir(&checkout).unwrap();
        assert!(
            git(&checkout)
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        let home = Home {
            root: root.join("home"),
        };
        (home.create("local/leftovers").unwrap(), checkout)
    }

    /// A pending folder as a killed capture leaves it.
    fn leftover(history: &Path) -> PathBuf {
        let pending = history.join(format!(".pending-{}", unique_token()));
        fs::create_dir(&pending).unwrap();
        for file in PATCHES.iter().copied().chain(["state.json"]) {
            fs::write(pending.join(file), "partial").unwrap();
        }
        let temp = format!("state.json.{}.tmp", unique_token());
        fs::write(pending.join(temp), "partial").unwrap();
        pending
    }

    #[test]
    fn a_patch_applies_whatever_the_owner_set_for_git_diff() {
        let (_, checkout) = fixture("settings");
        let run = |args: &[&str]| {
            let out = git(&checkout).args(args).output().unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let numbers = |changed: &str| -> String {
            (1..=9)
                .map(|n| {
                    if n == 5 {
                        format!("{changed}\n")
                    } else {
                        format!("{n}\n")
                    }
                })
                .collect()
        };
        run(&["config", "core.autocrlf", "false"]);
        run(&["config", "diff.context", "0"]);
        run(&["config", "diff.submodule", "log"]);
        let gitlink = |id: &str| format!("160000,{},module", id.repeat(40));
        fs::write(checkout.join("text.txt"), numbers("5")).unwrap();
        run(&["add", "text.txt"]);
        run(&["update-index", "--add", "--cacheinfo", &gitlink("1")]);
        run(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        fs::write(checkout.join("text.txt"), numbers("five")).unwrap();
        run(&["add", "text.txt"]);
        run(&["update-index", "--cacheinfo", &gitlink("2")]);
        let saved = checkout.parent().unwrap().join("staged.patch");
        tracked_patch(&checkout, &saved, true).unwrap();
        run(&["reset", "-q", "HEAD"]);
        run(&["apply", "--cached", saved.to_str().unwrap()]);
        let index = bytes(&checkout, &["ls-files", "-s", "module"]).unwrap();
        assert!(String::from_utf8_lossy(&index).contains(&"2".repeat(40)));
        assert!(
            fs::read_to_string(&saved)
                .unwrap()
                .contains("\n 4\n-5\n+five\n 6\n")
        );
    }

    #[test]
    fn a_capture_that_records_removes_leftovers() {
        let (dossier, checkout) = fixture("records");
        record(&dossier, &checkout).unwrap();
        let history = dir(&dossier);
        let pending = [leftover(&history), leftover(&history)];
        fs::write(checkout.join("new.txt"), "new\n").unwrap();

        record(&dossier, &checkout).unwrap();

        assert_eq!(entries(&history).unwrap().len(), 2);
        assert!(pending.iter().all(|path| !path.exists()));
    }

    #[test]
    fn a_capture_of_an_unchanged_checkout_removes_leftovers() {
        let (dossier, checkout) = fixture("unchanged");
        record(&dossier, &checkout).unwrap();
        let history = dir(&dossier);
        let pending = leftover(&history);

        record(&dossier, &checkout).unwrap();

        assert_eq!(entries(&history).unwrap().len(), 1);
        assert!(!pending.exists());
    }

    #[test]
    fn a_capture_removes_unfinished_stash_patches_only() {
        let (dossier, checkout) = fixture("stashes");
        record(&dossier, &checkout).unwrap();
        let stashes = dir(&dossier).join("stashes");
        private_dir(&stashes).unwrap();
        let token = "0123456789abcdef0123456789abcdef";
        let partial = stashes.join(format!(".{token}.tmp"));
        let kept = [
            format!("{token}01234567.patch"),
            format!("{token}.tmp"),
            format!(".{}.tmp", &token[1..]),
            ".notes.tmp".to_string(),
        ]
        .map(|name| stashes.join(name));
        for path in kept.iter().chain([&partial]) {
            fs::write(path, "patch").unwrap();
        }

        record(&dossier, &checkout).unwrap();

        assert!(!partial.exists());
        assert!(kept.iter().all(|path| path.is_file()), "{kept:?}");
    }

    /// Saves a checkpoint of `checkout`, `days` old.
    fn aged(history: &Path, number: u64, checkout: &str, days: u64) -> PathBuf {
        let path = history.join(format!("{number:020}"));
        private_dir(&path).unwrap();
        for patch in PATCHES {
            fs::write(path.join(patch), "").unwrap();
        }
        let time = crate::date::stamp_at(crate::date::now_secs() - days * 86_400);
        write_state(&path, checkout, &time);
        path
    }

    fn write_state(path: &Path, checkout: &str, observed_at: &str) {
        let state = serde_json::json!({
            "checkout": checkout, "branch": "main", "head": "", "paths": [], "commits": [],
            "stashes": [], "unmerged": [], "observed_at": observed_at,
        });
        fs::write(path.join("state.json"), state.to_string()).unwrap();
    }

    #[test]
    fn a_capture_prunes_old_checkpoints_beyond_the_latest_hundred() {
        let (dossier, checkout) = fixture("prune");
        private_dir(&dossier.dir.join("runs")).unwrap();
        let history = dir(&dossier);
        private_dir(&history).unwrap();
        let saved: Vec<PathBuf> = (1..=105)
            .map(|n| aged(&history, n, "a", if n <= 103 { 31 } else { 1 }))
            .collect();

        record(&dossier, &checkout).unwrap();

        // The new one is the 106th, so six are beyond the latest hundred.
        let left = entries(&history).unwrap();
        assert_eq!(left.len(), KEEP_LATEST);
        assert_eq!(left[0], saved[6]);
        assert!(left.last().unwrap().ends_with(format!("{:020}", 106)));
        let pending = fs::read_dir(&history)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".pending"))
            .count();
        assert_eq!(pending, 0);

        // The numbers go on.
        fs::write(checkout.join("new.txt"), "new\n").unwrap();
        record(&dossier, &checkout).unwrap();
        let left = entries(&history).unwrap();
        assert!(left.last().unwrap().ends_with(format!("{:020}", 107)));
        assert_eq!(left[0], saved[7]);
    }

    #[test]
    fn pruning_keeps_recent_unreadable_and_last_checkpoints() {
        let (dossier, _) = fixture("prune-keeps");
        private_dir(&dossier.dir.join("runs")).unwrap();
        let history = dir(&dossier);
        private_dir(&history).unwrap();
        // The last one of a checkout that is gone, though an earlier one of it goes.
        let gone = aged(&history, 1, "gone", 90);
        let last = aged(&history, 2, "gone", 80);
        let broken = aged(&history, 3, "a", 70);
        fs::write(broken.join("state.json"), "{").unwrap();
        let undated = aged(&history, 4, "a", 70);
        write_state(&undated, "a", "00000000-000000");
        let future = aged(&history, 5, "a", 70);
        write_state(&future, "a", "29990101-000000");
        let noted = aged(&history, 6, "a", 70);
        fs::write(noted.join("notes.txt"), "kept").unwrap();
        let old = aged(&history, 7, "a", 31);
        let recent = aged(&history, 8, "a", 29);
        let stash = history.join("stashes").join("0.patch");
        fs::create_dir(history.join("stashes")).unwrap();
        fs::write(&stash, "kept").unwrap();
        let count = KEEP_LATEST as u64;
        for n in 9..9 + count {
            aged(&history, n, "a", 1);
        }

        prune(&history, crate::date::now_secs());

        for path in [&gone, &old] {
            assert!(!path.exists(), "{} stays", path.display());
        }
        for path in [&last, &broken, &undated, &future, &recent] {
            assert!(path.is_dir(), "{} is gone", path.display());
        }
        assert!(noted.join("state.json").is_file() && noted.join("notes.txt").is_file());
        assert!(stash.is_file());

        // Fewer than the limit stay whatever their age.
        for path in entries(&history).unwrap().iter().skip(KEEP_LATEST) {
            fs::remove_dir_all(path).unwrap();
        }
        let before = entries(&history).unwrap();
        prune(&history, crate::date::now_secs() + 400 * 86_400);
        assert_eq!(entries(&history).unwrap(), before);
    }

    #[cfg(windows)]
    #[test]
    fn a_checkpoint_in_use_does_not_stop_the_capture() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dossier, checkout) = fixture("prune-busy");
        private_dir(&dossier.dir.join("runs")).unwrap();
        let history = dir(&dossier);
        private_dir(&history).unwrap();
        for n in 1..=101 {
            aged(&history, n, "a", 40);
        }
        let busy = history.join(format!("{:020}", 1));
        let held = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(busy.join(PATCHES[0]))
            .unwrap();

        record(&dossier, &checkout).unwrap();
        assert!(busy.join("state.json").is_file());
        assert!(!history.join(format!("{:020}", 2)).exists());

        drop(held);
        fs::write(checkout.join("new.txt"), "new\n").unwrap();
        record(&dossier, &checkout).unwrap();
        assert!(!busy.exists());
    }

    #[test]
    fn a_capture_keeps_what_is_not_a_leftover() {
        let (dossier, checkout) = fixture("keeps");
        fs::write(checkout.join("new.txt"), "new\n").unwrap();
        record(&dossier, &checkout).unwrap();
        let history = dir(&dossier);
        let token = "0123456789abcdef0123456789abcdef";
        let mut kept = vec![entries(&history).unwrap()[0].join("state.json")];
        for name in [
            ".pending-interrupted".to_string(),
            format!(".pending-{}", &token[1..]),
            format!(".pending-{token}0"),
            // Another token: Windows and macOS ignore case.
            format!(".pending-{}", "ABCDEF0123456789".repeat(2)),
            format!("pending-{token}"),
            "stashes".to_string(),
        ] {
            let folder = history.join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join(PATCHES[0]), "kept").unwrap();
            kept.push(folder.join(PATCHES[0]));
        }
        let file = history.join(format!(".pending-{token}"));
        fs::write(&file, "kept").unwrap();
        kept.push(file);
        // Unknown content stays, and with it the folder; the rest of a leftover goes.
        let mixed = leftover(&history);
        fs::write(mixed.join("notes.txt"), "kept").unwrap();
        kept.push(mixed.join("notes.txt"));
        // A link under the name of a leftover is not followed.
        let target = history.parent().unwrap().join("elsewhere");
        fs::create_dir(&target).unwrap();
        fs::write(target.join(PATCHES[0]), "kept").unwrap();
        let link = history.join(format!(".pending-{}", unique_token()));
        link_folder(&target, &link);
        kept.push(link.join(PATCHES[0]));

        record(&dossier, &checkout).unwrap();

        for path in kept {
            assert!(path.is_file(), "{} is gone", path.display());
        }
        assert_eq!(fs::read_dir(&mixed).unwrap().count(), 1);
        // The temporary folder is removed without following it.
        #[cfg(windows)]
        fs::remove_dir(&link).unwrap();
    }

    #[cfg(unix)]
    fn link_folder(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// A junction, which needs no special right.
    #[cfg(windows)]
    fn link_folder(target: &Path, link: &Path) {
        let out = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink failed");
    }
}
