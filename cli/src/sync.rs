//! `sb sync`: keeps the SecondBrain folder in a private Git remote and in step between machines.
//!
//! The data folder is already a Git repository. A sync scans what it is about to publish with the
//! rules of `sb check` (secrets and personal data), commits, rebases onto the remote and pushes.
//! A finding stops the sync before anything leaves the machine. Nothing is encrypted: the remote
//! must be private.

use crate::check::{self, Content, Kind, Scope};
use crate::store::{Home, read_optional, write_atomic};
use anyhow::{Context as _, Result, anyhow, bail};
use std::collections::HashSet;
use std::path::Path;

/// Lines every data folder keeps out of Git: temporary files, the rebuildable search index,
/// the task and index locks, the previous context, the local run logs (they hold prompts and agent
/// output) and the Gemini policy files written for each run.
pub const IGNORE_LINES: &[&str] = &[
    "*.tmp",
    "index.db",
    "index.db-wal",
    "index.db-shm",
    ".lock",
    "/skills/*/SKILL.md.bak",
    "/skills/*/SKILL.md.bak.*",
    "/repos/*/context.md.bak",
    "runs/",
    "/repos/*/policies/",
    "paths.json",
    "/profiles/",
    "kb.db",
    "kb.db-wal",
    "kb.db-shm",
    "originals/",
    "backups/",
];

fn git_bytes(home: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = crate::git::command()
        .arg("--no-replace-objects")
        .arg("-C")
        .arg(home)
        .args(args)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

fn git(home: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(home, args)?)
        .trim()
        .to_string())
}

fn git_ok(home: &Path, args: &[&str]) -> bool {
    git(home, args).is_ok()
}

/// Adds the missing lines of `IGNORE_LINES` to the folder's `.gitignore`.
pub fn ensure_ignore(home: &Home) -> Result<()> {
    let path = home.root.join(".gitignore");
    let current = read_optional(&path)?.unwrap_or_default();
    let have: Vec<&str> = current.lines().map(str::trim).collect();
    let missing: Vec<&&str> = IGNORE_LINES.iter().filter(|l| !have.contains(*l)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut text = current.clone();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for l in missing {
        text.push_str(l);
        text.push('\n');
    }
    write_atomic(&path, &text)
}

/// Two machines that both add a decision keep both lines: the lists are combined line by line.
const UNION_FILES: &[&str] = &["decisions.md", "decisions-archive.md"];

/// Adds the merge rules of `UNION_FILES` to a data folder made before they existed. A rule that
/// the owner wrote for one of the files stays.
fn ensure_attributes(home: &Home) -> Result<()> {
    let path = home.root.join(".gitattributes");
    let mut text = read_optional(&path)?.unwrap_or_default();
    let missing: Vec<&&str> = UNION_FILES
        .iter()
        .filter(|file| {
            !text.lines().any(|line| {
                let mut words = line.split_whitespace();
                words.next() == Some(*file) && words.any(|word| word.contains("merge"))
            })
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for file in missing {
        text.push_str(&format!("{file} merge=union\n"));
    }
    write_atomic(&path, &text)
}

/// Holds the lock of every dossier, so that no other program writes to one while Git reads or
/// replaces its files.
fn lock_dossiers(home: &Home) -> Result<Vec<std::fs::File>> {
    home.dossiers()?.iter().map(|d| d.lock()).collect()
}

/// Why a rebase stopped, with the files that both machines changed. The rebase is undone.
fn rebase_failed(dir: &Path, error: anyhow::Error) -> anyhow::Error {
    let files = git(dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let undone = match git(dir, &["rebase", "--abort"]) {
        Ok(_) => "The rebase was undone and nothing was pushed; the local changes are committed in this folder.".to_string(),
        // Git also refuses when the rebase never began.
        Err(_) if !dir.join(".git/rebase-merge").exists() => "Nothing was pushed.".to_string(),
        Err(abort) => format!("Nothing was pushed, but the rebase could not be undone ({abort:#}); run `git rebase --abort` there."),
    };
    if files.is_empty() {
        return error.context(format!(
            "could not rebase local SecondBrain changes in {}. {undone}",
            dir.display()
        ));
    }
    let files: Vec<&str> = files.lines().collect();
    anyhow!(
        "this machine and origin both changed {} in {}. {undone} Run `git pull --rebase` there, edit each file to the text you want, `git add` it, run `git rebase --continue`, then `sb sync` again",
        files.join(", "),
        dir.display()
    )
}

/// Secrets and personal data in the files that would be published (tracked or new, not ignored),
/// and the text files among them that are too large to be read here.
pub fn scan(home: &Home) -> Result<(Vec<check::Finding>, Vec<String>)> {
    let list = git_bytes(&home.root, &["ls-files", "-co", "--exclude-standard", "-z"])?;
    let list = String::from_utf8_lossy(&list);
    let scope = Scope::default();
    let skip = check::ignored(&home.root);
    let mut out = Vec::new();
    let mut too_large = Vec::new();
    for rel in list.split('\0').filter(|p| !p.is_empty()) {
        // The same reader as `sb check`: a file that is not valid UTF-8 is still scanned.
        let text = match check::read_file(&home.root.join(rel)) {
            Content::Text(text) => text,
            Content::TooLarge => {
                too_large.push(rel.to_string());
                continue;
            }
            // `git add` stops the sync at a new or changed file that it cannot read either.
            Content::Unreadable | Content::Skipped => continue,
        };
        for (i, line) in text.lines().enumerate() {
            for f in check::scan_line(rel, i + 1, line, "working", &scope) {
                if matches!(f.kind, Kind::Secret | Kind::Personal) && !skip.contains(&f.fingerprint)
                {
                    out.push(f);
                }
            }
        }
    }
    // A file in conflict is listed once for each side.
    too_large.dedup();
    Ok((out, too_large))
}

/// The files that origin may not hold as they are here: new, or changed since the last commit
/// that both have. All of them when there is no such commit or Git cannot tell.
fn not_on_origin(dir: &Path, mut files: Vec<String>, upstream: Option<&str>) -> Vec<String> {
    let Some(upstream) = upstream.filter(|_| !files.is_empty()) else {
        return files;
    };
    let changed = git(dir, &["merge-base", "HEAD", upstream]).and_then(|base| {
        let diff = ["diff", "--name-only", "--no-renames", "-z", &base, "--"];
        let mut paths = git_bytes(dir, &diff)?;
        paths.extend(git_bytes(
            dir,
            &["ls-files", "-o", "--exclude-standard", "-z"],
        )?);
        Ok(paths)
    });
    if let Ok(changed) = changed {
        let changed = String::from_utf8_lossy(&changed);
        let changed: HashSet<&str> = changed.split('\0').collect();
        files.retain(|file| changed.contains(file.as_str()));
    }
    files
}

fn scan_outgoing(home: &Home, head: &str, upstream: Option<&str>) -> Result<Vec<check::Finding>> {
    let range = upstream.map_or_else(|| head.to_string(), |base| format!("{base}..{head}"));
    let mut findings = Vec::new();
    check::scan_git_commits(&home.root, &[&range], &Scope::default(), &mut findings)?;
    let ignored = check::ignored(&home.root);
    findings.retain(|finding| !ignored.contains(&finding.fingerprint));
    Ok(findings)
}

fn findings_text(findings: &[check::Finding], committed: bool) -> String {
    let mut s = String::new();
    for f in findings {
        s.push_str(&format!(
            "{}:{}  {}  {}  [{}]\n",
            f.path, f.line, f.rule, f.excerpt, f.fingerprint
        ));
    }
    let help = if committed {
        "Nothing was pushed. Remove the text from the outgoing commits before retrying."
    } else {
        "Nothing was committed or pushed. Remove the text before retrying."
    };
    s.push_str(&format!(
        "\n{} finding(s). {help} For a reviewed false positive, add the fingerprint to .sbcheck-ignore and stage it with `git add .sbcheck-ignore` (an untracked copy is not applied), or use `{}` on the offending line.\n",
        findings.len(),
        check::INLINE_IGNORE
    ));
    s
}

fn current_branch(home: &Path) -> Result<String> {
    git(home, &["symbolic-ref", "--short", "HEAD"])
        .map_err(|_| anyhow!("the data folder has no current branch"))
}

fn has_commits(home: &Path) -> bool {
    git_ok(home, &["rev-parse", "--verify", "-q", "HEAD"])
}

/// The branch to follow on `origin`: ours if it exists there, else the only one.
fn remote_branch(home: &Path, ours: &str) -> Result<Option<String>> {
    let heads = git(home, &["ls-remote", "--heads", "origin"])?;
    let names: Vec<String> = heads
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .filter_map(|r| r.strip_prefix("refs/heads/"))
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        return Ok(None);
    }
    if names.iter().any(|n| n == ours) {
        return Ok(Some(ours.to_string()));
    }
    if names.len() == 1 {
        return Ok(Some(names[0].clone()));
    }
    bail!(
        "origin has several branches ({}) and none is {ours}",
        names.join(", ")
    )
}

/// Supply a committer identity for sync operations that create or replay commits.
fn git_with_identity(home: &Path, command: &[&str]) -> Result<String> {
    let mut args: Vec<&str> = Vec::new();
    let name_set = git(home, &["config", "user.name"]).is_ok_and(|n| !n.is_empty());
    let email_set = git(home, &["config", "user.email"]).is_ok_and(|n| !n.is_empty());
    if !name_set {
        args.extend(["-c", "user.name=sb"]);
    }
    if !email_set {
        args.extend(["-c", "user.email=sb@localhost.invalid"]);
    }
    args.extend_from_slice(command);
    git(home, &args)
}

fn commit(home: &Path, message: &str) -> Result<()> {
    git_with_identity(home, &["commit", "-q", "-m", message]).map(|_| ())
}

pub fn run(home: &Home, remote: Option<&str>, no_push: bool) -> Result<String> {
    home.require()?;
    if !crate::git::available() {
        bail!("git is not installed");
    }
    if !home.root.join(".git").exists() {
        bail!(
            "{} is not a Git repository; run `git init` there first",
            home.root.display()
        );
    }
    let dir = home.root.as_path();
    let mut out = String::new();

    // Remote.
    let has_origin = git_ok(dir, &["remote", "get-url", "origin"]);
    match (has_origin, remote) {
        (false, Some(url)) => {
            git(dir, &["remote", "add", "origin", url])?;
            out.push_str(&format!(
                "Remote origin set to {url} (it must be private)\n"
            ));
        }
        (false, None) => bail!("no remote yet: run `sb sync --remote <private Git URL>`"),
        (true, Some(url)) => {
            // `get-url` shows the address after the `insteadOf` rules of the Git configuration.
            let current = git(dir, &["remote", "get-url", "origin"])?;
            let written = git(dir, &["config", "--get", "remote.origin.url"]);
            if current != url && !written.is_ok_and(|written| written == url) {
                bail!(
                    "origin is already {current}; change it with `git remote set-url origin <url>`"
                );
            }
        }
        (true, None) => {}
    }

    // Look at the remote first: a fresh machine adopts it instead of inventing a second history.
    git(dir, &["fetch", "-q", "origin"])?;
    let ours = current_branch(dir)?;
    let theirs = remote_branch(dir, &ours)?;
    if let Some(branch) = &theirs
        && !has_commits(dir)
    {
        if !home.can_adopt_remote()? || !git(dir, &["diff", "--cached", "--name-only"])?.is_empty()
        {
            bail!(
                "both this folder and origin hold data and share no history; sync from the machine that has the data first, or empty this folder"
            );
        }
        let upstream = format!("origin/{branch}");
        git(
            dir,
            &[
                "checkout",
                "-q",
                "-f",
                "--no-overwrite-ignore",
                "-B",
                &ours,
                &upstream,
            ],
        )?;
        out.push_str(&format!(
            "Adopted {upstream}
"
        ));
    }

    // Refuses a `repo.json` that still lists folders of this machine, before it is published.
    home.dossiers()?;
    // Keep local-only files out, then scan what would be published.
    ensure_ignore(home)?;
    ensure_attributes(home)?;
    let upstream = theirs
        .as_ref()
        .map(|branch| git(dir, &["rev-parse", &format!("origin/{branch}")]))
        .transpose()?;
    let fetch_url = git(dir, &["remote", "get-url", "origin"])?;
    let push_url = git(dir, &["remote", "get-url", "--push", "--all", "origin"])?;
    let scanned_base = if push_url == fetch_url {
        upstream.as_deref()
    } else {
        // The fetch remote cannot establish what a different push destination already holds.
        None
    };
    let (findings, too_large) = scan(home)?;
    let large_note = check::name_too_large(
        &not_on_origin(dir, too_large, scanned_base),
        "It is checked in the scan of the outgoing commits, before it is pushed.",
        "They are checked in the scan of the outgoing commits, before they are pushed.",
    )
    .unwrap_or_default();
    if !findings.is_empty() {
        return Err(crate::cli::Exit {
            code: 2,
            text: findings_text(&findings, false) + &large_note,
        }
        .into());
    }

    let locks = lock_dossiers(home)?;
    // Commit local changes.
    git(dir, &["add", "-A"])?;
    let changed = !git(dir, &["status", "--porcelain"])?.is_empty();
    if changed {
        commit(dir, &format!("sb sync {}", crate::date::stamp()))?;
        out.push_str(
            "Committed the local changes
",
        );
    }

    // Bring in the remote.
    if let Some(upstream) = upstream.as_deref() {
        if !git_ok(dir, &["merge-base", "HEAD", upstream]) {
            bail!(
                "this folder and origin share no history; start from an empty folder or an empty remote"
            );
        }
        // After an archive of every task Git takes `tasks` for renamed, and would put a task that
        // was added here into the archive.
        let rebase = ["-c", "merge.directoryRenames=false", "rebase", upstream];
        if let Err(error) = git_with_identity(dir, &rebase) {
            return Err(rebase_failed(dir, error));
        }
    }

    // Again, because the rebase can bring dossiers that were not here before.
    drop(locks);
    let locks = lock_dossiers(home)?;
    let (mut renumbered, mut restored) = (0, 0);
    let mut problem = None;
    for dossier in home.dossiers()? {
        let changed = dossier.reconcile_locked()?;
        renumbered += changed.renumbered.len();
        restored += changed.restored.len();
        if let Err(error) = dossier
            .tasks()
            .and_then(|tasks| crate::store::validate_graph(&tasks))
        {
            problem.get_or_insert(error.context(format!(
                "the tasks of {} need attention after the sync; nothing was pushed, review them with `sb doctor`",
                dossier.meta.identity
            )));
        }
    }
    if renumbered + restored > 0 {
        git(dir, &["add", "-A"])?;
        commit(dir, "Reconcile SecondBrain tasks")?;
    }
    drop(locks);
    if let Some(problem) = problem {
        return Err(problem);
    }
    if restored > 0 {
        out.push_str(&format!(
            "Took {restored} archived task(s) back that are open or that another task depends on\n"
        ));
    }
    if renumbered > 0 {
        out.push_str(&format!(
            "Reassigned {renumbered} duplicate task number(s)\n"
        ));
    }

    // Push.
    if no_push {
        out.push_str("Not pushed (--no-push)\n");
    } else if has_commits(dir) {
        let head = git(dir, &["rev-parse", "HEAD"])?;
        if scanned_base != Some(head.as_str()) {
            let findings = scan_outgoing(home, &head, scanned_base)?;
            if !findings.is_empty() {
                return Err(crate::cli::Exit {
                    code: 2,
                    text: findings_text(&findings, true) + &large_note,
                }
                .into());
            }
            let destination = format!("refs/heads/{}", theirs.as_deref().unwrap_or(&ours));
            let refspec = format!("{head}:{destination}");
            let mut args = vec!["push", "-q", "--no-follow-tags", "--recurse-submodules=no"];
            let lease;
            if let Some(base) = scanned_base {
                // A rewind at the destination could otherwise introduce previously scanned-out history.
                // Although the lease permits force, only allow a verified fast-forward from its base.
                git(dir, &["merge-base", "--is-ancestor", base, &head])?;
                lease = format!("--force-with-lease={destination}:{base}");
                args.push(&lease);
            }
            args.extend(["origin", &refspec]);
            git(dir, &args)?;
            let tracking = format!("origin/{}", theirs.as_deref().unwrap_or(&ours));
            if push_url == fetch_url && git_ok(dir, &["rev-parse", "--verify", &tracking]) {
                git(dir, &["branch", "--set-upstream-to", &tracking, &ours])?;
            }
            out.push_str("Pushed to origin\n");
        } else {
            out.push_str("Origin already has everything\n");
        }
    }
    if out.is_empty() {
        out.push_str("Already in sync\n");
    }
    out.push_str(&large_note);
    Ok(out)
}
