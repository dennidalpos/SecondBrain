//! Git and shell commands with a deadline, and the lock on the worktree of a run.

use super::sandbox::without_credentials;
use super::shell::{Dialect, checked};
use super::{interrupt, process, tail};
use crate::task::acceptance_command;
use anyhow::{Context as _, Result, bail};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Runs the acceptance command and returns its status, summary and recent output.
pub(super) fn check_accept(
    root: &Path,
    command: &str,
    timeout: Duration,
) -> Result<(bool, String, String)> {
    // The shell would not check every line of a longer command.
    acceptance_command(command)?;
    let line = checked(command.trim(), root, Dialect::SYSTEM)?;
    let mut cmd = shell_command(&line);
    cmd.current_dir(root);
    without_credentials(&mut cmd);
    let capture = process::capture(cmd, None, timeout)
        .with_context(|| format!("running the acceptance command `{command}`"))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&capture.stdout),
        String::from_utf8_lossy(&capture.stderr)
    );
    let text = tail(text.trim(), 4_000);
    let last = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string();
    match capture.status {
        Some(st) if st.success() => Ok((true, "exit 0".into(), text.into())),
        Some(st) => Ok((
            false,
            format!(
                "exit {}{}",
                st.code().map_or("none".into(), |c| c.to_string()),
                if last.is_empty() {
                    String::new()
                } else {
                    format!(": {}", tail(&last, 300))
                }
            ),
            text.into(),
        )),
        None if interrupt::must_stop() => {
            Ok((false, interrupt::Interrupted.to_string(), text.into()))
        }
        None => Ok((false, "timed out".into(), text.into())),
    }
}

/// The system shell running `command` exactly as written. On Windows the line goes to
/// `cmd.exe` unescaped: `/S /C "<line>"` strips only the outer quotes, so inner quotes reach
/// the programs intact (std's argument quoting would escape them).
fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let mut c = Command::new("cmd");
        c.raw_arg(format!("/D /S /C \"{command}\""));
        // An agent client can set it, and `cmd` would then not find a script of the checkout by
        // its bare name, which `shell::place` counts as there.
        c.env_remove("NoDefaultCurrentDirectoryInExePath");
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    }
}

/// Runs git with a deadline and returns its exit status and output; past the deadline the
/// process tree is stopped and an error explains it.
fn git_timed_capture(
    root: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(std::process::ExitStatus, process::Capture)> {
    git_timed_capture_env(root, &[], args, timeout)
}

/// [`git_timed_capture`] with extra environment variables, such as `GIT_INDEX_FILE`.
fn git_timed_capture_env(
    root: &Path,
    env: &[(&str, &Path)],
    args: &[&str],
    timeout: Duration,
) -> Result<(std::process::ExitStatus, process::Capture)> {
    let mut command = crate::git::command();
    command.arg("-C").arg(root).args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    without_credentials(&mut command);
    let capture = process::capture(command, None, timeout)
        .with_context(|| format!("running git {}", args.join(" ")))?;
    match capture.status {
        Some(status) => Ok((status, capture)),
        None if interrupt::must_stop() => {
            Err(interrupt::Interrupted).with_context(|| format!("git {}", args.join(" ")))
        }
        None => bail!(
            "git {} did not finish within {} seconds and was stopped; if Git now reports that .git/index.lock exists, check that no Git process is running and delete that file",
            args.join(" "),
            timeout.as_secs()
        ),
    }
}

/// Runs git with a deadline, for steps that can start hooks, filters or a signing program,
/// or wait on a lock.
pub(super) fn git_timed(root: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    git_timed_env(root, &[], args, timeout)
}

/// [`git_timed`] with extra environment variables, such as `GIT_INDEX_FILE`.
pub(super) fn git_timed_env(
    root: &Path,
    env: &[(&str, &Path)],
    args: &[&str],
    timeout: Duration,
) -> Result<String> {
    let (status, capture) = git_timed_capture_env(root, env, args, timeout)?;
    let stdout = String::from_utf8_lossy(&capture.stdout).trim().to_string();
    if status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&capture.stderr);
    let detail = format!("{}\n{stdout}", stderr.trim());
    bail!(
        "git {} failed ({}): {}",
        args.join(" "),
        status
            .code()
            .map_or("no exit code".into(), |c| format!("exit {c}")),
        tail(detail.trim(), 2_000)
    )
}

/// Whether the worktree has changes that `git add -A` would commit. The options override
/// `status.showUntrackedFiles` and the `ignore` settings of submodules, which hide changes
/// from `git status` but not from `git add`. `git status` can run a clean filter on every
/// changed file or wait on a lock, so it has a deadline like the hooks.
pub(super) fn worktree_changed(root: &Path, timeout: Duration) -> Result<bool> {
    let args = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--ignore-submodules=none",
    ];
    Ok(!git_timed(root, &args, timeout)?.is_empty())
}

/// Whether HEAD names a branch that has no commit yet.
pub(super) fn head_unborn(root: &Path, timeout: Duration) -> Result<bool> {
    let (status, _) = git_timed_capture(root, &["rev-parse", "--verify", "-q", "HEAD"], timeout)?;
    Ok(!status.success())
}

pub(super) fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = crate::git::command()
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(super) fn lock_worktree(root: &Path, timeout: Duration) -> Result<std::fs::File> {
    let path = git_timed(
        root,
        &["rev-parse", "--git-path", "secondbrain-run.lock"],
        timeout,
    )?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(path))
        .context("opening the SecondBrain worktree lock")?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!("another `sb run` already owns this Git worktree")
        }
        Err(std::fs::TryLockError::Error(error)) => Err(error).context("locking the Git worktree"),
    }
}

/// Where an existing run branch started: the commit of its oldest reflog entry (its creation).
pub(super) fn run_branch_base(root: &Path, branch: &str) -> Option<String> {
    let log = git(
        root,
        &[
            "reflog",
            "show",
            "--format=%h",
            &format!("refs/heads/{branch}"),
            "--",
        ],
    )
    .ok()?;
    let oldest = log.lines().last()?.trim();
    (!oldest.is_empty()).then(|| oldest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_status_check_sees_changes_that_the_git_settings_hide() {
        let changed = |root: &Path| worktree_changed(root, Duration::from_secs(30)).unwrap();
        let root = crate::temp::folder("run", "hidden");
        fixture_git(&root, &["init", "-q"]);
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        fixture_git(&root, &["add", "-A"]);
        fixture_git(&root, &["commit", "-qm", "Initial commit"]);
        fixture_git(&root, &["config", "status.showUntrackedFiles", "no"]);
        std::fs::write(root.join("ignored.txt"), "x").unwrap();
        assert!(!changed(&root), "an ignored file is no change");
        std::fs::write(root.join("private.txt"), "x").unwrap();
        assert!(changed(&root), "an untracked file");
        std::fs::remove_file(root.join("private.txt")).unwrap();

        // A submodule with a new commit, which `git add -A` records.
        let module = root.join("module");
        std::fs::create_dir(&module).unwrap();
        fixture_git(&module, &["init", "-q"]);
        fixture_git(&module, &["commit", "-q", "--allow-empty", "-m", "One"]);
        fixture_git(&root, &["add", "module"]);
        std::fs::write(
            root.join(".gitmodules"),
            "[submodule \"module\"]\n\tpath = module\n\turl = ./module\n\tignore = all\n",
        )
        .unwrap();
        fixture_git(&root, &["add", ".gitmodules"]);
        fixture_git(&root, &["commit", "-qm", "Add the module"]);
        assert!(!changed(&root));
        fixture_git(&module, &["commit", "-q", "--allow-empty", "-m", "Two"]);
        assert!(changed(&root), "a submodule commit");
    }

    #[test]
    fn a_status_check_stuck_in_a_clean_filter_is_stopped_at_its_deadline() {
        let root = crate::temp::folder("run", "status");
        fixture_git(&root, &["init", "-q"]);
        assert!(head_unborn(&root, Duration::from_secs(30)).unwrap());
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        fixture_git(&root, &["add", "a.txt"]);
        fixture_git(&root, &["commit", "-qm", "Initial commit"]);
        assert!(!head_unborn(&root, Duration::from_secs(30)).unwrap());
        assert!(!worktree_changed(&root, Duration::from_secs(30)).unwrap());

        // Same size, new content: Git has to read the file through the filter, which hangs.
        fixture_git(&root, &["config", "filter.hang.clean", "sleep 30"]);
        std::fs::write(root.join(".git/info/attributes"), "a.txt filter=hang\n").unwrap();
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        let started = std::time::Instant::now();
        let error = worktree_changed(&root, Duration::from_secs(2))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("git status --porcelain")
                && error.contains("did not finish within 2 seconds"),
            "{error}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[cfg(windows)]
    #[test]
    fn acceptance_commands_keep_their_inner_quotes_on_windows() {
        let dir = std::env::temp_dir();
        let (passed, _, output) =
            check_accept(&dir, r#"echo "a b""#, Duration::from_secs(30)).unwrap();
        assert!(passed);
        assert_eq!(output.trim(), r#""a b""#);
        let (passed, _, _) = check_accept(
            &dir,
            r#"if "a b"=="a b" (exit 0) else (exit 1)"#,
            Duration::from_secs(30),
        )
        .unwrap();
        assert!(passed);
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_file_that_ends_with_a_bare_exit_reports_its_failure() {
        let dir = crate::temp::folder("run", "batch");
        std::fs::write(
            dir.join("check.cmd"),
            "@echo off\r\ncmd /c exit %1\r\nif errorlevel 1 exit /b\r\necho good\r\n",
        )
        .unwrap();
        let check = |line: &str| check_accept(&dir, line, Duration::from_secs(30)).unwrap();
        for line in [
            "check.cmd 3",
            "check 3",
            "echo x && check 3",
            ".\\check.cmd 3",
        ] {
            let (passed, detail, _) = check(line);
            assert!(!passed && detail.starts_with("exit 3"), "{line}: {detail}");
        }
        assert!(check("check.cmd 0").0);
        assert!(check("check.cmd 3 || cmd /c exit 0").0);
        assert!(!check("check.cmd 3 || (echo failed & exit /b 1)").0);
        for (line, reason) in [
            ("check.cmd ^3", "with `^` or `%`"),
            ("check.cmd 3 || echo fallback", "Remove the `|| echo`"),
        ] {
            let error = check_accept(&dir, line, Duration::from_secs(30)).unwrap_err();
            assert!(error.to_string().contains(reason), "{line}: {error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_failing_batch_file_never_passes_in_unusual_places() {
        let dir = crate::temp::folder("run", "places");
        for folder in ["sub", "a b"] {
            std::fs::create_dir(dir.join(folder)).unwrap();
        }
        // They fail unless there is a file `good`, whatever their arguments.
        let batch = "@echo off\r\necho ran > \"%~dp0ran.txt\"\r\nif exist \"%~dp0good\" exit /b 0\r\ncmd /c exit 3\r\nif errorlevel 1 exit /b\r\n";
        for file in ["check.cmd", "date.cmd", "sub/in.cmd", "a b/in.cmd"] {
            std::fs::write(dir.join(file), batch).unwrap();
        }
        let check = |line: &str| check_accept(&dir, line, Duration::from_secs(30));
        let drive = dir.to_str().unwrap()[..2].to_string() + "check";
        let lines = [
            "check.cmd;1",
            "check,1",
            "check=1",
            "check\u{a0}1",
            ";check",
            "@\"check\"",
            "@ @check",
            "call rem x & check.cmd",
            "\"rem\" x & check",
            "cd sub & in",
            "cd.\\sub & in",
            "cd /dsub && in",
            "pushd sub && in",
            ">nul;check",
            ">&2check",
            ">;nul check",
            "> ; nul check",
            "echo \u{e9} & >\u{e9}.txt;check",
            "echo \u{e9} & cmd /c check",
            "date.cmd;1",
            "\"date\" x",
            "cd,a b & in",
            "cd.\\a b & in",
            "cd /da b & in",
            "cd ,sub & in",
            "check(1).cmd x",
            "cmd /c check.cmd",
            "cmd.exe /d/s/c check",
            "cmd /ccheck",
            "(cmd /c cmd /c check)",
            &drive,
        ];
        for line in lines {
            let (passed, detail, _) = check(line).expect(line);
            assert!(!passed && detail.starts_with("exit 3"), "{line}: {detail}");
        }
        for file in ["good", "sub/good", "a b/good"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        for line in lines {
            assert!(check(line).unwrap().0, "{line}");
        }
        std::fs::remove_file(dir.join("ran.txt")).unwrap();
        for line in [
            "check/x",
            "date.cmd/x",
            "check,%TEMP%",
            "\"check.cmd\"/x",
            "@ch^eck",
            "\"check",
            "cmd /c \"check\"",
            "cmd /k check",
            "%ComSpec% /c check",
            "%CD%\\check.cmd",
        ] {
            let error = check(line).expect_err(line).to_string();
            assert!(error.contains("call "), "{line}: {error}");
            assert!(!dir.join("ran.txt").exists(), "{line}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_file_behind_if_or_for_is_refused_without_call() {
        let dir = crate::temp::folder("run", "behind");
        std::fs::write(
            dir.join("check.cmd"),
            "@echo off\r\necho ran > ran.txt\r\ncmd /c exit %1\r\nif errorlevel 1 exit /b\r\n",
        )
        .unwrap();
        let check = |line: &str| check_accept(&dir, line, Duration::from_secs(30));
        for line in [
            "if exist check.cmd check 3",
            "if a==b (echo x) else check.cmd 3",
            "for %i in (3) do check.cmd %i",
        ] {
            let error = check(line).unwrap_err().to_string();
            assert!(error.contains("Write `call check"), "{line}: {error}");
            assert!(!dir.join("ran.txt").exists(), "{line}");
        }
        for line in [
            "if exist check.cmd call check 3",
            "if a==b (echo x) else call check.cmd 3",
            "for %i in (3) do call check.cmd %i",
        ] {
            let (passed, detail, _) = check(line).unwrap();
            assert!(!passed && detail.starts_with("exit 3"), "{line}: {detail}");
            assert!(check(&line.replace('3', "0")).unwrap().0, "{line}");
        }
    }
}
