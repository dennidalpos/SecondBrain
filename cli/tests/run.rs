//! `sb run` with a fake agent script: branch, commits, task outcomes, refusals.

mod support;
mod temp;

use secondbrain::run::{self, RunOptions};
use secondbrain::store::Home;
use secondbrain::task::Status;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    temp::folder("run", name)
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

/// `fake write|nowrite <result words>`: reads the prompt, maybe edits work.txt, prints the result line.
fn fake_agent(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        let p = dir.join("fake.cmd");
        fs::write(
            &p,
            "@echo off\r\nmore >nul\r\nif \"%1\"==\"write\" echo changed by fake>> work.txt\r\nif \"%1\"==\"write-stderr\" echo changed by fake>> work.txt\r\nif \"%1\"==\"write-stderr\" echo SB-REVIEW: pass 1>&2\r\necho SB-RESULT: %2 %3 %4 %5\r\n",
        )
        .unwrap();
        p
    } else {
        let p = dir.join("fake.sh");
        fs::write(
            &p,
            "#!/bin/sh\ncat >/dev/null\nmode=$1\nshift\ncase \"$mode\" in write*) echo 'changed by fake' >> work.txt;; esac\n[ \"$mode\" = write-stderr ] && echo 'SB-REVIEW: pass' >&2\necho \"SB-RESULT: $*\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }
}

fn cycle_agent(dir: &Path) -> PathBuf {
    let (name, script) = if cfg!(windows) {
        (
            "cycle.cmd",
            r##"@echo off
more > .git\review-fixture-prompt
findstr /B /C:"# Candidate patch" .git\review-fixture-prompt >nul
if not errorlevel 1 goto review
if "%1"=="pass" echo reviewed work> work.txt
findstr /C:"acceptance check failed" .git\review-fixture-prompt >nul
if not errorlevel 1 echo implementation> work.txt
findstr /C:"review requested changes: add the follow-up file" .git\review-fixture-prompt >nul
if not errorlevel 1 echo follow-up> follow-up.txt
echo SB-RESULT: done
exit /b 0
:review
if "%1"=="pass" (
    echo SB-REVIEW: pass
    exit /b 0
)
if "%1"=="owner" (
    echo SB-REVIEW: needs-user decide whether to accept the security finding
    exit /b 0
)
if exist follow-up.txt (
    echo SB-REVIEW: pass
) else (
    echo SB-REVIEW: revise add the follow-up file
)
"##,
        )
    } else {
        (
            "cycle.sh",
            r#"#!/bin/sh
input=$(cat)
case "$input" in
    *'# Candidate patch'*)
        if [ "$1" = pass ]; then
            echo 'SB-REVIEW: pass'
        elif [ "$1" = owner ]; then
            echo 'SB-REVIEW: needs-user decide whether to accept the security finding'
        elif [ -f follow-up.txt ]; then
            echo 'SB-REVIEW: pass'
        else
            echo 'SB-REVIEW: revise add the follow-up file'
        fi
        ;;
    *'acceptance check failed'*)
        echo implementation > work.txt
        echo 'SB-RESULT: done'
        ;;
    *'review requested changes: add the follow-up file'*)
        echo follow-up > follow-up.txt
        echo 'SB-RESULT: done'
        ;;
    *)
        [ "$1" = pass ] && echo 'reviewed work' > work.txt
        echo 'SB-RESULT: done'
        ;;
esac
"#,
        )
    };
    let path = dir.join(name);
    let script = if cfg!(windows) {
        script.replace('\n', "\r\n")
    } else {
        script.to_string()
    };
    fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn opts(agent_cmd: Option<String>) -> RunOptions {
    RunOptions {
        agent: None,
        agent_cmd,
        task: None,
        limit: None,
        // A custom agent command needs --limit, --all or --task like a known agent.
        all: true,
        model: None,
        effort: None,
        timeout_minutes: 1,
        rounds: None,
        allow_cmd: Vec::new(),
        isolated_accept: false,
        sandbox: false,
        sandbox_allow_domain: Vec::new(),
        dry_run: false,
    }
}

#[test]
fn run_blocks_the_task_and_clears_its_claim_when_the_agent_cannot_start() {
    let home_dir = temp("startup-home");
    let repo = temp("startup-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "Initial commit",
        ],
    );
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let identity = secondbrain::git::identity(&repo);
    let (dossier, _) = home.find_or_create(&identity).unwrap();
    let created = dossier
        .add_task("Launch an agent", "", None, false)
        .unwrap();
    support::confirm(&home, &dossier, created.id);
    let invalid = temp("startup-agent").join("fake.exe");
    fs::write(&invalid, "Not an executable file").unwrap();

    let error = run::run(
        &home,
        &repo,
        opts(Some(format!("\"{}\"", invalid.display()))),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(error.to_string().contains("starting"), "{error:#}");
    let task = dossier.task(created.id).unwrap();
    assert_eq!(task.status, Status::Blocked);
    assert!(task.claimed_by.is_none() && task.claimed_until.is_none());
    assert!(task.body.contains("Could not run the agent"));
    assert!(!task.body.contains("Log:"));
}

#[test]
fn run_refuses_a_branch_without_commits_before_it_claims_or_branches() {
    let home_dir = temp("unborn-home");
    let repo = temp("unborn-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let identity = secondbrain::git::identity(&repo);
    let (dossier, _) = home.find_or_create(&identity).unwrap();
    let created = dossier.add_task("Write work", "", None, false).unwrap();
    support::confirm(&home, &dossier, created.id);
    let agent = fake_agent(&temp("unborn-agent"));

    let error = run::run(
        &home,
        &repo,
        opts(Some(format!("\"{}\" write done", agent.display()))),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the current branch has no commits yet; make a first commit"),
        "{error:#}"
    );
    let task = dossier.task(created.id).unwrap();
    assert_eq!(task.status, Status::Todo);
    assert!(task.claimed_by.is_none());
    assert_eq!(git(&repo, &["branch", "--list"]), "", "no run branch");
    assert!(!repo.join("work.txt").exists(), "the agent never ran");
}

#[test]
fn run_commits_done_work_on_its_own_branch() {
    let home_dir = temp("home");
    let repo = temp("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/owner/runner.git",
        ],
    );
    fs::write(repo.join("README.md"), "demo\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let (d, _) = home.find_or_create("example.invalid/owner/runner").unwrap();
    d.add_task("Do A", "Write work.txt", Some(1), false)
        .unwrap();
    d.add_task("Needs input", "", Some(1), true).unwrap();
    d.add_task("Do B", "", Some(2), false).unwrap();
    support::confirm(&home, &d, 1);
    support::confirm(&home, &d, 3);

    let agent = fake_agent(&temp("agent"));
    let cmd = |args: &str| Some(format!("\"{}\" {args}", agent.display()));
    let mut lines = Vec::new();

    // Dry run: needs-you tasks are left out.
    let plan = run::run(
        &home,
        &repo,
        RunOptions {
            dry_run: true,
            ..opts(None)
        },
        &mut |l| lines.push(l.to_string()),
    )
    .unwrap();
    assert!(plan.contains("#1  todo  P1  Do A") && plan.contains("#3  todo  P2  Do B"));
    assert!(!plan.contains("Needs input"));

    let limited = run::run(
        &home,
        &repo,
        RunOptions {
            dry_run: true,
            limit: Some(1),
            all: false,
            ..opts(None)
        },
        &mut |_| {},
    )
    .unwrap();
    assert!(limited.starts_with("1 task(s) would run"), "{limited}");
    assert!(limited.contains("#1  todo  P1  Do A"), "{limited}");
    assert!(!limited.contains("Do B"), "{limited}");

    // A dirty tree is refused.
    fs::write(repo.join("dirty.txt"), "x").unwrap();
    let err = run::run(&home, &repo, opts(cmd("write done")), &mut |_| {}).unwrap_err();
    assert!(format!("{err:#}").contains("uncommitted"));
    fs::remove_file(repo.join("dirty.txt")).unwrap();

    // Done with changes: one commit on a new sb/run-* branch; main is untouched.
    let main_head = git(&repo, &["rev-parse", "main"]);
    let out = run::run(
        &home,
        &repo,
        RunOptions {
            limit: Some(1),
            all: false,
            ..opts(cmd("write done"))
        },
        &mut |l| lines.push(l.to_string()),
    )
    .unwrap();
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert!(branch.starts_with(run::BRANCH_PREFIX), "{branch}");
    assert_eq!(git(&repo, &["rev-parse", "main"]), main_head);
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "Complete sb task #1"
    );
    assert!(
        out.contains("#1 done; commit") && out.contains("nothing pushed"),
        "{out}"
    );
    let t1 = d.task(1).unwrap();
    assert_eq!(t1.status, Status::Done);
    assert!(t1.body.contains("## sb run") && t1.body.contains("Log:"));

    // Blocked without changes: no commit, reason recorded, same branch reused.
    let before = git(&repo, &["rev-parse", "HEAD"]);
    let out = run::run(
        &home,
        &repo,
        opts(cmd("nowrite blocked missing key")),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]), branch);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
    assert!(
        out.contains("#3 blocked: missing key; no file changed"),
        "{out}"
    );
    assert_eq!(d.task(3).unwrap().status, Status::Blocked);
    assert_eq!(d.task(2).unwrap().status, Status::Todo);

    // Failed with changes: committed as not done.
    d.add_task("Do C", "", None, false).unwrap();
    support::confirm(&home, &d, 4);
    let out = run::run(&home, &repo, opts(cmd("write")), &mut |_| {}).unwrap();
    assert!(
        out.contains("#4 failed: the agent gave no SB-RESULT line; commit"),
        "{out}"
    );
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "Not done: sb task #4"
    );

    // A needs-you task is refused even when asked for by id; nothing left to run.
    let err = run::run(
        &home,
        &repo,
        RunOptions {
            task: Some(2),
            all: false,
            ..opts(cmd("write done"))
        },
        &mut |_| {},
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("needs you"));
    let out = run::run(&home, &repo, opts(cmd("write done")), &mut |_| {}).unwrap();
    assert!(out.contains("Nothing to do"));
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Created branch sb/run-"))
    );
}

fn repo_with_home(remote: &str) -> (PathBuf, PathBuf) {
    let repo = temp("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["remote", "add", "origin", remote]);
    fs::write(repo.join("README.md"), "demo\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    (repo, temp("home"))
}

#[test]
fn a_run_requires_the_worktree_lock_and_cannot_finalize_a_replaced_claim() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/ownership.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let d = home.create("example.invalid/owner/ownership").unwrap();
    let agent = fake_agent(&temp("agent-owner"));
    let setup = || opts(Some(format!("\"{}\" write done", agent.display())));
    let t = d
        .add_task_with("Owned task", |t| {
            t.accept = Some(
                if cfg!(windows) {
                    "cmd /c exit 0"
                } else {
                    "true"
                }
                .into(),
            );
            Ok(())
        })
        .unwrap();
    support::confirm(&home, &d, t.id);
    let lock_path = repo.join(git(
        &repo,
        &["rev-parse", "--git-path", "secondbrain-run.lock"],
    ));
    let held = fs::File::create(lock_path).unwrap();
    held.try_lock().unwrap();
    let err = run::run(&home, &repo, setup(), &mut |_| {}).unwrap_err();
    assert!(err.to_string().contains("already owns"));
    drop(held);
    let before = git(&repo, &["rev-parse", "HEAD"]);
    let err = run::run(&home, &repo, setup(), &mut |line| {
        if line.contains("checking acceptance") {
            d.release_task(t.id).unwrap();
            d.claim_task(t.id, "another holder", 30).unwrap();
        }
    })
    .unwrap_err();
    assert!(err.to_string().contains("no longer owned"), "{err:#}");
    assert_eq!(
        d.task(t.id).unwrap().claimed_by.as_deref(),
        Some("another holder")
    );
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
    assert!(repo.join("work.txt").is_file());
}

#[test]
fn run_follows_dependencies_and_checks_acceptance() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/graph.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let (d, _) = home.find_or_create("example.invalid/owner/graph").unwrap();
    d.add_task("First", "", Some(2), false).unwrap();
    let second = d.add_task("Second", "", Some(1), false).unwrap();
    d.set_blocked_by(second.id, &[1]).unwrap();
    let third = d.add_task("Third", "", Some(3), false).unwrap();
    let mut t3 = d.task(third.id).unwrap();
    // The acceptance command fails: the task must end blocked, not done.
    t3.accept = Some("exit 3".into());
    d.save_task(&t3).unwrap();
    for id in 1..=3 {
        support::confirm(&home, &d, id);
    }

    let agent = fake_agent(&temp("agent"));
    let cmd = Some(format!("\"{}\" write done", agent.display()));
    let mut lines = Vec::new();
    let out = run::run(&home, &repo, opts(cmd), &mut |l| lines.push(l.to_string())).unwrap();

    let status = |id| d.task(id).unwrap().status;
    assert_eq!(status(1), Status::Done);
    assert_eq!(
        status(2),
        Status::Done,
        "unblocked by #1 during the same run"
    );
    assert_eq!(status(3), Status::Blocked, "acceptance failed: {out}");
    assert!(d.task(3).unwrap().body.contains("acceptance check failed"));
    assert!(
        d.task(1).unwrap().claimed_by.is_none(),
        "claims are released"
    );
    let order: Vec<&String> = lines.iter().filter(|l| l.starts_with('#')).collect();
    assert!(
        order[0].contains("First") && order[1].contains("Second"),
        "{order:?}"
    );
}

#[test]
fn correction_rounds_feed_back_checks_and_review_until_pass_or_limit() {
    for (rounds, expected) in [(3, Status::Done), (2, Status::Blocked)] {
        let (repo, home_dir) = repo_with_home("https://example.invalid/owner/cycles.git");
        let home = Home::resolve(Some(&home_dir)).unwrap();
        home.init().unwrap();
        let d = home.create("example.invalid/owner/cycles").unwrap();
        let t = d
            .add_task_with("Verify and review", |t| {
                t.accept = Some(
                    if cfg!(windows) {
                        "cmd /c type work.txt"
                    } else {
                        "test -f work.txt"
                    }
                    .into(),
                );
                Ok(())
            })
            .unwrap();
        support::confirm(&home, &d, t.id);
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let agent = cycle_agent(&temp("cycle-agent"));
        let options = RunOptions {
            rounds: Some(rounds),
            ..opts(Some(format!("\"{}\"", agent.display())))
        };
        let out = run::run(&home, &repo, options, &mut |_| {}).unwrap();
        let task = d.task(t.id).unwrap();
        assert_eq!(task.status, expected, "{out}");
        assert!(task.claimed_by.is_none());
        assert_eq!(
            git(&repo, &["rev-list", "--count", &format!("{before}..HEAD")]),
            if expected == Status::Done { "1" } else { "0" }
        );
        assert!(repo.join("work.txt").is_file());
        assert_eq!(
            repo.join("follow-up.txt").is_file(),
            expected == Status::Done
        );
        let log = fs::read_dir(d.dir.join("runs"))
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| entry.path().extension().is_some_and(|ext| ext == "log"))
            .unwrap()
            .path();
        let log = fs::read_to_string(log).unwrap();
        assert_eq!(log.matches("## Acceptance check failed").count(), 1);
        assert_eq!(
            log.matches("## Acceptance check passed").count(),
            usize::from(rounds - 1)
        );
        assert!(log.contains("# Round 2: review"));
        assert!(log.contains("configured acceptance command and observed exit code 0"));
        assert_eq!(log.contains("# Round 3: review"), expected == Status::Done);
        if expected == Status::Blocked {
            assert!(out.contains("review requested changes: add the follow-up file after 2 implementation round(s)"), "{out}");
            assert!(
                out.contains("changes left uncommitted pending review"),
                "{out}"
            );
            assert!(task.needs_user);
        }
    }
}

#[test]
fn missing_review_keeps_changes_uncommitted_and_stops_the_queue() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/review.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let d = home.create("example.invalid/owner/review").unwrap();
    let t = d
        .add_task("Require a review verdict", "", None, false)
        .unwrap();
    let next = d
        .add_task("Leave the next task ready", "", None, false)
        .unwrap();
    support::confirm(&home, &d, t.id);
    support::confirm(&home, &d, next.id);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let agent = fake_agent(&temp("review-agent"));
    let out = run::run(
        &home,
        &repo,
        RunOptions {
            rounds: Some(2),
            ..opts(Some(format!("\"{}\" write-stderr done", agent.display())))
        },
        &mut |_| {},
    )
    .unwrap();
    let task = d.task(t.id).unwrap();
    assert_eq!(task.status, Status::Blocked, "{out}");
    assert!(out.contains("the agent gave no SB-REVIEW line"), "{out}");
    assert!(out.contains("review the retained changes"), "{out}");
    assert!(task.claimed_by.is_none() && task.needs_user);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? work.txt");
    let next = d.task(next.id).unwrap();
    assert_eq!(next.status, Status::Todo);
    assert!(next.claimed_by.is_none() && !next.body.contains("## sb run"));
}

#[test]
fn repeated_acceptance_failure_hands_off_without_exhausting_rounds() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/repeat.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let d = home.create("example.invalid/owner/repeat").unwrap();
    let task = d
        .add_task_with("Find the failing check", |task| {
            task.accept = Some("exit 3".into());
            Ok(())
        })
        .unwrap();
    let agent = fake_agent(&temp("repeat-agent"));
    support::confirm(&home, &d, task.id);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let mut progress = Vec::new();
    let out = run::run(
        &home,
        &repo,
        RunOptions {
            rounds: Some(5),
            ..opts(Some(format!("\"{}\" write done", agent.display())))
        },
        &mut |line| progress.push(line.to_string()),
    )
    .unwrap();
    assert!(
        out.contains("same feedback remained after correction"),
        "{out}"
    );
    assert_eq!(
        progress
            .iter()
            .filter(|line| line.contains("implementation round"))
            .count(),
        2
    );
    assert!(!progress.iter().any(|line| line.contains("reviewing round")));
    assert!(d.task(task.id).unwrap().needs_user);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert!(repo.join("work.txt").is_file());
}

#[test]
fn reviewer_can_handoff_to_owner_without_starting_a_correction() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/decision.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let d = home.create("example.invalid/owner/decision").unwrap();
    let task = d
        .add_task("Request a review decision", "", None, false)
        .unwrap();
    let agent = cycle_agent(&temp("decision-agent"));
    support::confirm(&home, &d, task.id);
    let mut progress = Vec::new();
    let out = run::run(
        &home,
        &repo,
        RunOptions {
            rounds: Some(5),
            ..opts(Some(format!("\"{}\" owner", agent.display())))
        },
        &mut |line| progress.push(line.to_string()),
    )
    .unwrap();
    assert!(
        out.contains("needs you: decide whether to accept the security finding"),
        "{out}"
    );
    assert_eq!(
        progress
            .iter()
            .filter(|line| line.contains("implementation round"))
            .count(),
        1
    );
    assert!(
        !progress
            .iter()
            .any(|line| line.contains("scheduling correction"))
    );
    let task = d.task(task.id).unwrap();
    assert!(task.needs_user && task.claimed_by.is_none());
}

#[test]
fn confirmed_interview_without_commit_permission_leaves_edits_for_the_owner() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/no-commit.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/no-commit").unwrap();
    let task = dossier
        .add_task("Edit without permission to commit", "", None, false)
        .unwrap();
    support::confirm_with_commit(&home, &dossier, task.id, false);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let agent = fake_agent(&temp("no-commit-agent"));
    let out = run::run(
        &home,
        &repo,
        opts(Some(format!("\"{}\" write done", agent.display()))),
        &mut |_| {},
    )
    .unwrap();
    assert!(out.contains("local commits were not authorized"), "{out}");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? work.txt");
    let task = dossier.task(task.id).unwrap();
    assert_eq!(task.status, Status::Todo);
    assert!(task.needs_user && task.claimed_by.is_none());
}

#[test]
fn all_builtin_launchers_complete_the_same_review_flow_with_local_fixtures() {
    for (provider, modes) in [
        ("codex", ["workspace-write", "read-only"]),
        ("claude", ["acceptEdits", "plan"]),
        ("gemini", ["auto_edit", "plan"]),
    ] {
        let remote = format!("https://example.invalid/owner/native-{provider}.git");
        let (repo, home_dir) = repo_with_home(&remote);
        let home = Home::resolve(Some(&home_dir)).unwrap();
        home.init().unwrap();
        let dossier = home
            .create(&format!("example.invalid/owner/native-{provider}"))
            .unwrap();
        let task = dossier
            .add_task("Verify built-in launcher", "", None, false)
            .unwrap();
        support::confirm_with_commit(&home, &dossier, task.id, false);

        let bin = temp("builtin-fixture");
        let program = bin.join(if cfg!(windows) {
            format!("{provider}.cmd")
        } else {
            provider.to_owned()
        });
        let script = if cfg!(windows) {
            format!(
                "@echo off\r\nmore >nul\r\nfor %%a in (%*) do (\r\n  if \"%%~a\"==\"{}\" goto write\r\n  if \"%%~a\"==\"{}\" goto review\r\n)\r\nexit /b 4\r\n:write\r\necho SB-RESULT: done\r\nexit /b 0\r\n:review\r\necho SB-REVIEW: pass\r\n",
                modes[0], modes[1]
            )
        } else {
            format!(
                "#!/bin/sh\ncat >/dev/null\nfor flag do\n case \"$flag\" in\n  {}) echo 'SB-RESULT: done'; exit 0;;\n  {}) echo 'SB-REVIEW: pass'; exit 0;;\n esac\ndone\nexit 4\n",
                modes[0], modes[1]
            )
        };
        fs::write(&program, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        let head = git(&repo, &["rev-parse", "HEAD"]);
        let result = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&repo)
            .env("PATH", path)
            .arg("--home")
            .arg(&home_dir)
            .args([
                "run", "--agent", provider, "--model", "default", "--limit", "1",
            ])
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success(),
            "{provider}: {out}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            out.contains("reviewing round 1") && out.contains("#1 done"),
            "{provider}: {out}"
        );
        assert_eq!(dossier.task(task.id).unwrap().status, Status::Done);
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn a_gemini_policy_file_stays_local_and_is_not_written_for_a_skipped_task() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/gemini-policy.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/gemini-policy").unwrap();
    let task = dossier
        .add_task("Use a policy file", "", None, false)
        .unwrap();
    support::confirm_with_commit(&home, &dossier, task.id, false);
    let bin = temp("gemini-policy-fixture");
    let program = bin.join(if cfg!(windows) {
        "gemini.cmd"
    } else {
        "gemini"
    });
    let script = if cfg!(windows) {
        "@echo off\r\nif \"%~1\"==\"--version\" (\r\n  echo 0.68.0\r\n  exit /b 0\r\n)\r\nmore >nul\r\necho SB-RESULT: done\r\n"
    } else {
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.68.0; exit 0; fi\ncat >/dev/null\necho 'SB-RESULT: done'\n"
    };
    fs::write(&program, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let run = |allowed: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&repo)
            .env("PATH", &path)
            .arg("--home")
            .arg(&home_dir)
            .args(["run", "--agent", "gemini", "--model", "default"])
            .args(["--limit", "1", "--allow-cmd", allowed])
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )
    };
    let policies = dossier.dir.join("policies");
    let out = run("sb-no-such-program");
    assert!(out.contains("not on the PATH"), "{out}");
    assert!(!policies.exists(), "a skipped task leaves no policy file");

    let out = run("git");
    let policy = policies.join(format!("{}.toml", task.id));
    assert!(policy.is_file(), "{out}");
    let untracked = git(&home_dir, &["status", "--porcelain", "-uall"]);
    assert!(!untracked.contains("policies"), "{untracked}");
}

#[test]
fn changes_outside_the_reviewed_tree_cannot_enter_the_commit() {
    for during_hook in [false, true] {
        let (repo, home_dir) = repo_with_home("https://example.invalid/owner/reviewed-tree.git");
        let home = Home::resolve(Some(&home_dir)).unwrap();
        home.init().unwrap();
        let dossier = home.create("example.invalid/owner/reviewed-tree").unwrap();
        let task = dossier
            .add_task("Review an exact tree", "", None, false)
            .unwrap();
        support::confirm(&home, &dossier, task.id);
        if during_hook {
            let hook = repo.join(".git/hooks/pre-commit");
            fs::write(
                &hook,
                "#!/bin/sh\necho 'unreviewed edit' > late.txt\ngit add late.txt\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let agent = cycle_agent(&temp("reviewed-tree-agent"));
        let out = run::run(
            &home,
            &repo,
            RunOptions {
                rounds: Some(1),
                ..opts(Some(format!("\"{}\" pass", agent.display())))
            },
            &mut |line| {
                if !during_hook && line.contains("verifying the reviewed tree") {
                    fs::write(repo.join("late.txt"), "unreviewed edit\n").unwrap();
                }
            },
        )
        .unwrap();
        assert!(
            out.contains("changed after review; no commit was made"),
            "{out}"
        );
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
        assert!(repo.join("work.txt").is_file() && repo.join("late.txt").is_file());
        assert!(dossier.task(task.id).unwrap().needs_user);
        if !during_hook {
            assert!(git(&repo, &["diff", "--cached", "--name-only"]).is_empty());
        }
    }
}

#[test]
fn incomplete_candidate_evidence_stops_the_runner_before_review() {
    let large_patch = "large change\n".repeat(4_000);
    for (name, contents, during_acceptance, reason) in [
        (
            "large.txt",
            large_patch.as_bytes(),
            false,
            "complete text review evidence is unavailable",
        ),
        (
            "binary.dat",
            b"binary\0data".as_slice(),
            false,
            "complete text review evidence is unavailable",
        ),
        (
            "late.txt",
            b"changed during acceptance\n".as_slice(),
            true,
            "the candidate tree changed during acceptance",
        ),
    ] {
        let (repo, home_dir) = repo_with_home("https://example.invalid/owner/review-evidence.git");
        let home = Home::resolve(Some(&home_dir)).unwrap();
        home.init().unwrap();
        let dossier = home
            .create("example.invalid/owner/review-evidence")
            .unwrap();
        let task = dossier
            .add_task_with("Require complete review evidence", |task| {
                if during_acceptance {
                    task.accept = Some("git status --porcelain".into());
                }
                Ok(())
            })
            .unwrap();
        support::confirm(&home, &dossier, task.id);
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let agent = cycle_agent(&temp("review-evidence-agent"));
        let out = run::run(
            &home,
            &repo,
            RunOptions {
                rounds: Some(1),
                ..opts(Some(format!("\"{}\" pass", agent.display())))
            },
            &mut |line| {
                let phase = if during_acceptance {
                    "checking acceptance"
                } else {
                    "reviewing round"
                };
                if line.contains(phase) {
                    fs::write(repo.join(name), contents).unwrap();
                }
            },
        )
        .unwrap();
        assert!(out.contains(reason), "{name}: {out}");
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
        assert!(dossier.task(task.id).unwrap().needs_user);
        assert!(repo.join(name).is_file());
        assert!(git(&repo, &["diff", "--cached", "--name-only"]).is_empty());
    }
}

fn write_hook(repo: &Path, name: &str, script: &str) {
    let hook = repo.join(".git/hooks").join(name);
    fs::write(&hook, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn a_rejected_commit_blocks_the_task_and_clears_its_claim() {
    // Without review the runner uses `git commit`; with review it runs the hooks itself.
    for reviewed in [false, true] {
        let (repo, home_dir) = repo_with_home("https://example.invalid/owner/hook-reject.git");
        let home = Home::resolve(Some(&home_dir)).unwrap();
        home.init().unwrap();
        let dossier = home.create("example.invalid/owner/hook-reject").unwrap();
        let task = dossier
            .add_task("Commit through a strict hook", "", None, false)
            .unwrap();
        support::confirm(&home, &dossier, task.id);
        write_hook(
            &repo,
            "pre-commit",
            "#!/bin/sh\necho 'fixture hook rejected the commit' >&2\nexit 1\n",
        );
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let options = if reviewed {
            let agent = cycle_agent(&temp("hook-reject-agent"));
            RunOptions {
                rounds: Some(1),
                ..opts(Some(format!("\"{}\" pass", agent.display())))
            }
        } else {
            let agent = fake_agent(&temp("hook-reject-agent"));
            opts(Some(format!("\"{}\" write done", agent.display())))
        };
        let err = run::run(&home, &repo, options, &mut |_| {}).unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("fixture hook rejected the commit") && err.contains("now blocked"),
            "{reviewed}: {err}"
        );
        let task = dossier.task(task.id).unwrap();
        assert_eq!(task.status, Status::Blocked, "{reviewed}");
        assert!(task.needs_user, "{reviewed}");
        assert!(task.claimed_by.is_none() && task.claimed_until.is_none());
        assert!(
            task.body.contains("Commit step failed")
                && task.body.contains("fixture hook rejected the commit")
                && task.body.contains("Log:"),
            "{}",
            task.body
        );
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
        assert!(repo.join("work.txt").is_file());
    }
}

#[test]
fn hooks_run_without_holding_the_dossier_lock() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/hook-lock.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/hook-lock").unwrap();
    let task = dossier
        .add_task("Commit while another client writes", "", None, false)
        .unwrap();
    support::confirm(&home, &dossier, task.id);
    // The hook writes to the same dossier, as a concurrent `sb task` or MCP call would. With
    // the lock held for the hook, it would wait 10 seconds and fail the commit.
    let sb = env!("CARGO_BIN_EXE_sb").replace('\\', "/");
    let home_arg = home_dir.display().to_string().replace('\\', "/");
    write_hook(
        &repo,
        "pre-commit",
        &format!(
            "#!/bin/sh\n\"{sb}\" --home \"{home_arg}\" task add \"Added by a hook\" || exit 1\n"
        ),
    );
    let agent = fake_agent(&temp("hook-lock-agent"));
    let out = run::run(
        &home,
        &repo,
        opts(Some(format!("\"{}\" write done", agent.display()))),
        &mut |_| {},
    )
    .unwrap();
    assert!(out.contains(&format!("#{} done; commit", task.id)), "{out}");
    let titles: Vec<String> = dossier
        .tasks()
        .unwrap()
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert!(titles.iter().any(|t| t == "Added by a hook"), "{titles:?}");
    let task = dossier.task(task.id).unwrap();
    assert_eq!(task.status, Status::Done);
    assert!(task.claimed_by.is_none());
}

#[test]
fn a_resumed_run_names_where_its_branch_started() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/resume.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/resume").unwrap();
    for title in ["First", "Second"] {
        let t = dossier.add_task(title, "", None, false).unwrap();
        support::confirm(&home, &dossier, t.id);
    }
    let base = git(&repo, &["rev-parse", "--short", "HEAD"]);
    let agent = fake_agent(&temp("resume-agent"));
    let run_once = || {
        run::run(
            &home,
            &repo,
            RunOptions {
                limit: Some(1),
                all: false,
                ..opts(Some(format!("\"{}\" write done", agent.display())))
            },
            &mut |_| {},
        )
        .unwrap()
    };
    let out = run_once();
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert!(out.contains(&format!("`git log main..{branch}`")), "{out}");
    let out = run_once();
    assert!(
        out.contains(&format!("`git log {base}..{branch}`")),
        "{out}"
    );
    assert!(!out.contains(&format!("{branch}..{branch}")), "{out}");
}

/// Git keeps the new branch when its post-checkout hook fails.
#[test]
fn a_failing_checkout_hook_stops_the_run_and_names_the_branch() {
    let (repo, home_dir, dossier) = one_ready_task("hook-checkout");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let start = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    write_hook(&repo, "post-checkout", "#!/bin/sh\nexit 1\n");
    let agent = fake_agent(&temp("agent"));
    let run_once = || {
        let options = opts(Some(format!("\"{}\" write done", agent.display())));
        run::run(&home, &repo, options, &mut |_| {})
    };

    let error = format!("{:#}", run_once().unwrap_err());
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert!(branch.starts_with(run::BRANCH_PREFIX), "{branch}");
    for part in [
        format!("the new branch {branch} is checked out"),
        format!("`git switch {start}` and `git branch -d {branch}`"),
    ] {
        assert!(error.contains(&part), "{error}");
    }
    let task = dossier.task(1).unwrap();
    assert_eq!((task.status, task.claimed_by), (Status::Todo, None));

    // A new run uses the branch, as the message says.
    run_once().unwrap();
    assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]), branch);
    assert_eq!(dossier.task(1).unwrap().status, Status::Done);
}

/// `status.showUntrackedFiles=no` hides untracked files from `git status`, not from `git add`.
#[test]
fn untracked_files_that_the_git_settings_hide_count_as_changes() {
    let (repo, home_dir, dossier) = one_ready_task("hidden-untracked");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    git(&repo, &["config", "status.showUntrackedFiles", "no"]);
    let agent = fake_agent(&temp("agent"));
    let run_with = |rounds| {
        let cmd = Some(format!("\"{}\" write done", agent.display()));
        let options = RunOptions {
            rounds,
            ..opts(cmd)
        };
        run::run(&home, &repo, options, &mut |_| {})
    };

    // A private file from before the run: refused, with and without review.
    fs::write(repo.join("private.txt"), "private\n").unwrap();
    for rounds in [Some(0), None] {
        let error = run_with(rounds).unwrap_err().to_string();
        assert!(error.contains("uncommitted changes"), "{error}");
        assert_untouched(&repo, &dossier, "hidden untracked file");
    }
    fs::remove_file(repo.join("private.txt")).unwrap();

    // An agent that only creates a file: the file is committed.
    run_with(Some(0)).unwrap();
    assert_eq!(dossier.task(1).unwrap().status, Status::Done);
    assert_eq!(
        git(&repo, &["show", "--name-only", "--format=", "HEAD"]),
        "work.txt"
    );
}

/// On Windows the shell runs only the first line, so the failing second one was not seen.
#[test]
fn a_stored_acceptance_command_with_two_lines_is_skipped_before_the_agent_starts() {
    let (repo, home_dir, dossier) = one_ready_task("two-lines");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let mut task = dossier.task(1).unwrap();
    task.accept = Some("echo ok\nexit 1".into());
    dossier.save_task(&task).unwrap();
    support::confirm(&home, &dossier, 1);

    let plan = run::run(
        &home,
        &repo,
        RunOptions {
            dry_run: true,
            ..opts(None)
        },
        &mut |_| {},
    )
    .unwrap();
    assert!(
        plan.contains("#1 would be skipped: the acceptance command has more than one line"),
        "{plan}"
    );

    let agent = fake_agent(&temp("agent"));
    let cmd = Some(format!("\"{}\" write done", agent.display()));
    let out = run::run(&home, &repo, opts(cmd), &mut |_| {}).unwrap();
    assert!(
        out.contains("#1 skipped: the acceptance command has more than one line"),
        "{out}"
    );
    assert!(!repo.join("work.txt").exists(), "the agent did not start");
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Todo);
    assert!(task.claimed_by.is_none());
}

#[test]
fn a_dry_run_lists_what_each_task_may_run() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/dry-allow.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/dry-allow").unwrap();
    let t = dossier
        .add_task_with("Check the allow list", |t| {
            t.accept = Some("git diff --exit-code && sh -c true && cargo test".into());
            Ok(())
        })
        .unwrap();
    support::confirm(&home, &dossier, t.id);
    let plan = run::run(
        &home,
        &repo,
        RunOptions {
            dry_run: true,
            allow_cmd: vec!["make".into()],
            ..opts(None)
        },
        &mut |_| {},
    )
    .unwrap();
    assert!(
        plan.contains(&format!(
            "#{}: make, git status, git diff, git log, git show, cargo (left out: sh;",
            t.id
        )),
        "{plan}"
    );
}

#[test]
fn only_a_missing_program_skips_a_task_and_skipped_tasks_do_not_use_the_limit() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/preflight.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/preflight").unwrap();
    let (script, text, local) = if cfg!(windows) {
        ("check.cmd", "@exit /b 0\r\n", ".\\check.cmd 2>&1")
    } else {
        (
            "check.sh",
            "exit 0\n",
            "sh -c true 2>&1 && test -f ./check.sh",
        )
    };
    fs::write(repo.join(script), text).unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "Add the check",
        ],
    );
    let conditional = if cfg!(windows) {
        "if exist work.txt (exit 0) else (exit 1)"
    } else {
        "if [ -f work.txt ]; then exit 0; else exit 1; fi"
    };
    let commands = [
        "sb-no-such-program --check",
        local,
        "git log --grep \"fix; sb-no-such-program|x\" 2>&1",
        conditional,
        "git --version",
    ];
    for command in commands {
        let t = dossier
            .add_task_with(command, |t| {
                t.accept = Some(command.into());
                Ok(())
            })
            .unwrap();
        support::confirm(&home, &dossier, t.id);
    }
    let agent = format!(
        "\"{}\" write done",
        fake_agent(&temp("preflight")).display()
    );
    let limited = |dry_run| RunOptions {
        limit: Some(3),
        all: false,
        dry_run,
        ..opts(Some(agent.clone()))
    };
    let plan = run::run(&home, &repo, limited(true), &mut |_| {}).unwrap();
    assert!(
        plan.starts_with("3 task(s) would run now")
            && plan.contains("#1 would be skipped: preflight: sb-no-such-program not on the PATH"),
        "{plan}"
    );
    assert!(!plan.contains("#5"), "{plan}");
    let out = run::run(&home, &repo, limited(false), &mut |_| {}).unwrap();
    assert!(
        out.contains("#1 skipped: preflight: sb-no-such-program not on the PATH"),
        "{out}"
    );
    let status = |id| dossier.task(id).unwrap().status;
    assert_eq!(
        [1, 2, 3, 4, 5].map(status),
        [
            Status::Todo,
            Status::Done,
            Status::Done,
            Status::Done,
            Status::Todo
        ],
        "{out}"
    );
}

#[cfg(windows)]
#[test]
fn a_batch_file_that_cannot_get_call_skips_the_task_before_the_agent() {
    let (repo, home_dir) = repo_with_home("https://example.invalid/owner/behind.git");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home.create("example.invalid/owner/behind").unwrap();
    fs::write(
        repo.join("check.cmd"),
        "@cmd /c exit %1\r\n@if errorlevel 1 exit /b\r\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    let user = [
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
    ];
    git(
        &repo,
        &[&user[..], &["commit", "-qm", "Add the check"]].concat(),
    );
    for command in [
        "if exist check.cmd check.cmd 3",
        "check.cmd 3 ^& x",
        "if exist check.cmd call check.cmd 0",
        "if exist check.cmd call check.cmd 3",
    ] {
        let t = dossier
            .add_task_with(command, |t| {
                t.accept = Some(command.into());
                Ok(())
            })
            .unwrap();
        support::confirm(&home, &dossier, t.id);
    }
    let agent = format!("\"{}\" write done", fake_agent(&temp("behind")).display());
    let options = |dry_run| RunOptions {
        dry_run,
        ..opts(Some(agent.clone()))
    };
    let plan = run::run(&home, &repo, options(true), &mut |_| {}).unwrap();
    assert!(plan.starts_with("2 task(s) would run now"), "{plan}");
    for id in [1, 2] {
        let reason = format!("#{id} would be skipped: the acceptance command");
        assert!(plan.contains(&reason), "{plan}");
    }
    let out = run::run(&home, &repo, options(false), &mut |_| {}).unwrap();
    assert!(
        out.contains("#1 skipped: the acceptance command names the batch file check.cmd")
            && out.contains("Write `call check.cmd`"),
        "{out}"
    );
    let status = |id| dossier.task(id).unwrap().status;
    assert_eq!(
        [1, 2, 3, 4].map(status),
        [Status::Todo, Status::Todo, Status::Done, Status::Blocked],
        "{out}"
    );
}

/// A repository with one ready task, for the option refusals.
fn one_ready_task(remote: &str) -> (PathBuf, PathBuf, secondbrain::store::Dossier) {
    let (repo, home_dir) = repo_with_home(&format!("https://example.invalid/owner/{remote}.git"));
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let dossier = home
        .create(&format!("example.invalid/owner/{remote}"))
        .unwrap();
    dossier.add_task("Wait", "", None, false).unwrap();
    support::confirm(&home, &dossier, 1);
    (repo, home_dir, dossier)
}

#[test]
fn a_result_on_error_output_does_not_count() {
    let (repo, home_dir, dossier) = one_ready_task("stderr-result");
    let dir = temp("stderr-result");
    let agent = if cfg!(windows) {
        let script = dir.join("agent.cmd");
        fs::write(
            &script,
            "@echo off\r\nmore >nul\r\necho SB-RESULT: %*\r\necho SB-RESULT: done 1>&2\r\n",
        )
        .unwrap();
        format!("\"{}\"", script.display())
    } else {
        let script = dir.join("agent.sh");
        fs::write(
            &script,
            "cat >/dev/null\necho \"SB-RESULT: $*\"\necho 'SB-RESULT: done' >&2\n",
        )
        .unwrap();
        format!("sh \"{}\"", script.display())
    };
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let agent = format!("{agent} blocked no key");
    run::run(&home, &repo, opts(Some(agent)), &mut |_| {}).unwrap();
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Blocked, "{}", task.body);
    assert!(task.body.contains("blocked: no key"), "{}", task.body);
}

/// The agent changes only a file of a submodule. The commit would be empty, and the task done.
#[test]
fn changes_inside_a_submodule_wait_for_the_owner() {
    for reviewed in [false, true] {
        let (repo, home_dir, dossier) = one_ready_task("submodule");
        let module = repo.join("module");
        fs::create_dir(&module).unwrap();
        git(&module, &["init", "-q", "-b", "main"]);
        git(&module, &["config", "user.name", "Test"]);
        git(&module, &["config", "user.email", "test@example.invalid"]);
        git(&module, &["commit", "-q", "--allow-empty", "-m", "One"]);
        git(&repo, &["add", "module"]);
        git(&repo, &["commit", "-q", "-m", "Add the module"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        let dir = temp("submodule-agent");
        let agent = if cfg!(windows) {
            let script = dir.join("agent.cmd");
            let text = "@echo off\r\nmore >nul\r\necho x> module\\inside.txt\r\necho SB-REVIEW: pass\r\necho SB-RESULT: done\r\n";
            fs::write(&script, text).unwrap();
            format!("\"{}\"", script.display())
        } else {
            let script = dir.join("agent.sh");
            let text = "cat >/dev/null\necho x > module/inside.txt\necho 'SB-REVIEW: pass'\necho 'SB-RESULT: done'\n";
            fs::write(&script, text).unwrap();
            format!("sh \"{}\"", script.display())
        };
        let options = RunOptions {
            rounds: Some(u8::from(reviewed)),
            ..opts(Some(agent))
        };
        let home = Home::resolve(Some(&home_dir)).unwrap();
        let out = run::run(&home, &repo, options, &mut |_| {}).unwrap();
        assert!(out.contains("inside a submodule"), "{out}");
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
        assert!(module.join("inside.txt").is_file());
        let task = dossier.task(1).unwrap();
        assert_eq!(task.status, Status::Todo, "{}", task.body);
        assert!(task.needs_user && task.claimed_by.is_none());
    }
}

#[test]
fn the_reason_of_a_blocked_task_stays_when_commits_are_not_allowed() {
    let (repo, home_dir, dossier) = one_ready_task("reason");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    support::confirm_with_commit(&home, &dossier, 1, false);
    let agent = format!(
        "\"{}\" write blocked no license",
        fake_agent(&temp("reason")).display()
    );
    run::run(&home, &repo, opts(Some(agent)), &mut |_| {}).unwrap();
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Blocked);
    assert!(
        task.body
            .contains("blocked: no license; local commits were not authorized"),
        "{}",
        task.body
    );
}

#[test]
fn a_task_in_progress_without_a_claim_is_not_called_blocked() {
    let (_, _, dossier) = one_ready_task("by-hand");
    dossier.set_status(1, Status::Doing).unwrap();
    let errors = [
        run::runnable(&dossier, Some(1), None).unwrap_err(),
        dossier.claim_task(1, "someone", 5).unwrap_err(),
    ];
    for error in errors {
        let error = error.to_string();
        assert!(
            error.contains("in progress without a claim") && !error.contains("blockers"),
            "{error}"
        );
    }
}

#[test]
fn done_with_a_reservation_waits_for_the_owner() {
    let (repo, home_dir, dossier) = one_ready_task("reservation");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let agent = format!(
        "\"{}\" write done except the migration",
        fake_agent(&temp("reservation")).display()
    );
    run::run(&home, &repo, opts(Some(agent)), &mut |_| {}).unwrap();
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Todo, "{}", task.body);
    assert!(task.needs_user);
    assert!(
        task.body.contains("done except the migration"),
        "{}",
        task.body
    );
}

#[test]
fn commit_messages_hold_no_agent_text_and_no_path() {
    let agent = fake_agent(&temp("message"));
    let file = agent.file_name().unwrap().to_str().unwrap();
    std::thread::scope(|scope| {
        for (name, result, accept, word) in [
            ("message-done", "done", None, "done"),
            (
                "message-reserved",
                "done except secret-word",
                None,
                "needs you",
            ),
            ("message-blocked", "blocked secret-word", None, "blocked"),
            ("message-failed", "secret-word", None, "failed"),
            (
                "message-check",
                "done",
                Some("echo secret-word&& exit 3"),
                "blocked",
            ),
        ] {
            let (agent, file) = (&agent, &file);
            scope.spawn(move || {
                let (repo, home_dir, dossier) = one_ready_task(name);
                dossier
                    .update_task(1, |task| {
                        task.accept = accept.map(String::from);
                        Ok(())
                    })
                    .unwrap();
                let home = Home::resolve(Some(&home_dir)).unwrap();
                support::confirm(&home, &dossier, 1);
                let agent = format!("\"{}\" write {result}", agent.display());
                run::run(&home, &repo, opts(Some(agent)), &mut |_| {}).unwrap();
                let subject = if word == "done" {
                    "Complete sb task #1"
                } else {
                    "Not done: sb task #1"
                };
                assert_eq!(
                    git(&repo, &["log", "-1", "--format=%B"]),
                    format!("{subject}\n\nsb run with {file}: {word}"),
                    "{name}"
                );
                if name != "message-done" && name != "message-failed" {
                    let body = dossier.task(1).unwrap().body;
                    assert!(body.contains("secret-word"), "{name}: {body}");
                }
            });
        }
    });
}

/// Nothing was branched and task #1 was not claimed.
fn assert_untouched(repo: &Path, dossier: &secondbrain::store::Dossier, case: &str) {
    assert_eq!(
        git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "main",
        "{case}"
    );
    assert_eq!(git(repo, &["branch", "--list", "sb/run-*"]), "", "{case}");
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Todo, "{case}");
    assert_eq!(task.claimed_by, None, "{case}");
}

#[test]
fn options_a_run_would_ignore_are_refused_before_it_branches() {
    let (repo, home_dir, dossier) = one_ready_task("refused");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    // A program that does not exist: no agent can start, even if a refusal is missing.
    let agent = || Some("sb-no-such-agent".to_string());
    for (expected, options) in [
        (
            "--limit must be at least 1",
            RunOptions {
                limit: Some(0),
                all: false,
                ..opts(agent())
            },
        ),
        (
            "--task and --all cannot be used together",
            RunOptions {
                task: Some(1),
                ..opts(agent())
            },
        ),
        (
            "--task and --limit cannot be used together",
            RunOptions {
                task: Some(1),
                limit: Some(1),
                all: false,
                ..opts(agent())
            },
        ),
        (
            "--model and --effort do not apply to --agent-cmd",
            RunOptions {
                model: Some("opus".into()),
                ..opts(agent())
            },
        ),
        (
            "--model and --effort do not apply to --agent-cmd",
            RunOptions {
                effort: Some("high".into()),
                dry_run: true,
                ..opts(agent())
            },
        ),
    ] {
        let error = run::run(&home, &repo, options, &mut |_| {}).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert_untouched(&repo, &dossier, expected);
    }
}

#[test]
fn the_command_line_refuses_options_that_a_run_would_ignore() {
    let (repo, home_dir, dossier) = one_ready_task("refused-cli");
    // As above, the custom command does not exist.
    let custom = ["--agent-cmd", "sb-no-such-agent"];
    for (args, expected) in [
        (
            vec!["--limit", "0"],
            "invalid value '0' for '--limit <LIMIT>'",
        ),
        (
            vec!["--all", "--timeout", "0"],
            "invalid value '0' for '--timeout <TIMEOUT>'",
        ),
        (vec!["--task", "1", "--all"], "cannot be used with"),
        (vec!["--task", "1", "--limit", "1"], "cannot be used with"),
        (vec!["--all", "--model", "opus"], "cannot be used with"),
        (vec!["--all", "--effort", "high"], "cannot be used with"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sb"))
            .arg("--home")
            .arg(&home_dir)
            .arg("run")
            .args(custom)
            .args(&args)
            .current_dir(&repo)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}");
        assert!(err.contains(expected), "{args:?}: {err}");
        assert_untouched(&repo, &dossier, &format!("{args:?}"));
    }
}

#[test]
fn a_dry_run_refuses_the_model_and_effort_that_a_run_refuses() {
    let (repo, home_dir, dossier) = one_ready_task("dry-model");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let dry = |agent: Option<&str>, model: Option<&str>, effort: Option<&str>| {
        run::run(
            &home,
            &repo,
            RunOptions {
                agent: agent.map(str::to_string),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
                dry_run: true,
                ..opts(None)
            },
            &mut |_| {},
        )
    };
    for (agent, model, effort, expected) in [
        (
            "claude",
            Some("gpt-6-sol"),
            None,
            "model 'gpt-6-sol' is not one sb knows for claude (",
        ),
        (
            "codex",
            None,
            Some("extreme"),
            "effort 'extreme' is not one sb knows for codex (",
        ),
        (
            "gemini",
            None,
            Some("high"),
            "gemini has no effort setting; leave --effort out",
        ),
    ] {
        let error = dry(Some(agent), model, effort).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert_untouched(&repo, &dossier, expected);
    }
    for (agent, model, effort) in [
        (None, None, None),
        (Some("claude"), None, None),
        (Some("CLAUDE"), Some("opus"), Some("high")),
        (Some("codex"), Some("default"), None),
        (Some("claude"), None, Some("low")),
    ] {
        let plan = dry(agent, model, effort).unwrap();
        assert!(plan.starts_with("1 task(s) would run"), "{plan}");
    }
}

#[test]
fn a_dry_run_refuses_the_sandbox_that_a_run_refuses() {
    let (repo, home_dir, dossier) = one_ready_task("dry-sandbox");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let dry = |agent: Option<&str>, agent_cmd: Option<&str>| {
        run::run(
            &home,
            &repo,
            RunOptions {
                agent: agent.map(str::to_string),
                sandbox: true,
                dry_run: true,
                ..opts(agent_cmd.map(str::to_string))
            },
            &mut |_| {},
        )
    };
    let refused = |agent: Option<&str>, agent_cmd: Option<&str>, expected: &str| {
        let error = dry(agent, agent_cmd).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert_untouched(&repo, &dossier, expected);
    };

    refused(
        None,
        Some("sb-no-such-agent"),
        "a custom --agent-cmd provides its own isolation",
    );
    // No agent named: a dry run cannot tell which one would run.
    assert!(dry(None, None).is_ok());
    assert!(dry(Some("codex"), None).is_ok());

    if cfg!(windows) {
        refused(
            Some("CLAUDE"),
            None,
            "Claude Code has no sandbox on native Windows",
        );
    } else {
        assert!(dry(Some("claude"), None).is_ok());
        fs::create_dir_all(repo.join(".claude")).unwrap();
        fs::write(
            repo.join(".claude/settings.local.json"),
            r#"{"sandbox":{"excludedCommands":["docker"]}}"#,
        )
        .unwrap();
        refused(Some("claude"), None, "lists sandbox.excludedCommands");
        // The exclusions are a Claude Code setting.
        assert!(dry(Some("codex"), None).is_ok());
    }
}

/// The environment is set on a child process, never on the test process.
#[test]
fn a_dry_run_refuses_a_gemini_sandbox_that_the_environment_switches_off() {
    let (repo, home_dir, dossier) = one_ready_task("dry-gemini");
    for (set, expected) in [
        (None, None),
        (
            Some(("GEMINI_SANDBOX", "false")),
            Some("GEMINI_SANDBOX=false"),
        ),
        (Some(("SANDBOX", "x")), Some("SANDBOX is set")),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sb"));
        command
            .arg("--home")
            .arg(&home_dir)
            .args(["run", "--agent", "gemini", "--sandbox", "--dry-run"])
            .current_dir(&repo)
            .env_remove("GEMINI_SANDBOX")
            .env_remove("SANDBOX");
        if let Some((name, value)) = set {
            command.env(name, value);
        }
        let out = command.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        match expected {
            Some(expected) => {
                assert!(!out.status.success(), "{set:?}");
                assert!(err.contains(expected), "{set:?}: {err}");
            }
            None => assert!(out.status.success(), "{err}"),
        }
        assert_untouched(&repo, &dossier, &format!("{set:?}"));
    }
}

#[test]
fn the_documented_run_commands_still_parse() {
    use clap::Parser;
    for line in [
        "sb run --dry-run",
        "sb run --agent claude --model sonnet --effort high --limit 3 --timeout 30 --rounds 2",
        "sb run --agent-cmd my-agent --task 12",
        "sb run --agent-cmd my-agent --all --rounds 1",
        "sb run --task 1 --dry-run",
        "sb run --task 7 --agent codex --model default",
    ] {
        secondbrain::cli::Cli::try_parse_from(line.split_whitespace())
            .unwrap_or_else(|e| panic!("{line}: {e}"));
    }
}

#[test]
fn isolated_acceptance_sees_only_the_candidate_tree_and_cleans_up() {
    for isolated in [true, false] {
        let (repo, home_dir) = repo_with_home("https://example.invalid/owner/isolated.git");
        fs::write(repo.join(".gitignore"), "local.env\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "ignore local files"]);
        // An ignored file in the checkout: present for a live check, absent in isolation.
        fs::write(repo.join("local.env"), "only here\n").unwrap();
        let home = Home::resolve(Some(&home_dir)).unwrap();
        home.init().unwrap();
        let d = home.create("example.invalid/owner/isolated").unwrap();
        let t = d
            .add_task_with("Isolated check", |t| {
                t.accept = Some(
                    if cfg!(windows) {
                        "cmd /c type work.txt && cmd /c if exist local.env exit 1"
                    } else {
                        "test ! -e local.env && test -f work.txt"
                    }
                    .into(),
                );
                Ok(())
            })
            .unwrap();
        support::confirm(&home, &d, t.id);
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let agent = fake_agent(&temp("agent-isolated"));
        let options = RunOptions {
            rounds: Some(0),
            isolated_accept: isolated,
            ..opts(Some(format!("\"{}\" write done", agent.display())))
        };
        let mut lines = Vec::new();
        let out = run::run(&home, &repo, options, &mut |l| lines.push(l.to_string())).unwrap();
        let task = d.task(t.id).unwrap();
        if isolated {
            assert_eq!(task.status, Status::Done, "{out}");
            assert!(
                lines
                    .iter()
                    .any(|l| l.contains("checking acceptance in an isolated worktree")),
                "{lines:?}"
            );
            assert_eq!(
                git(&repo, &["rev-list", "--count", &format!("{before}..HEAD")]),
                "1"
            );
        } else {
            assert_eq!(task.status, Status::Blocked, "{out}");
        }
        assert_eq!(
            git(&repo, &["worktree", "list", "--porcelain"])
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count(),
            1,
            "the temporary worktree is removed"
        );
        assert!(repo.join("local.env").is_file());
    }
}

/// An agent that edits work.txt, starts a long process in the background, writes the id of
/// that process to `pid` and then waits.
fn waiting_agent(dir: &Path) -> (String, PathBuf) {
    let pid = dir.join("pid");
    let command = if cfg!(windows) {
        let script = dir.join("wait.ps1");
        fs::write(
            &script,
            format!(
                "Add-Content work.txt 'half done'\n\
                 $p = Start-Process ping -ArgumentList '-n','90','127.0.0.1' -WindowStyle Hidden -PassThru\n\
                 Set-Content -LiteralPath '{0}.new' -Value $p.Id\n\
                 Move-Item -LiteralPath '{0}.new' '{0}'\n\
                 Start-Sleep 90\n",
                pid.display()
            ),
        )
        .unwrap();
        format!(
            "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
            script.display()
        )
    } else {
        let script = dir.join("wait.sh");
        fs::write(
            &script,
            format!(
                "echo 'half done' >> work.txt\nsleep 90 >/dev/null 2>&1 &\necho $! > '{0}.new'\nmv '{0}.new' '{0}'\nwait\n",
                pid.display()
            ),
        )
        .unwrap();
        format!("sh \"{}\"", script.display())
    };
    (command, pid)
}

fn sb_run(home_dir: &Path, repo: &Path, agent: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sb"));
    command
        .arg("--home")
        .arg(home_dir)
        .args(["run", "--task", "1", "--timeout", "2", "--agent-cmd", agent])
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    command
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !ready() {
        assert!(started.elapsed().as_secs() < 60, "timed out: {what}");
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

fn running(pid: &str) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    } else {
        Command::new("sh")
            .args(["-c", &format!("kill -0 {pid} 2>/dev/null")])
            .status()
            .unwrap()
            .success()
    }
}

/// Starts a run whose agent waits, stops it with `stop` and checks that the agent's process is
/// gone. Returns the output, the checkout and the dossier.
fn stopped_run(
    name: &str,
    prepare: impl FnOnce(&mut Command),
    stop: impl FnOnce(&mut std::process::Child),
) -> (std::process::Output, PathBuf, secondbrain::store::Dossier) {
    let (repo, home_dir, dossier) = one_ready_task(name);
    let (agent, pid) = waiting_agent(&temp(name));
    let mut command = sb_run(&home_dir, &repo, &agent);
    prepare(&mut command);
    let mut child = command.spawn().unwrap();
    wait_until("the agent starts", || {
        pid.is_file() || child.try_wait().unwrap().is_some()
    });
    if !pid.is_file() {
        panic!("sb ended early: {:?}", child.wait_with_output().unwrap());
    }
    let pid = fs::read_to_string(&pid).unwrap().trim().to_string();
    assert!(running(&pid));
    assert_eq!(dossier.task(1).unwrap().status, Status::Doing);
    stop(&mut child);
    // First, and for less time than the agent waits: reading the output could last until the
    // agent ends by itself.
    wait_until("the agent's process ends", || !running(&pid));
    let out = child.wait_with_output().unwrap();
    (out, repo, dossier)
}

fn assert_given_back(
    (out, repo, dossier): (std::process::Output, PathBuf, secondbrain::store::Dossier),
    code: i32,
    by: &str,
) {
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(code), "{by}: {out:?}");
    assert!(
        text.contains("Run stopped on branch sb/run-")
            && text.contains(&format!("interrupted by {by}")),
        "{text}"
    );
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Todo);
    assert!(task.claimed_by.is_none() && task.claimed_until.is_none() && !task.needs_user);
    assert!(
        task.body.contains("changes are left in the worktree") && task.body.contains("Log:"),
        "{}",
        task.body
    );
    let work = fs::read_to_string(repo.join("work.txt")).unwrap();
    assert!(work.contains("half done"));
    assert_eq!(
        git(&repo, &["rev-parse", "HEAD"]),
        git(&repo, &["rev-parse", "main"])
    );
}

#[cfg(unix)]
#[test]
fn a_signal_stops_the_agent_and_gives_the_task_back() {
    for (signal, code, by) in [
        ("INT", 130, "Ctrl+C"),
        ("TERM", 143, "SIGTERM"),
        ("HUP", 129, "SIGHUP"),
    ] {
        let run = stopped_run(
            &format!("signal-{}", signal.to_lowercase()),
            |_| {},
            |child| {
                // Only sb gets it: the agent has a process group of its own.
                let sent = Command::new("sh")
                    .args(["-c", &format!("kill -s {signal} {}", child.id())])
                    .status();
                assert!(sent.unwrap().success());
            },
        );
        assert_given_back(run, code, by);
    }
}

#[cfg(windows)]
#[test]
fn ctrl_break_stops_the_agent_and_gives_the_task_back() {
    use std::os::windows::process::CommandExt as _;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CTRL_BREAK_EVENT: u32 = 1;
    let run = stopped_run(
        "ctrl-break",
        // A group of its own keeps the event away from the test program. Ctrl+C cannot be sent
        // to a group; it takes the same way through sb.
        |command| {
            command.creation_flags(CREATE_NEW_PROCESS_GROUP);
        },
        |child| {
            let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) };
            assert_ne!(sent, 0, "{}", std::io::Error::last_os_error());
        },
    );
    assert_given_back(run, 130, "Ctrl+Break");
}

#[cfg(windows)]
#[test]
fn killing_sb_stops_the_agent() {
    let (_, repo, dossier) = stopped_run("killed", |_| {}, |child| child.kill().unwrap());
    // Nothing could give the task back: the claim ends with its lease.
    assert_eq!(dossier.task(1).unwrap().status, Status::Doing);
    assert!(repo.join("work.txt").is_file());
}

#[test]
fn a_closed_output_does_not_stop_the_run() {
    let (repo, home_dir, dossier) = one_ready_task("closed-output");
    let agent = format!("\"{}\" write done", fake_agent(&temp("closed")).display());
    let mut child = sb_run(&home_dir, &repo, &agent).spawn().unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Done, "{}", task.body);
    assert_eq!(task.claimed_by, None);
}

#[cfg(unix)]
#[test]
fn an_interrupted_commit_hook_gives_the_task_back() {
    let (repo, home_dir, dossier) = one_ready_task("signal-hook");
    let started = temp("signal-hook").join("started");
    write_hook(
        &repo,
        "pre-commit",
        &format!("#!/bin/sh\ntouch '{}'\nsleep 90\n", started.display()),
    );
    let agent = format!("\"{}\" write done", fake_agent(&temp("hooked")).display());
    let child = sb_run(&home_dir, &repo, &agent).spawn().unwrap();
    wait_until("the hook starts", || started.is_file());
    let sent = Command::new("sh")
        .args(["-c", &format!("kill -s INT {}", child.id())])
        .status();
    assert!(sent.unwrap().success());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    let task = dossier.task(1).unwrap();
    assert_eq!(task.status, Status::Todo, "{}", task.body);
    assert_eq!(task.claimed_by, None);
    assert_eq!(
        git(&repo, &["rev-parse", "HEAD"]),
        git(&repo, &["rev-parse", "main"])
    );
    // Git had time to remove its lock.
    assert!(!repo.join(".git/index.lock").exists());
}
