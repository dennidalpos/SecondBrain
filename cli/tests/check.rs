//! `sb check` end to end: surfaces, dossier text, ignore file, exit code and the pre-push hook.

mod temp;

use clap::Parser;
use secondbrain::cli::{Cli, Exit, run};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn temp(name: &str) -> PathBuf {
    temp::folder("check", name)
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

/// (exit code, printed text)
fn sb(home: &Path, cwd: &Path, args: &[&str]) -> (i32, String) {
    let mut argv = vec!["sb", "--home", home.to_str().unwrap()];
    argv.extend_from_slice(args);
    match run(Cli::try_parse_from(argv).unwrap(), cwd) {
        Ok(s) => (0, s),
        Err(e) => match e.downcast_ref::<Exit>() {
            Some(x) => (x.code, x.text.clone()),
            None => (1, format!("{e:#}")),
        },
    }
}

#[test]
fn check_reports_and_silences() {
    let home = temp("home");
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
            "https://example.invalid/owner/checked.git",
        ],
    );
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(
        &home,
        &repo,
        &[
            "task",
            "add",
            "Renegotiate the hosting contract with the client",
        ],
    );

    fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    assert_eq!(sb(&home, &repo, &["check"]).0, 0);

    // A committed and then removed email stays in the unpushed history.
    let addr = ["mario.rossi", "studio-legale.it"].join("@");
    fs::write(repo.join("notes.txt"), format!("call {addr}\n")).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "notes"]);
    fs::remove_file(repo.join("notes.txt")).unwrap();
    git(&repo, &["commit", "-q", "-am", "drop notes"]);
    // Dossier text in a working file (not committed yet).
    fs::write(
        repo.join("TODO.md"),
        "- renegotiate the hosting contract with the client\n",
    )
    .unwrap();

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("notes.txt:1  email (commit "), "{text}");
    assert!(text.contains("TODO.md:1  dossier-text"), "{text}");
    assert!(text.contains("2 finding(s)"), "{text}");

    // Silence both: one fingerprint in the ignore file, one inline marker.
    let fp = text
        .lines()
        .find(|l| l.contains("email"))
        .unwrap()
        .rsplit('[')
        .next()
        .unwrap()
        .trim_end_matches(']')
        .to_string();
    fs::write(
        repo.join(".sbcheck-ignore"),
        format!("{fp}  reviewed: public office address\n"),
    )
    .unwrap();
    fs::write(
        repo.join("TODO.md"),
        "- renegotiate the hosting contract with the client  sb-check: ignore\n",
    )
    .unwrap();
    // An untracked ignore file is not applied; staging it is.
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("notes.txt:1  email (commit "), "{text}");
    assert!(
        text.contains("Warning: .sbcheck-ignore is not tracked by Git"),
        "{text}"
    );
    git(&repo, &["add", ".sbcheck-ignore"]);
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.starts_with("No findings"));
    assert!(!text.contains("Warning:"), "{text}");

    // JSON output, and the hook: install, idempotent, refuses a foreign hook, uninstall.
    fs::write(
        repo.join("TODO.md"),
        "- renegotiate the hosting contract with the client\n",
    )
    .unwrap();
    let (code, json) = sb(&home, &repo, &["check", "--json"]);
    assert_eq!(code, 2);
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed[0]["rule"], "dossier-text");
    // `sb add` installs the hook by default.
    let hook = repo.join(".git/hooks/pre-push");
    assert!(
        fs::read_to_string(&hook)
            .unwrap()
            .contains("exec sb check --hook")
    );
    assert!(
        sb(&home, &repo, &["check", "--install-hook"])
            .1
            .contains("already installed")
    );
    assert!(
        sb(&home, &repo, &["check", "--uninstall-hook"])
            .1
            .contains("Removed")
    );
    assert!(!hook.exists());
    assert!(
        sb(&home, &repo, &["check", "--install-hook"])
            .1
            .contains("Installed")
    );
    assert!(
        sb(&home, &repo, &["check", "--uninstall-hook"])
            .1
            .contains("Removed")
    );

    // A shell hook written by someone else gets a managed block first, with a backup.
    let mine = "#!/bin/sh
echo mine
";
    fs::write(&hook, mine).unwrap();
    let (code, out) = sb(&home, &repo, &["check", "--install-hook"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Added"), "{out}");
    let merged = fs::read_to_string(&hook).unwrap();
    assert!(
        merged.starts_with(
            "#!/bin/sh
# >>> sb pre-push >>>
"
        ),
        "{merged}"
    );
    assert!(
        merged.contains("sb check --hook")
            && merged.ends_with(
                "echo mine
"
            )
    );
    assert_eq!(
        fs::read_to_string(repo.join(".git/hooks/pre-push.sb-backup")).unwrap(),
        mine
    );
    assert!(
        sb(&home, &repo, &["check", "--install-hook"])
            .1
            .contains("already installed")
    );
    assert!(
        sb(&home, &repo, &["check", "--uninstall-hook"])
            .1
            .contains("Removed")
    );
    assert_eq!(fs::read_to_string(&hook).unwrap(), mine);

    // A hook in another language is left alone.
    let other = "#!/usr/bin/env node
console.log('mine')
";
    fs::write(&hook, other).unwrap();
    let (code, err) = sb(&home, &repo, &["check", "--install-hook"]);
    assert_eq!(code, 1);
    assert!(err.contains("not a shell script"), "{err}");
    assert_eq!(sb(&home, &repo, &["check", "--uninstall-hook"]).0, 1);
    assert_eq!(fs::read_to_string(&hook).unwrap(), other);
}

#[test]
fn checks_commit_messages_merge_results_and_new_ref_destination() {
    let home = temp("objects-home");
    let repo = temp("objects-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&repo, &["switch", "-q", "-c", "side"]);
    let email = ["mario.rossi", "studio-legale.it"].join("@");
    git(
        &repo,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("Contact {email}"),
        ],
    );
    git(&repo, &["switch", "-q", "main"]);
    git(&repo, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
    let name = "résolution finale.txt";
    let token = ["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)].concat();
    fs::write(repo.join(name), &token).unwrap();
    git(&repo, &["add", "--", name]);
    git(&repo, &["commit", "-q", "-m", "merge"]);
    git(&repo, &["rm", "-q", "--", name]);
    git(&repo, &["commit", "-q", "-m", "cleanup"]);

    let (code, report) = sb(&home, &repo, &["check", "--history"]);
    assert_eq!(code, 2, "{report}");
    assert!(report.contains("<commit message>:1  email"));
    assert!(report.contains(name));

    let head = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["update-ref", "refs/remotes/unrelated/main", &head]);
    assert_eq!(sb(&home, &repo, &["check"]).0, 0);
    let hook = |remote: Option<&str>, line: String| {
        let mut args = vec!["--home", home.to_str().unwrap(), "check", "--hook"];
        if let Some(remote) = remote {
            args.extend(["--remote", remote]);
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&repo)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{line}").unwrap();
        let output = child.wait_with_output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.code(), text)
    };
    let zero = "0".repeat(40);
    let new_branch = |tip: &str| format!("refs/heads/main {tip} refs/heads/new {zero}");
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/o/public.git",
        ],
    );
    git(
        &repo,
        &[
            "remote",
            "add",
            "private",
            "https://example.invalid/o/private.git",
        ],
    );
    git(&repo, &["update-ref", "refs/remotes/private/main", &head]);

    // Only the destination's refs count as already pushed: history that only the private
    // remote (or a stray ref) holds is still scanned on a push to origin.
    let (code, text) = hook(Some("origin"), new_branch(&head));
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains(name), "{text}");
    // Without a remote or with a URL, the whole local side.
    let (code, text) = hook(None, new_branch(&head));
    assert_eq!(code, Some(2), "{text}");
    let (code, text) = hook(
        Some("https://example.invalid/o/public.git"),
        new_branch(&head),
    );
    assert_eq!(code, Some(2), "{text}");
    // A destination that already holds the history: a new branch there scans nothing.
    let (code, text) = hook(Some("private"), new_branch(&head));
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("0 commit(s)"), "{text}");

    // Once origin holds the history, a new commit on top is the only one scanned.
    git(&repo, &["update-ref", "refs/remotes/origin/main", &head]);
    let address = ["anna.verdi", "studio-esempio.it"].join("@");
    git(
        &repo,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("Ask {address}"),
        ],
    );
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    let (code, text) = hook(Some("origin"), new_branch(&tip));
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains("1 commit(s)"), "{text}");
    assert!(!text.contains(name), "{text}");
    // A remote tip unknown here falls back to the same local side.
    let missing = "1".repeat(40);
    let (code, text) = hook(
        Some("origin"),
        format!("refs/heads/main {tip} refs/heads/main {missing}"),
    );
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains("1 commit(s)"), "{text}");
}

#[test]
fn ignore_file_is_scanned_except_for_its_fingerprints() {
    let home = temp("ignore-home");
    let repo = temp("ignore-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    // Fingerprints and reasons alone are not findings.
    fs::write(
        repo.join(".sbcheck-ignore"),
        "0123456789abcdef  reviewed: public office address\n# a comment\n",
    )
    .unwrap();
    assert_eq!(sb(&home, &repo, &["check"]).0, 0);

    // A token pasted next to a fingerprint is reported, in the working tree and in a commit.
    let token = ["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)].concat();
    fs::write(
        repo.join(".sbcheck-ignore"),
        format!("0123456789abcdef  reviewed: rotated {token}\n"),
    )
    .unwrap();
    let (code, report) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{report}");
    assert!(
        report.contains(".sbcheck-ignore:1  github-token  "),
        "{report}"
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "ignore"]);
    fs::write(repo.join(".sbcheck-ignore"), "0123456789abcdef  reviewed\n").unwrap();
    let (code, report) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{report}");
    assert!(
        report.contains(".sbcheck-ignore:1  github-token (commit "),
        "{report}"
    );
}

#[test]
fn only_the_tracked_ignore_file_silences_findings() {
    let home = temp("tracked-ignore-home");
    let repo = temp("tracked-ignore-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    let addr = ["mario.rossi", "studio-legale.it"].join("@");
    fs::write(repo.join("notes.txt"), format!("call {addr}\n")).unwrap();
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{text}");
    let fp = text
        .lines()
        .find(|l| l.contains("email"))
        .unwrap()
        .rsplit('[')
        .next()
        .unwrap()
        .trim_end_matches(']')
        .to_string();

    // A Git-ignored ignore file is never applied, and the report says so.
    fs::write(repo.join(".gitignore"), ".sbcheck-ignore\n").unwrap();
    fs::write(repo.join(".sbcheck-ignore"), format!("{fp}  planted\n")).unwrap();
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("notes.txt:1  email"), "{text}");
    assert!(text.contains("not tracked by Git"), "{text}");

    // Tracked: applied. An unstaged edit is not, and is reported.
    fs::remove_file(repo.join(".gitignore")).unwrap();
    git(&repo, &["add", ".sbcheck-ignore"]);
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    fs::write(repo.join(".sbcheck-ignore"), "# emptied\n").unwrap();
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("changes that are not staged"), "{text}");
    git(&repo, &["add", ".sbcheck-ignore"]);
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{text}");
    assert!(!text.contains("Warning:"), "{text}");

    // CRLF line endings in the working copy alone are not a difference.
    fs::write(repo.join(".sbcheck-ignore"), format!("{fp}  reviewed\n")).unwrap();
    git(&repo, &["add", ".sbcheck-ignore"]);
    fs::write(repo.join(".sbcheck-ignore"), format!("{fp}  reviewed\r\n")).unwrap();
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("Warning:"), "{text}");
}

#[test]
fn json_check_reports_the_ignore_file_warning_on_stderr() {
    let home = temp("json-warning-home");
    let repo = temp("json-warning-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    let addr = ["mario.rossi", "studio-legale.it"].join("@");
    fs::write(repo.join("notes.txt"), format!("call {addr}\n")).unwrap();
    fs::write(repo.join(".sbcheck-ignore"), "0123456789abcdef  planted\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_sb"))
            .arg("--home")
            .arg(&home)
            .args(args)
            .current_dir(&repo)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };

    // Untracked ignore file: stdout is still the findings array, stderr carries the warning.
    let out = run(&["check", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed[0]["rule"], "email", "{stdout}");
    assert!(!stdout.contains("Warning:"), "{stdout}");
    assert!(
        stderr.contains("Warning: .sbcheck-ignore is not tracked by Git"),
        "{stderr}"
    );

    // Nobody reads standard error: the findings and the exit code stay.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = Command::new(env!("CARGO_BIN_EXE_sb"))
        .arg("--home")
        .arg(&home)
        .args(["check", "--json"])
        .current_dir(&repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(writer)
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stdout), stdout);

    // Tracked and unchanged: no warning.
    git(&repo, &["add", ".sbcheck-ignore"]);
    let out = run(&["check", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("Warning:"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn working_scan_does_not_follow_symlinks_out_of_the_repository() {
    let home = temp("symlink-home");
    let repo = temp("symlink-repo");
    let outside = temp("symlink-outside");
    git(&repo, &["init", "-q", "-b", "main"]);
    let addr = ["anna.verdi", "studio-esempio.it"].join("@");
    let target = outside.join("private.txt");
    fs::write(&target, format!("write to {addr}\n")).unwrap();
    std::os::unix::fs::symlink(&target, repo.join("linked.txt")).unwrap();
    sb(&home, &repo, &["init"]);

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("linked.txt"), "{text}");
}

#[test]
fn uninstall_hook_reports_a_hook_it_cannot_read() {
    let home = temp("home-unreadable");
    let repo = temp("repo-unreadable");
    git(&repo, &["init", "-q", "-b", "main"]);
    let (code, out) = sb(&home, &repo, &["check", "--uninstall-hook"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("No pre-push hook installed"), "{out}");

    // A folder where the hook should be cannot be read as a file: that is not "no hook".
    fs::create_dir_all(repo.join(".git/hooks/pre-push")).unwrap();
    let (code, out) = sb(&home, &repo, &["check", "--uninstall-hook"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("cannot read"), "{out}");
    assert!(repo.join(".git/hooks/pre-push").is_dir());
}

/// The message of an annotated tag is published with the tag, so it is scanned like a commit
/// message, also behind another tag and when an existing tag moves.
#[test]
fn a_pushed_annotated_tag_has_its_message_checked() {
    let home = temp("tag-home");
    let repo = temp("tag-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let token = ["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)].concat();
    git(&repo, &["tag", "-a", "clean", "-m", "Release notes"]);
    git(
        &repo,
        &["tag", "-a", "leak", "-m", &format!("Notes\n\n{token}")],
    );
    git(&repo, &["tag", "-a", "outer", "-m", "Wrapper", "leak"]);
    git(&repo, &["tag", "light"]);
    let zero = "0".repeat(40);
    let hook = |name: &str, old: &str| {
        let tip = git(&repo, &["rev-parse", name]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&repo)
            .args(["--home", home.to_str().unwrap(), "check", "--hook"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let line = format!("refs/tags/{name} {tip} refs/tags/{name} {old}");
        writeln!(child.stdin.take().unwrap(), "{line}").unwrap();
        let output = child.wait_with_output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.code(), text)
    };
    for name in ["clean", "light"] {
        let (code, text) = hook(name, &zero);
        assert_eq!(code, Some(0), "{name}: {text}");
    }
    let clean = git(&repo, &["rev-parse", "clean"]);
    for (name, old) in [("leak", &zero), ("outer", &zero), ("leak", &clean)] {
        let (code, text) = hook(name, old);
        assert_eq!(code, Some(2), "{name}: {text}");
        assert!(text.contains("<tag message>:3  github-token"), "{text}");
        assert!(!text.contains(&token), "{text}");
    }
    let (code, report) = sb(&home, &repo, &["check", "--history"]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report.matches("<tag message>").count(), 1, "{report}");
}

#[test]
fn hook_options_refuse_the_scan_options_they_would_ignore() {
    for hook in ["--install-hook", "--uninstall-hook"] {
        for scan in ["--json", "--history"] {
            let error = Cli::try_parse_from(["sb", "check", hook, scan])
                .err()
                .unwrap_or_else(|| panic!("{hook} {scan} is accepted"));
            assert!(error.to_string().contains("cannot be used with"), "{error}");
        }
        assert!(Cli::try_parse_from(["sb", "check", hook]).is_ok(), "{hook}");
    }
}

/// The guard of `tests/temp`, which every integration suite uses.
#[test]
fn test_folders_are_removed_after_a_pass_and_kept_after_a_failure() {
    let passed = std::thread::spawn(|| {
        let folder = temp("guard-pass");
        // Read-only, as Git objects are.
        let file = folder.join("object");
        fs::write(&file, "data").unwrap();
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
        folder
    })
    .join()
    .unwrap();
    assert!(!passed.exists(), "{}", passed.display());

    let (send, receive) = std::sync::mpsc::channel();
    let failed = std::thread::spawn(move || {
        send.send(temp("guard-fail")).unwrap();
        panic!("expected by this test");
    })
    .join();
    assert!(failed.is_err());
    let kept = receive.recv().unwrap();
    assert!(kept.is_dir(), "{}", kept.display());
    fs::remove_dir(&kept).unwrap();
}

/// A tag can name a file or a tree instead of a commit; both leave with the push.
#[test]
fn a_pushed_tag_of_a_file_or_a_tree_has_its_content_checked() {
    let home = temp("object-home");
    let repo = temp("object-repo");
    let remote = temp("object-remote");
    git(&remote, &["init", "-q", "--bare"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    let token = ["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)].concat();
    fs::write(repo.join("key.txt"), format!("one\n{token}\n")).unwrap();
    git(&repo, &["add", "key.txt"]);
    let tree = git(&repo, &["write-tree"]);
    let blob = git(&repo, &["rev-parse", ":key.txt"]);
    git(&repo, &["rm", "-q", "--cached", "key.txt"]);
    fs::remove_file(repo.join("key.txt")).unwrap();
    git(&repo, &["tag", "file", &blob]);
    git(&repo, &["tag", "-a", "-m", "A folder", "folder", &tree]);
    sb(&home, &repo, &["init"]);
    for (name, place) in [
        ("file", "<tag object>:2  github-token (tag "),
        ("folder", "<tag object>/key.txt:2  github-token (tag "),
    ] {
        let tip = git(&repo, &["rev-parse", name]);
        let line = format!("{name} {tip} refs/tags/{name} {}", "0".repeat(40));
        let (code, text) = hook(&home, &repo, &line);
        assert_eq!(code, Some(2), "{name}: {text}");
        assert!(text.contains(place), "{name}: {text}");
        assert!(!text.contains(&token), "{text}");
    }
    let (code, report) = sb(&home, &repo, &["check", "--history"]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report.matches("<tag object>").count(), 2, "{report}");
}

/// Runs the pre-push hook's check with one line of what Git is about to push.
fn hook(home: &Path, repo: &Path, line: &str) -> (Option<i32>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sb"))
        .current_dir(repo)
        .args(["--home", home.to_str().unwrap(), "check", "--hook"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{line}").unwrap();
    let output = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.code(), text)
}

/// Git passes the local ref as it was typed, spaces included, and a line that cannot be read
/// must not let the push through.
#[test]
fn the_hook_checks_a_ref_typed_with_spaces_and_refuses_what_it_cannot_read() {
    let home = temp("typed-home");
    let repo = temp("typed-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    let token = ["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)].concat();
    git(&repo, &["commit", "-q", "--allow-empty", "-m", &token]);
    sb(&home, &repo, &["init"]);
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    let zero = "0".repeat(40);
    for typed in ["HEAD", "main@{0 days ago}", ":/two words"] {
        let (code, text) = hook(&home, &repo, &format!("{typed} {tip} refs/heads/x {zero}"));
        assert_eq!(code, Some(2), "{typed}: {text}");
    }
    let (code, text) = hook(&home, &repo, &format!("(delete) {zero} refs/heads/x {tip}"));
    assert_eq!(code, Some(0), "{text}");
    let (code, text) = hook(&home, &repo, "HEAD something else");
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("was not checked"), "{text}");
}

/// What `sb task archive` moved away, and the earlier revisions of a source, stay private.
#[test]
fn archived_dossier_text_is_still_found() {
    let home = temp("archived-home");
    let repo = temp("archived-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let title = "Renegotiate the hosting contract with the client";
    let decision = "The hosting contract moves to the cheaper provider in March";
    sb(&home, &repo, &["task", "add", title]);
    sb(&home, &repo, &["task", "done", "1"]);
    let dossier = fs::read_dir(home.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let task = fs::read_dir(dossier.join("tasks"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "md"))
        .unwrap();
    let text = fs::read_to_string(&task).unwrap();
    let old: Vec<&str> = text
        .lines()
        .map(|l| {
            if l.starts_with("updated: ") {
                "updated: 2020-01-01"
            } else {
                l
            }
        })
        .collect();
    fs::write(&task, old.join("\n") + "\n").unwrap();
    fs::write(
        dossier.join("decisions.md"),
        format!("# Decisions\n\n- 2020-01-01: {decision}\n"),
    )
    .unwrap();
    let (code, out) = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert_eq!(code, 0, "{out}");
    for (name, text) in [
        ("First draft of the hosting offer", "one"),
        ("Signed copy of the hosting offer", "two"),
    ] {
        let file = home.join("text.md");
        fs::write(&file, text).unwrap();
        let file = file.to_str().unwrap();
        let args = ["kb", "add", name, "--origin", "offer", "--text-file", file];
        let (code, out) = sb(&home, &repo, &args);
        assert_eq!(code, 0, "{out}");
    }
    fs::write(
        repo.join("README.md"),
        format!("{title}\n{decision}\nFirst draft of the hosting offer\n"),
    )
    .unwrap();
    let (code, report) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report.matches("dossier-text").count(), 3, "{report}");
}

/// Lines of 60 characters or more of the body of an open, a done and an archived task are
/// dossier text, in a file and in a commit message. What sb writes itself, the private rules and
/// the text of a source are not.
#[test]
fn lines_of_task_bodies_are_dossier_text() {
    let home = temp("bodies-home");
    let repo = temp("bodies-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let open = "The reseller of the northern region still owes us two instalments";
    let done = "Move the invoicing of the dental practice to the second account";
    let archived = "Ask the accountant why the March payroll was booked twice this year";
    let short = format!("{} {}", "\u{e9}".repeat(5), "x".repeat(53));
    assert_eq!((short.chars().count(), short.len()), (59, 64));
    // What sb writes into a body, and lines without a private word.
    let fixed = [
        "interrupted by the end of the terminal or session; changes are left in the worktree."
            .to_string(),
        "interrupted by the end of the terminal or session; no file changed.".to_string(),
        "<!-- a comment in a task body that is longer than sixty characters -->".to_string(),
        "=".repeat(70),
        format!("|{}", "------------------|".repeat(4)),
        format!("https://example.invalid/{}", "a".repeat(60)),
    ];
    let body = format!(
        "## Notes\n\n> - [ ] {open}\n{short}\n{}\n",
        fixed.join("\n")
    );
    for (title, body) in [
        ("Open one", body),
        ("Done one", format!("1st line\n* {done}")),
        ("Archived one", format!("### {archived}")),
    ] {
        let body = format!("--body={body}");
        let (code, out) = sb(&home, &repo, &["task", "add", title, &body]);
        assert_eq!(code, 0, "{out}");
    }
    sb(&home, &repo, &["task", "done", "2"]);
    sb(&home, &repo, &["task", "done", "3"]);
    let dossier = fs::read_dir(home.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let task = fs::read_dir(dossier.join("tasks"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.extension().is_some_and(|e| e == "md")
                && fs::read_to_string(p).unwrap().contains("Archived one")
        })
        .unwrap();
    let text = fs::read_to_string(&task).unwrap();
    let old: Vec<&str> = text
        .lines()
        .map(|l| {
            if l.starts_with("updated: ") {
                "updated: 2020-01-01"
            } else {
                l
            }
        })
        .collect();
    fs::write(&task, old.join("\n") + "\n").unwrap();
    let (code, out) = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert_eq!(code, 0, "{out}");
    assert!(!task.exists(), "{out}");

    let rule = "Never ship the build of the billing service on a Friday afternoon";
    fs::write(dossier.join("rules.md"), format!("- {rule}\n")).unwrap();
    let source = "The supplier agreed to a discount of twelve percent for the whole year";
    let file = home.join("text.md");
    fs::write(&file, source).unwrap();
    let file = file.to_str().unwrap();
    let args = ["kb", "add", "Call", "--origin", "call", "--text-file", file];
    let (code, out) = sb(&home, &repo, &args);
    assert_eq!(code, 0, "{out}");

    fs::write(
        repo.join("README.md"),
        format!("{short}\n{}\n{rule}\n{source}\n", fixed.join("\n")),
    )
    .unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let (code, report) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{report}");

    fs::write(
        repo.join("notes.md"),
        format!("{open}\n{done}\n{archived}\n"),
    )
    .unwrap();
    let (code, report) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report.matches("dossier-text").count(), 3, "{report}");
    // The excerpt stops at 60 characters of the dossier text.
    assert!(!report.contains(&archived.to_lowercase()), "{report}");

    fs::remove_file(repo.join("notes.md")).unwrap();
    for line in [open, done, archived] {
        git(&repo, &["commit", "-q", "--allow-empty", "-m", line]);
    }
    let (code, report) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(
        report.matches("<commit message>:1  dossier-text").count(),
        3,
        "{report}"
    );
}

/// `len` bytes of short lines of text.
fn lines_of(len: usize) -> Vec<u8> {
    b"plain text\n".iter().copied().cycle().take(len).collect()
}

const OVER_THE_LIMIT: usize = 2 * 1024 * 1024 + 1;

#[test]
fn check_names_the_text_files_too_large_for_the_working_scan() {
    let home = temp("large-home");
    let repo = temp("large-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::create_dir(repo.join("data")).unwrap();
    fs::write(repo.join("data/big.txt"), lines_of(OVER_THE_LIMIT)).unwrap();

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.starts_with("No findings in 0 files"), "{text}");
    assert!(
        text.contains(
            "Not checked in the working tree, over 2 MiB: data/big.txt. It is checked in the commit that adds or changes it.\n"
        ),
        "{text}"
    );

    // UTF-16 with its mark is text, although half of its bytes are NUL.
    let utf16: Vec<u8> = "\u{feff}"
        .encode_utf16()
        .chain("a\n".repeat(OVER_THE_LIMIT / 4 + 1).encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    assert!(utf16.len() > OVER_THE_LIMIT);
    fs::write(repo.join("wide.txt"), utf16).unwrap();
    // Binary by its name, by a NUL at the start, and UTF-32, which begins like UTF-16.
    fs::write(repo.join("photo.png"), lines_of(OVER_THE_LIMIT)).unwrap();
    let mut blob = lines_of(OVER_THE_LIMIT);
    blob[100] = 0;
    fs::write(repo.join("blob.dat"), &blob).unwrap();
    blob[..4].copy_from_slice(b"\xff\xfe\0\0");
    fs::write(repo.join("utf32.dat"), &blob).unwrap();

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains(
            "over 2 MiB: data/big.txt, wide.txt. They are checked in the commits that add or change them.\n"
        ),
        "{text}"
    );
    for name in ["photo.png", "blob.dat", "utf32.dat"] {
        assert!(!text.contains(name), "{text}");
    }
}

/// Keeps every program from reading `path` until it is dropped.
struct Locked {
    #[cfg(windows)]
    _held: fs::File,
    #[cfg(unix)]
    path: PathBuf,
}

impl Locked {
    fn new(path: &Path) -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            Self { _held }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
            Self { path: path.into() }
        }
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o644));
    }
}

#[test]
fn check_names_the_files_it_cannot_read() {
    let home = temp("unreadable-home");
    let repo = temp("unreadable-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    let small = repo.join("small.txt");
    fs::write(&small, "plain text\n").unwrap();
    fs::write(repo.join("large.txt"), lines_of(OVER_THE_LIMIT)).unwrap();
    fs::write(repo.join("gone.txt"), "deleted later\n").unwrap();
    let locks = [&small, &repo.join("large.txt")].map(|path| Locked::new(path));
    if fs::read(&small).is_ok() {
        return; // The superuser reads a file without permissions.
    }

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.starts_with("No findings in 1 files"), "{text}");
    assert!(
        text.ends_with(
            "Not checked in the working tree, cannot be read: large.txt, small.txt. They are checked in the commits that add or change them.\n"
        ),
        "{text}"
    );
    assert!(!text.contains("over 2 MiB"), "{text}");

    // Standard output stays a plain array with --json.
    let out = Command::new(env!("CARGO_BIN_EXE_sb"))
        .arg("--home")
        .arg(&home)
        .args(["check", "--json"])
        .current_dir(&repo)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[]");
    let notes = String::from_utf8_lossy(&out.stderr);
    assert!(
        notes.contains("cannot be read: large.txt, small.txt. "),
        "{notes}"
    );

    // An unchanged file was checked in its commit, and a deleted one has nothing to read.
    drop(locks);
    // Git reads a file again that is as recent as its index, and a locked one then counts as
    // changed: an older date keeps the result apart from the speed of the computer.
    let older = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    let file = fs::OpenOptions::new().write(true).open(&small).unwrap();
    file.set_modified(older).unwrap();
    drop(file);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "files"]);
    fs::remove_file(repo.join("gone.txt")).unwrap();
    git(&repo, &["status", "--porcelain"]);
    #[cfg(windows)]
    let _lock = Locked::new(&small);
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("cannot be read"), "{text}");
}

/// Whether `sb check`, run in `cwd`, names exactly these large files.
fn names_large(home: &Path, cwd: &Path, names: &str) {
    let (code, text) = sb(home, cwd, &["check"]);
    assert_eq!(code, 0, "{text}");
    if names.is_empty() {
        assert!(!text.contains("over 2 MiB"), "{text}");
    } else {
        assert!(text.contains(&format!("over 2 MiB: {names}. ")), "{text}");
    }
}

#[test]
fn check_names_only_the_large_files_that_changed_since_the_last_commit() {
    let home = temp("changed-home");
    let repo = temp("changed-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    sb(&home, &repo, &["init"]);
    let folder = repo.join("data");
    let sub = repo.join("sub");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&sub).unwrap();
    // A space, a quote and a letter outside ASCII, which Git quotes when it is not asked for NUL.
    let name = "data/città's log.txt";
    let big = repo.join(name);
    let content = lines_of(OVER_THE_LIMIT);
    let changed = lines_of(OVER_THE_LIMIT + 100);

    // No commit yet: untracked, then staged.
    fs::write(&big, &content).unwrap();
    names_large(&home, &repo, name);
    names_large(&home, &sub, name);
    git(&repo, &["add", "-A"]);
    names_large(&home, &repo, name);

    git(&repo, &["commit", "-q", "-m", "add"]);
    names_large(&home, &repo, "");
    names_large(&home, &sub, "");
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    let zero = "0".repeat(40);
    let line = format!("HEAD {tip} refs/heads/main {zero}");
    let (code, text) = hook(&home, &repo, &line);
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.contains("over 2 MiB"), "{text}");
    let json = Command::new(env!("CARGO_BIN_EXE_sb"))
        .arg("--home")
        .arg(&home)
        .args(["check", "--json"])
        .current_dir(&repo)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(json.status.code(), Some(0));
    let notes = String::from_utf8_lossy(&json.stderr);
    assert!(!notes.contains("over 2 MiB"), "{notes}");

    // The same content with another time is not a change.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let file = fs::File::options().write(true).open(&big).unwrap();
    file.set_modified(later).unwrap();
    drop(file);
    names_large(&home, &repo, "");

    fs::write(&big, &changed).unwrap();
    names_large(&home, &repo, name);
    names_large(&home, &sub, name);
    let (_, text) = hook(&home, &repo, &line);
    assert!(text.contains(name), "{text}");
    // Staged, while the working file is back to what the last commit holds.
    git(&repo, &["add", "-A"]);
    fs::write(&big, &content).unwrap();
    names_large(&home, &repo, name);
    git(&repo, &["reset", "-q", "--hard"]);
    names_large(&home, &repo, "");

    // Git that cannot tell what changed is an error, not a reason to say nothing.
    git(&repo, &["config", "status.showUntrackedFiles", "bogus"]);
    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("files left out changed"), "{text}");
    git(&repo, &["config", "--unset", "status.showUntrackedFiles"]);

    // A linked worktree has a HEAD and an index of its own.
    let tree = temp("changed-tree").join("tree");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            tree.to_str().unwrap(),
        ],
    );
    names_large(&home, &tree, "");
    fs::write(tree.join(name), &changed).unwrap();
    names_large(&home, &tree, name);
    names_large(&home, &repo, "");
    git(&tree, &["commit", "-q", "-a", "-m", "side"]);

    // A file in conflict.
    fs::write(&big, lines_of(OVER_THE_LIMIT + 200)).unwrap();
    git(&repo, &["commit", "-q", "-a", "-m", "main"]);
    let merge = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["merge", "side"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    names_large(&home, &repo, name);
    git(&repo, &["merge", "--abort"]);

    // Renamed, then deleted.
    git(&repo, &["mv", name, "data/moved.txt"]);
    names_large(&home, &repo, "data/moved.txt");
    git(&repo, &["commit", "-q", "-m", "move"]);
    names_large(&home, &repo, "");
    fs::remove_file(repo.join("data/moved.txt")).unwrap();
    names_large(&home, &repo, "");
}

#[test]
fn check_reads_a_file_of_exactly_the_size_limit() {
    let home = temp("limit-home");
    let repo = temp("limit-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    let addr = ["mario.rossi", "studio-legale.it"].join("@");
    let mut content = format!("call {addr}\n").into_bytes();
    let rest = 2 * 1024 * 1024 - content.len();
    content.extend(lines_of(rest));
    fs::write(repo.join("edge.txt"), content).unwrap();

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("edge.txt:1  email"), "{text}");
    assert!(!text.contains("Not checked"), "{text}");
}

#[test]
fn check_names_ten_large_files_and_counts_the_rest() {
    let home = temp("many-home");
    let repo = temp("many-repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    let content = lines_of(OVER_THE_LIMIT);
    for i in 1..=13 {
        fs::write(repo.join(format!("big{i:02}.txt")), &content).unwrap();
    }

    let (code, text) = sb(&home, &repo, &["check"]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("big09.txt, big10.txt and 3 more. They are"),
        "{text}"
    );
    assert!(!text.contains("big11.txt"), "{text}");

    // JSON: standard output stays the findings array, the note goes to standard error.
    let out = Command::new(env!("CARGO_BIN_EXE_sb"))
        .arg("--home")
        .arg(&home)
        .args(["check", "--json"])
        .current_dir(&repo)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed, serde_json::json!([]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("big10.txt and 3 more."), "{stderr}");
}
