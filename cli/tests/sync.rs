//! `sb sync` between data folders: what it publishes, and how two machines come together.

mod repo;
mod temp;

use repo::{git_repo, sb, sb_err};
use secondbrain::store::{Dossier, Home};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    temp::folder("sync", name)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A bare remote and two data folders that are in step, with a linked repository.
struct Machines {
    repo: PathBuf,
    a: PathBuf,
    b: PathBuf,
}

fn machines(seed: impl Fn(&Path, &Path)) -> Machines {
    let remote = temp("remote");
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let url = remote.to_str().unwrap().to_string();
    let repo = git_repo("https://github.com/acme/sync-demo.git");
    let (a, b) = (temp("a"), temp("b"));
    for home in [&a, &b] {
        sb(home, &repo, &["init"]);
        git(home, &["checkout", "-q", "-B", "main"]);
        if home == &a {
            sb(home, &repo, &["add", "--no-files"]);
            seed(home, &repo);
        }
        sb(home, &repo, &["sync", "--remote", &url]);
    }
    Machines { repo, a, b }
}

fn dossier(home: &Path, repo: &Path) -> Dossier {
    Home {
        root: home.to_path_buf(),
    }
    .resolve_repo(None, repo)
    .unwrap()
}

/// Marks a task done as if that had been long ago.
fn finish_long_ago(home: &Path, repo: &Path, id: u32) {
    sb(home, repo, &["task", "done", &id.to_string()]);
    let d = dossier(home, repo);
    let (path, task) = d
        .task_files()
        .unwrap()
        .into_iter()
        .find(|(_, task)| task.id == id)
        .unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let old = text.replace(&format!("updated: {}", task.updated), "updated: 2020-01-01");
    assert_ne!(text, old);
    fs::write(&path, old).unwrap();
}

fn archive(home: &Path, repo: &Path) {
    let out = sb(home, repo, &["task", "archive", "--older-than", "30"]);
    assert!(out.contains("done task(s)"), "{out}");
}

/// Git tells a hook which repository it belongs to with `GIT_DIR`, and that wins over `-C`: the
/// private data would go to the remote of the project.
#[test]
fn a_sync_started_by_a_git_hook_works_on_the_data_folder() {
    let project = temp("project");
    let project_remote = temp("project-remote");
    git(&project_remote, &["init", "-q", "--bare", "-b", "main"]);
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["config", "user.name", "Test"]);
    git(&project, &["config", "user.email", "test@example.invalid"]);
    fs::write(project.join("code.txt"), "code\n").unwrap();
    git(&project, &["add", "code.txt"]);
    git(&project, &["commit", "-q", "-m", "init"]);
    let url = project_remote.to_str().unwrap();
    git(&project, &["remote", "add", "origin", url]);
    git(&project, &["push", "-q", "origin", "main"]);
    let published = git(&project_remote, &["rev-parse", "main"]);

    let m = machines(|_, _| {});
    sb(&m.a, &m.repo, &["decide", "Private choice"]);
    let out = Command::new(env!("CARGO_BIN_EXE_sb"))
        .current_dir(&m.repo)
        .env("GIT_DIR", project.join(".git"))
        .env("GIT_WORK_TREE", &project)
        .env("GIT_INDEX_FILE", project.join(".git/index"))
        .args(["--home", m.a.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(git(&project_remote, &["rev-parse", "main"]), published);
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), published);
    assert_eq!(git(&project, &["status", "--porcelain"]), "");
    sb(&m.b, &m.repo, &["sync"]);
    assert!(sb(&m.b, &m.repo, &["context"]).contains("Private choice"));
}

#[test]
fn a_task_archived_on_one_machine_comes_back_when_another_one_needs_it() {
    let m = machines(|home, repo| {
        sb(home, repo, &["task", "add", "Base"]);
        sb(home, repo, &["task", "add", "Reopened"]);
        finish_long_ago(home, repo, 1);
        finish_long_ago(home, repo, 2);
    });
    archive(&m.a, &m.repo);
    assert_eq!(dossier(&m.a, &m.repo).archived_tasks().unwrap().len(), 2);
    sb(&m.a, &m.repo, &["sync"]);
    // The other machine has not seen the archive yet.
    let next = ["task", "add", "Next", "--blocked-by", "1"];
    sb(&m.b, &m.repo, &next);
    sb(&m.b, &m.repo, &["task", "set", "2", "--status", "todo"]);
    let out = sb(&m.b, &m.repo, &["sync"]);
    assert!(out.contains("Took 2 archived task(s) back"), "{out}");
    sb(&m.a, &m.repo, &["sync"]);
    for home in [&m.a, &m.b] {
        let d = dossier(home, &m.repo);
        assert!(d.archived_tasks().unwrap().is_empty());
        let tasks = d.tasks().unwrap();
        assert_eq!(tasks.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(tasks[2].blocked_by, [1]);
        sb(home, &m.repo, &["task", "list"]);
    }
}

#[test]
fn an_active_task_does_not_share_the_number_of_an_archived_one() {
    let m = machines(|_, _| {});
    sb(&m.a, &m.repo, &["task", "add", "Finished on A"]);
    finish_long_ago(&m.a, &m.repo, 1);
    archive(&m.a, &m.repo);
    sb(&m.a, &m.repo, &["sync"]);
    sb(&m.b, &m.repo, &["task", "add", "New on B"]);
    let out = sb(&m.b, &m.repo, &["sync"]);
    assert!(out.contains("Reassigned 1"), "{out}");
    let d = dossier(&m.b, &m.repo);
    assert_eq!(d.archived_tasks().unwrap()[0].id, 1);
    assert_eq!(d.tasks().unwrap()[0].id, 2);
}

#[test]
fn decisions_of_two_machines_are_both_kept() {
    let m = machines(|home, repo| {
        sb(home, repo, &["decide", "Common choice"]);
        // A data folder made by an earlier version has no rule for the decisions.
        fs::write(home.join(".gitattributes"), "* text eol=lf\n").unwrap();
    });
    sb(&m.a, &m.repo, &["decide", "Choice of A"]);
    sb(&m.b, &m.repo, &["decide", "Choice of B"]);
    sb(&m.a, &m.repo, &["sync"]);
    sb(&m.b, &m.repo, &["sync"]);
    sb(&m.a, &m.repo, &["sync"]);
    for home in [&m.a, &m.b] {
        let decisions = dossier(home, &m.repo).decisions().unwrap();
        for choice in ["Common choice", "Choice of A", "Choice of B"] {
            assert_eq!(
                decisions
                    .iter()
                    .filter(|d| d.ends_with(&format!("{choice} [by: user]")))
                    .count(),
                1,
                "{decisions:?}"
            );
        }
        assert_eq!(
            fs::read_to_string(home.join(".gitattributes")).unwrap(),
            "* text eol=lf\ndecisions.md merge=union\ndecisions-archive.md merge=union\n"
        );
    }
}

#[test]
fn a_merge_rule_of_the_owner_stays() {
    let m = machines(|_, _| {});
    let rules = "decisions.md -merge\ndecisions-archive.md merge=union\n";
    fs::write(m.a.join(".gitattributes"), rules).unwrap();
    sb(&m.a, &m.repo, &["sync"]);
    assert_eq!(
        fs::read_to_string(m.a.join(".gitattributes")).unwrap(),
        rules
    );
}

#[test]
fn a_conflict_names_the_file_and_leaves_no_rebase_behind() {
    let m = machines(|home, repo| {
        dossier(home, repo).set_context("Common text").unwrap();
    });
    dossier(&m.a, &m.repo).set_context("Text of A").unwrap();
    sb(&m.a, &m.repo, &["sync"]);
    dossier(&m.b, &m.repo).set_context("Text of B").unwrap();
    let error = sb_err(&m.b, &m.repo, &["sync"]);
    assert!(error.contains("context.md"), "{error}");
    assert!(error.contains("The rebase was undone"), "{error}");
    assert!(!m.b.join(".git/rebase-merge").exists());
    assert_eq!(git(&m.b, &["status", "--porcelain"]), "");
    assert!(sb(&m.b, &m.repo, &["context"]).contains("Text of B"));
}

#[test]
fn the_same_remote_is_accepted_when_git_rewrites_its_address() {
    let m = machines(|_, _| {});
    let url = git(&m.a, &["config", "--get", "remote.origin.url"]);
    git(&m.a, &["config", &format!("url.{url}.insteadOf"), "demo:"]);
    git(&m.a, &["remote", "set-url", "origin", "demo:"]);
    sb(&m.a, &m.repo, &["sync", "--remote", "demo:"]);
    sb(&m.a, &m.repo, &["sync", "--remote", &url]);
    let error = sb_err(&m.a, &m.repo, &["sync", "--remote", "other:"]);
    assert!(error.contains("origin is already"), "{error}");
}

#[test]
fn a_sync_waits_for_a_program_that_is_writing_to_a_dossier() {
    let m = machines(|_, _| {});
    let d = dossier(&m.a, &m.repo);
    let (first, second) = (d.dir.join("first.md"), d.dir.join("second.md"));
    let (started, wait) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            d.with_lock(|| {
                fs::write(&first, "one\n").unwrap();
                started.send(()).unwrap();
                // Hold the lock until a sync that does not wait for it has taken the first file.
                let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
                while std::time::Instant::now() < end
                    && !git(&m.a, &["ls-files"]).contains("first.md")
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                fs::write(&second, "two\n").unwrap();
                Ok(())
            })
            .unwrap();
        });
        wait.recv().unwrap();
        sb(&m.a, &m.repo, &["sync"]);
    });
    let files = git(&m.a, &["ls-files"]);
    assert!(
        files.contains("first.md") && files.contains("second.md"),
        "{files}"
    );
}

/// A text of more than the 2 MiB that the working scan reads.
fn large_text(last_line: &str) -> String {
    "plain text\n".repeat(200_000) + last_line
}

/// What the branch on the remote of `home` holds now.
fn published(home: &Path) -> String {
    git(home, &["ls-remote", "--heads", "origin", "main"])
}

#[test]
fn a_sync_names_the_text_files_too_large_for_its_scan() {
    let m = machines(|_, _| {});
    let line = "It is checked in the scan of the outgoing commits, before it is pushed.\n";
    let note = format!("Not checked in the working tree, over 2 MiB: big.txt. {line}");
    fs::write(m.a.join("big.txt"), large_text("")).unwrap();
    let out = sb(&m.a, &m.repo, &["sync"]);
    assert!(out.contains(&note), "{out}");
    assert!(out.contains("Pushed to origin"), "{out}");
    let head = git(&m.a, &["rev-parse", "HEAD"]);
    assert!(published(&m.a).starts_with(&head));

    // Origin has it: nothing left to say.
    let out = sb(&m.a, &m.repo, &["sync"]);
    assert!(!out.contains("over 2 MiB"), "{out}");

    // Changed, then committed but still only here.
    fs::write(m.a.join("big.txt"), large_text("changed\n")).unwrap();
    for _ in 0..2 {
        let out = sb(&m.a, &m.repo, &["sync", "--no-push"]);
        assert!(out.contains(&note), "{out}");
    }
    let out = sb(&m.a, &m.repo, &["sync"]);
    assert!(out.contains(&note), "{out}");

    // What another machine published is not named on the one that receives it.
    for _ in 0..2 {
        let out = sb(&m.b, &m.repo, &["sync"]);
        assert!(!out.contains("over 2 MiB"), "{out}");
    }
}

#[test]
fn a_secret_in_a_file_too_large_for_the_working_scan_is_not_pushed() {
    let m = machines(|_, _| {});
    let before = published(&m.a);
    let token = ["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)].concat();
    fs::write(m.a.join("big.txt"), large_text(&format!("{token}\n"))).unwrap();
    let sync = || {
        let out = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&m.repo)
            .args(["--home", m.a.to_str().unwrap(), "sync"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(2), "{error}");
        assert_eq!(published(&m.a), before);
        error
    };

    // A finding in a small file stops the sync before the commit, and the large one is named.
    fs::write(m.a.join("small.txt"), format!("{token}\n")).unwrap();
    let error = sync();
    assert!(error.contains("Nothing was committed or pushed"), "{error}");
    assert!(error.contains("over 2 MiB: big.txt."), "{error}");

    // Alone, only the scan of the outgoing commits can find it.
    fs::remove_file(m.a.join("small.txt")).unwrap();
    let error = sync();
    assert!(error.contains("big.txt:200001"), "{error}");
    assert!(error.contains("Nothing was pushed."), "{error}");
    assert!(error.contains("over 2 MiB: big.txt."), "{error}");
}

#[test]
fn a_sync_of_small_files_names_none() {
    let m = machines(|_, _| {});
    fs::write(m.a.join("small.txt"), "plain text\n").unwrap();
    let out = sb(&m.a, &m.repo, &["sync"]);
    assert!(out.contains("Pushed to origin"), "{out}");
    assert!(!out.contains("over 2 MiB"), "{out}");
}
