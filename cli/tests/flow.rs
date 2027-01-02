//! End-to-end flow on a temporary home and a temporary Git repository.

mod profile;
mod support;
mod temp;

use clap::Parser;
use profile::{isolated, search_path};
use secondbrain::cli::{Cli, run};
use secondbrain::mcp;
use secondbrain::store::Home;
use serde_json::json;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn temp(name: &str) -> PathBuf {
    temp::folder("test", name)
}

fn git_repo(remote: &str) -> PathBuf {
    let p = temp("repo");
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&p)
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", remote]);
    p
}

/// Commands that read the client registrations: the dashboard (also without arguments), `doctor`
/// and `mcp`. `sb` and `sb_err` run them in a process of their own with an empty profile.
fn reads_registrations(args: &[&str]) -> bool {
    matches!(args.first(), None | Some(&("start" | "doctor" | "mcp")))
}

/// Whether the command succeeded, and everything it printed.
fn sb_process(home: &Path, cwd: &Path, args: &[&str]) -> (bool, String) {
    let output = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"))
        .current_dir(cwd)
        .arg("--home")
        .arg(home)
        .args(args)
        .output()
        .unwrap();
    let mut text = String::from_utf8(output.stdout).unwrap();
    text.push_str(&String::from_utf8(output.stderr).unwrap());
    (output.status.success(), text)
}

fn sb(home: &Path, cwd: &Path, args: &[&str]) -> String {
    if reads_registrations(args) {
        let (success, text) = sb_process(home, cwd, args);
        assert!(success, "sb {args:?}: {text}");
        return text;
    }
    let mut argv = vec!["sb", "--home", home.to_str().unwrap()];
    argv.extend_from_slice(args);
    run(Cli::try_parse_from(argv).unwrap(), cwd).unwrap()
}

/// The error clap reports for arguments it refuses before any command runs.
fn parse_err(args: &[&str]) -> String {
    let mut argv = vec!["sb"];
    argv.extend_from_slice(args);
    match Cli::try_parse_from(argv) {
        Ok(_) => panic!("{args:?} parsed"),
        Err(error) => error.to_string(),
    }
}

fn sb_err(home: &Path, cwd: &Path, args: &[&str]) -> String {
    if reads_registrations(args) {
        let (success, text) = sb_process(home, cwd, args);
        assert!(!success, "sb {args:?} succeeded: {text}");
        return text;
    }
    let mut argv = vec!["sb", "--home", home.to_str().unwrap()];
    argv.extend_from_slice(args);
    format!(
        "{:#}",
        run(Cli::try_parse_from(argv).unwrap(), cwd).unwrap_err()
    )
}

#[test]
fn an_acceptance_command_with_a_line_break_is_refused_when_it_is_set() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/owner/one-line.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    let two = "echo ok\nexit 1";
    let error = sb_err(&home, &repo, &["task", "add", "First", "--accept", two]);
    assert!(error.contains("more than one line"), "{error}");
    let accept = || {
        let task = sb(&home, &repo, &["task", "list", "--json"]);
        let tasks: serde_json::Value = serde_json::from_str(&task).unwrap();
        tasks
            .as_array()
            .unwrap()
            .first()
            .map(|t| t["accept"].clone())
    };
    assert_eq!(accept(), None, "no task was created");

    sb(
        &home,
        &repo,
        &["task", "add", "First", "--accept", "cargo test\r\n"],
    );
    assert_eq!(accept(), Some(json!("cargo test")));
    let error = sb_err(&home, &repo, &["task", "set", "1", "--accept", two]);
    assert!(error.contains("more than one line"), "{error}");
    assert_eq!(accept(), Some(json!("cargo test")), "the old one is kept");
}

#[test]
fn sb_color_controls_clap_help_and_parse_errors() {
    let run = |color: &str, arg: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_sb"))
            .arg(arg)
            .env("SB_COLOR", color)
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR_FORCE")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.code(), text)
    };
    let (code, text) = run("always", "--no-such-flag");
    assert_eq!(code, Some(2), "{text}");
    assert!(text.contains('\x1b'), "{text}");
    let (code, text) = run("never", "--no-such-flag");
    assert_eq!(code, Some(2), "{text}");
    assert!(
        text.contains("--no-such-flag") && !text.contains('\x1b'),
        "{text}"
    );
    let (code, text) = run("always", "--help");
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains('\x1b'), "{text}");
    let (_, text) = run("never", "--help");
    assert!(text.contains("Usage") && !text.contains('\x1b'), "{text}");
}

/// JSON, exports, completion scripts and texts to save hold no color codes, whatever `SB_COLOR`
/// says.
#[test]
fn output_for_programs_is_never_colored() {
    let home = temp("plain-home");
    let repo = git_repo("https://example.invalid/owner/plain.git");
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Ship ready blocked"]);
    sb(&home, &repo, &["skill", "update"]);

    // One profile for every call: `mcp config` prints its path.
    let profile = temp("profile");
    let piped = |color: &str, args: &[&str]| {
        let output = isolated(env!("CARGO_BIN_EXE_sb"), &profile)
            .current_dir(&repo)
            .env("SB_COLOR", color)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let plain = |args: &[&str], code: i32| {
        let always = piped("always", args);
        assert_eq!(always, piped("never", args), "{args:?}");
        assert_eq!(always.0, Some(code), "{args:?}: {}", always.1);
        assert!(!always.1.contains('\x1b'), "{args:?}: {:?}", always.1);
        if args.contains(&"--json") || args.contains(&"json") {
            serde_json::from_str::<serde_json::Value>(&always.1)
                .unwrap_or_else(|e| panic!("{args:?}: {e}: {:?}", always.1));
        }
    };
    for args in [
        &["check", "--json"][..],
        &["prepare", "--json"],
        &["task", "list", "--json"],
        &["task", "ready", "--json"],
        &["kb", "list", "--json"],
        &["export"],
        &["export", "--format", "markdown"],
        &["export", "--format", "json"],
        &["export", "--all"],
        &["export", "--all", "--format", "json"],
        &["completions", "bash"],
        &["completions", "zsh"],
        &["completions", "fish"],
        &["completions", "powershell"],
        &["completions", "elvish"],
        &["skill", "show", "rust-checks"],
        &["rules", "show"],
        &["mcp", "config", "--client", "codex"],
    ] {
        plain(args, 0);
    }
    // With findings, `check` returns its JSON beside exit code 2.
    let secret = pieces(&["AKIA", "IOSFODNN7", "EXAMPLE"]);
    fs::write(repo.join("settings.txt"), format!("key = {secret}\n")).unwrap();
    git(&["add", "settings.txt"]);
    git(&["commit", "-qm", "settings"]);
    plain(&["check", "--json"], 2);

    for args in [&["task", "list"][..], &["check"], &["context"]] {
        let text = piped("always", args).1;
        assert!(text.contains('\x1b'), "{args:?}: {text:?}");
    }
}

/// Only a terminal gets control characters in a visible form.
#[test]
fn piped_output_keeps_control_characters() {
    let home = temp("raw-home");
    let repo = git_repo("https://example.invalid/owner/raw.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let title = "Raw \x1b]0;t\x07 \u{9b}2J \u{202e}end";
    let added = sb(&home, &repo, &["task", "add", &format!("{title} ready")]);
    assert!(added.contains(title), "{added:?}");

    let piped = |color: &str, args: &[&str]| {
        let output = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"))
            .current_dir(&repo)
            .env("SB_COLOR", color)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let list = ["task", "list"];
    assert_eq!(piped("never", &list).0, sb(&home, &repo, &list));
    let painted = piped("always", &list).0;
    assert!(
        painted.contains(title) && painted.contains("\x1b[32mready"),
        "{painted:?}"
    );
    let (_, error) = piped("never", &["skill", "show", "no\x07ne"]);
    assert!(error.contains("no\x07ne"), "{error:?}");
}

/// Runs `program args` under the system `script` command, so that its standard output and error
/// are a pseudo-terminal, and returns what `script` passes on. That ends lines with CRLF and can
/// hold characters `script` adds itself. BSD `script` takes the program and its arguments,
/// util-linux takes one shell command line.
#[cfg(unix)]
fn in_terminal(mut script: Command, program: &str, args: &[&str]) -> String {
    if cfg!(target_os = "linux") {
        let quoted = |arg: &&str| format!("'{}'", arg.replace('\'', r"'\''"));
        let line = std::iter::once(&program)
            .chain(args)
            .map(quoted)
            .collect::<Vec<_>>()
            .join(" ");
        script
            .env("SHELL", "/bin/sh")
            .args(["-qec", &line, "/dev/null"]);
    } else {
        script.args(["-q", "/dev/null", program]).args(args);
    }
    let output = script
        .env("TERM", "xterm")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("this test needs the system `script` command: {e}"));
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The visible forms show that `sb` saw a terminal: a pipe keeps the raw text.
#[cfg(unix)]
#[test]
fn terminal_output_shows_control_characters() {
    let home = temp("tty-home");
    let repo = git_repo("https://example.invalid/owner/tty.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let title = "Raw \x1b]0;t\x07 \u{9b}2J \u{202e}end";
    sb(&home, &repo, &["task", "add", &format!("{title} ready")]);
    let visible = r"Raw \x1b]0;t\x07 \u{9b}2J \u{202e}end";

    let terminal = |color: &str, args: &[&str]| {
        let mut script = isolated("script", &temp("profile"));
        script.current_dir(&repo).env("SB_COLOR", color);
        let mut argv = vec!["--home", home.to_str().unwrap()];
        argv.extend_from_slice(args);
        in_terminal(script, env!("CARGO_BIN_EXE_sb"), &argv)
    };
    let raw = ["\x1b]0;t", "\u{9b}", "\u{202e}"];

    let list = terminal("never", &["task", "list"]);
    assert!(list.contains(&format!("{visible} ready")), "{list:?}");
    assert!(!raw.iter().any(|r| list.contains(r)), "{list:?}");

    let error = terminal("never", &["skill", "show", "no\x07ne"]);
    assert!(error.contains(r"no\x07ne"), "{error:?}");
    assert!(!error.contains("no\x07ne"), "{error:?}");

    let refused = terminal("never", &["task", "show", "x\u{9b}2J"]);
    assert!(refused.contains(r"x\u{9b}2J"), "{refused:?}");
    assert!(!refused.contains('\u{9b}'), "{refused:?}");

    // Cleaned before it is colored: the codes of sb stay, those of the title do not.
    let painted = terminal("always", &["task", "list"]);
    assert!(
        painted.contains(visible) && painted.contains("\x1b[32mready"),
        "{painted:?}"
    );
    assert!(!raw.iter().any(|r| painted.contains(r)), "{painted:?}");
}

fn confirm_task(home: &Path, repo: &Path, id: u32) {
    let store = Home {
        root: home.to_path_buf(),
    };
    let dossier = store.resolve_repo(None, repo).unwrap();
    support::confirm(&store, &dossier, id);
}

#[test]
fn session_recovery_keeps_observed_edits_and_tasks_without_saved_context() {
    let home = temp("checkpoint-home");
    let repo = git_repo("https://example.invalid/acme/checkpoints.git");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::write(repo.join("tracked.txt"), "base\n").unwrap();
    fs::write(repo.join(".gitignore"), "ignored.bin\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "Fixture base"]);
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Finish the fixture"]);
    confirm_task(&home, &repo, 1);
    sb(
        &home,
        &repo,
        &["task", "claim", "1", "--by", "fixture session"],
    );

    fs::write(repo.join("tracked.txt"), "staged change\n").unwrap();
    git(&["add", "tracked.txt"]);
    fs::write(repo.join("tracked.txt"), "observed first edit\n").unwrap();
    fs::write(repo.join("new data.bin"), [0, 3, 0, 4]).unwrap();
    fs::write(repo.join("a second new file.txt"), "also observed\n").unwrap();
    fs::write(repo.join("-"), "literal dash\n").unwrap();
    fs::write(repo.join("ignored.bin"), [7, 0]).unwrap();
    let first = sb(&home, &repo, &["context"]);
    assert!(
        first.contains("claimed by fixture session") && first.contains("MM tracked.txt"),
        "{first}"
    );
    assert!(
        first.contains("new data.bin") && !first.contains("ignored.bin"),
        "{first}"
    );
    assert!(!first.contains("observed first edit"), "{first}");

    let store = Home::resolve(Some(&home)).unwrap();
    let d = store
        .find("example.invalid/acme/checkpoints")
        .unwrap()
        .unwrap();
    let history = d.dir.join("runs/checkpoints");
    let snapshots = || {
        let mut dirs: Vec<_> = fs::read_dir(&history)
            .unwrap()
            .map(Result::unwrap)
            .map(|entry| entry.path())
            .filter(|path| path.join("state.json").is_file())
            .collect();
        dirs.sort();
        dirs
    };
    let observed = snapshots();
    assert_eq!(sb(&home, &repo, &["context"]), first);
    assert_eq!(snapshots(), observed);
    let first_edit = observed.last().unwrap().clone();
    fs::write(repo.join("tracked.txt"), "observed second edit\n").unwrap();
    let done = sb(&home, &repo, &["task", "done", "1"]);
    assert!(!done.contains("Checkpoint unavailable"), "{done}");
    let second_edit = snapshots().pop().unwrap();
    assert_ne!(first_edit, second_edit);
    assert!(
        fs::read_to_string(first_edit.join("unstaged.patch"))
            .unwrap()
            .contains("+observed first edit")
    );
    assert!(
        fs::read_to_string(second_edit.join("unstaged.patch"))
            .unwrap()
            .contains("+observed second edit")
    );
    assert!(
        fs::read_to_string(second_edit.join("state.json"))
            .unwrap()
            .contains("\"done\"")
    );

    git(&[
        "stash",
        "push",
        "--include-untracked",
        "-m",
        "fixture interruption",
    ]);
    let stashed = sb(&home, &repo, &["context"]);
    assert!(stashed.contains("fixture interruption"), "{stashed}");
    assert!(!stashed.contains("Checkpoint unavailable"), "{stashed}");
    let stash_id = git(&["rev-parse", "stash@{0}"]);
    let stash_patch = history
        .join("stashes")
        .join(format!("{}.patch", stash_id.trim()));
    assert!(
        fs::read_to_string(&stash_patch)
            .unwrap()
            .contains("+observed second edit")
    );
    git(&["stash", "drop"]);
    git(&["switch", "-qc", "restarted"]);
    let outside = temp("checkpoint-mcp");
    let response = mcp::handle(
        &store,
        &outside,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "get_context", "arguments": {"repo": "example.invalid/acme/checkpoints"}}
        }),
    ).unwrap();
    let resumed = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        resumed.contains("restarted")
            && resumed.contains("#1 done")
            && resumed.contains("local checkpoint(s)"),
        "{resumed}"
    );
    assert!(
        resumed.contains("0 changed path(s)") && d.context().unwrap().trim().is_empty(),
        "{resumed}"
    );
    assert!(stash_patch.is_file());

    let apply = |name: &str, staged: bool| {
        let file = second_edit.join(name);
        let mut args = vec!["apply"];
        if staged {
            args.push("--index");
        }
        args.push(file.to_str().unwrap());
        git(&args);
    };
    apply("staged.patch", true);
    apply("unstaged.patch", false);
    apply("untracked.patch", false);
    assert_eq!(git(&["show", ":tracked.txt"]), "staged change\n");
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).unwrap(),
        "observed second edit\n"
    );
    assert_eq!(fs::read(repo.join("new data.bin")).unwrap(), [0, 3, 0, 4]);
    assert_eq!(
        fs::read_to_string(repo.join("-")).unwrap(),
        "literal dash\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("a second new file.txt")).unwrap(),
        "also observed\n"
    );
    let check = Command::new("git")
        .current_dir(&home)
        .args(["check-ignore", "--"])
        .arg(stash_patch.strip_prefix(&home).unwrap())
        .output()
        .unwrap();
    assert!(check.status.success());
    let export = sb(&home, &repo, &["export", "--format", "json"]);
    assert!(!export.contains("observed second edit") && !export.contains("checkpoints/stashes"));
}

#[test]
fn checkpoints_work_when_the_data_folder_is_ignored_inside_the_checkout() {
    let repo = git_repo("https://example.invalid/acme/inside.git");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::write(repo.join(".gitignore"), "/repo_data/\n").unwrap();
    fs::write(repo.join("tracked.txt"), "base\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "Fixture base"]);
    let home = repo.join("repo_data");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    fs::write(repo.join("tracked.txt"), "edited\n").unwrap();

    let context = sb(&home, &repo, &["context"]);
    assert!(!context.contains("Checkpoint unavailable"), "{context}");
    assert!(context.contains("local checkpoint(s)"), "{context}");
    let store = Home::resolve(Some(&home)).unwrap();
    let d = store.find("example.invalid/acme/inside").unwrap().unwrap();
    let saved: Vec<_> = fs::read_dir(d.dir.join("runs/checkpoints"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("state.json").is_file())
        .collect();
    assert_eq!(saved.len(), 1);
    let unstaged = fs::read_to_string(saved[0].join("unstaged.patch")).unwrap();
    assert!(unstaged.contains("+edited"), "{unstaged}");
    let untracked = fs::read_to_string(saved[0].join("untracked.patch")).unwrap();
    assert!(untracked.is_empty(), "{untracked}");
    assert_eq!(git(&["status", "--porcelain"]).trim(), "M tracked.txt");
    assert_eq!(sb(&home, &repo, &["context"]), context);

    // Without the ignore rule the dossier would land in its own patches: still refused.
    fs::write(repo.join(".gitignore"), "").unwrap();
    let refused = sb(&home, &repo, &["context"]);
    assert!(
        refused.contains("Checkpoint unavailable")
            && refused.contains("inside the checkout and not ignored by Git"),
        "{refused}"
    );
}

#[test]
fn session_recovery_handles_unborn_and_detached_worktrees_and_partial_captures() {
    let home = temp("checkpoint-worktrees-home");
    let repo = git_repo("https://example.invalid/acme/worktrees.git");
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    fs::write(repo.join("before-first-commit.txt"), "first draft\n").unwrap();
    let start = sb(&home, &repo, &["start"]);
    assert!(
        start.contains("Checkpoint:") && !start.contains("Checkpoint: unavailable"),
        "{start}"
    );
    let unborn = sb(&home, &repo, &["context"]);
    assert!(
        unborn.contains("(unborn)") && unborn.contains("before-first-commit.txt"),
        "{unborn}"
    );

    let store = Home::resolve(Some(&home)).unwrap();
    let d = store
        .find("example.invalid/acme/worktrees")
        .unwrap()
        .unwrap();
    let pending = d.dir.join("runs/checkpoints/.pending-interrupted");
    fs::create_dir(&pending).unwrap();
    fs::write(pending.join("state.json"), "{").unwrap();

    run_git(&["config", "user.name", "Fixture"]);
    run_git(&["config", "user.email", "fixture@example.invalid"]);
    run_git(&["add", "before-first-commit.txt"]);
    run_git(&["commit", "-qm", "Initial fixture"]);
    let sibling = temp("checkpoint-worktrees-detached");
    run_git(&[
        "worktree",
        "add",
        "--detach",
        sibling.to_str().unwrap(),
        "HEAD",
    ]);
    fs::write(sibling.join("detached-draft.txt"), "separate draft\n").unwrap();
    let ctx = sb(&home, &repo, &["context"]);
    assert!(
        ctx.contains("(detached HEAD)") && ctx.contains("detached-draft.txt"),
        "{ctx}"
    );
    assert!(
        !ctx.contains(".pending-interrupted") && !ctx.contains("Checkpoint unavailable"),
        "{ctx}"
    );
    assert!(d.context().unwrap().trim().is_empty());
}

#[test]
fn init_add_tasks_context_unlink() {
    let home = temp("home");
    let repo = git_repo("git@github.com:Owner/Demo.git");
    fs::write(repo.join("AGENTS.md"), "# Demo\n\nOwn rules.\n").unwrap();

    assert!(sb_err(&home, &repo, &["task", "list"]).contains("sb init"));
    assert!(sb(&home, &repo, &["init"]).contains("SecondBrain is ready"));
    assert!(sb_err(&home, &repo, &["context"]).contains("sb add"));

    let added = sb(&home, &repo, &["add"]);
    assert!(added.contains("Added github.com/owner/demo"), "{added}");
    let agents = fs::read_to_string(repo.join("AGENTS.md")).unwrap();
    assert!(agents.starts_with("# Demo\n\nOwn rules.\n\n<!-- secondbrain:begin -->"));
    assert!(agents.contains("include the full result in the first reply after execution"));
    assert_eq!(
        fs::read_to_string(repo.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("GEMINI.md")).unwrap(),
        "@AGENTS.md\n"
    );
    assert!(sb(&home, &repo, &["add"]).contains("Already added"));

    assert!(
        sb(&home, &repo, &["task", "add", "Write docs", "-p", "2"])
            .contains("#1 todo P2 Write docs")
    );
    sb(
        &home,
        &repo,
        &[
            "task",
            "add",
            "Ask the client",
            "--needs-user",
            "--body",
            "Call them.",
        ],
    );
    confirm_task(&home, &repo, 2);
    sb(&home, &repo, &["task", "set", "2", "--status", "doing"]);
    sb(&home, &repo, &["task", "set", "2", "--needs-user", "true"]);
    let list = sb(&home, &repo, &["task", "list"]);
    assert_eq!(
        list,
        "#2  doing      Ask the client · needs input\n#1  todo   P2  Write docs\n"
    );
    assert!(sb(&home, &repo, &["task", "show", "2"]).contains("Call them."));
    sb(&home, &repo, &["task", "done", "1"]);
    assert!(!sb(&home, &repo, &["task", "list"]).contains("Write docs"));
    assert!(sb(&home, &repo, &["task", "list", "--all"]).contains("#1  done   P2  Write docs"));

    sb(&home, &repo, &["decide", "Use SQLite for local storage"]);
    let ctx = sb(&home, &repo, &["context"]);
    assert!(ctx.starts_with("# github.com/owner/demo"));
    assert!(ctx.contains("Use SQLite") && ctx.contains("## Open tasks (1)"));
    assert!(sb(&home, &repo, &["search", "sqlite"]).contains("decision"));
    assert!(sb(&home, &home, &["task", "--repo", "demo", "list"]).contains("Ask the client"));

    let unlinked = sb(&home, &repo, &["unlink"]);
    assert!(unlinked.contains("Unlinked"));
    assert_eq!(
        fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "# Demo\n\nOwn rules.\n"
    );
    assert!(!repo.join("CLAUDE.md").exists());
}

#[test]
fn tasks_of_another_repository_are_refused_inside_a_checkout() {
    let home = temp("scope-home");
    let one = git_repo("https://github.com/owner/one.git");
    let two = git_repo("https://github.com/owner/two.git");
    sb(&home, &one, &["init"]);
    sb(&home, &one, &["add", "--no-files"]);
    sb(&home, &two, &["add", "--no-files"]);
    sb(&home, &two, &["task", "add", "Two's own task"]);

    // From the checkout of one, tasks of two can be neither read nor changed.
    for args in [
        &["task", "add", "Filed in the wrong place", "--repo", "two"][..],
        &["task", "list", "--repo", "two"],
        &["task", "done", "1", "--repo", "github.com/owner/two"],
        &["prepare", "--repo", "two"],
        &["orchestrate", "--repo", "two"],
    ] {
        let err = sb_err(&home, &one, args);
        assert!(
            err.contains("cannot be changed from the checkout of github.com/owner/one"),
            "{args:?}: {err}"
        );
    }
    let path = two.to_str().unwrap();
    assert!(sb_err(&home, &one, &["task", "list", "--repo", path]).contains("cannot be changed"));
    // Naming the checkout's own repository still works.
    assert!(sb(&home, &one, &["task", "add", "Mine", "--repo", "one"]).contains("Mine"));
    assert!(sb(&home, &two, &["task", "list"]).contains("Two's own task"));
    assert!(!sb(&home, &two, &["task", "list"]).contains("wrong place"));

    // Outside any checkout, --repo chooses as before.
    assert!(sb(&home, &home, &["task", "list", "--repo", "two"]).contains("Two's own task"));

    // MCP: the server inside one refuses task tools for two; elsewhere `repo` decides.
    let store = Home::resolve(Some(&home)).unwrap();
    let tool = |cwd: &Path, name: &str, args: serde_json::Value| {
        let r = mcp::handle(
            &store,
            cwd,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
        )
        .unwrap();
        (
            r["result"]["isError"].as_bool().unwrap(),
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    };
    for (name, args) in [
        ("add_task", json!({"repo": "two", "title": "Wrong place"})),
        ("list_tasks", json!({"repo": "two"})),
        (
            "update_task",
            json!({"repo": "two", "id": 1, "status": "done"}),
        ),
        ("claim_task", json!({"repo": "two", "id": 1, "by": "agent"})),
        ("prepare_queue", json!({"repo": "two"})),
    ] {
        let (error, text) = tool(&one, name, args);
        assert!(
            error && text.contains("cannot be changed"),
            "{name}: {text}"
        );
    }
    let (error, text) = tool(&home, "list_tasks", json!({"repo": "two"}));
    assert!(!error && text.contains("Two's own task"), "{text}");
}

#[test]
fn tasks_are_refused_when_git_cannot_name_the_checkout() {
    let home = temp("scope-broken-home");
    let one = git_repo("https://github.com/owner/one.git");
    let two = git_repo("https://github.com/owner/two.git");
    sb(&home, &one, &["init"]);
    sb(&home, &one, &["add", "--no-files"]);
    sb(&home, &two, &["add", "--no-files"]);
    let outside = temp("outside");
    fs::create_dir_all(&outside).unwrap();
    let config = temp("broken-git");
    fs::create_dir_all(&config).unwrap();
    let broken = config.join("gitconfig");
    fs::write(&broken, "[broken\n").unwrap();
    let add = |cwd: &Path, git_config: Option<&Path>| {
        let mut command = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"));
        if let Some(file) = git_config {
            command.env("GIT_CONFIG_GLOBAL", file);
        }
        let output = command
            .current_dir(cwd)
            .arg("--home")
            .arg(&home)
            .args(["task", "add", "Filed", "--repo", "github.com/owner/two"])
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // Inside the checkout of one and outside any repository alike.
    for cwd in [&one, &outside] {
        let (success, err) = add(cwd, Some(&broken));
        assert!(!success, "{err}");
        assert!(
            err.contains("could not determine the checkout of the current folder")
                && err.contains("bad config"),
            "{err}"
        );
    }
    assert!(!sb(&home, &two, &["task", "list"]).contains("Filed"));

    // With a working Git, a folder outside any repository may name one.
    let (success, err) = add(&outside, None);
    assert!(success, "{err}");
    assert!(sb(&home, &two, &["task", "list"]).contains("Filed"));
}

/// `sb` in a process whose global Git configuration is broken, so that Git answers nothing.
fn sb_without_git(home: &Path, cwd: &Path, args: &[&str]) -> (bool, String) {
    let broken = temp("broken-git").join("gitconfig");
    fs::write(&broken, "[broken\n").unwrap();
    let output = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"))
        .env("GIT_CONFIG_GLOBAL", &broken)
        .current_dir(cwd)
        .arg("--home")
        .arg(home)
        .args(args)
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text)
}

#[test]
fn exports_are_refused_when_git_cannot_say_where_they_land() {
    let home = temp("export-broken-home");
    let repo = git_repo("https://github.com/owner/exported.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let outside = temp("outside");
    let name = "github.com/owner/exported";
    let exports = |target: &Path| {
        let file = |name: &str| target.join(name).to_str().unwrap().to_string();
        [
            vec!["export", "--out"],
            vec!["export", "--format", "sqlite", "--out"],
            vec!["kb", "export", "--out"],
        ]
        .into_iter()
        .zip([file("dossier.md"), file("dossier.sbkb"), file("sources")])
        .collect::<Vec<_>>()
    };

    for target in [&repo, &outside] {
        for (mut args, file) in exports(target) {
            args.extend([file.as_str(), "--repo", name]);
            let (success, text) = sb_without_git(&home, &outside, &args);
            assert!(!success, "{args:?}: {text}");
            assert!(
                text.contains("could not determine whether") && text.contains("bad config"),
                "{args:?}: {text}"
            );
            assert!(!Path::new(&file).exists(), "{args:?}");
        }
    }

    // The data folder needs no answer from Git.
    let own = home.join("dossier.md");
    let args = ["export", "--out", own.to_str().unwrap(), "--repo", name];
    let (success, text) = sb_without_git(&home, &outside, &args);
    assert!(success && own.is_file(), "{text}");

    // With a working Git, a folder outside any repository is accepted as before, also in the
    // verbatim form of Windows, which Git does not read.
    let mut file = outside.join("dossier.md").to_str().unwrap().to_string();
    if cfg!(windows) {
        file.insert_str(0, r"\\?\");
    }
    sb(&home, &outside, &["export", "--out", &file, "--repo", name]);
    assert!(outside.join("dossier.md").is_file());
}

#[test]
fn add_installs_the_pre_push_hook_and_doctor_restores_it() {
    let home = temp("hook-home");
    let repo = git_repo("https://github.com/owner/hooked.git");
    sb(&home, &repo, &["init"]);
    let added = sb(&home, &repo, &["add", "--no-files"]);
    assert!(added.contains("Installed the pre-push hook"), "{added}");
    let hook = repo.join(".git/hooks/pre-push");
    assert!(
        fs::read_to_string(&hook)
            .unwrap()
            .contains("sb check --hook")
    );

    fs::remove_file(&hook).unwrap();
    let report = sb_err(&home, &repo, &["doctor"]);
    assert!(
        report.contains("no pre-push hook running `sb check`"),
        "{report}"
    );
    let fixed = sb(&home, &repo, &["doctor", "--fix"]);
    assert!(
        fixed.contains("no pre-push hook running `sb check`"),
        "{fixed}"
    );
    assert!(
        fs::read_to_string(&hook)
            .unwrap()
            .contains("sb check --hook")
    );
}

#[test]
fn a_hook_folder_outside_the_repository_is_only_reported() {
    // A core.hooksPath outside the repository (here set locally, as a global one would be) is a
    // folder other repositories may share: only an explicit --install-hook writes it.
    let home = temp("shared-hook-home");
    let shared = temp("shared-hooks");
    fs::create_dir_all(&shared).unwrap();
    let repo = git_repo("https://github.com/owner/shared-hook.git");
    let status = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["config", "core.hooksPath"])
        .arg(&shared)
        .status()
        .unwrap();
    assert!(status.success());
    let hook = shared.join("pre-push");
    sb(&home, &repo, &["init"]);
    let added = sb(&home, &repo, &["add", "--no-files"]);
    assert!(
        added.contains("Pre-push hook not installed")
            && added.contains("may serve other repositories"),
        "{added}"
    );
    assert!(!hook.exists());
    let fixed = sb_err(&home, &repo, &["doctor", "--fix"]);
    assert!(fixed.contains("may serve other repositories"), "{fixed}");
    assert!(!hook.exists() && !repo.join(".git/hooks/pre-push").exists());

    let installed = sb(&home, &repo, &["check", "--install-hook"]);
    assert!(
        installed.contains("Installed the pre-push hook"),
        "{installed}"
    );
    assert!(
        fs::read_to_string(&hook)
            .unwrap()
            .contains("sb check --hook")
    );
    let report = sb(&home, &repo, &["doctor"]);
    assert!(!report.contains("may serve other repositories"), "{report}");
}

#[test]
fn unreadable_dossier_text_is_reported_by_context_and_export() {
    let home = temp("invalid-context");
    let repo = git_repo("https://example.invalid/audit/context.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let dossier = Home::resolve(Some(&home))
        .unwrap()
        .resolve_repo(None, &repo)
        .unwrap();
    let context = dossier.dir.join("context.md");
    fs::write(&context, [0xff, 0xfe, b'A', 0]).unwrap();

    for args in [
        &["context"][..],
        &["export", "--format", "json"],
        &["export", "--format", "md"],
    ] {
        let error = sb_err(&home, &repo, args);
        assert!(
            error.contains("context.md") && error.contains("valid UTF-8"),
            "{error}"
        );
    }

    fs::remove_file(context).unwrap();
    assert!(sb(&home, &repo, &["context"]).contains("(empty:"));
    fs::write(dossier.dir.join("rules.md"), [0xff, 0xfe, b'A', 0]).unwrap();
    let error = sb_err(&home, &repo, &["export", "--format", "json"]);
    assert!(
        error.contains("rules.md") && error.contains("valid UTF-8"),
        "{error}"
    );
}

#[test]
fn archive_moves_old_done_tasks_and_decisions_and_stays_searchable() {
    let home = temp("home");
    let repo = git_repo("git@github.com:Owner/Demo.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    sb(&home, &repo, &["task", "add", "Old chore"]);
    sb(&home, &repo, &["task", "add", "Old base"]);
    sb(
        &home,
        &repo,
        &["task", "add", "Needs the base", "--blocked-by", "2"],
    );
    sb(&home, &repo, &["task", "add", "Fresh chore"]);
    for id in ["1", "2", "4"] {
        sb(&home, &repo, &["task", "done", id]);
    }
    sb(&home, &repo, &["decide", "Recent choice"]);

    let dossier = fs::read_dir(home.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for entry in fs::read_dir(dossier.join("tasks")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        if name.starts_with("0001") || name.starts_with("0002") {
            let text = fs::read_to_string(&path).unwrap();
            let old: Vec<String> = text
                .lines()
                .map(|l| {
                    if l.starts_with("updated: ") {
                        "updated: 2020-01-01".to_string()
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            fs::write(&path, old.join("\n") + "\n").unwrap();
        }
    }
    let mut decisions = fs::read_to_string(dossier.join("decisions.md")).unwrap();
    decisions.push_str("- 2020-02-02: Use the zebra protocol\n");
    fs::write(dossier.join("decisions.md"), decisions).unwrap();

    let out = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(
        out.contains("Archived 1 done task(s) and 1 decision(s)"),
        "{out}"
    );
    assert!(
        out.contains("Old chore") && out.contains("Kept 1 done task(s)"),
        "{out}"
    );

    let list = sb(&home, &repo, &["task", "list", "--all"]);
    assert!(!list.contains("Old chore"), "{list}");
    assert!(
        list.contains("Old base") && list.contains("Fresh chore"),
        "{list}"
    );
    assert_eq!(
        fs::read_dir(dossier.join("tasks-archive")).unwrap().count(),
        1
    );

    let kept = fs::read_to_string(dossier.join("decisions.md")).unwrap();
    assert!(
        kept.contains("Recent choice") && !kept.contains("zebra"),
        "{kept}"
    );
    assert!(
        kept.contains("Archived decisions: 1 in decisions-archive.md"),
        "{kept}"
    );
    let archived = fs::read_to_string(dossier.join("decisions-archive.md")).unwrap();
    assert!(
        archived.contains("- 2020-02-02: Use the zebra protocol"),
        "{archived}"
    );

    assert!(sb(&home, &repo, &["search", "zebra"]).contains("zebra"));
    assert!(sb(&home, &repo, &["search", "chore"]).contains("Old chore"));
    assert!(sb(&home, &repo, &["task", "add", "Next"]).contains("#5"));

    let again = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(
        again.contains("Archived 0 done task(s) and 0 decision(s)"),
        "{again}"
    );
    assert!(
        fs::read_to_string(dossier.join("decisions.md"))
            .unwrap()
            .contains("Recent choice")
    );
}

#[test]
fn export_says_how_many_archived_items_it_left_out() {
    let home = temp("export-note");
    let repo = git_repo("https://example.invalid/acme/export-note.git");
    let other = git_repo("https://example.invalid/acme/export-note-other.git");
    let files = temp("export-note-out");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &other, &["add", "--no-files"]);
    for checkout in [&repo, &other] {
        sb(&home, checkout, &["task", "add", "Old chore"]);
        sb(&home, checkout, &["task", "done", "1"]);
    }
    sb(&home, &repo, &["task", "add", "Open chore"]);

    // What the program writes to stdout and to stderr, which `sb` returns as one text.
    let streams = |args: &[&str]| {
        let output = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"))
            .current_dir(&repo)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "sb {args:?}: {output:?}");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let file = |name: &str| files.join(name).to_str().unwrap().to_string();

    // Nothing archived: no note anywhere.
    let (_, err) = streams(&["export", "--format", "json"]);
    assert_eq!(err, "");
    for (format, name) in [("md", "before.md"), ("sqlite", "before.sbkb")] {
        let (out, err) = streams(&["export", "--format", format, "--out", &file(name)]);
        assert!(!out.contains("Left out") && err.is_empty(), "{out}{err}");
    }

    let home_handle = Home::resolve(Some(&home)).unwrap();
    for checkout in [&repo, &other] {
        let d = home_handle.resolve_repo(None, checkout).unwrap();
        for (path, task) in d.task_files().unwrap() {
            if !task.is_open() {
                let text = fs::read_to_string(&path).unwrap();
                let old = text.replace(&task.updated, "2020-01-01");
                fs::write(&path, old).unwrap();
            }
        }
        fs::write(
            d.dir.join("decisions.md"),
            "# Decisions\n\n- 2020-02-02: Old choice\n",
        )
        .unwrap();
        sb(&home, checkout, &["task", "archive", "--older-than", "30"]);
    }

    let note = "Left out 1 archived task(s) and 1 archived decision(s).\n";
    for format in ["md", "json"] {
        let args = ["export", "--format", format];
        let (out, err) = streams(&args);
        assert_eq!(err, note);
        assert_eq!(out, sb(&home, &repo, &args));
        assert!(!out.contains("Left out"), "{out}");
        if format == "json" {
            serde_json::from_str::<serde_json::Value>(&out).unwrap();
        }
    }

    for (format, name) in [("json", "after.json"), ("sqlite", "after.sbkb")] {
        let (out, err) = streams(&["export", "--format", format, "--out", &file(name)]);
        assert!(out.starts_with("Wrote ") && out.ends_with(note), "{out}");
        assert_eq!(err, "");
    }

    let (out, err) = streams(&["export", "--all"]);
    assert_eq!(
        err,
        "Left out 2 archived task(s) and 2 archived decision(s).\n"
    );
    assert!(!out.contains("Left out"), "{out}");

    // An archive that cannot be read is reported, and the export still succeeds.
    let args = ["export", "--format", "json"];
    let (before, _) = streams(&args);
    let d = home_handle.resolve_repo(None, &repo).unwrap();
    fs::write(d.dir.join("decisions-archive.md"), [0xff, 0xfe, 0xff]).unwrap();
    let (out, err) = streams(&args);
    assert_eq!(out, before);
    assert!(err.contains("could not be counted"), "{err}");
}

#[test]
fn start_menus_and_command_list_run_in_the_binary() {
    // In-process tests run on large test-thread stacks; the binary must not overflow its own.
    let directory = temp("start-menus-binary");
    for args in [
        &["start", "help"][..],
        &["start", "work", "task", "add"],
        &["commands"],
    ] {
        let output = isolated(env!("CARGO_BIN_EXE_sb"), &directory)
            .current_dir(&directory)
            .args(["--home", "missing-home"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn generated_mcp_config_resolves_a_relative_home_for_the_client() {
    let directory = temp("relative-mcp-home");
    let output = Command::new(env!("CARGO_BIN_EXE_sb"))
        .current_dir(&directory)
        .args([
            "--home",
            "relative-home",
            "mcp",
            "config",
            "--client",
            "cursor",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let out = String::from_utf8(output.stdout).unwrap();
    let (_, snippet) = out.split_once('\n').expect("configuration snippet");
    let config: serde_json::Value = serde_json::from_str(snippet).unwrap();
    let home = Path::new(
        config["mcpServers"]["secondbrain"]["env"]["SB_HOME"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(home.file_name().unwrap(), "relative-home");
    assert_eq!(
        home.parent().unwrap().canonicalize().unwrap(),
        directory.canonicalize().unwrap(),
    );
}

#[test]
fn mcp_install_respects_the_devin_config_home() {
    let directory = temp("devin-config-home");
    let output = Command::new(env!("CARGO_BIN_EXE_sb"))
        .current_dir(&directory)
        .env("DEVIN_CONFIG_HOME", directory.join("profile"))
        .args(["--home", "data", "mcp", "install", "--client", "devin"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let registration = fs::read_to_string(directory.join("profile/devin/mcp_config.json")).unwrap();
    let config: serde_json::Value = serde_json::from_str(&registration).unwrap();
    assert_eq!(config["mcpServers"]["secondbrain"]["args"], json!(["mcp"]));
}

#[test]
fn vscode_installs_native_copilot_and_manages_the_editor_profile_separately() {
    let directory = temp("vscode-config-home");
    let config = if cfg!(target_os = "macos") {
        directory.join("Library/Application Support")
    } else {
        directory.join("config")
    };
    let editor = config.join("Code/User/mcp.json");
    let copilot = directory.join("copilot/mcp-config.json");
    let run = |action, client| {
        let output = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&directory)
            .env("HOME", &directory)
            .env("USERPROFILE", &directory)
            .env("APPDATA", &config)
            .env("XDG_CONFIG_HOME", &config)
            .env("COPILOT_HOME", directory.join("copilot"))
            .args(["--home", "data", "mcp", action, "--client", client])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    let original = "{\n  // editor settings\n  \"servers\": {},\n}\n";
    fs::create_dir_all(editor.parent().unwrap()).unwrap();
    fs::write(&editor, original).unwrap();

    run("install", "vscode");
    let native = fs::read_to_string(&copilot).unwrap();
    let value: serde_json::Value = serde_json::from_str(&native).unwrap();
    assert_eq!(value["mcpServers"]["secondbrain"]["type"], "stdio");
    assert_eq!(fs::read_to_string(&editor).unwrap(), original);
    run("install", "vscode-local");
    assert!(
        fs::read_to_string(&editor)
            .unwrap()
            .contains("// editor settings")
    );
    // Each change leaves a copy of the text before it.
    let backups = || -> Vec<String> {
        fs::read_dir(editor.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains("mcp.json.sb-backup."))
            .map(|path| fs::read_to_string(path).unwrap())
            .collect()
    };
    assert_eq!(backups(), [original]);
    let registered = fs::read_to_string(&editor).unwrap();
    run("uninstall", "vscode-local");
    assert!(backups().len() == 2 && backups().contains(&registered));
    assert!(!fs::read_to_string(&editor).unwrap().contains("secondbrain"));
    assert_eq!(fs::read_to_string(&copilot).unwrap(), native);
    run("uninstall", "copilot");
    assert!(
        !fs::read_to_string(&copilot)
            .unwrap()
            .contains("secondbrain")
    );
}

#[test]
fn mcp_round_trip() {
    let home_dir = temp("home");
    let repo = git_repo("https://github.com/owner/mcp.git");
    sb(&home_dir, &repo, &["init"]);
    sb(&home_dir, &repo, &["add", "--no-files"]);
    assert!(!repo.join("AGENTS.md").exists());
    let home = Home::resolve(Some(&home_dir)).unwrap();
    let call = |id: i64, method: &str, params: serde_json::Value| {
        mcp::handle(
            &home,
            &home_dir,
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        )
        .unwrap()
    };

    let init = call(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(
        mcp::handle(
            &home,
            &home_dir,
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .is_none()
    );
    assert_eq!(
        call(2, "tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        33
    );

    let tool = |id: i64, name: &str, args: serde_json::Value| {
        let r = call(id, "tools/call", json!({"name": name, "arguments": args}));
        (
            r["result"]["isError"].as_bool().unwrap(),
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    };
    let (err, text) = tool(3, "get_context", json!({}));
    assert!(err && text.contains("pass a repository"), "{text}");
    let (err, text) = tool(
        4,
        "add_task",
        json!({"repo": "mcp", "title": "From chat", "priority": 1, "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(!err && text.contains("#1 todo P1 From chat"), "{text}");
    confirm_task(&home_dir, &repo, 1);
    let (err, _) = tool(
        5,
        "update_task",
        json!({"repo": "mcp", "id": 1, "status": "doing", "author": "anthropic -> sonnet 5.6"}),
    );
    assert!(!err);
    let (_, text) = tool(6, "get_context", json!({"repo": "github.com/owner/mcp"}));
    assert!(text.contains("#1 doing P1 From chat"), "{text}");
    let (err, text) = tool(
        7,
        "update_task",
        json!({"repo": "mcp", "id": 1, "author": "anthropic -> sonnet 5.6"}),
    );
    assert!(err && text.contains("nothing to change"));
    assert_eq!(call(8, "nope", json!({}))["error"]["code"], -32601);

    sb(
        &home_dir,
        &repo,
        &["task", "add", "First", "--accept", "cargo check"],
    );
    sb(
        &home_dir,
        &repo,
        &["task", "add", "Next", "--blocked-by", "2"],
    );
    confirm_task(&home_dir, &repo, 2);
    confirm_task(&home_dir, &repo, 3);
    let (_, text) = tool(9, "get_task", json!({"repo":"mcp","id":2}));
    assert!(text.contains("Acceptance command: cargo check"), "{text}");
    let (_, text) = tool(10, "ready_tasks", json!({"repo":"mcp"}));
    assert!(text.contains("#2  todo") && !text.contains("#3"), "{text}");
    for bad in [json!("60"), json!(-5), json!(1.5)] {
        let (err, text) = tool(
            11,
            "claim_task",
            json!({"repo":"mcp","id":2,"by":"in-chat","author":"anthropic -> sonnet 5.6","minutes":bad}),
        );
        assert!(err && text.contains("minutes must be"), "{text}");
        let (err, text) = tool(11, "get_context", json!({"repo":"mcp","budget":bad}));
        assert!(err && text.contains("budget must be"), "{text}");
    }
    let (err, text) = tool(
        11,
        "claim_task",
        json!({"repo":"mcp","id":2,"by":"in-chat","author":"anthropic -> sonnet 5.6","minutes":0}),
    );
    assert!(!err && text.contains("for 1 min"), "{text}");
    let (_, claimed_text) = tool(11, "get_task", json!({"repo":"mcp","id":2}));
    assert!(
        claimed_text.contains("(by anthropic -> sonnet 5.6)"),
        "{claimed_text}"
    );
    for (name, arguments) in [
        (
            "update_task",
            json!({"repo":"mcp","id":2,"by":"other","author":"anthropic -> sonnet 5.6","status":"done"}),
        ),
        (
            "release_task",
            json!({"repo":"mcp","id":2,"by":"other","author":"anthropic -> sonnet 5.6"}),
        ),
    ] {
        let (err, text) = tool(12, name, arguments);
        assert!(
            err && text.contains("no active claim held by other"),
            "{text}"
        );
    }
    let (err, _) = tool(
        13,
        "update_task",
        json!({"repo":"mcp","id":2,"by":"in-chat","author":"anthropic -> sonnet 5.6","status":"done"}),
    );
    assert!(!err);
    let (_, text) = tool(14, "ready_tasks", json!({"repo":"mcp"}));
    assert!(text.contains("#3  todo") && !text.contains("#2"), "{text}");

    // The caller's own date, as agents often write it, is not repeated by either interface.
    let dated = |text: &str| format!("{}: {text}", secondbrain::date::today());
    let (err, text) = tool(
        15,
        "add_decision",
        json!({"repo":"mcp","text":dated("Keep one date"),"by":"anthropic -> sonnet 5.6"}),
    );
    assert!(
        !err && text.ends_with(": Keep one date [by: anthropic -> sonnet 5.6]\n"),
        "{text}"
    );
    assert_eq!(text.matches(": ").count(), 2, "{text}");
    let text = sb(&home_dir, &repo, &["decide", &dated("Keep it here too")]);
    assert!(text.ends_with(": Keep it here too [by: user]\n"), "{text}");
    assert_eq!(text.matches(": ").count(), 2, "{text}");
}

#[test]
fn mcp_can_onboard_a_checkout_and_preserve_initial_context_on_retries() {
    let home = Home {
        root: temp("initial-dossier").join("empty-home"),
    };
    let repo = git_repo("https://example.invalid/fixtures/onboarding.git");
    let agents = repo.join("AGENTS.md");
    fs::write(&agents, "# Checkout rules\n").unwrap();
    let call = |name: &str, args: serde_json::Value| {
        mcp::handle(
            &home,
            &home.root,
            &json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":name, "arguments":args},
            }),
        )
        .unwrap()["result"]
            .clone()
    };
    let relative = call("link_repo", json!({"path":"relative"}));
    assert_eq!(relative["isError"], true);
    let text = relative["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("absolute path"), "{text}");
    assert!(!home.root.exists());
    let first = call("link_repo", json!({"path":repo}));
    assert_eq!(first["isError"], false, "{first}");
    assert!(
        first["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("guide onboarding")
    );
    assert_eq!(fs::read_to_string(&agents).unwrap(), "# Checkout rules\n");
    assert!(!repo.join("CLAUDE.md").exists());
    let set = call(
        "set_context",
        json!({"repo":"onboarding", "text":"Verified checkout findings", "if_empty":true, "by":"anthropic -> sonnet 5.6"}),
    );
    assert_eq!(set["isError"], false, "{set}");
    let retry = call(
        "set_context",
        json!({"repo":"onboarding", "text":"Replacement", "if_empty":true, "by":"anthropic -> sonnet 5.6"}),
    );
    assert_eq!(retry["isError"], true, "{retry}");
    let linked = call("link_repo", json!({"path":repo, "link_agent_files":true}));
    assert_eq!(linked["isError"], false, "{linked}");
    assert!(
        fs::read_to_string(&agents)
            .unwrap()
            .starts_with("# Checkout rules\n\n<!-- secondbrain:begin -->")
    );
    let context = call("get_context", json!({"repo":"onboarding"}));
    assert!(
        context["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Verified checkout findings")
    );
}

#[test]
#[cfg(unix)]
fn context_backup_is_private_on_creation_and_replacement() {
    use std::os::unix::fs::PermissionsExt;

    let home = Home {
        root: temp("context-backup-mode"),
    };
    let repo = git_repo("https://example.invalid/fixtures/context-backup-mode.git");
    home.init().unwrap();
    sb(&home.root, &repo, &["add"]);
    let dossier = home.resolve_repo(None, &repo).unwrap();
    let backup = dossier.dir.join("context.md.bak");
    let mode = || fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
    dossier.set_context("First").unwrap();
    dossier.set_context("Second").unwrap();
    assert_eq!(mode(), 0o600);
    fs::set_permissions(&backup, fs::Permissions::from_mode(0o644)).unwrap();
    dossier.set_context("Third").unwrap();
    assert_eq!(mode(), 0o600);
}

#[test]
fn cli_and_mcp_protect_context_on_replacement() {
    use std::io::Write;
    use std::process::Stdio;

    let home = Home {
        root: temp("context-replacement"),
    };
    let repo = git_repo("https://example.invalid/fixtures/context-replacement.git");
    home.init().unwrap();
    sb(&home.root, &repo, &["add"]);
    let dossier = home.resolve_repo(None, &repo).unwrap();
    let path = dossier.dir.join("context.md");
    let cli_set = |text: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&repo)
            .arg("--home")
            .arg(&home.root)
            .args(["context", "--set"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let mcp_set = |text: &str| {
        mcp::handle(
            &home,
            &repo,
            &json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"set_context", "arguments":{"text":text, "by":"anthropic -> sonnet 5.6"}},
            }),
        )
        .unwrap()["result"]
            .clone()
    };

    assert!(cli_set("Existing project notes").status.success());
    let original = fs::read(&path).unwrap();
    for text in ["", " \t\r\n\u{00a0}"] {
        let cli = cli_set(text);
        assert!(!cli.status.success());
        let error = String::from_utf8_lossy(&cli.stderr);
        assert!(error.contains("non-whitespace text"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), original);

        let mcp = mcp_set(text);
        assert_eq!(mcp["isError"], true, "{mcp}");
        assert!(
            mcp["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("non-whitespace text")
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    let backup = dossier.dir.join("context.md.bak");
    assert!(!backup.exists());
    assert_eq!(mcp_set("Updated project notes")["isError"], false);
    assert_eq!(fs::read(&path).unwrap(), b"Updated project notes\n");
    assert_eq!(fs::read(&backup).unwrap(), original);
    assert!(cli_set("Latest notes").status.success());
    assert_eq!(fs::read(&backup).unwrap(), b"Updated project notes\n");

    fs::rename(&backup, dossier.dir.join("saved.bak")).unwrap();
    fs::create_dir(&backup).unwrap();
    assert!(!cli_set("Blocked CLI update").status.success());
    assert_eq!(fs::read(&path).unwrap(), b"Latest notes\n");
    assert_eq!(mcp_set("Blocked MCP update")["isError"], true);
    assert_eq!(fs::read(&path).unwrap(), b"Latest notes\n");
}

#[test]
fn init_writes_gitattributes_once() {
    let root = temp("attrs").join("home");
    let home = Home { root };
    home.init().unwrap();
    let attrs = home.root.join(".gitattributes");
    assert_eq!(
        fs::read_to_string(&attrs).unwrap(),
        "* text eol=lf\ndecisions.md merge=union\ndecisions-archive.md merge=union\n"
    );
    fs::write(&attrs, "custom\n").unwrap();
    home.init().unwrap();
    assert_eq!(fs::read_to_string(&attrs).unwrap(), "custom\n");
}

#[test]
fn checkout_path_uses_one_separator() {
    let repo = git_repo("https://github.com/o/n.git");
    let (root, _) = secondbrain::ops::checkout(&repo).unwrap();
    if cfg!(windows) {
        assert!(!root.contains('/'), "{root}");
    }
    assert!(Path::new(&root).is_dir());
}

#[test]
fn guide_topics() {
    let home = temp("guide");
    assert!(sb(&home, &home, &["guide"]).contains("Topics"));
    assert!(sb(&home, &home, &["guide", "skills"]).contains("sb skill add"));
    assert!(sb(&home, &home, &["guide", "chat"]).contains("Refresh eligibility after each task"));
    assert!(sb(&home, &home, &["guide", "onboarding"]).contains("sb context --set --if-empty"));
    let error = parse_err(&["guide", "onbording"]);
    assert!(error.contains("invalid value 'onbording'"), "{error}");
    assert!(error.contains("'onboarding'"), "{error}");
}

#[test]
fn global_agent_file_alignment_uses_the_version_and_actual_block_content() {
    let home = temp("global-rules-home");
    let directory = temp("global-agent-profile");
    let file = directory.join("AGENTS.md");
    let backup = directory.join("AGENTS.md.sb-backup");
    let name = file.to_str().unwrap();
    sb(&home, &directory, &["init"]);
    fs::write(&file, "Personal instructions.\r\n").unwrap();
    let check = ["rules", "sync", "--check", "--agent-file", name];
    assert!(sb_err(&home, &directory, &check).contains("[unversioned]"));
    assert!(!backup.exists());
    sb(&home, &directory, &["rules", "sync", "--agent-file", name]);
    let aligned = fs::read_to_string(&file).unwrap();
    assert!(aligned.starts_with("Personal instructions.\r\n"));
    assert_eq!(
        fs::read_to_string(&backup).unwrap(),
        "Personal instructions.\r\n"
    );
    assert!(sb(&home, &directory, &check).contains("Aligned"));
    fs::write(&file, aligned.replace("Never copy dossier", "Copy dossier")).unwrap();
    assert!(sb_err(&home, &directory, &check).contains("Out of sync"));
    sb(&home, &directory, &["rules", "sync", "--agent-file", name]);
    assert_eq!(fs::read_to_string(&file).unwrap(), aligned);
}

#[test]
fn skills_and_repository_rules() {
    let home = temp("skillhome").join("h");
    let repo = git_repo("https://github.com/o/n.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);

    let skill = home.join("s.md");
    fs::write(
        &skill,
        "---\nname: tidy\ndescription: Tidies a diff\n---\nSteps\n",
    )
    .unwrap();
    assert!(
        sb(
            &home,
            &repo,
            &["skill", "add", "tidy", "--file", skill.to_str().unwrap()]
        )
        .contains("Added")
    );
    assert!(sb(&home, &repo, &["skill", "list"]).contains("tidy  Tidies a diff"));
    assert!(sb(&home, &repo, &["skill", "show", "tidy"]).contains("Steps"));
    let error = sb_err(&home, &repo, &["skill", "show", "../x"]);
    assert!(error.contains("invalid skill name"), "{error}");

    // Repository rules live in the dossier and reach the context, not the repository.
    let d = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap();
    d.set_rules("Always run the linter.").unwrap();
    let ctx = sb(&home, &repo, &["context"]);
    assert!(ctx.contains("## Repository rules") && ctx.contains("Always run the linter."));
    assert!(ctx.contains("- tidy: Tidies a diff"));
    assert!(sb(&home, &repo, &["rules", "show"]).contains("Always run the linter."));
    assert!(!repo.join("AGENTS.md").exists());

    sb(&home, &repo, &["skill", "remove", "tidy"]);
    assert!(sb(&home, &repo, &["skill", "list"]).contains("No skills"));
}

#[test]
fn start_screen_shows_project_and_one_contextual_action() {
    let home = temp("start-home");
    let repo = git_repo("https://github.com/acme/start-demo.git");

    let before = sb(&home, &repo, &["start"]);
    let header = before.lines().next().unwrap();
    assert!(
        header.starts_with(&format!(
            "SecondBrain {} (build ",
            env!("CARGO_PKG_VERSION")
        )),
        "{header}"
    );
    assert!(before.contains("not set up"), "{before}");
    assert!(before.contains("Next: sb init"), "{before}");
    assert!(!before.contains("GitHub"), "{before}");

    sb(&home, &repo, &["init"]);
    let unlinked = sb(&home, &repo, &["start"]);
    assert!(unlinked.contains("none linked here"), "{unlinked}");
    assert!(unlinked.contains("Next: sb add"), "{unlinked}");

    sb(&home, &repo, &["add", "--no-files"]);
    let no_context = sb(&home, &repo, &["start"]);
    assert!(no_context.contains("Context: empty"), "{no_context}");
    assert!(
        no_context.contains("Next: sb guide onboarding"),
        "{no_context}"
    );
    let dossier = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap();
    dossier.set_context("Synthetic fixture context.").unwrap();
    let empty = sb(&home, &repo, &["start"]);
    assert_eq!(empty.matches("sb task add").count(), 1, "{empty}");

    sb(&home, &repo, &["task", "add", "first"]);
    confirm_task(&home, &repo, 1);
    sb(
        &home,
        &repo,
        &["task", "add", "Second task", "--needs-user"],
    );
    sb(&home, &repo, &["check", "--install-hook"]);
    let screen = sb(&home, &repo, &["start"]);
    for needle in [
        "github.com/acme/start-demo (linked)",
        "Context: updated",
        "Tasks: 2 open, 1 ready, 1 needs input",
        "- #1    ready",
        "- #2    needs input",
        "Agent files: no managed AGENTS.md block.",
        "Next: sb run --dry-run",
        "Help: sb start help",
    ] {
        assert!(screen.contains(needle), "missing {needle}: {screen}");
    }
    for needle in [
        "Next: sb add",
        "cargo test",
        "--agent",
        "Quick start",
        "Alignment (local)",
        "hook installed",
    ] {
        assert!(!screen.contains(needle), "unexpected {needle}: {screen}");
    }
    assert_eq!(screen.matches("Next:").count(), 1, "{screen}");
    let status = screen.split("\nSet up\n").next().unwrap();
    assert!(status.lines().count() <= 13, "{screen}");
    assert_eq!(
        sb(&home, &repo, &[]),
        screen,
        "bare sb shows the same screen"
    );

    let details = sb(&home, &repo, &["start", "--details"]);
    let (git_root, _) = secondbrain::ops::checkout(&repo).unwrap();
    for needle in [
        format!("- Path        {git_root}"),
        "- GitHub      https://github.com/acme/start-demo".into(),
        "Alignment (local)".into(),
        "SecondBrain hook installed".into(),
        "[configuration]".into(),
    ] {
        assert!(details.contains(&needle), "missing {needle}: {details}");
    }

    sb(&home, &repo, &["task", "done", "1"]);
    assert!(sb(&home, &repo, &["start"]).contains("Next: sb task prepare 2"));
}

#[test]
fn start_shows_manual_work_and_never_suggests_running_an_invalid_queue() {
    let home = temp("start-queue");
    let repo = git_repo("https://example.invalid/fixtures/start-queue.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let dossier = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap();
    dossier.set_context("Synthetic fixture context.").unwrap();
    sb(&home, &repo, &["task", "add", "Started by hand"]);
    confirm_task(&home, &repo, 1);
    sb(&home, &repo, &["task", "set", "1", "--status", "doing"]);

    let screen = sb(&home, &repo, &["start"]);
    assert!(screen.contains("- #1    in progress"), "{screen}");
    assert!(screen.contains("Next: sb task list"), "{screen}");
    assert!(!screen.contains("sb task add"), "{screen}");

    sb(&home, &repo, &["task", "add", "Otherwise ready"]);
    let task_path = dossier.task_files().unwrap().remove(0).0;
    let task = fs::read_to_string(&task_path).unwrap();
    let broken = task.replace("status: doing\n", "status: todo\nblocked_by: 999\n");
    assert_ne!(task, broken);
    fs::write(task_path, broken).unwrap();

    for args in [&["start"][..], &["start", "--details"]] {
        let screen = sb(&home, &repo, args);
        assert!(screen.contains("Tasks: queue unavailable"), "{screen}");
        assert!(
            screen.contains("records a dependency only by number"),
            "{screen}"
        );
        assert!(screen.contains("Next: sb doctor"), "{screen}");
        assert!(
            !screen.contains("Next: sb run") && !screen.contains("sb task prepare"),
            "{screen}"
        );
    }

    fs::write(dossier.dir.join("context.md"), [0xff, 0xfe, b'A', 0]).unwrap();
    let screen = sb(&home, &repo, &["start"]);
    assert!(screen.contains("Context: unreadable"), "{screen}");
    assert!(screen.contains("start-queue (linked)"), "{screen}");
}

#[test]
fn start_repairs_managed_agent_files_and_explains_remaining_findings() {
    let home = temp("start-alignment");
    let repo = git_repo("https://example.invalid/fixtures/start-alignment.git");
    let profile = temp("start-alignment-codex");
    sb(&home, &repo, &["init"]);
    let agents = repo.join("AGENTS.md");
    fs::write(&agents, "# My repository\n\nKeep this text.\n").unwrap();
    sb(&home, &repo, &["add"]);
    fs::write(home.join("rules.md"), "Updated fixture rules.\n").unwrap();
    assert!(sb(&home, &repo, &["start", "setup"]).contains("sb start setup"));
    assert!(
        !fs::read_to_string(&agents)
            .unwrap()
            .contains("Updated fixture rules.")
    );
    let claude = repo.join("CLAUDE.md");
    fs::remove_file(&claude).unwrap();
    let gemini = repo.join("GEMINI.md");
    fs::write(&gemini, "# Custom instructions\n").unwrap();
    let missing = serde_json::to_string(&profile.join("missing-sb")).unwrap();
    let config = format!("[mcp_servers.secondbrain]\ncommand = {missing}\nargs = [\"mcp\"]\n");
    fs::write(profile.join("config.toml"), &config).unwrap();

    let output = isolated(env!("CARGO_BIN_EXE_sb"), &profile)
        .current_dir(&repo)
        .env("CLAUDE_DESKTOP_CONFIG_DIR", profile.join("empty-claude"))
        .env("COPILOT_HOME", profile.join("empty-copilot"))
        .arg("--home")
        .arg(&home)
        .args(["start", "--details"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let screen = String::from_utf8(output.stdout).unwrap();
    assert!(
        screen.contains("- Agent files 2 findings to review") && screen.contains("1 repaired"),
        "{screen}"
    );
    assert!(
        screen.contains("Codex")
            && screen.contains("finding")
            && screen.contains("[configuration]"),
        "{screen}"
    );
    assert!(!screen.contains("- GitHub "), "{screen}");
    assert!(screen.contains("sb mcp install --client codex"), "{screen}");
    assert!(screen.contains("add a line `@AGENTS.md`"), "{screen}");
    assert!(
        screen.contains("CLAUDE.md is missing") && screen.contains("--files claude"),
        "{screen}"
    );
    assert!(screen.contains("Next: sb doctor"), "{screen}");
    let updated = fs::read_to_string(&agents).unwrap();
    assert!(updated.starts_with("# My repository\n\nKeep this text.\n"));
    assert!(updated.contains("Updated fixture rules."));
    // A removed pointer file is reported, not recreated.
    assert!(!claude.exists());
    assert_eq!(
        fs::read_to_string(&gemini).unwrap(),
        "# Custom instructions\n"
    );
    assert_eq!(
        fs::read_to_string(profile.join("config.toml")).unwrap(),
        config
    );
    assert!(!sb(&home, &repo, &["start", "--details"]).contains("1 repaired"));

    let broken = "<!-- secondbrain:begin -->\nUnfinished block\n";
    fs::write(&agents, broken).unwrap();
    assert!(sb(&home, &repo, &["start"]).contains("restore one complete managed block"));
    assert_eq!(fs::read_to_string(&agents).unwrap(), broken);

    sb(&home, &repo, &["unlink"]);
    fs::write(&agents, updated).unwrap();
    fs::remove_file(&gemini).unwrap();
    fs::write(home.join("rules.md"), "A different fixture rule.\n").unwrap();
    let unrecorded = sb(&home, &repo, &["start"]);
    assert!(
        unrecorded.contains("checkout path not recorded"),
        "{unrecorded}"
    );
    assert!(unrecorded.contains("sb add"), "{unrecorded}");
    assert!(
        fs::read_to_string(&agents)
            .unwrap()
            .contains("Updated fixture rules.")
    );
    assert!(!claude.exists());
}

/// The screen lists what clap knows, so a new command cannot be missing from it.
#[test]
fn start_screen_lists_every_command() {
    use clap::CommandFactory;
    let home = temp("start-list");
    let repo = git_repo("https://example.invalid/fixtures/start-list.git");
    let mut screens = vec![sb(&home, &repo, &["start"])];
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    screens.push(sb(&home, &repo, &["start"]));
    screens.push(sb(&home, &repo, &["start", "--details"]));
    for screen in screens {
        let mut listed: Vec<&str> = screen
            .lines()
            .filter_map(|line| line.strip_prefix("  sb "))
            .map(|row| {
                let (name, about) = row.split_once("  ").expect("a description");
                assert!(!about.trim().is_empty(), "{row}");
                name
            })
            .collect();
        listed.sort_unstable();
        let tree = Cli::command();
        let mut known: Vec<&str> = tree
            .get_subcommands()
            .filter(|command| !command.is_hide_set())
            .map(clap::Command::get_name)
            .collect();
        known.sort_unstable();
        assert_eq!(listed, known, "{screen}");
        // The next step stays at the end, below the list.
        assert!(
            screen.find("  sb completions") < screen.find("\nNext: "),
            "{screen}"
        );
    }
}

#[test]
fn start_menus_work_without_a_linked_repository_or_initialized_home() {
    let directory = temp("start-menu");
    let home = directory.join("missing-home");
    let dashboard = sb(&home, &directory, &[]);
    assert_eq!(dashboard, sb(&home, &directory, &["start"]));
    assert!(dashboard.contains("Next: sb init"));
    assert!(!dashboard.contains("bullet lists in the first reply"));
    let help = sb(&home, &directory, &["start", "help"]);
    let has_row = |text: &str, label: &str, about: &str| {
        text.lines()
            .any(|line| line.trim_start().starts_with(label) && line.contains(about))
    };
    let run = sb(&home, &directory, &["start", "work", "run"]);
    assert!(
        has_row(&run, "--limit <LIMIT>", "Run at most this many tasks"),
        "{run}"
    );
    let work = sb(&home, &directory, &["start", "work"]);
    assert!(work.lines().count() <= 30, "{work}");
    assert!(!work.contains("--repo"), "{work}");
    for area in ["setup", "work", "rules", "publish", "help"] {
        assert!(help.contains(&format!("sb start {area}")));
        let menu = sb(&home, &directory, &["start", area]);
        assert!(menu.contains(&format!("Details: sb start {area} <command>")));
        assert!(menu.contains("Back: sb start"));
    }
    let tasks = sb(&home, &directory, &["start", "work", "task"]);
    assert!(has_row(&tasks, "sb task add", "Create a task"), "{tasks}");
    assert!(tasks.contains("sb start work task <subcommand>"));
    let add = sb(&home, &directory, &["start", "work", "task", "add"]);
    assert!(
        add.contains("Example: sb task add \"Fix the login redirect\""),
        "{add}"
    );
    assert!(add.contains("Usage: sb task add --help"));
    assert!(add.contains("Back: sb start work task"));
    assert!(has_row(
        &add,
        "--body <BODY>",
        "Task scope, inputs and acceptance criteria"
    ));
    assert!(has_row(
        &add,
        "--repo <REPO>",
        "Repository (identity, its last part, or a folder"
    ));
    let mcp = sb(&home, &directory, &["start", "publish", "mcp"]);
    assert!(mcp.contains("sb mcp install"));
    assert!(sb_err(&home, &directory, &["start", "rules", "task"]).contains("sb start rules"));
    assert!(
        sb_err(&home, &directory, &["start", "work", "task", "missing"])
            .contains("sb start work task")
    );
    assert!(sb_err(&home, &directory, &["start", "work", "tsak"]).contains("Did you mean 'task'?"));
    assert!(!sb_err(&home, &directory, &["start", "work", "xyz"]).contains("Did you mean"));
    assert!(!home.exists());
}

#[test]
fn prepare_interview_can_cancel_hold_and_make_a_task_eligible() {
    use std::io::Write;
    use std::process::Stdio;

    let home = temp("prepare-home");
    let repo = git_repo("https://example.invalid/fixtures/prepare.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Prerequisite"]);
    sb(
        &home,
        &repo,
        &[
            "task",
            "add",
            "Prepare fixture",
            "--needs-user",
            "--blocked-by",
            "1",
            "--body",
            "Keep the original description.",
            "--accept",
            "cargo check",
        ],
    );
    let dossier = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap();
    let original = dossier.task(2).unwrap();
    let interview = |answers: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sb"))
            .current_dir(&repo)
            .arg("--home")
            .arg(&home)
            .args(["task", "prepare", "2"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answers.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    assert!(!interview("src\n").status.success());
    assert_eq!(dossier.task(2).unwrap(), original);
    assert!(
        interview("src\nExpected result\n\n\n\n\n\n\nno\ncancel\n")
            .status
            .success()
    );
    assert_eq!(dossier.task(2).unwrap(), original);

    let incomplete = interview("src\nExpected result\nnone\n\nnone\nnone\nnone\n\nno\nready\n");
    assert!(!incomplete.status.success());
    assert!(String::from_utf8_lossy(&incomplete.stderr).contains("Answer authorizations"));
    assert_eq!(dossier.task(2).unwrap(), original);

    let hold = interview(
        "src\nExpected result\nUnit tests\n\n\nInput missing\nUse fixture data\nPush needs approval\nno\nhold\n",
    );
    assert!(
        hold.status.success(),
        "{}",
        String::from_utf8_lossy(&hold.stderr)
    );
    let task = dossier.task(2).unwrap();
    assert!(task.needs_user && task.body.contains("Input missing"));
    assert!(
        task.body
            .contains("**Authorizations**\nPush needs approval")
    );
    assert!(task.body.contains("Keep the original description."));
    assert_eq!(task.accept.as_deref(), Some("cargo check"));

    let ready = interview(
        "src\nExpected result\nUnit tests\ncargo test\ncargo, npm\nInput provided\nUse fixture data\nNo additional approvals needed\nyes\nready\n",
    );
    assert!(
        ready.status.success(),
        "{}",
        String::from_utf8_lossy(&ready.stderr)
    );
    let task = dossier.task(2).unwrap();
    assert!(!task.needs_user);
    assert_eq!(task.accept.as_deref(), Some("cargo test"));
    assert_eq!(task.blocked_by, [1]);
    assert_eq!(task.body.matches("## Unattended handoff").count(), 1);
    assert!(!task.body.contains("Input missing"));
    assert!(task.body.contains("Input provided"));
    assert!(task.body.contains("**Commands**\ncargo, npm"));
    assert!(!sb(&home, &repo, &["task", "ready"]).contains("Prepare fixture"));
    sb(&home, &repo, &["task", "done", "1"]);
    assert!(sb(&home, &repo, &["run", "--task", "2", "--dry-run"]).contains("Prepare fixture"));
}

#[test]
fn start_checks_current_tasks_without_scanning_other_task_files_or_the_index() {
    let home = temp("start-health");
    let current = git_repo("https://example.invalid/fixtures/current.git");
    let other = git_repo("https://example.invalid/fixtures/other.git");
    sb(&home, &current, &["init"]);
    for checkout in [&current, &other] {
        sb(&home, checkout, &["add", "--no-files"]);
        sb(&home, checkout, &["task", "add", "Fixture task"]);
    }
    let health = || {
        sb(&home, &current, &["start", "--details"])
            .lines()
            .find(|line| line.starts_with("- Health "))
            .unwrap()
            .to_string()
    };
    let baseline = health();
    let data = Home { root: home.clone() };
    let write_broken_task = |checkout: &Path| {
        let dossier = data.resolve_repo(None, checkout).unwrap();
        let file = dossier.task_files().unwrap().remove(0).0;
        fs::write(&file, "Invalid fixture task").unwrap();
        file
    };
    write_broken_task(&other);
    let index = secondbrain::index::path(&data);
    let original = b"Invalid fixture index";
    fs::write(&index, original).unwrap();
    assert_eq!(health(), baseline);
    assert_eq!(fs::read(index).unwrap(), original);

    let broken = write_broken_task(&current);
    assert_ne!(health(), baseline);
    assert_eq!(fs::read_to_string(broken).unwrap(), "Invalid fixture task");
}

#[test]
fn start_repairs_other_recorded_checkouts_and_skips_changed_identities() {
    let home = temp("managed-home");
    let elsewhere = temp("managed-elsewhere");
    let current = git_repo("https://example.invalid/fixtures/current.git");
    let other = git_repo("https://example.invalid/fixtures/other.git");
    let clone = git_repo("https://example.invalid/fixtures/other.git");
    let changed = git_repo("https://example.invalid/fixtures/changed.git");
    sb(&home, &current, &["init"]);
    for root in [&current, &other, &clone, &changed] {
        sb(&home, root, &["add"]);
    }
    fs::write(
        other.join("AGENTS.md"),
        "# Own rules\n\n<!-- secondbrain:begin -->\n## SecondBrain\nOld instructions.\n<!-- secondbrain:end -->\n",
    )
    .unwrap();
    let git = Command::new("git")
        .current_dir(&changed)
        .args([
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/fixtures/replaced.git",
        ])
        .status()
        .unwrap();
    assert!(git.success());
    let broken = home.join("repos/broken-dossier");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join("repo.json"), "invalid JSON").unwrap();
    fs::write(home.join("rules.md"), "Fixture alignment rule.\n").unwrap();
    let screen = sb(&home, &elsewhere, &["start", "--details"]);
    assert!(screen.contains("3 checkouts checked"), "{screen}");
    assert!(screen.contains("3 repaired"), "{screen}");
    assert!(screen.contains("Git identity changed"), "{screen}");
    assert!(screen.contains("broken-dossier"), "{screen}");
    let refreshed = fs::read_to_string(other.join("AGENTS.md")).unwrap();
    assert!(refreshed.starts_with("# Own rules\n\n<!-- secondbrain:begin -->"));
    assert!(refreshed.contains("include the full result in the first reply after execution"));
    for root in [&current, &other, &clone] {
        assert!(
            fs::read_to_string(root.join("AGENTS.md"))
                .unwrap()
                .contains("Fixture alignment rule.")
        );
    }
    assert!(
        !fs::read_to_string(changed.join("AGENTS.md"))
            .unwrap()
            .contains("Fixture alignment rule.")
    );
}

#[test]
fn start_finds_a_newer_build_behind_an_unmarked_path_entry_without_running_it() {
    let home = temp("executable-home");
    let repo = git_repo("https://example.invalid/fixtures/executable.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    fs::write(home.join("rules.md"), "Fixture executable rule.\n").unwrap();
    let shadow = temp("executable-shadow");
    let alternate = temp("executable-alternate");
    let filename = format!("sb{}", std::env::consts::EXE_SUFFIX);
    let stale = shadow.join(&filename);
    let newer = alternate.join(&filename);
    fs::write(&stale, "unmarked fixture").unwrap();
    fs::write(
        &newer,
        format!(
            "fixture SB_BUILD_V1|{}|99999999999999999999|feedfeedfeedfeed|END_SB_BUILD",
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&stale, &newer] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let search = search_path([shadow, alternate]);
    let result = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"))
        .current_dir(&repo)
        .env("PATH", search)
        .args(["--home", home.to_str().unwrap(), "start", "--details"])
        .output()
        .unwrap();
    assert!(result.status.success());
    let screen = String::from_utf8(result.stdout).unwrap();
    assert!(
        screen.contains(&format!(
            "- PATH        {} [no SecondBrain build marker]",
            stale.display()
        )),
        "{screen}"
    );
    assert!(
        screen.contains(&format!("- Newer build  {}", newer.display())),
        "{screen}"
    );
    assert!(screen.contains("- Build       "), "{screen}");
    assert!(screen.contains(" UTC, "), "{screen}");
    assert!(
        screen.contains("Managed file repairs are paused"),
        "{screen}"
    );
    assert!(
        screen.contains("Updates paused for the newer build"),
        "{screen}"
    );
    assert!(!home.join("skills").exists());
    assert!(
        !fs::read_to_string(repo.join("AGENTS.md"))
            .unwrap()
            .contains("Fixture executable rule.")
    );
}

#[test]
fn start_promotes_only_a_runnable_build_from_the_trusted_checkout() {
    let bin = temp("update-bin");
    let root = temp("trusted-checkout");
    let target = root.join("cli/target/debug");
    fs::create_dir_all(&target).unwrap();
    fs::write(root.join("cli/Cargo.toml"), "").unwrap();
    // The updater installs only builds of committed source, so the checkout is a clean Git tree.
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    fs::write(root.join(".gitignore"), "cli/target/\n").unwrap();
    // The files a build's source identity covers; fixture builds carry the identity of this tree.
    fs::create_dir_all(root.join("cli/src")).unwrap();
    fs::create_dir_all(root.join(".claude/skills/demo")).unwrap();
    for (file, text) in [
        ("cli/build.rs", "fn main() {}\n"),
        ("cli/Cargo.lock", ""),
        ("cli/src/main.rs", "fn main() {}\n"),
        (".claude/skills/demo/SKILL.md", "demo\n"),
    ] {
        fs::write(root.join(file), text).unwrap();
    }
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "checkout"]);
    let id = secondbrain::source_id::source_id(&root.join("cli")).unwrap();
    let home = root.join("test home");
    let profile = root.join("test profile");
    fs::create_dir(&profile).unwrap();
    let name = format!("sb{}", std::env::consts::EXE_SUFFIX);
    let installed = bin.join(&name);
    let original = env!("CARGO_BIN_EXE_sb");
    fs::copy(original, &installed).unwrap();
    // macOS kills a binary rewritten in place after it ran (the kernel keeps its old code
    // signature), so the original goes back as a new file.
    let reinstall = || {
        fs::remove_file(&installed).unwrap();
        fs::copy(original, &installed).unwrap();
    };
    // The checkout's own build is found on PATH too, after the installation.
    let path = search_path([bin.clone(), target.clone()]);
    let start = |args: &[&str]| {
        let mut command = isolated(&installed, &profile);
        command
            .current_dir(&root)
            .env("PATH", &path)
            .arg("--home")
            .arg(&home)
            .arg("start")
            .args(args);
        // On Linux a program that another test starts during the copy keeps the new file open for
        // writing until it runs, and this start fails with "Text file busy".
        let deadline = Instant::now() + Duration::from_secs(5);
        let output = loop {
            match command.output() {
                Err(error)
                    if error.kind() == ErrorKind::ExecutableFileBusy
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                result => break result.unwrap(),
            }
        };
        assert!(output.status.success(), "sb start {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    // A fake build: its marker, and the file in the working folder that makes its dashboard fail.
    let fixture = |stamp: &str, source_id: &str, fail: &str| {
        r#"
        fn main() {
            std::hint::black_box("SB_BUILD_V1|77.0.0|STAMP|SOURCE|END_SB_BUILD");
            let args: Vec<_> = std::env::args_os().skip(1).collect();
            if args == ["--version"] {
                println!("sb 77.0.0");
            } else {
                if std::path::Path::new("FAIL").exists() {
                    std::process::exit(9);
                }
                println!("dashboard from {}", std::env::current_exe().unwrap().display());
                println!("arguments: {:?}", args);
            }
        }
    "#
        .replace("STAMP", stamp)
        .replace("SOURCE", source_id)
        .replace("FAIL", fail)
    };
    let candidate = target.join(&name);
    let compile = |exe: &Path, code: &str| {
        let source = root.join("candidate.rs");
        fs::write(&source, code).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(rustc)
            .arg(&source)
            .arg("-o")
            .arg(exe)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
    };
    compile(
        &candidate,
        &fixture("99999999999999999999", &id, "fail-start"),
    );
    let good = fs::read(&candidate).unwrap();
    fs::write(
        bin.join(format!("{name}.sb-update-source")),
        serde_json::to_string(&root.canonicalize().unwrap()).unwrap(),
    )
    .unwrap();
    let untrusted = start(&[]);
    assert!(!untrusted.contains("Updated SecondBrain") && !untrusted.contains("dashboard from"));
    assert!(untrusted.contains("newer executable found"), "{untrusted}");
    assert!(fs::read(&installed).unwrap() == fs::read(original).unwrap());
    fs::remove_file(&candidate).unwrap();
    assert!(start(&["--update-from", "."]).contains("Trusted local builds"));
    assert!(start(&["--forget-update-source"]).contains("Disabled automatic updates"));
    assert!(start(&["--update-from", "."]).contains("Trusted local builds"));
    // Keep the build marker while making the executable impossible to launch.
    let mut broken = good.clone();
    broken[..32].fill(0);
    fs::write(&candidate, &broken).unwrap();
    // The candidate was removed above, so the new file must be made executable again: sb only
    // considers an executable build.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let screen = start(&[]);
    assert!(screen.contains("SecondBrain update failed"), "{screen}");
    assert!(fs::read(&installed).unwrap() == fs::read(original).unwrap());

    fs::write(&candidate, good).unwrap();
    let fail_start = root.join("fail-start");
    fs::write(&fail_start, "").unwrap();
    let screen = start(&[]);
    assert!(screen.contains("updated build exited"), "{screen}");
    assert!(
        screen.contains("was rolled back and will not be tried again"),
        "{screen}"
    );
    assert!(
        fs::read(&installed).unwrap() == fs::read(original).unwrap(),
        "{screen}"
    );
    fs::remove_file(fail_start).unwrap();
    // The build that failed to start is not launched again, even once it could start.
    let screen = start(&[]);
    assert!(
        !screen.contains("Updated SecondBrain") && !screen.contains("dashboard from"),
        "{screen}"
    );
    // It is no newer build to wait for either.
    assert!(!screen.contains("newer executable found"), "{screen}");
    let screen = start(&["--details"]);
    assert!(
        screen.contains("did not start and was rolled back") && !screen.contains("paused"),
        "{screen}"
    );
    assert!(fs::read(&installed).unwrap() == fs::read(original).unwrap());
    // Trusting the checkout again gives rejected builds another chance.
    let screen = start(&["--update-from", "."]);
    assert!(
        screen.contains("Updated SecondBrain") && screen.contains("dashboard from"),
        "{screen}"
    );
    reinstall();

    // Uncommitted source next to a newer build holds the update back, untracked files included;
    // files outside cli/ and the bundled skills do not.
    fs::create_dir_all(root.join("cli/src")).unwrap();
    let draft = root.join("cli/src/draft.rs");
    fs::write(&draft, "").unwrap();
    for args in [&[][..], &["--update-from", "."][..]] {
        let screen = start(args);
        assert!(
            screen.contains("Update skipped:") && screen.contains("1 uncommitted change(s)"),
            "{screen}"
        );
        assert!(
            !screen.contains("Updated SecondBrain") && !screen.contains("newer executable found"),
            "{screen}"
        );
        assert!(fs::read(&installed).unwrap() == fs::read(original).unwrap());
    }
    fs::remove_file(&draft).unwrap();
    fs::write(root.join("notes.txt"), "").unwrap();
    let screen = start(&[]);
    assert!(screen.contains("Updated SecondBrain"), "{screen}");
    reinstall();

    // A clean tree is not enough: a build of other source (made before changes were discarded)
    // is not installed either.
    let kept = fs::read(&candidate).unwrap();
    fs::remove_file(&candidate).unwrap();
    compile(
        &candidate,
        &fixture("99999999999999999999", "beefbeefbeefbeef", "fail-start"),
    );
    let screen = start(&[]);
    assert!(
        screen.contains("Update skipped: no newer build") && screen.contains(&id),
        "{screen}"
    );
    assert!(!screen.contains("newer executable found"), "{screen}");
    assert!(fs::read(&installed).unwrap() == fs::read(original).unwrap());
    fs::remove_file(&candidate).unwrap();
    fs::write(&candidate, kept).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Share reads so sb can start, but block ReplaceFileW from deleting the target.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&installed)
            .unwrap();
        let screen = start(&[]);
        assert!(
            screen.contains("replacing the installed executable"),
            "{screen}"
        );
        assert!(
            fs::read(&installed).unwrap() == fs::read(original).unwrap(),
            "{screen}"
        );
        drop(held);
    }

    let release = root.join("cli/target/release");
    fs::create_dir(&release).unwrap();
    let release_exe = release.join(&name);
    fs::write(&release_exe, broken).unwrap();
    fs::set_permissions(
        &release_exe,
        fs::metadata(&candidate).unwrap().permissions(),
    )
    .unwrap();

    let screen = start(&["--details"]);
    assert!(screen.contains("Updated SecondBrain"), "{screen}");
    let launched = screen
        .lines()
        .find_map(|line| line.strip_prefix("dashboard from "))
        .unwrap();
    assert_eq!(
        Path::new(launched).canonicalize().unwrap(),
        installed.canonicalize().unwrap()
    );
    assert!(
        screen.contains("test home") && screen.contains("--details"),
        "{screen}"
    );
    let backup = fs::read_dir(&bin)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains(".backup-")
        })
        .unwrap();
    assert!(fs::read(backup).unwrap() == fs::read(original).unwrap());
    assert!(fs::read(&installed).unwrap() == fs::read(&candidate).unwrap());
    let next = start(&[]);
    assert!(
        next.contains("dashboard from") && !next.contains("Updated SecondBrain"),
        "{next}"
    );

    // Two newer builds: the newest passes its version check but its dashboard fails. It is
    // rolled back and the other build is installed in the same start.
    reinstall();
    compile(
        &release_exe,
        &fixture("100000000000000000000", &id, "fail-release"),
    );
    let older = bin.join(format!(
        "{name}.backup-{}{}",
        "0123456789abcdef".repeat(2),
        std::env::consts::EXE_SUFFIX
    ));
    fs::write(&older, "an older build").unwrap();
    let fail_release = root.join("fail-release");
    fs::write(&fail_release, "").unwrap();
    let screen = start(&[]);
    assert!(
        screen.contains(&format!("Skipped SecondBrain 77.0.0 (source {id})")),
        "{screen}"
    );
    assert!(
        screen.contains("Updated SecondBrain") && screen.contains(&format!("(source {id})")),
        "{screen}"
    );
    assert!(screen.contains("dashboard from"), "{screen}");
    assert!(fs::read(&installed).unwrap() == fs::read(&candidate).unwrap());
    // The failed build stays skipped although it is newer than the installed one.
    fs::remove_file(fail_release).unwrap();
    let next = start(&[]);
    assert!(
        next.contains("dashboard from") && !next.contains("Updated SecondBrain"),
        "{next}"
    );
    assert!(fs::read(&installed).unwrap() == fs::read(&candidate).unwrap());
    // The last update keeps its own backup and the one of the older build, and removes the copy
    // of its own that an update above left. On Windows the rolled-back backup is still the image
    // of the running sb during that start, so it cannot be removed then and stays for next time.
    assert!(older.exists(), "{screen}");
    assert!(screen.contains("Removed 1 older backup(s)"), "{screen}");
    let backups: Vec<String> = fs::read_dir(&bin)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".backup-"))
        .collect();
    let most = if cfg!(windows) { 3 } else { 2 };
    assert!(
        (2..=most).contains(&backups.len()),
        "{backups:?} left after: {screen}"
    );

    // A release build is installed before a newer debug build of the same source.
    reinstall();
    compile(
        &release_exe,
        &fixture("99999999999999999998", &id, "fail-release")
            .replace("END_SB_BUILD", "END_SB_BUILD|release|"),
    );
    let screen = start(&[]);
    assert!(screen.contains("Updated SecondBrain"), "{screen}");
    assert!(fs::read(&installed).unwrap() == fs::read(&release_exe).unwrap());
    reinstall();
    assert!(start(&["--forget-update-source"]).contains("Disabled automatic updates"));
    assert!(!start(&[]).contains("dashboard from"));
}

#[test]
fn commands_lists_every_command() {
    use clap::CommandFactory;
    let home = temp("commands-home");
    let repo = git_repo("https://github.com/acme/commands-demo.git");
    let screen = sb(&home, &repo, &["commands"]);
    assert_eq!(sb(&home, &repo, &["guide", "commands"]), screen);
    let response = mcp::handle(
        &Home { root: home.clone() },
        &repo,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "get_guide", "arguments": { "topic": "commands" } }
        }),
    )
    .unwrap();
    assert_eq!(
        response["result"]["content"][0]["text"].as_str(),
        Some(screen.as_str())
    );
    for c in Cli::command().get_subcommands() {
        if c.is_hide_set() || c.get_name() == "help" {
            continue;
        }
        let name = format!("sb {}", c.get_name());
        assert!(
            screen.lines().any(|line| {
                let line = line.trim_start();
                line == name || line.starts_with(&format!("{name} "))
            }),
            "`sb commands` misses `{name}`"
        );
    }
    for (name, text) in [
        ("--set", ""),
        ("--fix", ""),
        ("--budget <TOKENS>", ""),
        ("sb task add", "Create a task"),
        ("<TITLE>", "Short task title (required)"),
    ] {
        assert!(
            screen
                .lines()
                .any(|line| line.contains(name) && line.contains(text)),
            "`sb commands` misses `{name}`:\n{screen}"
        );
    }
    assert!(
        screen
            .lines()
            .all(|line| line.chars().count() <= 100 || line.trim_start().starts_with("Example: ")),
        "{screen}"
    );
    let examples: Vec<&str> = screen
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("Example: "))
        .collect();
    assert!(examples.len() > 40, "{screen}");
    for example in examples {
        let invocation = example
            .rsplit_once(" | ")
            .map_or(example, |(_, command)| command);
        let mut args = Vec::new();
        for (index, segment) in invocation.split('"').enumerate() {
            if index % 2 == 0 {
                args.extend(segment.split_whitespace());
            } else {
                args.push(segment);
            }
        }
        if let Err(error) = Cli::try_parse_from(args) {
            assert!(
                matches!(
                    error.kind(),
                    clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
                ),
                "{example}: {error}"
            );
        }
    }
}

#[test]
fn task_graph_ready_claim_and_release() {
    let home = temp("graph-home");
    let repo = git_repo("https://github.com/acme/graph-demo.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "base", "-p", "2"]);
    sb(&home, &repo, &["task", "add", "next", "--blocked-by", "1"]);
    sb(&home, &repo, &["task", "add", "human", "--needs-user"]);
    confirm_task(&home, &repo, 1);
    confirm_task(&home, &repo, 2);

    let ready = sb(&home, &repo, &["task", "ready"]);
    assert!(ready.contains("#1  todo") && !ready.contains("next") && !ready.contains("human"));
    let list = sb(&home, &repo, &["task", "list"]);
    assert!(list.contains("· waits for #1"), "{list}");

    // A loop and a missing blocker are refused.
    let err = sb_err(&home, &repo, &["task", "set", "1", "--blocked-by", "2"]);
    assert!(err.contains("cycle"), "{err}");
    let err = sb_err(&home, &repo, &["task", "set", "2", "--blocked-by", "99"]);
    assert!(err.contains("no task #99"), "{err}");
    let err = sb_err(&home, &repo, &["task", "claim", "2", "--by", "a"]);
    assert!(err.contains("not ready"), "{err}");

    // One claimer wins; the task is held until released.
    // A zero-minute lease lasts a minute, and the message says so.
    let out = sb(
        &home,
        &repo,
        &["task", "claim", "1", "--by", "agent-a", "--minutes", "0"],
    );
    assert!(out.contains("for 1 min"), "{out}");
    let err = sb_err(&home, &repo, &["task", "claim", "1", "--by", "agent-b"]);
    assert!(
        err.contains("not ready") && err.contains("agent-a"),
        "{err}"
    );
    assert!(sb(&home, &repo, &["task", "ready"]).contains("No tasks"));
    sb(&home, &repo, &["task", "release", "1"]);
    assert!(sb(&home, &repo, &["task", "ready"]).contains("#1"));

    // Finishing the blocker frees the next task.
    sb(&home, &repo, &["task", "done", "1"]);
    let ready = sb(&home, &repo, &["task", "ready"]);
    assert!(
        ready.contains("#2") && !ready.contains("waits for"),
        "{ready}"
    );
}

#[test]
fn concurrent_writers_get_distinct_ids_and_one_claim() {
    use std::sync::Arc;
    let home_dir = temp("conc-home");
    let home = Home::resolve(Some(&home_dir)).unwrap();
    home.init().unwrap();
    let (d, _) = home.find_or_create("example.invalid/acme/conc").unwrap();
    let d = Arc::new(d);

    let handles: Vec<_> = (0..8)
        .map(|i| {
            let d = Arc::clone(&d);
            std::thread::spawn(move || {
                d.add_task(&format!("task {i}"), "", None, false)
                    .unwrap()
                    .id
            })
        })
        .collect();
    let mut ids: Vec<u32> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, (1..=8).collect::<Vec<u32>>());
    support::confirm(&home, &d, 1);

    let claims: Vec<_> = (0..6)
        .map(|i| {
            let d = Arc::clone(&d);
            std::thread::spawn(move || d.claim_task(1, &format!("agent-{i}"), 5).is_ok())
        })
        .collect();
    let won = claims
        .into_iter()
        .filter(|_| true)
        .map(|h| h.join().unwrap())
        .filter(|ok| *ok)
        .count();
    assert_eq!(won, 1, "exactly one claimer gets the task");
}

#[test]
fn search_is_ranked_survives_edits_and_a_deleted_index() {
    let home = temp("fts-home");
    let repo = git_repo("https://github.com/acme/fts-demo.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(
        &home,
        &repo,
        &[
            "task",
            "add",
            "Fix the login redirect",
            "--body",
            "OAuth callback loops",
        ],
    );
    sb(&home, &repo, &["task", "add", "Write docs"]);
    sb(&home, &repo, &["decide", "Use sessions for login — simple"]);

    let hits = sb(&home, &repo, &["search", "login"]);
    assert!(
        hits.contains("Fix the login redirect") && hits.contains("decision"),
        "{hits}"
    );
    assert!(!hits.contains("Write docs"));
    // Prefixes and several words work; FTS syntax in the text does not break it.
    assert!(sb(&home, &repo, &["search", "redir"]).contains("login redirect"));
    assert!(sb(&home, &repo, &["search", "oauth loops"]).contains("login redirect"));
    assert!(sb(&home, &repo, &["search", "\"login\" OR (x"]).contains("login redirect"));
    assert!(sb(&home, &repo, &["search", "zzzz"]).contains("Nothing found"));
    // The line with the word most often comes first, though it is indexed last.
    sb(&home, &repo, &["decide", "Login, login and login"]);
    let ranked = sb(&home, &repo, &["search", "login"]);
    let first = ranked.lines().next().unwrap();
    assert!(first.contains("Login, login and login"), "{ranked}");

    // The index follows edits and is rebuilt when it is deleted.
    sb(
        &home,
        &repo,
        &["task", "set", "2", "--title", "Write the changelog"],
    );
    assert!(sb(&home, &repo, &["search", "changelog"]).contains("#2"));
    assert!(home.join("index.db").is_file());
    fs::remove_file(home.join("index.db")).unwrap();
    assert!(sb(&home, &repo, &["search", "changelog"]).contains("#2"));

    // A damaged index is repaired by doctor or on the next search.
    fs::write(home.join("index.db"), b"not a database").unwrap();
    assert!(sb(&home, &repo, &["search", "changelog"]).contains("#2"));
}

#[test]
fn context_budget_trims_tasks_and_decisions_but_not_the_state() {
    let home = temp("budget-home");
    let repo = git_repo("https://github.com/acme/budget-demo.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    for i in 1..=25 {
        sb(
            &home,
            &repo,
            &[
                "task",
                "add",
                &format!("Task number {i} with a fairly long title for the list"),
                "-p",
                &(1 + i % 4).to_string(),
            ],
        );
    }
    for i in 1..=10 {
        sb(
            &home,
            &repo,
            &[
                "decide",
                &format!("Decision {i} — {}", "reason ".repeat(40)),
            ],
        );
    }
    let state = "The current state must always be complete.";
    let (d, _) = Home::resolve(Some(&home))
        .unwrap()
        .find_or_create("github.com/acme/budget-demo")
        .unwrap();
    d.set_context(state).unwrap();

    let full = sb(&home, &repo, &["context"]);
    let small = sb(&home, &repo, &["context", "--budget", "400"]);
    assert!(small.contains(state) && full.contains(state));
    assert!(
        small.len() < full.len() / 2,
        "{} vs {}",
        small.len(),
        full.len()
    );
    assert!(
        small.chars().count().div_ceil(4) <= 520,
        "stays near the budget: {}",
        small.len()
    );
    assert!(
        small.contains("more: `sb task list`") && small.contains("older: `sb search"),
        "{small}"
    );
    // Highest priority first, newest decision kept.
    assert!(
        small.contains("Task number 4 with") && !small.contains("Task number 3 with"),
        "{small}"
    );
    assert!(small.contains("Decision 10") && !small.contains("Decision 1 "));
    // --budget 0 means no limit; a huge budget changes nothing.
    assert_eq!(sb(&home, &repo, &["context", "--budget", "0"]), full);
    assert_eq!(sb(&home, &repo, &["context", "--budget", "100000"]), full);
}

#[test]
fn context_compact_trims_a_large_state_by_section_and_doctor_warns() {
    let home = temp("compact-home");
    let repo = git_repo("https://github.com/acme/compact-demo.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let filler = "background words ".repeat(300);
    let state = format!(
        "Intro line.\n\n## Current state\n\nKeep this section.\n\n## History\n\n{filler}\n\n## Archive notes\n\n{filler}\n"
    );
    let (d, _) = Home::resolve(Some(&home))
        .unwrap()
        .find_or_create("github.com/acme/compact-demo")
        .unwrap();
    d.set_context(&state).unwrap();

    let compact = sb(&home, &repo, &["context", "--compact"]);
    assert!(compact.contains("Intro line.") && compact.contains("Keep this section."));
    assert!(!compact.contains("background words"), "{compact}");
    assert!(
        compact.contains("2 sections omitted: History, Archive notes"),
        "{compact}"
    );
    let small = sb(&home, &repo, &["context", "--budget", "400"]);
    assert!(small.contains("sections omitted") && !small.contains("background words"));
    // Without a budget (or with 0) the state is complete.
    for args in [&["context"][..], &["context", "--budget", "0"][..]] {
        let full = sb(&home, &repo, args);
        assert!(full.contains(&filler) && !full.contains("sections omitted"));
    }

    let big = format!("{state}\n## More\n\n{}\n", "padding words ".repeat(1000));
    d.set_context(&big).unwrap();
    assert!(sb_err(&home, &repo, &["doctor"]).contains("context.md is about"));
}

fn git_in(dir: &Path, args: &[&str]) -> String {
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

fn j(parts: &[&str]) -> String {
    parts.concat()
}

#[test]
fn sync_moves_the_dossier_between_machines_and_stops_on_secrets() {
    let remote = temp("sync-remote");
    git_in(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let url = remote.to_str().unwrap().to_string();
    let repo = git_repo("https://github.com/acme/sync-demo.git");

    // Machine A creates data and syncs.
    let a = temp("sync-a");
    sb(&a, &repo, &["init"]);
    git_in(&a, &["checkout", "-q", "-B", "main"]);
    sb(&a, &repo, &["add", "--no-files"]);
    sb(&a, &repo, &["task", "add", "from machine A"]);
    sb(&a, &repo, &["search", "machine"]); // creates index.db, which must stay local
    let note = a.join("note.md");
    fs::write(&note, "Local only note about machine A").unwrap();
    sb(
        &a,
        &repo,
        &[
            "kb",
            "add",
            "Local note",
            "--text-file",
            note.to_str().unwrap(),
        ],
    );
    let out = sb(&a, &repo, &["sync", "--remote", &url]);
    assert!(out.contains("Pushed"), "{out}");
    let tracked = git_in(&a, &["ls-files"]);
    assert!(
        !tracked.contains("index.db")
            && !tracked.contains("kb.db")
            && tracked.contains("from-machine-a"),
        "{tracked}"
    );

    // Machine B starts with bundled defaults, adopts the remote and syncs back.
    let b = temp("sync-b");
    sb(&b, &repo, &["init"]);
    git_in(&b, &["checkout", "-q", "-B", "main"]);
    assert!(sb(&b, &repo, &["start"]).contains("bundled skill(s) installed or refreshed"));
    let out = sb(&b, &repo, &["sync", "--remote", &url]);
    assert!(out.contains("Adopted"), "{out}");
    sb(&b, &repo, &["task", "add", "from machine B"]);
    sb(&b, &repo, &["sync"]);

    // A pulls B's task.
    sb(&a, &repo, &["sync"]);
    let list = sb(&a, &repo, &["task", "list"]);
    assert!(
        list.contains("from machine A") && list.contains("from machine B"),
        "{list}"
    );
    assert!(sb(&a, &repo, &["sync"]).contains("already has everything"));

    // A secret stops the sync before anything is committed or pushed.
    let secret = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
    sb(&a, &repo, &["decide", &format!("token is {secret}")]);
    let before = git_in(&remote, &["rev-parse", "main"]);
    let err = sb_err(&a, &repo, &["sync"]);
    assert!(
        err.contains("finding") || err.contains("decisions.md"),
        "{err}"
    );
    assert_eq!(
        git_in(&remote, &["rev-parse", "main"]),
        before,
        "nothing was pushed"
    );
}

#[test]
fn sync_scans_a_file_that_is_not_utf8_before_committing() {
    let remote = temp("sync-latin1-remote");
    git_in(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let url = remote.to_str().unwrap().to_string();
    let repo = git_repo("https://github.com/acme/sync-latin1.git");
    let a = temp("sync-latin1");
    sb(&a, &repo, &["init"]);
    git_in(&a, &["checkout", "-q", "-B", "main"]);
    sb(&a, &repo, &["add", "--no-files"]);
    assert!(sb(&a, &repo, &["sync", "--remote", &url]).contains("Pushed"));
    let head = git_in(&a, &["rev-parse", "HEAD"]);

    // A Latin-1 note (0xe9 is not valid UTF-8) that holds a token.
    let secret = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
    let mut bytes = b"Caff\xe9 notes\n".to_vec();
    bytes.extend_from_slice(format!("token {secret}\n").as_bytes());
    fs::write(a.join("latin1.md"), bytes).unwrap();
    let err = sb_err(&a, &repo, &["sync"]);
    assert!(err.contains("latin1.md"), "{err}");
    assert_eq!(
        git_in(&a, &["rev-parse", "HEAD"]),
        head,
        "nothing was committed"
    );
}

#[test]
fn sync_preserves_custom_rules_when_the_first_remote_already_has_data() {
    let remote = temp("custom-rules-remote");
    git_in(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let source = temp("custom-rules-source");
    let fresh = temp("custom-rules-local");
    sb(&source, &source, &["init"]);
    git_in(&source, &["checkout", "-q", "-B", "main"]);
    sb(
        &source,
        &source,
        &["sync", "--remote", remote.to_str().unwrap()],
    );
    sb(&fresh, &fresh, &["init"]);
    fs::write(fresh.join("rules.md"), b"A custom local rule.\n").unwrap();
    assert!(
        sb_err(
            &fresh,
            &fresh,
            &["sync", "--remote", remote.to_str().unwrap()]
        )
        .contains("share no history")
    );
    assert_eq!(
        fs::read(fresh.join("rules.md")).unwrap(),
        b"A custom local rule.\n"
    );
    assert!(!fresh.join("repos").read_dir().unwrap().any(|_| true));
}

#[test]
fn sync_keeps_same_number_same_title_tasks_and_their_original_dependencies() {
    let remote = temp("task-keys-remote");
    git_in(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let url = remote.to_str().unwrap();
    let repo = git_repo("https://example.invalid/fixtures/task-keys.git");
    let a = temp("task-keys-a");
    let b = temp("task-keys-b");
    sb(&a, &repo, &["init"]);
    git_in(&a, &["checkout", "-q", "-B", "main"]);
    sb(&a, &repo, &["add", "--no-files"]);
    sb(&a, &repo, &["sync", "--remote", url]);
    sb(&b, &repo, &["init"]);
    git_in(&b, &["checkout", "-q", "-B", "main"]);
    sb(&b, &repo, &["sync", "--remote", url]);
    for (home, blocker, dependent) in [
        (&a, "A blocker", "A dependent"),
        (&b, "B blocker", "B dependent"),
    ] {
        sb(
            home,
            &repo,
            &["task", "add", "Same title", "--body", blocker],
        );
        sb(
            home,
            &repo,
            &[
                "task",
                "add",
                "Same title",
                "--body",
                dependent,
                "--blocked-by",
                "1",
            ],
        );
        confirm_task(home, &repo, 2);
    }
    sb(&a, &repo, &["task", "done", "1"]);
    sb(&a, &repo, &["sync"]);
    let global_config = temp("task-keys-config").join("gitconfig");
    fs::write(&global_config, "").unwrap();
    // A fresh machine may have no Git identity, even when this test runner has one.
    let output = Command::new(env!("CARGO_BIN_EXE_sb"))
        .current_dir(&repo)
        .env("GIT_CONFIG_GLOBAL", global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "user.useConfigOnly")
        .env("GIT_CONFIG_VALUE_0", "true")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .env_remove("GIT_COMMITTER_NAME")
        .env_remove("GIT_COMMITTER_EMAIL")
        .arg("--home")
        .arg(&b)
        .arg("sync")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let merged = String::from_utf8(output.stdout).unwrap();
    assert!(merged.contains("Reassigned 2"), "{merged}");
    sb(&a, &repo, &["sync"]);
    for home in [a, b] {
        let d = Home { root: home }.resolve_repo(None, &repo).unwrap();
        let tasks = d.tasks().unwrap();
        for (blocker, dependent) in [("A blocker", "A dependent"), ("B blocker", "B dependent")] {
            let original = tasks.iter().find(|task| task.body == blocker).unwrap();
            assert_eq!(
                tasks
                    .iter()
                    .find(|task| task.body.starts_with(dependent))
                    .unwrap()
                    .blocked_by,
                [original.id]
            );
        }
        let ready = d.ready_tasks().unwrap();
        assert!(
            ready
                .iter()
                .any(|task| task.body.starts_with("A dependent"))
        );
        assert!(
            !ready
                .iter()
                .any(|task| task.body.starts_with("B dependent"))
        );
    }
}

#[test]
fn local_repositories_with_the_same_name_keep_distinct_dossiers() {
    // A dossier named without the folder fingerprint is still found through its recorded path.
    let home = Home {
        root: temp("local-identities-home"),
    };
    home.init().unwrap();
    let a = temp("local-identities-a").join("same-name");
    let b = temp("local-identities-b").join("same-name");
    for path in [&a, &b] {
        fs::create_dir(path).unwrap();
        git_in(path, &["init", "-q"]);
    }
    let mut unfingerprinted = home.create("local/same-name").unwrap();
    // Recorded as `sb add` records it: the root Git reports, which resolves 8.3 names on
    // Windows and /var -> /private/var on macOS.
    let recorded = secondbrain::git::repo_root(&a).unwrap();
    unfingerprinted.add_path(recorded.to_str().unwrap());
    unfingerprinted.save_meta().unwrap();
    unfingerprinted
        .add_task("Legacy task", "", None, false)
        .unwrap();
    sb(&home.root, &b, &["add", "--no-files"]);
    let b_dossier = home.resolve_repo(None, &b).unwrap();
    assert_ne!(unfingerprinted.dir, b_dossier.dir);
    assert!(b_dossier.tasks().unwrap().is_empty());
    assert_eq!(
        home.resolve_repo(None, &a).unwrap().task(1).unwrap().title,
        "Legacy task"
    );
}

#[test]
fn concurrent_decisions_preserve_every_append_and_fail_on_unreadable_data() {
    let home = Home {
        root: temp("decisions-home"),
    };
    home.init().unwrap();
    let d = home.create("local/concurrent-decisions").unwrap();
    std::thread::scope(|scope| {
        for i in 0..12 {
            let d = &d;
            scope.spawn(move || {
                d.add_decision(&format!("Fixture decision {i}")).unwrap();
            });
        }
    });
    assert_eq!(d.decisions().unwrap().len(), 12);
    let file = d.dir.join("decisions.md");
    fs::write(&file, [0xff]).unwrap();
    assert!(d.add_decision("Further decision").is_err());
    assert_eq!(fs::read(file).unwrap(), [0xff]);
}

#[test]
fn import_reads_instruction_files_once_and_export_writes_plain_formats() {
    let home = temp("port-home");
    let repo = git_repo("https://github.com/acme/port-demo.git");
    sb(&home, &repo, &["init"]);
    // Nothing to import before the repository is added.
    assert!(sb_err(&home, &repo, &["import"]).contains("sb add"));
    sb(&home, &repo, &["add", "--no-files"]);

    fs::write(repo.join("AGENTS.md"), "# Repo\n\nRun cargo fmt before a commit.\n\n<!-- secondbrain:begin -->\n## SecondBrain\nblock text\n<!-- secondbrain:end -->\n").unwrap();
    fs::write(repo.join("CLAUDE.md"), "@AGENTS.md\n").unwrap();
    fs::create_dir_all(repo.join(".cursor").join("rules")).unwrap();
    fs::write(
        repo.join(".cursor").join("rules").join("style.mdc"),
        "---\nalwaysApply: true\n---\nUse four spaces.\n",
    )
    .unwrap();
    let key = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
    fs::write(repo.join("GEMINI.md"), format!("Token {key} is the key.\n")).unwrap();
    let before = fs::read_to_string(repo.join("AGENTS.md")).unwrap();

    let plan = sb(&home, &repo, &["import", "--dry-run"]);
    assert!(
        plan.contains("AGENTS.md: 3 line(s) would be imported"),
        "{plan}"
    );
    assert!(
        sb(&home, &repo, &["rules", "show"]).contains("(none")
            || !sb(&home, &repo, &["rules", "show"]).contains("cargo fmt")
    );

    let out = sb(&home, &repo, &["import"]);
    assert!(out.contains("CLAUDE.md: nothing to import"), "{out}");
    assert!(out.contains("GEMINI.md: skipped"), "{out}");
    assert!(
        out.contains("style.mdc") && out.contains("imported"),
        "{out}"
    );
    let rules = sb(&home, &repo, &["rules", "show"]);
    assert!(rules.contains("Run cargo fmt before a commit.") && rules.contains("Use four spaces."));
    assert!(!rules.contains("block text") && !rules.contains("ghp_"));
    assert_eq!(
        fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        before,
        "the repository is untouched"
    );

    // A second import adds nothing.
    let again = sb(&home, &repo, &["import"]);
    assert!(
        again.contains("already in the rules") && !again.contains("Added to the rules"),
        "{again}"
    );

    // Export: Markdown and JSON, to stdout and to a file outside any repository.
    sb(
        &home,
        &repo,
        &["task", "add", "exported task", "--body", "details"],
    );
    let md = sb(&home, &repo, &["export"]);
    assert!(
        md.contains("## Rules") && md.contains("exported task") && md.contains("Use four spaces."),
        "{md}"
    );
    let json = sb(&home, &repo, &["export", "--format", "json"]);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["identity"], "github.com/acme/port-demo");
    assert_eq!(v["tasks"][0]["title"], "exported task");
    let target = temp("port-out").join("dossier.json");
    assert!(
        sb(
            &home,
            &repo,
            &[
                "export",
                "--format",
                "json",
                "--out",
                target.to_str().unwrap()
            ]
        )
        .contains("Wrote")
    );
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("exported task")
    );
    let inside = repo.join("dossier.md");
    let err = sb_err(&home, &repo, &["export", "--out", inside.to_str().unwrap()]);
    assert!(err.contains("inside a Git repository"), "{err}");
    assert!(!inside.exists());
    assert!(
        parse_err(&["export", "--format", "xml"]).contains("[possible values: md, json, sqlite]")
    );
}

#[test]
fn similar_repository_identities_do_not_share_a_dossier() {
    let home_path = temp("isolated-dossiers");
    let first = git_repo("https://example.invalid/team--one/project.git");
    let second = git_repo("https://example.invalid/team/one--project.git");
    let home = Home {
        root: home_path.clone(),
    };
    sb(&home_path, &first, &["init"]);
    for (repo, title) in [
        (&first, "First fixture task"),
        (&second, "Second fixture task"),
    ] {
        sb(&home_path, repo, &["add", "--no-files"]);
        sb(&home_path, repo, &["task", "add", title]);
    }
    let from_first = home.resolve_repo(None, &first).unwrap();
    let from_second = home.resolve_repo(None, &second).unwrap();
    assert_ne!(from_first.dir, from_second.dir);
    assert_eq!(from_first.task(1).unwrap().title, "First fixture task");
    assert_eq!(from_second.task(1).unwrap().title, "Second fixture task");
}

#[test]
fn add_preserves_existing_non_utf8_instruction_files() {
    let home = temp("link-home");
    let repo = git_repo("https://example.invalid/team/link-test.git");
    sb(&home, &repo, &["init"]);
    let original = [0xff, 0xfe, b'#', 0, b' ', 0, b'A', 0];
    for (name, kind) in [
        ("AGENTS.md", "agents"),
        ("CLAUDE.md", "claude"),
        ("GEMINI.md", "gemini"),
    ] {
        let path = repo.join(name);
        fs::write(&path, original).unwrap();
        assert!(sb_err(&home, &repo, &["add", "--files", kind]).contains(name));
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn cli_and_mcp_reject_invalid_task_changes_without_writing() {
    let home_path = temp("task-edit");
    let repo = git_repo("https://example.invalid/team/task-edit.git");
    let home = Home {
        root: home_path.clone(),
    };
    sb(&home_path, &repo, &["init"]);
    sb(&home_path, &repo, &["add", "--no-files"]);
    let error = sb_err(
        &home_path,
        &repo,
        &["task", "add", "Invalid task", "--blocked-by", "42"],
    );
    assert!(error.contains("no task #42"), "{error}");
    let d = home.resolve_repo(None, &repo).unwrap();
    assert!(d.tasks().unwrap().is_empty());
    sb(&home_path, &repo, &["task", "add", "First task"]);
    sb(
        &home_path,
        &repo,
        &["task", "add", "Second task", "--blocked-by", "1"],
    );
    let initial = d.task(2).unwrap();

    let error = parse_err(&["task", "set", "2", "--blocked-by", "", "--status", "bad"]);
    assert!(
        error.contains("[possible values: todo, doing, blocked, done]"),
        "{error}"
    );
    assert_eq!(d.task(2).unwrap(), initial);

    let response = mcp::handle(
        &home,
        &repo,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "update_task", "arguments": {
                "id": 2, "title": "Changed title", "blocked_by": [4294967297_u64], "author": "anthropic -> sonnet 5.6"
            } }
        }),
    )
    .unwrap();
    assert_eq!(response["result"]["isError"], true, "{response}");
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("invalid task id in blocked_by"), "{text}");
    assert_eq!(d.task(2).unwrap(), initial);
}

#[test]
fn repo_search_applies_scope_before_limiting_hits() {
    let home_path = temp("scoped-search");
    let home = Home { root: home_path };
    home.init().unwrap();
    let (many, _) = home.find_or_create("example.invalid/team/many").unwrap();
    let (one, _) = home.find_or_create("example.invalid/team/one").unwrap();
    many.set_context(&"sampleterm\n".repeat(501)).unwrap();
    one.set_context(&format!(
        "sampleterm {}",
        "longer fixture content ".repeat(30)
    ))
    .unwrap();
    secondbrain::index::search(&home, &[many, one], "sampleterm").unwrap();
    let one = home.find("example.invalid/team/one").unwrap().unwrap();
    let hits = secondbrain::index::search(&home, &[one], "sampleterm").unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
}

#[test]
fn sync_scans_each_outgoing_commit_on_first_and_later_pushes() {
    for first_push in [true, false] {
        let remote = temp("outgoing-remote");
        git_in(&remote, &["init", "-q", "--bare", "-b", "main"]);
        let url = remote.to_str().unwrap();
        let repo = git_repo("https://example.invalid/team/outgoing.git");
        let home = temp("outgoing-home");
        sb(&home, &repo, &["init"]);
        git_in(&home, &["checkout", "-q", "-B", "main"]);
        git_in(&home, &["config", "user.name", "Fixture"]);
        git_in(
            &home,
            &["config", "user.email", "fixture@localhost.invalid"],
        );
        sb(&home, &repo, &["add", "--no-files"]);
        let before = if first_push {
            git_in(&home, &["remote", "add", "origin", url]);
            String::new()
        } else {
            sb(&home, &repo, &["sync", "--remote", url]);
            git_in(&remote, &["for-each-ref", "refs/heads"])
        };
        let sample = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
        let path = home.join("transient note.md");
        fs::write(&path, format!("fixture {sample}\n")).unwrap();
        git_in(&home, &["add", "-A"]);
        git_in(&home, &["commit", "-qm", "Add a fixture note"]);
        fs::remove_file(path).unwrap();
        git_in(&home, &["add", "-A"]);
        git_in(&home, &["commit", "-qm", "Remove the fixture note"]);

        let error = sb_err(&home, &repo, &["sync"]);
        assert!(
            error.contains("transient note.md") && error.contains("Nothing was pushed"),
            "{error}"
        );
        assert_eq!(git_in(&remote, &["for-each-ref", "refs/heads"]), before);
    }
}

/// Joins pieces at run time so this file never holds a whole secret-looking sample.
fn pieces(parts: &[&str]) -> String {
    parts.concat()
}

#[test]
fn kb_stores_searches_and_organizes_sources_without_opening_originals() {
    let home = temp("kb-home");
    let repo = git_repo("https://github.com/acme/kb-demo.git");
    let files = temp("kb-files");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(
        &home,
        &repo,
        &["task", "add", "Renew the supplier contract"],
    );
    let ignore = fs::read_to_string(home.join(".gitignore")).unwrap();
    assert!(
        ignore.contains("kb.db") && ignore.contains("originals/"),
        "{ignore}"
    );

    let extract = files.join("extract.md");
    fs::write(
        &extract,
        "# Supplier contract\n\nThe renewal is due in March.\n\n## Payment\n\nInvoices are paid within 30 days.\n",
    )
    .unwrap();
    let original = files.join("contract (final).pdf");
    let bytes = [0xff_u8, 0xfe, 0x00, 0x01, 0x02];
    fs::write(&original, bytes).unwrap();
    let added = sb(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Supplier contract 2026",
            "--text-file",
            extract.to_str().unwrap(),
            "--original",
            original.to_str().unwrap(),
            "--para",
            "area",
            "--tag",
            "Contract,2026",
            "--task",
            "1",
            "--summary",
            "Signed contract, renewal due in March",
        ],
    );
    assert!(added.contains("Added source #1"), "{added}");
    let kept: Vec<PathBuf> = fs::read_dir(home.join("originals"))
        .unwrap()
        .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(
        kept[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("1-contract")
    );
    assert_eq!(fs::read(&kept[0]).unwrap(), bytes);
    // sb never opens an original again: removing it changes nothing.
    fs::remove_file(&kept[0]).unwrap();

    let found = sb(&home, &repo, &["kb", "search", "renewal"]);
    assert!(
        found.contains("src#1 [area] Supplier contract 2026"),
        "{found}"
    );
    assert!(
        found.contains("[renewal]"),
        "snippet marks the match: {found}"
    );
    assert!(sb(&home, &repo, &["search", "renewal"]).contains("src#1"));
    assert!(sb(&home, &repo, &["kb", "show", "1", "--chunk", "1"]).contains("due in March"));
    assert!(
        sb(&home, &repo, &["kb", "show", "1"]).contains("Signed contract, renewal due in March")
    );
    assert!(sb(&home, &repo, &["context"]).contains("## Sources (1: project 0, area 1"));
    assert!(sb(&home, &repo, &["kb", "list", "--task", "1"]).contains("#1  area"));
    assert!(sb(&home, &repo, &["kb", "list", "--json"]).contains("\"para\": \"area\""));

    assert!(
        sb_err(
            &home,
            &repo,
            &[
                "kb",
                "add",
                "Again",
                "--text-file",
                extract.to_str().unwrap()
            ]
        )
        .contains("already stored as source #1")
    );
    assert!(
        parse_err(&["kb", "add", "Bad", "--para", "inbox"])
            .contains("[possible values: project, area, resource, archive]")
    );

    sb(&home, &repo, &["kb", "move", "1", "archive"]);
    assert!(sb(&home, &repo, &["kb", "list", "--para", "area"]).contains("No sources"));
    assert!(sb(&home, &repo, &["kb", "list", "--para", "archive"]).contains("#1  archive"));
    let tagged = sb(
        &home,
        &repo,
        &["kb", "tag", "1", "--add", "legal", "--remove", "2026"],
    );
    assert!(
        tagged.contains("contract, legal")
            && !tagged.contains("legal, 2026")
            && !tagged.contains("(2026"),
        "{tagged}"
    );
    assert!(sb(&home, &repo, &["kb", "search", "legal"]).contains("src#1"));
    assert!(sb(&home, &repo, &["kb", "stats"]).contains("1 sources"));

    // The same origin again is a new revision; only the latest is current.
    let one = files.join("one.md");
    let two = files.join("two.md");
    fs::write(&one, "Pricing page, first version").unwrap();
    fs::write(&two, "Pricing page, second version").unwrap();
    let origin = "https://example.invalid/pricing";
    sb(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Pricing",
            "--text-file",
            one.to_str().unwrap(),
            "--origin",
            origin,
        ],
    );
    let second = sb(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Pricing",
            "--text-file",
            two.to_str().unwrap(),
            "--origin",
            origin,
        ],
    );
    assert!(second.contains("rev 2"), "{second}");
    let listing = sb(&home, &repo, &["kb", "list"]);
    assert!(
        listing.contains("#3") && !listing.contains("#2 "),
        "{listing}"
    );
    let removed = sb(&home, &repo, &["kb", "rm", "3"]);
    assert!(removed.contains("Removed source #3"));
    assert!(
        sb(&home, &repo, &["kb", "list"]).contains("#2 "),
        "the earlier revision is current again"
    );

    // Text that looks like a secret needs an explicit decision.
    let secret = files.join("secret.md");
    fs::write(
        &secret,
        format!(
            "token {}\n",
            pieces(&["ghp_", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8"])
        ),
    )
    .unwrap();
    let refused = sb_err(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Token note",
            "--text-file",
            secret.to_str().unwrap(),
        ],
    );
    assert!(refused.contains("secrets or personal data"), "{refused}");
    assert!(
        sb(
            &home,
            &repo,
            &[
                "kb",
                "add",
                "Token note",
                "--text-file",
                secret.to_str().unwrap(),
                "--allow-sensitive"
            ]
        )
        .contains("Added source")
    );

    // Originals are never deleted by sb.
    let again = files.join("again.md");
    fs::write(&again, "Second original").unwrap();
    let doc = files.join("doc.docx");
    fs::write(&doc, b"PK").unwrap();
    sb(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Doc",
            "--text-file",
            again.to_str().unwrap(),
            "--original",
            doc.to_str().unwrap(),
        ],
    );
    let id = sb(&home, &repo, &["kb", "list", "--para", "resource"]);
    let doc_id = id
        .lines()
        .find(|l| l.contains("Doc"))
        .unwrap()
        .trim_start_matches('#')
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    let removed = sb(&home, &repo, &["kb", "rm", &doc_id]);
    assert!(removed.contains("never deletes originals"), "{removed}");
    let left = fs::read_dir(home.join("originals"))
        .unwrap()
        .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
        .count();
    assert_eq!(left, 1);
    assert!(sb(&home, &repo, &["kb", "stats"]).contains("originals without a source"));
}

#[test]
fn mcp_sources_round_trip() {
    let home = temp("kb-mcp-home");
    let repo = git_repo("https://github.com/acme/kb-mcp.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let store = Home { root: home.clone() };
    let tool = |name: &str, args: serde_json::Value| {
        let r = mcp::handle(
            &store,
            &repo,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
        )
        .unwrap();
        (
            r["result"]["isError"].as_bool().unwrap(),
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    };
    let (err, text) = tool(
        "add_source",
        json!({"title": "Meeting notes", "text": "# Notes\n\nWe agreed to ship the beta on Friday.", "kind": "chat",
               "tags": ["meeting", "beta"], "summary": "Beta ship date", "para": "project", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(!err && text.contains("Added source #1"), "{text}");
    let (err, text) = tool("search_sources", json!({"query": "beta friday"}));
    assert!(
        !err && text.contains("src#1 [project] Meeting notes"),
        "{text}"
    );
    let (err, text) = tool("get_source", json!({"id": 1, "chunk": 1}));
    assert!(!err && text.contains("ship the beta"), "{text}");
    for (name, args, reason) in [
        (
            "get_source",
            json!({"id": 1, "chunk": 0}),
            "chunk must be 1 or more",
        ),
        (
            "get_source",
            json!({"id": 1, "budget": 0}),
            "budget must be 1 or more",
        ),
        (
            "get_context",
            json!({"budget": 0}),
            "budget must be 1 or more",
        ),
    ] {
        let (err, text) = tool(name, args);
        assert!(err && text.contains(reason), "{name}: {text}");
    }
    for (name, args) in [
        ("get_source", json!({"id": 1, "budget": 500})),
        ("get_source", json!({"id": 1})),
        ("get_context", json!({"budget": 500})),
        ("get_context", json!({})),
    ] {
        let (err, text) = tool(name, args);
        assert!(!err, "{name}: {text}");
    }
    let (err, text) = tool(
        "update_source",
        json!({"id": 1, "para": "archive", "add_tags": ["done"], "remove_tags": ["beta"], "by": "google -> Gemini Pro"}),
    );
    assert!(
        !err && text.contains("archive") && text.contains("meeting, done"),
        "{text}"
    );
    let (err, text) = tool("get_source", json!({"id": 1, "chunk": 1}));
    assert!(
        !err && text.contains("updated by google -> Gemini Pro"),
        "{text}"
    );
    let (err, text) = tool("list_sources", json!({"para": "archive"}));
    assert!(!err && text.contains("#1"), "{text}");
    let (err, text) = tool(
        "add_source",
        json!({"title": "", "text": "x", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(err && text.contains("needs a title"), "{text}");
    let (err, text) = tool(
        "add_source",
        json!({"title": "T", "text": "x", "original_path": "relative.pdf", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(err && text.contains("absolute"), "{text}");
    let (err, text) = tool("get_source", json!({"id": 99}));
    assert!(err && text.contains("no source #99"), "{text}");
    // Without a usable index the answer says so and still lists the sources.
    let (err, text) = tool("search", json!({"query": "beta friday"}));
    assert!(!err && !text.contains("search index"), "{text}");
    for file in ["index.db", "index.db-wal", "index.db-shm"] {
        let _ = fs::remove_file(home.join(file));
    }
    fs::create_dir(home.join("index.db")).unwrap();
    let (err, text) = tool("search", json!({"query": "beta friday"}));
    assert!(
        !err && text.starts_with("The search index could not be used, "),
        "{text}"
    );
    assert!(text.contains("src#1 [archive] Meeting notes"), "{text}");
}

#[test]
fn kb_compact_removes_duplicates_and_search_still_finds_the_kept_text() {
    let home = temp("kbc-home");
    let repo = git_repo("https://github.com/acme/kbc-demo.git");
    let files = temp("kbc-files");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let words = |p: &str, n: usize| {
        (0..n)
            .map(|i| format!("{p}{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let add = |title: &str, text: String, extra: &[&str]| {
        let file = files.join(format!("{title}.md"));
        fs::write(&file, text).unwrap();
        let mut args = vec!["kb", "add", title, "--text-file", file.to_str().unwrap()];
        args.extend_from_slice(extra);
        sb(&home, &repo, &args)
    };
    let section = |heading: &str, body: String| format!("# {heading}\n\n{body}\n\n");
    let alpha = section("Alpha", words("alpha", 150));
    add(
        "One",
        format!("{alpha}{}", section("Beta", words("beta", 150))),
        &[],
    );
    add(
        "Two",
        format!("{alpha}{}", section("Gamma", words("gamma", 150))),
        &[],
    );
    let delta = format!("{} extra", words("delta", 149));
    add(
        "Three",
        format!(
            "{}{}",
            section("Delta", words("delta", 150)),
            section("Epsilon", words("epsilon", 150))
        ),
        &[],
    );
    add(
        "Four",
        format!(
            "{}{}",
            section("Delta", delta),
            section("Zeta", words("zeta", 150))
        ),
        &[],
    );
    let origin = ["--origin", "https://example.invalid/pricing"];
    add("Pricing", "Pricing page, oldrevisionword".into(), &origin);
    add("Pricing", "Pricing page, newrevisionword".into(), &origin);
    add(
        "Blob",
        format!("# Notes\n\nkeepme words\n\n{}\n", "QUJD".repeat(60)),
        &["--allow-sensitive"],
    );

    let dry = sb(&home, &repo, &["kb", "compact", "--dry-run"]);
    for expected in [
        "Dry run",
        "superseded revisions: 1",
        "exact duplicate chunks: 1",
        "near-duplicate chunks: 1",
        "base64 blobs: 1",
    ] {
        assert!(dry.contains(expected), "{expected}: {dry}");
    }
    assert!(sb(&home, &repo, &["kb", "show", "2"]).contains("[chunk 1/2]"));
    assert!(sb(&home, &repo, &["kb", "show", "5"]).contains("oldrevisionword"));
    assert!(sb(&home, &repo, &["kb", "show", "7"]).contains("QUJDQUJD"));

    let done = sb(&home, &repo, &["kb", "compact"]);
    assert!(done.contains("Compacted"), "{done}");
    assert!(sb(&home, &repo, &["kb", "show", "2"]).contains("[chunk 1/1]"));
    assert!(sb(&home, &repo, &["kb", "show", "4"]).contains("[chunk 1/1]"));
    assert!(sb(&home, &repo, &["kb", "show", "1"]).contains("[chunk 2/2]"));
    assert!(
        sb_err(&home, &repo, &["kb", "show", "5"]).contains("no source #5"),
        "the superseded revision is gone"
    );
    let blob = sb(&home, &repo, &["kb", "show", "7"]);
    assert!(
        blob.contains("keepme") && !blob.contains("QUJDQUJD"),
        "{blob}"
    );

    assert!(sb(&home, &repo, &["kb", "search", "gamma7"]).contains("src#2"));
    assert!(sb(&home, &repo, &["kb", "search", "zeta7"]).contains("src#4"));
    assert!(sb(&home, &repo, &["kb", "search", "newrevisionword"]).contains("src#6"));
    let kept = sb(&home, &repo, &["kb", "search", "alpha7"]);
    assert!(kept.contains("src#1") && !kept.contains("src#2"), "{kept}");
    let kept = sb(&home, &repo, &["kb", "search", "delta7"]);
    assert!(kept.contains("src#3") && !kept.contains("src#4"), "{kept}");

    let again = sb(&home, &repo, &["kb", "compact"]);
    assert!(
        again.contains("superseded revisions: 0")
            && again.contains("exact duplicate chunks: 0")
            && again.contains("near-duplicate chunks: 0"),
        "{again}"
    );
}

#[test]
fn pack_merge_remaps_dependencies_and_sources_and_validates_before_writing() {
    let sender = temp("pack-sender");
    let target = temp("pack-target");
    let blocked = temp("pack-blocked");
    let files = temp("pack-transfer");
    let repo = git_repo("https://example.invalid/audit/pack.git");
    for home in [&sender, &target, &blocked] {
        sb(home, &repo, &["init"]);
        sb(home, &repo, &["add", "--no-files"]);
    }

    sb(
        &sender,
        &repo,
        &["task", "add", "Verify spreadsheet totals"],
    );
    sb(
        &sender,
        &repo,
        &["task", "add", "Approve spreadsheet", "--blocked-by", "1"],
    );
    let sender_dossier = Home::resolve(Some(&sender))
        .unwrap()
        .resolve_repo(None, &repo)
        .unwrap();
    sender_dossier.set_context("Spreadsheet review").unwrap();
    let text = files.join("totals.txt");
    fs::write(&text, "Synthetic quarterly totals.").unwrap();
    sb(
        &sender,
        &repo,
        &[
            "kb",
            "add",
            "Totals worksheet",
            "--task",
            "1",
            "--text-file",
            text.to_str().unwrap(),
        ],
    );
    let pack = files.join("audit.sbkb");
    let pack = pack.to_str().unwrap();
    sb(
        &sender,
        &repo,
        &["export", "--format", "sqlite", "--out", pack],
    );

    sb(
        &target,
        &repo,
        &["task", "add", "Prepare presentation slides"],
    );
    sb(&target, &repo, &["import", "--pack", pack]);
    let target_dossier = Home::resolve(Some(&target))
        .unwrap()
        .resolve_repo(None, &repo)
        .unwrap();
    assert_eq!(target_dossier.task(2).unwrap().blocked_by, [3]);
    assert_eq!(
        target_dossier.task(3).unwrap().title,
        "Verify spreadsheet totals"
    );
    assert!(sb(&target, &repo, &["kb", "list", "--task", "3"]).contains("Totals worksheet"));
    assert!(!sb(&target, &repo, &["kb", "list", "--task", "1"]).contains("Totals worksheet"));
    confirm_task(&target, &repo, 2);
    assert!(!sb(&target, &repo, &["task", "ready"]).contains("Approve spreadsheet"));
    sb(&target, &repo, &["task", "done", "3"]);
    assert!(sb(&target, &repo, &["task", "ready"]).contains("Approve spreadsheet"));

    let again = sb(&target, &repo, &["import", "--pack", pack]);
    assert!(
        again.contains("tasks: 0 added, 2 already present"),
        "{again}"
    );
    assert!(again.contains("sources: 0 imported"), "{again}");

    let blocked_dossier = Home::resolve(Some(&blocked))
        .unwrap()
        .resolve_repo(None, &repo)
        .unwrap();
    fs::create_dir(blocked_dossier.dir.join("context.md")).unwrap();
    let error = sb_err(&blocked, &repo, &["import", "--pack", pack]);
    assert!(error.contains("context.md"), "{error}");
    assert!(!secondbrain::kb::db_path(&blocked_dossier).exists());
    assert!(blocked_dossier.tasks().unwrap().is_empty());
}

#[test]
fn pack_import_derives_chunk_order_and_tokens_instead_of_trusting_the_pack() {
    let sender = temp("pack-tamper-sender");
    let target = temp("pack-tamper-target");
    let files = temp("pack-tamper-files");
    let repo = git_repo("https://example.invalid/audit/tamper.git");
    for home in [&sender, &target] {
        sb(home, &repo, &["init"]);
        sb(home, &repo, &["add", "--no-files"]);
    }
    let text = files.join("notes.txt");
    fs::write(&text, "Synthetic meeting notes.").unwrap();
    sb(
        &sender,
        &repo,
        &[
            "kb",
            "add",
            "Meeting notes",
            "--text-file",
            text.to_str().unwrap(),
        ],
    );
    let pack = files.join("tamper.sbkb");
    sb(
        &sender,
        &repo,
        &[
            "export",
            "--format",
            "sqlite",
            "--out",
            pack.to_str().unwrap(),
        ],
    );
    rusqlite::Connection::open(&pack)
        .unwrap()
        .execute_batch("UPDATE chunks SET ord = -1, tokens = -5")
        .unwrap();

    sb(
        &target,
        &repo,
        &["import", "--pack", pack.to_str().unwrap()],
    );
    let shown = sb(&target, &repo, &["kb", "show", "1", "--budget", "500"]);
    assert!(shown.contains("[chunk 1/1]"), "{shown}");
    let found = sb(&target, &repo, &["kb", "search", "meeting"]);
    assert!(found.contains("Meeting notes"), "{found}");
    // What is shown hides a negative order, so read what was stored.
    let dossier = Home::resolve(Some(&target))
        .unwrap()
        .resolve_repo(None, &repo)
        .unwrap();
    let stored: (i64, i64) = rusqlite::Connection::open(dossier.dir.join("kb.db"))
        .unwrap()
        .query_row("SELECT ord, tokens FROM chunks", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert!(stored.0 == 0 && stored.1 > 0, "{stored:?}");
}

#[test]
fn pack_import_derives_the_text_hash_instead_of_trusting_the_pack() {
    let sender = temp("pack-hash-sender");
    let target = temp("pack-hash-target");
    let scratch = temp("pack-hash-scratch");
    let files = temp("pack-hash-files");
    let repo = git_repo("https://example.invalid/audit/hash.git");
    for home in [&sender, &target, &scratch] {
        sb(home, &repo, &["init"]);
        sb(home, &repo, &["add", "--no-files"]);
    }
    let add = |home: &Path, title: &str, name: &str, body: &str| {
        let path = files.join(name);
        fs::write(&path, body).unwrap();
        sb(
            home,
            &repo,
            &["kb", "add", title, "--text-file", path.to_str().unwrap()],
        )
    };
    let export = |home: &Path, name: &str| {
        let pack = files.join(name);
        sb(
            home,
            &repo,
            &[
                "export",
                "--format",
                "sqlite",
                "--out",
                pack.to_str().unwrap(),
            ],
        );
        pack
    };
    let first_hash = |pack: &Path| -> String {
        rusqlite::Connection::open(pack)
            .unwrap()
            .query_row(
                "SELECT text_hash FROM sources ORDER BY id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };

    add(
        &sender,
        "Meeting notes",
        "notes.txt",
        "Synthetic meeting notes.",
    );
    add(
        &sender,
        "Second note",
        "second.txt",
        "Second synthetic note.",
    );
    // The hash of a different source already in the target, and of a text added there later.
    add(
        &target,
        "Design record",
        "local.txt",
        "Local design decision record.",
    );
    let local_hash = first_hash(&export(&target, "target.sbkb"));
    let later = "Unrelated text added later.";
    add(&scratch, "Later", "later.txt", later);
    let later_hash = first_hash(&export(&scratch, "scratch.sbkb"));

    let pack = export(&sender, "forged.sbkb");
    let conn = rusqlite::Connection::open(&pack).unwrap();
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM sources ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    conn.execute(
        "UPDATE sources SET text_hash = ?1 WHERE id = ?2",
        rusqlite::params![local_hash, ids[0]],
    )
    .unwrap();
    conn.execute(
        "UPDATE sources SET text_hash = ?1 WHERE id = ?2",
        rusqlite::params![later_hash, ids[1]],
    )
    .unwrap();
    drop(conn);

    // A forged hash does not make a pack source look like a different local one.
    let pack_arg = pack.to_str().unwrap();
    let imported = sb(&target, &repo, &["import", "--pack", pack_arg]);
    assert!(imported.contains("sources: 2 imported"), "{imported}");
    let listed = sb(&target, &repo, &["kb", "list"]);
    assert!(
        listed.contains("Meeting notes") && listed.contains("Design record"),
        "{listed}"
    );
    // Nor does it block unrelated text added later.
    let added = add(&target, "Later", "later.txt", later);
    assert!(!added.contains("already stored"), "{added}");
    // The same pack again, and the same text again, are still recognised.
    let again = sb(&target, &repo, &["import", "--pack", pack_arg]);
    assert!(again.contains("sources: 0 imported"), "{again}");
    let path = files.join("notes.txt");
    let dup = sb_err(
        &target,
        &repo,
        &["kb", "add", "Copy", "--text-file", path.to_str().unwrap()],
    );
    assert!(dup.contains("already stored"), "{dup}");
    // A pack exported before the import still merges as already present.
    let honest = sb(
        &target,
        &repo,
        &[
            "import",
            "--pack",
            files.join("target.sbkb").to_str().unwrap(),
        ],
    );
    assert!(honest.contains("sources: 0 imported"), "{honest}");
}

#[test]
fn repository_pack_round_trips_between_homes_and_refuses_unsafe_packs() {
    let home = temp("pack-home");
    let other = temp("pack-other");
    let repo = git_repo("https://github.com/acme/pack-demo.git");
    let files = temp("pack-files");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(
        &home,
        &repo,
        &["task", "add", "Renew the supplier contract"],
    );
    sb(&home, &repo, &["decide", "Keep sources per repository"]);
    let dossier = fs::read_dir(home.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(dossier.join("context.md"), "Pack demo state\n").unwrap();
    let extract = files.join("extract.md");
    fs::write(&extract, "# Contract\n\nThe renewal is due in March.\n").unwrap();
    let original = files.join("contract.pdf");
    fs::write(&original, [0xff_u8, 0x00, 0x01]).unwrap();
    sb(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Supplier contract",
            "--text-file",
            extract.to_str().unwrap(),
            "--original",
            original.to_str().unwrap(),
            "--tag",
            "contract",
            "--task",
            "1",
        ],
    );

    // Refusals on export.
    let inside = repo.join("out.sbkb");
    let sqlite = |out: &Path| {
        vec![
            "export".to_string(),
            "--format".into(),
            "sqlite".into(),
            "--out".into(),
            out.to_str().unwrap().into(),
        ]
    };
    let run_with = |home: &Path, cwd: &Path, args: Vec<String>| {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        sb(home, cwd, &refs)
    };
    let err_with = |home: &Path, cwd: &Path, args: Vec<String>| {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        sb_err(home, cwd, &refs)
    };
    let e = err_with(&home, &repo, sqlite(&inside));
    assert!(e.contains("inside a Git repository"), "{e}");
    assert!(!inside.exists());
    let e = sb_err(&home, &repo, &["export", "--format", "sqlite"]);
    assert!(e.contains("--out"), "{e}");
    let md_in_repo = repo.join("md");
    let e = sb_err(
        &home,
        &repo,
        &["kb", "export", "--out", md_in_repo.to_str().unwrap()],
    );
    assert!(e.contains("inside a Git repository"), "{e}");

    let pack = files.join("demo.sbkb");
    let done = run_with(&home, &repo, sqlite(&pack));
    assert!(done.contains("1 source(s)"), "{done}");
    let e = err_with(&home, &repo, sqlite(&pack));
    assert!(e.contains("exists already"), "{e}");
    let bytes = fs::read(&pack).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains("contract.pdf"),
        "no original name in the pack"
    );
    let pack_arg = pack.to_str().unwrap();

    // Round trip into a second home.
    sb(&other, &files, &["init"]);
    let dry = sb(&other, &files, &["import", "--pack", pack_arg, "--dry-run"]);
    assert!(
        dry.contains("Dry run") && dry.contains("would create"),
        "{dry}"
    );
    assert_eq!(fs::read_dir(other.join("repos")).unwrap().count(), 0);
    let done = sb(&other, &files, &["import", "--pack", pack_arg]);
    assert!(done.contains("sources: 1 imported"), "{done}");
    let imported = fs::read_dir(other.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read_to_string(imported.join("context.md")).unwrap(),
        "Pack demo state\n"
    );
    let repo_spec = ["--repo", "github.com/acme/pack-demo"];
    let with_repo = |args: &[&str]| {
        let mut all: Vec<&str> = args.to_vec();
        all.extend_from_slice(&repo_spec);
        sb(&other, &files, &all)
    };
    assert!(with_repo(&["kb", "list", "--task", "1"]).contains("Supplier contract"));
    assert!(with_repo(&["kb", "search", "renewal"]).contains("Supplier contract"));
    assert!(with_repo(&["task", "list"]).contains("Renew the supplier contract"));
    assert!(
        fs::read_to_string(imported.join("decisions.md"))
            .unwrap()
            .contains("Keep sources per repository")
    );
    assert_eq!(
        fs::read_to_string(imported.join("paths.json"))
            .unwrap()
            .trim(),
        "[]",
        "no checkout path travels in a pack"
    );
    assert!(!other.join("originals").exists());

    // Merging again adds nothing.
    let again = sb(&other, &files, &["import", "--pack", pack_arg]);
    assert!(again.contains("sources: 0 imported"), "{again}");
    assert!(again.contains("1 already present"), "{again}");
    assert_eq!(
        fs::read_to_string(imported.join("decisions.md"))
            .unwrap()
            .matches("Keep sources")
            .count(),
        1
    );

    // Replace backs up first.
    let replaced = sb(&other, &files, &["import", "--pack", pack_arg, "--replace"]);
    assert!(
        replaced.contains("Backup of the previous dossier"),
        "{replaced}"
    );
    assert!(other.join("backups").is_dir());
    assert!(with_repo(&["kb", "list"]).contains("Supplier contract"));

    // Markdown export.
    let md = files.join("md");
    let done = sb(
        &home,
        &repo,
        &[
            "kb",
            "export",
            "--format",
            "md",
            "--out",
            md.to_str().unwrap(),
        ],
    );
    assert!(done.contains("1 source(s)"), "{done}");
    let file = fs::read_dir(&md).unwrap().next().unwrap().unwrap().path();
    let text = fs::read_to_string(file).unwrap();
    assert!(
        text.starts_with("---\nid: 1\ntitle: \"Supplier contract\""),
        "{text}"
    );
    assert!(text.contains("renewal is due in March"));
    let e = sb_err(
        &home,
        &repo,
        &["kb", "export", "--out", md.to_str().unwrap()],
    );
    assert!(e.contains("not empty"), "{e}");

    // Refusals on import: other repository, newer schema, secrets, unexpected file, not a pack.
    let third = git_repo("https://github.com/acme/elsewhere.git");
    sb(&home, &third, &["add", "--no-files"]);
    let e = sb_err(
        &home,
        &third,
        &[
            "import",
            "--pack",
            pack_arg,
            "--repo",
            "github.com/acme/elsewhere",
        ],
    );
    assert!(e.contains("belongs to"), "{e}");
    let tamper = |name: &str, sql: &str| {
        let copy = files.join(name);
        fs::copy(&pack, &copy).unwrap();
        rusqlite::Connection::open(&copy)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        copy
    };
    let newer = tamper(
        "newer.sbkb",
        "UPDATE meta SET value = '99' WHERE key = 'schema_version'",
    );
    let e = sb_err(
        &other,
        &files,
        &["import", "--pack", newer.to_str().unwrap()],
    );
    assert!(e.contains("newer SecondBrain"), "{e}");
    let secret = pieces(&["AKIA", "IOSFODNN7", "EXAMPLE"]);
    let leaky = tamper(
        "leaky.sbkb",
        &format!("UPDATE chunks SET text = text || ' {secret}'"),
    );
    let e = sb_err(
        &other,
        &files,
        &["import", "--pack", leaky.to_str().unwrap(), "--replace"],
    );
    assert!(e.contains("secrets or personal data"), "{e}");
    let odd = tamper(
        "odd.sbkb",
        "INSERT INTO dossier_files (path, content) VALUES ('paths.json', '[]')",
    );
    let e = sb_err(&other, &files, &["import", "--pack", odd.to_str().unwrap()]);
    assert!(e.contains("unexpected file"), "{e}");
    let plain = files.join("plain.sbkb");
    fs::write(&plain, "not a database").unwrap();
    let e = sb_err(
        &other,
        &files,
        &["import", "--pack", plain.to_str().unwrap()],
    );
    assert!(
        e.contains("not a SecondBrain pack") || e.contains("opening"),
        "{e}"
    );
}

#[test]
fn a_moved_local_repository_keeps_its_dossier_through_relink() {
    let home = temp("relink-home");
    let parent = temp("relink-parent");
    let old = parent.join("first");
    fs::create_dir_all(&old).unwrap();
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&old)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    sb(&home, &old, &["init"]);
    sb(&home, &old, &["add", "--no-files"]);
    sb(&home, &old, &["task", "add", "Keep me"]);
    let identity = sb(&home, &old, &["repos"])
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert!(identity.starts_with("local/first@"), "{identity}");

    let new = parent.join("second");
    fs::rename(&old, &new).unwrap();

    // Without relink the moved folder looks like a new, empty repository.
    assert!(sb_err(&home, &new, &["task", "list"]).contains("not added yet"));
    assert!(sb_err(&home, &new, &["doctor"]).contains("sb relink"));

    // A GitHub repository has nothing to relink.
    let out = sb(&home, &new, &["relink", &identity]);
    assert!(out.contains("Relinked") && out.contains(&identity), "{out}");
    assert!(sb(&home, &new, &["task", "list"]).contains("Keep me"));
    assert!(sb(&home, &new, &["repos"]).contains(new.file_name().unwrap().to_str().unwrap()));
    assert!(!sb(&home, &new, &["doctor"]).contains("no longer exists"));
    // Running it again changes nothing.
    assert!(sb(&home, &new, &["relink", &identity]).contains("Relinked"));
    assert!(sb(&home, &new, &["task", "list"]).contains("Keep me"));
}

#[test]
fn a_recreated_folder_does_not_attach_to_the_old_local_dossier() {
    let home = temp("relink-stale-home");
    let parent = temp("relink-stale-parent");
    let old = parent.join("first");
    let git = |dir: &std::path::Path, args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    fs::create_dir_all(&old).unwrap();
    git(&old, &["init", "-q"]);
    git(&old, &["commit", "-q", "--allow-empty", "-m", "one"]);
    sb(&home, &old, &["init"]);
    sb(&home, &old, &["add", "--no-files"]);
    sb(&home, &old, &["task", "add", "Keep me"]);
    let identity = sb(&home, &old, &["repos"])
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    let new = parent.join("second");
    fs::rename(&old, &new).unwrap();
    sb(&home, &new, &["relink", &identity]);
    assert!(sb(&home, &new, &["task", "list"]).contains("Keep me"));

    // The folder is deleted and recreated as a different repository with its own history.
    fs::remove_dir_all(&new).unwrap();
    fs::create_dir_all(&new).unwrap();
    git(&new, &["init", "-q"]);
    git(&new, &["commit", "-q", "--allow-empty", "-m", "other"]);
    assert!(sb_err(&home, &new, &["task", "list"]).contains("not added yet"));
}

#[test]
fn relink_refuses_a_github_dossier_and_a_folder_that_holds_work() {
    let home = temp("relink-refuse-home");
    let gh = git_repo("https://example.invalid/fixtures/remote.git");
    sb(&home, &gh, &["init"]);
    sb(&home, &gh, &["add", "--no-files"]);
    let err = sb_err(&home, &gh, &["relink", "remote"]);
    assert!(err.contains("GitHub remote"), "{err}");

    let a = temp("relink-a");
    let b = temp("relink-b");
    for p in [&a, &b] {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        sb(&home, p, &["add", "--no-files"]);
        sb(&home, p, &["task", "add", "Own work"]);
    }
    let first = sb(&home, &a, &["repos"]);
    let identity = first
        .lines()
        .find(|l| l.contains(a.file_name().unwrap().to_str().unwrap()))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .to_string();
    let err = sb_err(&home, &b, &["relink", &identity]);
    assert!(err.contains("already belongs"), "{err}");
}

#[test]
fn relink_leaves_the_existing_dossier_in_place_on_a_history_mismatch() {
    let home = temp("relink-history-home");
    let parent = temp("relink-history-checkouts");
    let source = parent.join("source");
    let destination = parent.join("destination");
    sb(&home, &parent, &["init"]);
    for (checkout, message) in [(&source, "First history"), (&destination, "Other history")] {
        fs::create_dir(checkout).unwrap();
        git_in(checkout, &["init", "-q"]);
        git_in(
            checkout,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                message,
            ],
        );
        sb(&home, checkout, &["add", "--no-files"]);
    }
    let data = Home::resolve(Some(&home)).unwrap();
    let existing = data.resolve_repo(None, &destination).unwrap();
    let before = fs::read(existing.dir.join(secondbrain::store::PATHS_FILE)).unwrap();
    let error = sb_err(&home, &destination, &["relink", "source"]);
    assert!(error.contains("different Git history"), "{error}");
    assert_eq!(
        fs::read(existing.dir.join(secondbrain::store::PATHS_FILE)).unwrap(),
        before
    );
}

#[test]
fn relink_resolves_the_destination_to_the_transferred_dossier() {
    let home = temp("relink-transfer-home");
    let source = temp("relink-transfer-source");
    let destination = temp("relink-transfer-dest");
    git_in(&source, &["init", "-q"]);
    git_in(&destination, &["init", "-q"]);
    sb(&home, &source, &["init"]);
    sb(&home, &source, &["add", "--no-files"]);
    sb(&home, &source, &["task", "add", "Transferred work"]);
    sb(&home, &destination, &["add", "--no-files"]);

    let data = Home::resolve(Some(&home)).unwrap();
    let source_dossier = data.resolve_repo(None, &source).unwrap();
    sb(
        &home,
        &destination,
        &["relink", &source_dossier.meta.identity],
    );
    assert!(sb(&home, &destination, &["task", "list"]).contains("Transferred work"));
}

#[test]
fn relink_moves_a_github_dossier_to_a_checkout_whose_remote_is_gone() {
    let home = temp("relink-gone-home");
    let repo = git_repo("https://github.com/o/gone.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Keep me"]);
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };

    // While the remote exists there is nothing to relink.
    let err = sb_err(&home, &repo, &["relink", "github.com/o/gone"]);
    assert!(err.contains("GitHub remote"), "{err}");

    git(&["remote", "remove", "origin"]);
    let out = sb(&home, &repo, &["relink", "github.com/o/gone"]);
    assert!(out.contains("Relinked") && out.contains("local/"), "{out}");
    assert!(sb(&home, &repo, &["task", "list"]).contains("Keep me"));
    let repos = sb(&home, &repo, &["repos"]);
    assert!(
        repos.contains("local/") && !repos.contains("github.com/o/gone"),
        "{repos}"
    );
    assert!(!sb(&home, &repo, &["doctor"]).contains("no longer exists"));
}

#[test]
fn relink_moves_a_local_dossier_to_the_github_remote_added_later() {
    let home = temp("relink-publish-home");
    let parent = temp("relink-publish-checkouts");
    let repo = parent.join("proj");
    let clone = parent.join("clone");
    let url = "https://github.com/o/published.git";
    let commit = |at: &Path, message: &str| {
        git_in(
            at,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                message,
            ],
        )
    };
    fs::create_dir(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    commit(&repo, "Start");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Keep me"]);
    sb(&home, &repo, &["decide", "Keep this too"]);
    git_in(&parent, &["clone", "-q", "proj", "clone"]);
    git_in(&clone, &["remote", "remove", "origin"]);

    // The old folder still finds its dossier, and doctor and add name the command.
    git_in(&repo, &["remote", "add", "origin", url]);
    assert!(sb(&home, &repo, &["task", "list"]).contains("Keep me"));
    let found = sb_err(&home, &repo, &["doctor"]);
    assert!(found.contains("sb relink local/proj@"), "{found}");
    let added = sb(&home, &repo, &["add", "--no-files"]);
    assert!(
        added.contains("Already added: local/proj@") && added.contains("sb relink local/proj@"),
        "{added}"
    );

    // A recorded checkout without the remote would lose the dossier.
    let data = Home::resolve(Some(&home)).unwrap();
    let mut dossier = data.resolve_repo(None, &repo).unwrap();
    let recorded = dossier.meta.paths.clone();
    dossier
        .meta
        .paths
        .push(clone.to_string_lossy().into_owned());
    dossier.save_meta().unwrap();
    let refused = sb_err(&home, &repo, &["relink", "proj"]);
    assert!(refused.contains("does not have the remote"), "{refused}");
    assert!(sb(&home, &repo, &["repos"]).contains("local/proj@"));
    dossier.meta.paths = recorded;
    dossier.save_meta().unwrap();

    let out = sb(&home, &repo, &["relink", "proj"]);
    assert!(out.contains("Relinked github.com/o/published"), "{out}");
    let repos = sb(&home, &repo, &["repos"]);
    assert!(
        repos.contains("github.com/o/published") && !repos.contains("local/"),
        "{repos}"
    );
    let doctor = sb(&home, &repo, &["doctor"]);
    assert!(doctor.contains("No problems"), "{doctor}");

    // Another clone of the published repository shares the dossier.
    git_in(&clone, &["remote", "add", "origin", url]);
    assert!(sb(&home, &clone, &["task", "list"]).contains("Keep me"));
    assert!(sb(&home, &clone, &["context"]).contains("Keep this too"));
}

#[test]
fn relink_follows_a_replaced_remote_only_with_the_same_root_commit() {
    let home = temp("relink-replace-home");
    let parent = temp("relink-replace-checkouts");
    let (old, new) = (
        "https://example.invalid/o/before.git",
        "https://example.invalid/o/after.git",
    );
    let repo = git_repo(old);
    let commit = |at: &Path, message: &str| {
        git_in(
            at,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                message,
            ],
        )
    };
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Keep me"]);
    sb(&home, &repo, &["decide", "Keep this too"]);
    sb(&home, &repo, &["finding", "add", "Keep this finding"]);
    git_in(&repo, &["remote", "set-url", "origin", new]);
    let refused = |reason: &str| {
        let error = sb_err(&home, &repo, &["relink", "example.invalid/o/before"]);
        assert!(error.contains(reason), "{error}");
        let repos = sb(&home, &repo, &["repos"]);
        assert!(
            repos.contains("o/before") && !repos.contains("o/after"),
            "{repos}"
        );
        error
    };

    // An unknown root commit on either side: the message names the way around.
    let error = refused("this checkout has no commit");
    assert!(
        error.contains("git remote remove origin")
            && error.contains("sb relink example.invalid/o/before"),
        "{error}"
    );
    commit(&repo, "Start");
    refused("no root commit is recorded");

    let data = Home::resolve(Some(&home)).unwrap();
    let load = |name: &str| data.resolve_repo(Some(name), &repo).unwrap();
    let mut dossier = load("example.invalid/o/before");
    dossier.meta.root = Some("0".repeat(40));
    dossier.save_meta().unwrap();
    refused("different Git history");

    // Another recorded checkout supplies the root commit, but must not lose the dossier.
    let clone = parent.join("clone");
    git_in(
        &parent,
        &[
            "clone",
            "-q",
            repo.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    git_in(&clone, &["remote", "set-url", "origin", old]);
    dossier.meta.root = None;
    dossier.save_meta().unwrap();
    // `sb add` records the path as Git reports it, which can differ from the temporary one.
    sb(&home, &clone, &["add", "--no-files"]);
    assert_eq!(load("example.invalid/o/before").meta.paths.len(), 2);
    refused("does not have the remote");
    git_in(&clone, &["remote", "set-url", "origin", new]);

    // A dossier of the new identity is never overwritten.
    let taken = data.create("example.invalid/o/after").unwrap();
    let error = sb_err(&home, &repo, &["relink", "example.invalid/o/before"]);
    assert!(error.contains("already exists"), "{error}");
    fs::remove_dir_all(&taken.dir).unwrap();

    let out = sb(&home, &repo, &["relink", "example.invalid/o/before"]);
    assert!(out.contains("Relinked example.invalid/o/after"), "{out}");
    for at in [&repo, &clone] {
        assert!(sb(&home, at, &["task", "list"]).contains("Keep me"));
        assert!(sb(&home, at, &["context"]).contains("Keep this too"));
        assert!(sb(&home, at, &["finding", "list"]).contains("Keep this finding"));
    }
    let repos = sb(&home, &repo, &["repos"]);
    assert!(!repos.contains("o/before"), "{repos}");

    // That relink recorded the root commit, so the next change needs no other checkout.
    assert!(load("example.invalid/o/after").meta.root.is_some());
    fs::rename(&clone, parent.join("away")).unwrap();
    git_in(&repo, &["remote", "set-url", "origin", old]);
    let out = sb(&home, &repo, &["relink", "example.invalid/o/after"]);
    assert!(out.contains("Relinked example.invalid/o/before"), "{out}");
    assert!(sb(&home, &repo, &["task", "list"]).contains("Keep me"));
}

/// Makes the Git configuration of a checkout unreadable and returns the working text.
fn break_git_config(repo: &Path) -> String {
    let config = repo.join(".git/config");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}[broken\n")).unwrap();
    text
}

/// The clone does not have the remote, so relinking would take the dossier away from it. That
/// check, and the one of the history, need an answer from Git.
#[test]
fn relink_stops_at_a_recorded_checkout_that_git_cannot_read() {
    let home = temp("relink-unreadable-home");
    let parent = temp("relink-unreadable");
    let (repo, clone) = (parent.join("proj"), parent.join("clone"));
    fs::create_dir(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["config", "user.name", "Test"]);
    git_in(&repo, &["config", "user.email", "test@example.invalid"]);
    git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "Start"]);
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    git_in(&parent, &["clone", "-q", "proj", "clone"]);
    git_in(&clone, &["remote", "remove", "origin"]);
    let url = "https://example.invalid/o/unreadable.git";
    git_in(&repo, &["remote", "add", "origin", url]);
    let data = Home::resolve(Some(&home)).unwrap();
    let mut dossier = data.resolve_repo(None, &repo).unwrap();
    // The unreadable folder comes first: with no recorded history it is asked for it.
    dossier
        .meta
        .paths
        .insert(0, clone.to_string_lossy().into_owned());
    let working = break_git_config(&clone);

    for root in [None, secondbrain::git::root_commit(&repo)] {
        dossier.meta.root = root;
        dossier.save_meta().unwrap();
        let refused = sb_err(&home, &repo, &["relink", "proj"]);
        assert!(
            refused.contains("a recorded checkout, so nothing was relinked")
                && refused.contains("bad config"),
            "{refused}"
        );
        assert!(sb(&home, &repo, &["repos"]).contains("local/proj@"));
    }

    // Readable again, the check gives its own answer; a folder that is gone does not count.
    fs::write(clone.join(".git/config"), working).unwrap();
    let refused = sb_err(&home, &repo, &["relink", "proj"]);
    assert!(refused.contains("does not have the remote"), "{refused}");
    fs::rename(&clone, parent.join("away")).unwrap();
    let out = sb(&home, &repo, &["relink", "proj"]);
    assert!(
        out.contains("Relinked example.invalid/o/unreadable"),
        "{out}"
    );
}

#[test]
fn a_checkout_that_git_cannot_read_is_named_with_the_reason() {
    let home = temp("unreadable-home");
    let url = "https://github.com/owner/unreadable.git";
    let (repo, other) = (git_repo(url), git_repo(url));
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &other, &["add", "--no-files"]);
    break_git_config(&other);

    // In the checkout itself.
    for args in [&["start"][..], &["start", "--details"]] {
        let text = sb(&home, &other, args);
        assert!(
            text.contains("unknown, Git could not read") && text.contains("bad config"),
            "{text}"
        );
        assert!(!text.contains("outside a Git checkout"), "{text}");
    }
    for args in [&["task", "list"][..], &["add", "--no-files"], &["context"]] {
        let error = sb_err(&home, &other, args);
        assert!(
            error.contains("Git could not read") && error.contains("bad config"),
            "{args:?}: {error}"
        );
        assert!(!error.contains("not inside a Git repository"), "{error}");
    }

    // From another checkout of the repository, once.
    let named = |text: &str| {
        text.lines()
            .filter(|l| l.contains("Checkpoint unavailable for") && l.contains("bad config"))
            .count()
    };
    let context = sb(&home, &repo, &["context"]);
    assert_eq!(named(&context), 1, "{context}");
    sb(&home, &repo, &["task", "add", "Still works"]);
    let changed = sb(&home, &repo, &["task", "set", "1", "--status", "blocked"]);
    assert_eq!(named(&changed), 1, "{changed}");

    // A recorded folder that is gone, or no longer a repository, is not named here.
    fs::remove_dir_all(other.join(".git")).unwrap();
    assert_eq!(named(&sb(&home, &repo, &["context"])), 0);
    fs::remove_dir_all(&other).unwrap();
    let context = sb(&home, &repo, &["context"]);
    assert!(!context.contains("Checkpoint unavailable"), "{context}");
}

#[test]
fn relink_names_a_folder_in_the_way_that_is_not_a_dossier() {
    let home = temp("relink-blocked-home");
    let local = temp("relink-blocked-local");
    sb(&home, &local, &["init"]);
    git_in(&local, &["init", "-q"]);
    sb(&home, &local, &["add", "--no-files"]);
    sb(&home, &local, &["task", "add", "Mine"]);
    let data = Home::resolve(Some(&home)).unwrap();
    let old = data.resolve_repo(None, &local).unwrap();
    let identity = old.meta.identity.clone();
    git_in(
        &local,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/o/blocked.git",
        ],
    );
    let folder = data
        .repos_dir()
        .join(secondbrain::store::slug("example.invalid/o/blocked"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("stray.md"), "stray\n").unwrap();
    let meta = fs::read(old.dir.join("repo.json")).unwrap();
    let paths = fs::read(old.dir.join(secondbrain::store::PATHS_FILE)).unwrap();

    let error = sb_err(&home, &local, &["relink", &identity]);
    assert!(error.contains(&folder.display().to_string()), "{error}");
    assert!(error.contains("not a dossier (no repo.json)"), "{error}");
    assert!(error.contains("by hand"), "{error}");
    assert!(!error.contains("sb forget"), "{error}");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(fs::read(folder.join("stray.md")).unwrap(), b"stray\n");
    assert_eq!(fs::read(old.dir.join("repo.json")).unwrap(), meta);
    assert_eq!(
        fs::read(old.dir.join(secondbrain::store::PATHS_FILE)).unwrap(),
        paths
    );
    assert_eq!(old.tasks().unwrap().len(), 1);

    fs::remove_dir_all(&folder).unwrap();
    let out = sb(&home, &local, &["relink", &identity]);
    assert!(out.contains("Relinked example.invalid/o/blocked"), "{out}");
    assert!(sb(&home, &local, &["task", "list"]).contains("Mine"));
}

#[test]
fn relink_refuses_to_publish_over_an_existing_dossier_or_another_history() {
    let home = temp("relink-taken-home");
    let published = git_repo("https://github.com/o/taken.git");
    let local = temp("relink-taken-local");
    sb(&home, &published, &["init"]);
    sb(&home, &published, &["add", "--no-files"]);
    sb(&home, &published, &["task", "add", "Theirs"]);
    git_in(&local, &["init", "-q"]);
    sb(&home, &local, &["add", "--no-files"]);
    sb(&home, &local, &["task", "add", "Mine"]);
    let data = Home::resolve(Some(&home)).unwrap();
    let identity = data.resolve_repo(None, &local).unwrap().meta.identity;

    git_in(
        &local,
        &["remote", "add", "origin", "https://github.com/o/taken.git"],
    );
    let taken = sb_err(&home, &local, &["relink", &identity]);
    assert!(taken.contains("already exists"), "{taken}");
    assert!(taken.contains("`sb forget github.com/o/taken`"), "{taken}");
    assert!(sb(&home, &published, &["task", "list"]).contains("Theirs"));
    assert!(sb(&home, &published, &["repos"]).contains(&identity));

    // Same dossier, but the checkout now has another root commit than the recorded one.
    let mut dossier = data.resolve_repo(Some(&identity), &local).unwrap();
    dossier.meta.root = Some("0".repeat(40));
    dossier.save_meta().unwrap();
    git_in(
        &local,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/o/other.git",
        ],
    );
    git_in(
        &local,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "Other",
        ],
    );
    let history = sb_err(&home, &local, &["relink", &identity]);
    assert!(history.contains("different Git history"), "{history}");
    assert!(sb(&home, &published, &["repos"]).contains(&identity));
}

#[test]
fn forget_deletes_an_unused_dossier_after_a_backup() {
    let home = temp("forget-home");
    let repo = git_repo("https://github.com/o/forgotten.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Keep a copy"]);

    // A dossier that a checkout still uses is refused.
    let err = sb_err(&home, &repo, &["forget", "github.com/o/forgotten"]);
    assert!(
        err.contains("still linked") && err.contains("sb unlink"),
        "{err}"
    );

    sb(&home, &repo, &["unlink"]);
    let outside = temp("forget-outside");
    let dry = sb(
        &home,
        &outside,
        &["forget", "github.com/o/forgotten", "--dry-run"],
    );
    assert!(
        dry.contains("Would delete") && dry.contains("1 open"),
        "{dry}"
    );
    assert!(sb(&home, &outside, &["repos"]).contains("forgotten"));

    let out = sb(&home, &outside, &["forget", "github.com/o/forgotten"]);
    assert!(out.contains("Deleted"), "{out}");
    assert!(!sb(&home, &outside, &["repos"]).contains("forgotten"));
    let backups: Vec<_> = fs::read_dir(home.join("backups")).unwrap().collect();
    assert_eq!(backups.len(), 1);
    let saved = backups[0].as_ref().unwrap().path();
    assert!(fs::read_dir(saved.join("tasks")).unwrap().count() >= 1);
}

/// A data folder with two indexed dossiers; the first is unlinked, so it can be forgotten.
fn indexed_dossiers(name: &str) -> (PathBuf, PathBuf) {
    let home = temp(&format!("{name}-home"));
    let gone = git_repo("https://github.com/o/gone.git");
    let kept = git_repo("https://github.com/o/kept.git");
    sb(&home, &gone, &["init"]);
    for (repo, title) in [(&gone, "zanzibarquokka"), (&kept, "platypuslantern")] {
        sb(&home, repo, &["add", "--no-files"]);
        sb(&home, repo, &["task", "add", title]);
    }
    let outside = temp(&format!("{name}-outside"));
    assert!(sb(&home, &outside, &["search", "zanzibarquokka"]).contains("o/gone"));
    sb(&home, &gone, &["unlink"]);
    (home, outside)
}

fn index_holds(home: &Path, word: &str) -> bool {
    ["index.db", "index.db-wal", "index.db-shm"]
        .iter()
        .filter_map(|file| fs::read(home.join(file)).ok())
        .any(|bytes| bytes.windows(word.len()).any(|w| w == word.as_bytes()))
}

#[test]
fn forget_removes_the_text_of_the_dossier_from_the_search_index() {
    let (home, outside) = indexed_dossiers("forget-index");
    assert!(index_holds(&home, "zanzibarquokka"));

    sb(
        &home,
        &outside,
        &["forget", "github.com/o/gone", "--dry-run"],
    );
    assert!(index_holds(&home, "zanzibarquokka"));

    let out = sb(&home, &outside, &["forget", "github.com/o/gone"]);
    assert!(out.contains("search index was removed"), "{out}");
    for file in ["index.db", "index.db-wal", "index.db-shm"] {
        assert!(!home.join(file).exists(), "{file} is still there");
    }

    assert!(sb(&home, &outside, &["search", "platypuslantern"]).contains("o/kept"));
    assert!(sb(&home, &outside, &["search", "zanzibarquokka"]).contains("Nothing found"));
    assert!(!index_holds(&home, "zanzibarquokka"));
}

#[test]
fn forget_says_when_the_search_index_cannot_be_removed() {
    let (home, outside) = indexed_dossiers("forget-index-stuck");
    // A folder that is not empty cannot be removed as a file, on every system.
    fs::create_dir(home.join("index.db-wal")).unwrap();
    fs::write(home.join("index.db-wal").join("held"), "x").unwrap();

    let out = sb(&home, &outside, &["forget", "github.com/o/gone"]);
    assert!(
        out.contains("Deleted the dossier")
            && out.contains("may still be in the search index")
            && out.contains("index.db-wal")
            && out.contains("Close the programs"),
        "{out}"
    );
    assert!(!sb(&home, &outside, &["repos"]).contains("o/gone"));
}

#[test]
fn forget_skips_a_recorded_folder_that_now_belongs_to_another_repository() {
    let home = temp("forget-reused-home");
    let repo = git_repo("https://github.com/o/upstream.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    // The checkout moves to a fork: its folder is now recorded in both dossiers.
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "remote",
                "set-url",
                "origin",
                "https://github.com/o/fork.git"
            ])
            .status()
            .unwrap()
            .success()
    );
    sb(&home, &repo, &["add"]);
    let agents = fs::read_to_string(repo.join("AGENTS.md")).unwrap();

    let dry = sb(
        &home,
        &repo,
        &["forget", "github.com/o/upstream", "--dry-run"],
    );
    assert!(
        dry.contains("now a checkout of github.com/o/fork") && dry.contains("Would delete"),
        "{dry}"
    );
    let out = sb(&home, &repo, &["forget", "github.com/o/upstream"]);
    assert!(
        out.contains("now a checkout of github.com/o/fork") && out.contains("Deleted"),
        "{out}"
    );
    let repos = sb(&home, &repo, &["repos"]);
    assert!(
        !repos.contains("o/upstream") && repos.contains("o/fork"),
        "{repos}"
    );
    // The checkout and the fork's dossier are untouched.
    assert_eq!(fs::read_to_string(repo.join("AGENTS.md")).unwrap(), agents);
    assert!(sb(&home, &repo, &["context"]).contains("github.com/o/fork"));

    // The fork still uses the folder, so its own dossier is refused.
    let err = sb_err(&home, &repo, &["forget", "github.com/o/fork"]);
    assert!(err.contains("still linked"), "{err}");
}

#[test]
fn orchestrate_lists_every_open_task_once_and_prints_the_guide() {
    let home = temp("orchestrate-home");
    let repo = git_repo("https://example.invalid/fixtures/orchestrate.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let empty = sb(&home, &repo, &["orchestrate"]);
    assert!(empty.contains("No open tasks"), "{empty}");
    assert!(!empty.contains("go-ahead"), "{empty}");

    for title in [
        "Alpha ready",
        "Bravo unprepared",
        "Charlie claimed",
        "Delta waiting",
        "Echo blocked",
        "Foxtrot closed",
        "Golf blocked and unprepared",
    ] {
        sb(&home, &repo, &["task", "add", title]);
    }
    let store = Home { root: home.clone() };
    let dossier = store.resolve_repo(None, &repo).unwrap();
    for id in [1, 3, 4, 5] {
        support::confirm(&store, &dossier, id);
    }
    sb(&home, &repo, &["task", "claim", "3", "--by", "someone"]);
    sb(&home, &repo, &["task", "set", "4", "--blocked-by", "1"]);
    sb(&home, &repo, &["task", "set", "5", "--status", "blocked"]);
    sb(&home, &repo, &["task", "done", "6"]);
    sb(&home, &repo, &["task", "set", "7", "--status", "blocked"]);

    let before = dossier.tasks().unwrap();
    let out = sb(&home, &repo, &["orchestrate"]);
    assert_eq!(dossier.tasks().unwrap(), before, "the command only reads");

    let guide = sb(&home, &repo, &["guide", "orchestrate"]);
    let list = out
        .strip_suffix(&guide)
        .unwrap_or_else(|| panic!("the guide ends the output: {out}"));
    assert!(list.starts_with("6 open task(s)"), "{list}");
    let at = |text: &str| {
        assert_eq!(list.matches(text).count(), 1, "{text}: {list}");
        list.find(text).unwrap()
    };
    let order = [
        at("Ready: 1"),
        at("Alpha ready"),
        at("To prepare with the owner: 2"),
        at("Bravo unprepared"),
        at("Golf blocked and unprepared"),
        at("Claimed by an agent or a person: 1"),
        at("Charlie claimed"),
        at("Waiting ("),
        at("Delta waiting"),
        at("Echo blocked"),
    ];
    assert!(order.is_sorted(), "{list}");
    assert!(!list.contains("Foxtrot"), "{list}");

    // The rules the owner chose, and the same text through MCP.
    let step = |text: &str| {
        guide
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {guide}"))
    };
    assert!(step("Ask everything at once") < step("Ask for the go-ahead"));
    assert!(step("Ask for the go-ahead") < step("start_round"));
    assert!(step("start_round") < step("Start a new subagent"));
    assert!(step("Finish when every task") < step("propose at most 3 findings"));
    step("do a task of a few commands yourself");
    step("Subagents do the task work inside this chat");
    step("Tell the owner when a subagent starts");
    step("never give a subagent a more capable one");
    step("Only one subagent writes at any time");
    step("run one heavy");
    step("Do not run the full suite for each task");
    step("push once. Do not wait for the checks on the server");
    step("Delete the temporary files that the round created");
    for case in ["task", "build", "data", "security"] {
        step(&format!("- {case}: "));
    }
    assert!(!guide.contains("Add newly found work as a task"), "{guide}");
    let reply = mcp::handle(
        &store,
        &repo,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_guide", "arguments": {"topic": "orchestrate"}}}),
    )
    .unwrap();
    assert_eq!(
        reply["result"]["content"][0]["text"].as_str().unwrap(),
        guide
    );

    // Outside a checkout --repo chooses the repository.
    assert_eq!(
        sb(&home, &home, &["orchestrate", "--repo", "orchestrate"]),
        out
    );
}

#[test]
fn prepare_queue_and_mcp_prepare_task_make_tasks_eligible() {
    let home = temp("prepare-mcp-home");
    let repo = git_repo("https://example.invalid/fixtures/prepare-mcp.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Autonomous"]);
    sb(
        &home,
        &repo,
        &[
            "task",
            "add",
            "Needs input",
            "--needs-user",
            "--accept",
            "cargo check",
        ],
    );
    sb(&home, &repo, &["task", "add", "Held", "--needs-user"]);
    sb(&home, &repo, &["task", "add", "Done one", "--needs-user"]);
    sb(&home, &repo, &["task", "done", "4"]);

    let out = sb(&home, &repo, &["prepare"]);
    assert!(out.contains("3 task(s) to prepare"), "{out}");
    assert!(out.contains("Needs input") && out.contains("Held"), "{out}");
    assert!(
        out.contains("Autonomous") && !out.contains("Done one"),
        "{out}"
    );
    assert!(out.contains("sb guide prepare"), "{out}");
    let json = sb(&home, &repo, &["prepare", "--json"]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(sb(&home, &repo, &["guide", "prepare"]).contains("prepare_task"));

    let store = Home { root: home.clone() };
    let tool = |name: &str, args: serde_json::Value| {
        let r = mcp::handle(
            &store,
            &repo,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
        )
        .unwrap();
        (
            r["result"]["isError"].as_bool().unwrap(),
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    };
    let (err, text) = tool("prepare_queue", json!({}));
    assert!(
        !err && text.contains("Needs input") && text.contains("Autonomous"),
        "{text}"
    );

    let (err, text) = tool(
        "prepare_task",
        json!({"id": 2, "scope": "", "acceptance": "x", "decision": "ready", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(
        err && text.contains("requires explicit owner confirmation"),
        "{text}"
    );
    let (err, text) = tool(
        "prepare_task",
        json!({"id": 2, "scope": "cli/src", "acceptance": "tests pass", "authorizations": "none needed", "decision": "maybe", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(err && text.contains("ready or hold"), "{text}");
    let (err, text) = tool(
        "prepare_task",
        json!({"id": 3, "scope": "docs", "acceptance": "reviewed", "inputs": "missing logo", "decision": "hold", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(!err, "{text}");
    let dossier = store.resolve_repo(None, &repo).unwrap();
    let before = dossier.task(2).unwrap();
    let mut answers = support::interview_answers(&dossier, 2);
    answers["scope"] = json!("cli/src");
    answers["authorizations"] = serde_json::Value::Null;
    let (err, text) = tool("prepare_task", answers.clone());
    assert!(
        err && text.contains("unanswered interview fields: authorizations"),
        "{text}"
    );
    assert_eq!(dossier.task(2).unwrap(), before);
    answers["authorizations"] = json!("none needed");
    let (err, text) = tool("prepare_task", answers.clone());
    assert!(!err && text.contains("sb run --task 2 --dry-run"), "{text}");

    let ready = dossier.task(2).unwrap();
    assert!(!ready.needs_user);
    assert_eq!(ready.accept.as_deref(), Some("cargo check"));
    assert!(
        ready.body.contains("**Scope**\ncli/src")
            && ready.body.contains("**Authorizations**\nnone needed")
    );
    let held = dossier.task(3).unwrap();
    assert!(held.needs_user && held.body.contains("**Inputs**\nmissing logo"));
    let (err, text) = tool("prepare_task", support::interview_answers(&dossier, 4));
    assert!(err && text.contains("is closed"), "{text}");
    assert!(sb(&home, &repo, &["prepare"]).contains("2 task(s) to prepare"));
    assert!(
        sb_err(&home, &repo, &["task", "claim", "1", "--by", "fixture"])
            .contains("owner interview required")
    );
    assert!(
        sb_err(&home, &repo, &["task", "set", "1", "--status", "doing"])
            .contains("confirmed owner interview")
    );
    assert!(
        sb_err(&home, &repo, &["run", "--task", "1", "--dry-run"])
            .contains("confirmed owner interview")
    );
    assert!(
        sb_err(
            &home,
            &repo,
            &["run", "--task", "1", "--agent-cmd", "missing-agent"]
        )
        .contains("confirmed owner interview")
    );
    sb(
        &home,
        &repo,
        &["task", "set", "2", "--accept", "cargo test"],
    );
    assert!(
        sb_err(&home, &repo, &["task", "claim", "2", "--by", "fixture"])
            .contains("owner interview required")
    );
    let (err, text) = tool("prepare_task", answers);
    assert!(
        err && text.contains("changed during the interview"),
        "{text}"
    );
}

#[test]
fn bundled_skills_install_update_and_stay_in_sync() {
    let home = temp("bundledskills").join("h");
    let repo = git_repo("https://github.com/o/n.git");
    sb(&home, &repo, &["init"]);

    assert!(sb(&home, &repo, &["skill", "update", "--check"]).contains("outdated: ecc"));
    assert!(!home.join("skills").exists());
    assert!(sb(&home, &repo, &["start"]).contains("bundled skill(s) installed or refreshed"));
    assert!(sb(&home, &repo, &["skill", "list"]).contains("ecc  Points to ECC"));
    assert!(sb(&home, &repo, &["skill", "update", "--check"]).contains("up to date"));

    // A stale stored copy is refreshed and kept as a backup.
    let stored = home.join("skills").join("ecc").join("SKILL.md");
    fs::write(&stored, "---\nname: ecc\ndescription: old\n---\nold\n").unwrap();
    assert!(sb(&home, &repo, &["skill", "update"]).contains("updated: ecc"));
    assert!(stored.with_file_name("SKILL.md.bak").is_file());
    assert!(sb(&home, &repo, &["skill", "show", "ecc"]).contains("Affaan Mustafa"));

    let first_backup = fs::read(stored.with_file_name("SKILL.md.bak")).unwrap();
    let edit = [b'#', b' ', 0xff, b'\r', b'\n'];
    fs::write(&stored, edit).unwrap();
    let custom = home.join("skills/custom/SKILL.md");
    fs::create_dir(custom.parent().unwrap()).unwrap();
    fs::write(&custom, "Local skill").unwrap();
    let updated = sb(&home, &repo, &["start", "--details"]);
    assert!(
        updated.contains("1 bundled skill(s) installed or refreshed"),
        "{updated}"
    );
    assert!(
        updated
            .lines()
            .any(|line| line.starts_with("- Updated") && line.ends_with("ecc")),
        "{updated}"
    );
    assert_eq!(
        fs::read(stored.with_file_name("SKILL.md.bak")).unwrap(),
        first_backup
    );
    let archived = fs::read_dir(stored.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("SKILL.md.bak.")
        })
        .unwrap()
        .path();
    assert_eq!(fs::read(&archived).unwrap(), edit);
    assert_eq!(fs::read_to_string(custom).unwrap(), "Local skill");
    assert!(sb(&home, &repo, &["start"]).contains("bundled skills are up to date"));
}

#[test]
fn start_reports_a_blocked_skill_and_refreshes_the_rest() {
    let home = temp("start-skill-blocker");
    let repo = git_repo("https://example.invalid/fixtures/skills.git");
    sb(&home, &repo, &["init"]);
    let blocked = home.join("skills/ecc/SKILL.md");
    fs::create_dir_all(&blocked).unwrap();
    let screen = sb(&home, &repo, &["start", "--details"]);
    assert!(
        screen.contains("1 failed") && screen.contains("Skill error"),
        "{screen}"
    );
    assert!(screen.contains("must be a regular file"), "{screen}");
    assert!(blocked.is_dir());
    assert!(home.join("skills/repo-map/SKILL.md").is_file());
}

#[test]
fn agent_skill_copies_are_identical() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let a = root.join(".claude").join("skills");
    let b = root.join(".agents").join("skills");
    let names = |d: &Path| {
        let mut v: Vec<_> = fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(&a), names(&b));
    for n in names(&a) {
        let f = |d: &Path| fs::read_to_string(d.join(&n).join("SKILL.md")).unwrap();
        assert_eq!(f(&a), f(&b), "skill {n:?} differs between the two copies");
    }
}

#[test]
fn completions_cover_every_shell_without_a_home() {
    let directory = temp("completions");
    let home = directory.join("missing-home");
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let script = sb(&home, &directory, &["completions", shell]);
        assert!(script.contains("sb"), "{shell}");
        assert!(script.contains("prepare"), "{shell}: {script}");
    }
    assert!(!home.exists());
    assert!(parse_err(&["completions", "cmd"]).contains("powershell"));
}

/// COMMANDS.md tables come from the command tree. Run with SB_BLESS=1 to rewrite them.
#[test]
fn commands_md_matches_the_command_tree() {
    use clap::CommandFactory;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../COMMANDS.md");
    let doc = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
    let expected = secondbrain::start::update_reference(&doc).unwrap();
    if std::env::var_os("SB_BLESS").is_some() {
        fs::write(&path, &expected).unwrap();
        return;
    }
    // Examples that would parse but fail, find nothing or have no effect when run.
    for example in [
        "sb start --update-from .",
        "sb kb tag 7 --add contract,2026",
        "sb kb list --tag contract",
        "sb mcp install --no-allow --client claude-code",
        "sb run --allow-cmd cargo --agent claude --model opus --limit 1",
        "sb run --sandbox --sandbox-allow-domain crates.io --agent claude --model opus --limit 1",
    ] {
        assert!(
            expected.contains(&format!("| `{example}` |")),
            "COMMANDS.md lacks the example `{example}`"
        );
    }
    assert!(!expected.contains("| `sb kb tag 7` |"));
    // `example` stands for a parameter that has no sample value.
    for line in expected.lines().filter(|line| line.starts_with('|')) {
        let sample = line.trim_end_matches([' ', '|']).rsplit(" | ").next();
        assert!(
            !sample.is_some_and(|text| text.split([' ', '`']).any(|word| word == "example")),
            "an argument without a sample value: {line}"
        );
    }
    let placed = secondbrain::start::reference_commands(&doc);
    for c in Cli::command().get_subcommands() {
        if !c.is_hide_set() && c.get_name() != "help" {
            assert!(
                placed.iter().any(|name| name == c.get_name()),
                "COMMANDS.md has no block for `sb {}`",
                c.get_name()
            );
        }
    }
    let tools = mcp::handle(
        &Home {
            root: temp("commands-md-home"),
        },
        Path::new("."),
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .unwrap();
    for tool in tools["result"]["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(
            doc.contains(&format!("| `{name}` |")),
            "COMMANDS.md lists no MCP tool `{name}`"
        );
    }
    if doc != expected {
        let first = doc
            .lines()
            .zip(expected.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        panic!(
            "COMMANDS.md is out of date (first difference at line {}): run `SB_BLESS=1 cargo test --test flow commands_md`\n  now:      {:?}\n  expected: {:?}",
            first + 1,
            doc.lines().nth(first),
            expected.lines().nth(first)
        );
    }
}

#[test]
fn mcp_tools_reject_mistyped_optional_arguments() {
    use serde_json::{Value, json};
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/mcp-types.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let h = Home::resolve(Some(&home)).unwrap();
    let call = |name: &str, args: Value| -> Value {
        secondbrain::mcp::handle(
            &h,
            &repo,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}),
        )
        .unwrap()["result"]
            .clone()
    };
    let error = |result: &Value| {
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_string()
    };

    // A repository that is not a string must not fall back to the server's own checkout.
    let r = call("add_task", json!({"title": "Wrong target", "repo": 123}));
    assert!(error(&r).contains("repo must be a string"));
    let r = call(
        "add_task",
        json!({"title": "Flag as text", "needs_user": "yes"}),
    );
    assert!(error(&r).contains("needs_user must be a boolean"));
    let r = call("add_task", json!({"title": "Body as list", "body": ["x"]}));
    assert!(error(&r).contains("body must be a string"));
    let r = call("list_tasks", json!({"status": 3}));
    assert!(error(&r).contains("status must be a string"));
    let r = call("list_tasks", json!([1, 2]));
    assert!(error(&r).contains("arguments must be a JSON object"));
    let listed = call("list_tasks", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    assert!(
        !listed["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Wrong target"),
        "no task was created by the rejected calls"
    );

    // null arguments still mean none.
    let r = call("list_tasks", Value::Null);
    assert_eq!(r["isError"], false, "{r}");

    // A named repository that does not resolve is an error, not the general rules alone.
    let r = call("get_rules", json!({"repo": "example.invalid/acme/missing"}));
    error(&r);
    let r = call("get_rules", json!({}));
    assert_eq!(r["isError"], false, "{r}");
}

#[test]
fn sync_leaves_out_the_previous_context() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/backup.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let dossier = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap()
        .dir;
    fs::write(dossier.join("context.md.bak"), "The old state.\n").unwrap();
    // A data folder of an earlier version, whose ignore file lacks the line.
    let ignore = home.join(".gitignore");
    let old = fs::read_to_string(&ignore)
        .unwrap()
        .replace("/repos/*/context.md.bak\n", "");
    fs::write(&ignore, old).unwrap();

    secondbrain::sync::ensure_ignore(&Home { root: home.clone() }).unwrap();
    let out = Command::new("git")
        .arg("-C")
        .arg(&home)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    let listed = String::from_utf8(out.stdout).unwrap();
    assert!(listed.contains("repo.json"), "{listed}");
    assert!(!listed.contains("context.md.bak"), "{listed}");
}

#[test]
fn greenfield_mode_cli_mcp_export_and_pack() {
    use serde_json::{Value, json};
    let scratch = temp("greenfield");
    let home = scratch.join("home");
    let repo = git_repo("https://example.invalid/acme/green.git");
    sb(&home, &repo, &["init"]);
    let added = sb(&home, &repo, &["add", "--no-files", "--greenfield"]);
    assert!(added.contains("Greenfield: enabled"), "{added}");

    // Re-running `sb add` without `--greenfield` keeps the flag enabled.
    let readded = sb(&home, &repo, &["add", "--no-files"]);
    assert!(readded.contains("Greenfield: enabled"), "{readded}");

    // Visible in status, start screens, repos list, and context (even under tight budget).
    let status = sb(&home, &repo, &["greenfield"]);
    assert!(status.contains("greenfield is enabled"), "{status}");
    let start = sb(&home, &repo, &["start"]);
    assert!(start.contains("Greenfield: enabled"), "{start}");
    let details = sb(&home, &repo, &["start", "--details"]);
    assert!(details.contains("Greenfield  enabled"), "{details}");
    let repos = sb(&home, &repo, &["repos"]);
    assert!(repos.contains("0 open, greenfield"), "{repos}");

    let long_ctx = (0..40)
        .map(|i| format!("## Section {i}\n\n{}\n", "word ".repeat(30)))
        .collect::<String>();
    let h = Home { root: home.clone() };
    h.resolve_repo(None, &repo)
        .unwrap()
        .set_context(&long_ctx)
        .unwrap();
    let tight = sb(&home, &repo, &["context", "--budget", "200"]);
    assert!(tight.contains("## Greenfield mode"), "{tight}");
    assert!(tight.contains("sb greenfield off"), "{tight}");
    let compact = sb(&home, &repo, &["context", "--compact"]);
    assert!(compact.contains("## Greenfield mode"), "{compact}");

    // Exports include greenfield.
    let exported_json: Value =
        serde_json::from_str(&sb(&home, &repo, &["export", "--format", "json"])).unwrap();
    assert_eq!(exported_json["greenfield"], true, "{exported_json}");
    let exported_md = sb(&home, &repo, &["export", "--format", "md"]);
    assert!(exported_md.contains("Mode: greenfield"), "{exported_md}");

    // Pack export and import: new dossier keeps true, --merge keeps local false, --replace sets true.
    let pack = scratch.join("green.sbkb");
    sb(
        &home,
        &repo,
        &[
            "export",
            "--format",
            "sqlite",
            "--out",
            pack.to_str().unwrap(),
        ],
    );
    let fresh_home = scratch.join("fresh-home");
    sb(&fresh_home, &scratch, &["init"]);
    sb(
        &fresh_home,
        &scratch,
        &["import", "--pack", pack.to_str().unwrap()],
    );
    let imported = sb(&fresh_home, &scratch, &["greenfield", "--repo", "green"]);
    assert!(imported.contains("greenfield is enabled"), "{imported}");

    let merge_home = scratch.join("merge-home");
    sb(&merge_home, &repo, &["init"]);
    sb(&merge_home, &repo, &["add", "--no-files"]);
    sb(
        &merge_home,
        &repo,
        &["import", "--merge", "--pack", pack.to_str().unwrap()],
    );
    let after_merge = sb(&merge_home, &repo, &["greenfield"]);
    assert!(
        after_merge.contains("greenfield is disabled"),
        "{after_merge}"
    );
    sb(
        &merge_home,
        &repo,
        &["import", "--replace", "--pack", pack.to_str().unwrap()],
    );
    let after_replace = sb(&merge_home, &repo, &["greenfield"]);
    assert!(
        after_replace.contains("greenfield is enabled"),
        "{after_replace}"
    );

    // Turning off via CLI (case-insensitive) hides greenfield everywhere.
    let off = sb(&home, &repo, &["greenfield", "OFF"]);
    assert!(off.contains("greenfield disabled"), "{off}");
    assert!(!sb(&home, &repo, &["start"]).contains("Greenfield:"));
    assert!(!sb(&home, &repo, &["start", "--details"]).contains("Greenfield"));
    assert!(!sb(&home, &repo, &["repos"]).contains("greenfield"));
    assert!(!sb(&home, &repo, &["context"]).contains("## Greenfield mode"));
    let exported_json: Value =
        serde_json::from_str(&sb(&home, &repo, &["export", "--format", "json"])).unwrap();
    assert_eq!(exported_json["greenfield"], false, "{exported_json}");
    assert!(!sb(&home, &repo, &["export", "--format", "md"]).contains("Mode: greenfield"));

    // Turning on via CLI `--repo` with uppercase ON.
    let on = sb(
        &home,
        &scratch,
        &["greenfield", "ON", "--repo", "example.invalid/acme/green"],
    );
    assert!(on.contains("greenfield enabled"), "{on}");

    // MCP `set_greenfield` toggles state, updates `list_repos`, and validates `enabled`.
    let call = |name: &str, args: Value| -> Value {
        secondbrain::mcp::handle(
            &h,
            &repo,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}),
        )
        .unwrap()["result"]
            .clone()
    };
    let bad = call("set_greenfield", json!({"enabled": "yes"}));
    assert_eq!(bad["isError"], true, "{bad}");
    assert!(
        bad["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("enabled must be a boolean"),
        "{bad}"
    );
    let listed = call("list_repos", json!({}));
    assert!(
        listed["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("0 open, greenfield"),
        "{listed}"
    );
    let turned_off = call(
        "set_greenfield",
        json!({"enabled": false, "by": "anthropic -> sonnet 5.6"}),
    );
    assert_eq!(turned_off["isError"], false, "{turned_off}");
    assert!(
        sb(&home, &repo, &["greenfield"]).contains("greenfield is disabled"),
        "MCP disabled greenfield"
    );
    let turned_on = call(
        "set_greenfield",
        json!({"enabled": true, "by": "anthropic -> sonnet 5.6"}),
    );
    assert_eq!(turned_on["isError"], false, "{turned_on}");
    assert!(
        sb(&home, &repo, &["greenfield"]).contains("greenfield is enabled"),
        "MCP enabled greenfield"
    );
}

#[test]
fn dossier_writes_record_and_display_author_signatures() {
    use serde_json::{Value, json};
    let scratch = temp("actor-signatures");
    let home = scratch.join("home");
    let repo = git_repo("https://example.invalid/acme/signed.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);

    // Default signature without --by or SB_ACTOR is `user`.
    sb(&home, &repo, &["task", "add", "Default task"]);
    let default_show = sb(&home, &repo, &["task", "show", "1"]);
    assert!(default_show.contains("(by user)"), "{default_show}");

    // Explicit --by signs tasks, updates, decisions, findings, greenfield, and KB sources.
    sb(
        &home,
        &repo,
        &[
            "task",
            "set",
            "1",
            "--priority",
            "2",
            "--by",
            "anthropic -> sonnet 5.6",
        ],
    );
    let updated_show = sb(&home, &repo, &["task", "show", "1"]);
    assert!(
        updated_show.contains("Created:") && updated_show.contains("(by user)"),
        "{updated_show}"
    );
    assert!(
        updated_show.contains("Updated:") && updated_show.contains("(by anthropic -> sonnet 5.6)"),
        "{updated_show}"
    );

    let decided = sb(
        &home,
        &repo,
        &[
            "decide",
            "Keep signatures concise",
            "--by",
            "openai -> gpt-6.2-sol",
        ],
    );
    assert!(decided.contains("[by: openai -> gpt-6.2-sol]"), "{decided}");

    sb(
        &home,
        &repo,
        &["greenfield", "on", "--by", "google -> gemini-4"],
    );
    sb(
        &home,
        &repo,
        &[
            "finding",
            "add",
            "Check signature rendering",
            "--by",
            "anthropic -> sonnet 5.6",
        ],
    );
    let finding_show = sb(&home, &repo, &["finding", "show", "2"]);
    assert!(
        finding_show.contains("(by anthropic -> sonnet 5.6)"),
        "{finding_show}"
    );

    let source_file = scratch.join("note.md");
    fs::write(&source_file, "# Signed note\n\nBody text.\n").unwrap();
    sb(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Signed note",
            "--text-file",
            source_file.to_str().unwrap(),
            "--by",
            "anthropic -> sonnet 5.6",
        ],
    );
    let kb_show = sb(&home, &repo, &["kb", "show", "1"]);
    assert!(kb_show.contains("by anthropic -> sonnet 5.6"), "{kb_show}");

    // SB_ACTOR fallback applies when --by is omitted.
    let env_out = isolated(env!("CARGO_BIN_EXE_sb"), &scratch)
        .current_dir(&repo)
        .env("SB_ACTOR", "env-agent -> v1")
        .arg("--home")
        .arg(&home)
        .args(["context", "--set"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        env_out
            .stdin
            .as_ref()
            .unwrap()
            .write_all(b"Signed context body.\n")
            .unwrap();
    }
    let env_res = env_out.wait_with_output().unwrap();
    assert!(env_res.status.success(), "{env_res:?}");

    // Visible in `sb context`, `sb start --details`, `sb export --format json|md`.
    let ctx = sb(&home, &repo, &["context"]);
    assert!(ctx.contains("Updated by: env-agent -> v1"), "{ctx}");
    assert!(ctx.contains("(enabled by google -> gemini-4)"), "{ctx}");
    assert!(ctx.contains("[by: openai -> gpt-6.2-sol]"), "{ctx}");

    let details = sb(&home, &repo, &["start", "--details"]);
    assert!(details.contains("(by env-agent -> v1)"), "{details}");
    assert!(details.contains("(by google -> gemini-4)"), "{details}");

    let exported_json: Value =
        serde_json::from_str(&sb(&home, &repo, &["export", "--format", "json"])).unwrap();
    assert_eq!(exported_json["context_updated_by"], "env-agent -> v1");
    assert_eq!(exported_json["greenfield_updated_by"], "google -> gemini-4");
    assert_eq!(
        exported_json["tasks"][0]["updated_by"],
        "anthropic -> sonnet 5.6"
    );

    let exported_md = sb(&home, &repo, &["export", "--format", "md"]);
    assert!(
        exported_md.contains("Mode: greenfield") && exported_md.contains("(by google -> gemini-4)"),
        "{exported_md}"
    );
    assert!(
        exported_md.contains("Updated by: env-agent -> v1"),
        "{exported_md}"
    );
    assert!(
        exported_md.contains("(by anthropic -> sonnet 5.6)"),
        "{exported_md}"
    );

    // MCP `update_task` uses `author` while keeping `by` as the claim guard.
    let h = Home { root: home.clone() };
    let mut session = secondbrain::mcp::Session::default();
    secondbrain::mcp::handle_session(
        &h,
        &repo,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": "codex-cli"}}
        }),
        &mut session,
    )
    .unwrap();
    let res = secondbrain::mcp::handle_session(
        &h,
        &repo,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "update_task",
                "arguments": {
                    "id": 1,
                    "priority": 1,
                    "author": "openai -> gpt-6.2-sol"
                }
            }
        }),
        &mut session,
    )
    .unwrap();
    assert_eq!(res["result"]["isError"], false, "{res}");
    assert!(sb(&home, &repo, &["task", "show", "1"]).contains("(by openai -> gpt-6.2-sol)"));

    // CLI `sb task claim --author` separates claim holder from updated_by.
    let added = sb(&home, &repo, &["task", "add", "Claimable"]);
    let id: u32 = added
        .split('#')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let d = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap();
    support::confirm(&h, &d, id);
    sb(
        &home,
        &repo,
        &[
            "task",
            "claim",
            &id.to_string(),
            "--by",
            "docs-agent",
            "--author",
            "google -> Gemini Pro",
        ],
    );
    let claimed = d.task(id).unwrap();
    assert_eq!(claimed.claimed_by.as_deref(), Some("docs-agent"));
    assert_eq!(claimed.updated_by.as_deref(), Some("google -> Gemini Pro"));
}
