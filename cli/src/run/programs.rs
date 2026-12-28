//! The programs a task may run without asking, and how each agent is told about them.

use super::agent::{Agent, which};
use super::{checkable, process, shell};
use crate::task::Task;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Shell builtins that need no program on the PATH.
const BUILTINS: &[&str] = &["cd", "echo", "set", "exit", "true", "false", "test"];

/// Shells, interpreters and wrappers: each runs any other command, so allowing one would
/// allow everything. A task never grants them; only `--allow-cmd` does.
const UNRESTRICTED: &[&str] = &[
    // Shells.
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "nu",
    "busybox",
    "cmd",
    "powershell",
    "pwsh",
    "wsl",
    // Interpreters and package runners.
    "python",
    "python3",
    "pythonw",
    "py",
    "perl",
    "ruby",
    "php",
    "lua",
    "node",
    "npx",
    "deno",
    "bun",
    "bunx",
    "uvx",
    "pipx",
    "pypy",
    "pypy3",
    "tclsh",
    "wish",
    "expect",
    "rscript",
    "julia",
    // Wrappers that run another command.
    "env",
    "xargs",
    "sudo",
    "doas",
    "nohup",
    "timeout",
    "nice",
    "watch",
    "script",
    "find",
    "awk",
    "gawk",
    "start",
    "time",
    "setsid",
    "stdbuf",
    "unbuffer",
    "ionice",
    "chrt",
    "taskset",
    "flock",
    "nsenter",
    "unshare",
    "chroot",
    "su",
    "runas",
    "parallel",
    "strace",
    "ltrace",
    "systemd-run",
    "caffeinate",
    "arch",
    // Shell builtins that run another command or a script.
    "eval",
    "exec",
    "source",
    ".",
    "command",
    "builtin",
    // Script hosts.
    "cscript",
    "wscript",
    "mshta",
    "osascript",
];

/// `name` without the extension of a Windows program or launcher: `npx` for `npx.cmd`.
fn without_extension(name: &str) -> &str {
    [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(name)
}

/// True for a program in [`UNRESTRICTED`], also under the name of its Windows launcher
/// (`npx.cmd`) or with a version (`python3.12`, `node20`, `php8.3`).
fn is_unrestricted(lower: &str) -> bool {
    let name = without_extension(lower);
    let versionless = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    [lower, name, versionless]
        .iter()
        .any(|name| UNRESTRICTED.contains(name))
}

/// The read-only Git commands a task's `git` maps to; anything else needs `--allow-cmd git`.
const GIT_READ_ONLY: &[&str] = &["git status", "git diff", "git log", "git show"];

/// Whether a name from [`program_name`] is a file of the repository, such as `./check.sh`.
fn is_repository_file(name: &str) -> bool {
    name.contains('/')
}

/// The program a command word names, with only plain characters so it is safe inside a
/// permission pattern: the bare name without `.exe` for an installed program, also one written
/// with its full path, and the path with `/` for a file of the repository.
fn program_name(word: &str) -> Option<String> {
    let path = word.replace('\\', "/");
    if path.contains('/') && !is_full_path(&path) {
        let plain = path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
        return (plain && !path.ends_with('/')).then_some(path);
    }
    let base = path.rsplit('/').next()?;
    let base = match base.len().checked_sub(4) {
        Some(at) if base.is_char_boundary(at) && base[at..].eq_ignore_ascii_case(".exe") => {
            &base[..at]
        }
        _ => base,
    };
    let plain = base
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (!base.is_empty() && plain && !BUILTINS.contains(&base)).then(|| base.to_string())
}

/// Whether a path with `/` starts at a drive or its root.
fn is_full_path(path: &str) -> bool {
    path.starts_with('/') || path.as_bytes().get(1) == Some(&b':')
}

/// [`program_name`] for a word of an acceptance command. In `C:\bin\tool.exe/x`, `x` is an
/// argument for cmd and not the program. The name is then the path before it, which has a `/`,
/// so a task cannot grant it.
fn accepted_name(found: &shell::Found) -> Option<String> {
    match &found.before {
        Some(before) if is_full_path(&found.word.replace('\\', "/")) => {
            Some(before.replace('\\', "/")).filter(|path| path.contains('/'))
        }
        _ => program_name(&found.word),
    }
}

/// [`program_name`] for a name without quotes from `--allow-cmd` or a **Commands** answer, which
/// must not be an argument either. A folder can have a name such as `example.com`, so `.com` does
/// not tell here where the program ends.
fn answered_name(word: &str) -> Option<String> {
    let program =
        |name: &str| shell::ends_as_program(name) && !name.to_ascii_lowercase().ends_with(".com");
    let argument = cfg!(windows)
        && is_full_path(&word.replace('\\', "/"))
        && word.match_indices('/').any(|(at, _)| program(&word[..at]));
    program_name(word).filter(|_| !argument)
}

/// `NAME=value`, a variable assignment in front of a command.
pub(super) fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The programs an acceptance command runs, such as `cargo fmt && cargo test`. With the
/// checkout `root`, see [`located`].
fn programs_in(command: &str, root: Option<&Path>) -> Vec<String> {
    shell::read(command, shell::Dialect::SYSTEM)
        .programs
        .into_iter()
        .filter_map(|found| Some(located(accepted_name(&found)?, found.dir, root)))
        .collect()
}

/// `name` as a file of the repository when cmd would start one of the checkout `root` for it:
/// `./check.cmd` for `check.cmd`.
fn located(name: String, dir: Option<PathBuf>, root: Option<&Path>) -> String {
    let found = shell::Found {
        word: name,
        dir,
        before: None,
    };
    match root {
        Some(root) if shell::is_local_script(&found, root, shell::Dialect::SYSTEM) => {
            format!("./{}", found.word)
        }
        _ => found.word,
    }
}

/// The program names in a **Commands** answer such as `cargo, npm and git`: words split on
/// commas, semicolons, whitespace and the words "and"/"or", surrounding punctuation removed,
/// `NAME=value` assignments skipped; none, none needed, n/a and - mean no program.
pub(crate) fn command_programs(answer: &str) -> Vec<String> {
    let trimmed = answer
        .trim()
        .trim_matches(|c: char| c.is_ascii_punctuation() && c != '-')
        .trim()
        .to_ascii_lowercase();
    if matches!(
        trimmed.as_str(),
        "" | "none" | "none needed" | "n/a" | "na" | "-"
    ) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for word in answer.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let punctuation =
            |c: char| c.is_ascii_punctuation() && !matches!(c, '-' | '_' | '/' | '\\' | '=');
        let word = word
            .trim_start_matches(|c: char| punctuation(c) && c != '.')
            .trim_end_matches(punctuation);
        // `./check.sh` and `../x` keep their dots.
        let path = word.trim_start_matches('.').starts_with(['/', '\\']);
        let word = if path {
            word
        } else {
            word.trim_start_matches(punctuation)
        };
        if !word.chars().any(|c| c.is_ascii_alphanumeric())
            || word.eq_ignore_ascii_case("n/a")
            || word.eq_ignore_ascii_case("and")
            || word.eq_ignore_ascii_case("or")
            || word.eq_ignore_ascii_case("none")
            || is_assignment(word)
        {
            continue;
        }
        if let Some(name) = answered_name(word)
            && !out.contains(&name)
        {
            out.push(name);
        }
    }
    out
}

/// The **Commands** answer in a task's handoff: the lines after the label, up to a blank line.
fn handoff_commands(body: &str) -> Vec<String> {
    let Some(section) = crate::prepare::handoff_section(body) else {
        return Vec::new();
    };
    let mut lines = section.lines();
    if lines.by_ref().all(|line| line != "**Commands**") {
        return Vec::new();
    }
    let answer: Vec<&str> = lines.take_while(|line| !line.trim().is_empty()).collect();
    command_programs(&answer.join("\n"))
}

/// What a task names, split into what it may run and what it may not grant by itself.
#[derive(Debug, Default, PartialEq)]
pub struct Allowed {
    /// Programs (or `git <subcommand>` prefixes) the agent may run.
    pub programs: Vec<String>,
    /// Shells, interpreters, wrappers and files of the repository named by the task but left
    /// out; `--allow-cmd` adds them.
    pub left_out: Vec<String>,
}

/// Sorts names taken from a task (`explicit` false) or from `--allow-cmd` (`explicit` true)
/// into the allowed list: from a task, `git` becomes its read-only commands, and shells,
/// interpreters, wrappers and files of the repository, which the agent can change to run
/// anything, are left out.
fn admit(allowed: &mut Allowed, name: String, explicit: bool) {
    let push = |list: &mut Vec<String>, entry: String| {
        if !list.contains(&entry) {
            list.push(entry);
        }
    };
    let lower = name.to_ascii_lowercase();
    if explicit {
        allowed.left_out.retain(|p| !p.eq_ignore_ascii_case(&name));
        if lower == "git" {
            allowed
                .programs
                .retain(|p| !GIT_READ_ONLY.contains(&p.as_str()));
        }
        push(&mut allowed.programs, name);
    } else if is_unrestricted(&lower)
        || is_repository_file(&name)
        // A launcher of Git has no read-only form in the permission rules.
        || lower != "git" && without_extension(&lower) == "git"
    {
        if !allowed
            .programs
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&name))
        {
            push(&mut allowed.left_out, name);
        }
    } else if lower == "git" {
        if !allowed
            .programs
            .iter()
            .any(|p| p.eq_ignore_ascii_case("git"))
        {
            for entry in GIT_READ_ONLY {
                push(&mut allowed.programs, (*entry).to_string());
            }
        }
    } else {
        push(&mut allowed.programs, name);
    }
}

/// The programs named by an acceptance command and a **Commands** answer. With the checkout
/// `root`, see [`located`].
fn named_programs(accept: Option<&str>, commands: Vec<String>, root: Option<&Path>) -> Vec<String> {
    accept
        .into_iter()
        .flat_map(|accept| programs_in(accept, root))
        .chain(
            commands
                .into_iter()
                .map(|name| located(name, Some(PathBuf::new()), root)),
        )
        .collect()
}

/// What an agent may run for one task: the acceptance command, the handoff **Commands** and
/// `--allow-cmd`, each entry once (see [`admit`] for what a task cannot grant).
pub fn allowed_for(t: &Task, extra: &[String], root: &Path) -> Allowed {
    let mut allowed = Allowed::default();
    for name in extra.iter().filter_map(|e| answered_name(e.trim())) {
        let name = located(name, Some(PathBuf::new()), Some(root));
        admit(&mut allowed, name, true);
    }
    for name in named_programs(t.accept.as_deref(), handoff_commands(&t.body), Some(root)) {
        admit(&mut allowed, name, false);
    }
    allowed
}

/// The programs of [`allowed_for`].
pub fn allowed_programs(t: &Task, extra: &[String], root: &Path) -> Vec<String> {
    allowed_for(t, extra, root).programs
}

/// One line describing what a task may run, for `--dry-run` and `sb task prepare`.
pub(crate) fn describe_allowed(allowed: &Allowed) -> String {
    let mut s = if allowed.programs.is_empty() {
        "no shell programs".to_string()
    } else {
        allowed.programs.join(", ")
    };
    if !allowed.left_out.is_empty() {
        s.push_str(&format!(
            " (left out: {}; shells, interpreters, wrappers and files of the repository need --allow-cmd)",
            allowed.left_out.join(", ")
        ));
    }
    s
}

/// What `sb task prepare` will let the agent run for an acceptance command and a
/// **Commands** answer, before any `--allow-cmd`. With the checkout `root` this is the list of
/// a dry run there.
pub(crate) fn describe_commands(accept: Option<&str>, answer: &str, root: Option<&Path>) -> String {
    let mut allowed = Allowed::default();
    for name in named_programs(accept, command_programs(answer), root) {
        admit(&mut allowed, name, false);
    }
    let mut s = describe_allowed(&allowed);
    // Only cmd starts a script of the current folder by its bare name.
    if cfg!(windows) && root.is_none() && !missing_programs(&allowed.programs).is_empty() {
        s.push_str(
            "; not compared with a checkout, so a script of the repository can be listed although sb run leaves it out",
        );
    }
    if accept.is_some_and(|accept| shell::read(accept, shell::Dialect::SYSTEM).partial) {
        s.push_str(&format!("; {PARTLY_READ}"));
    }
    s
}

const PARTLY_READ: &str =
    "sb could not read all of the acceptance command, so programs in the rest are not listed";

/// What stands in the way of a task before its agent starts.
#[derive(Default)]
pub(super) struct Preflight {
    /// Why the task is skipped.
    pub(super) skip: Option<String>,
    /// What the owner should know although the task can start.
    pub(super) notes: Vec<String>,
}

/// Checks the acceptance command and the programs a task needs. Only a program that is surely
/// missing stops the task: a file of the repository can still be made by the agent.
pub(super) fn preflight(t: &Task, extra: &[String], root: &Path) -> Preflight {
    // A task stored by an earlier version, or edited by hand, can still have such a command.
    if let Err(error) = checkable(t) {
        return Preflight {
            skip: Some(error.to_string()),
            ..Default::default()
        };
    }
    let mut result = Preflight::default();
    let mut without = t.clone();
    without.accept = None;
    let mut missing = missing_programs(&allowed_programs(&without, extra, root));
    if let Some(command) = &t.accept {
        let reading = shell::read(command, shell::Dialect::SYSTEM);
        for found in &reading.programs {
            let word = &found.word;
            // Shells and wrappers can be built into the shell that runs the command.
            if is_unrestricted(&word.to_ascii_lowercase()) {
                continue;
            }
            let note = match shell::place(found, root, shell::Dialect::SYSTEM) {
                shell::Place::Found => continue,
                shell::Place::Missing => {
                    if !missing.contains(word) {
                        missing.push(word.clone());
                    }
                    continue;
                }
                shell::Place::NotYet => format!("{word} is not in the checkout yet"),
                shell::Place::Unchecked => {
                    format!("{word} is on a network path, which sb does not check")
                }
                shell::Place::FolderUnknown => format!(
                    "{word} is not on the PATH, and sb cannot tell whether it is in the \
                     folder that the command changes to"
                ),
            };
            // A program can be named more than once.
            if !result.notes.contains(&note) {
                result.notes.push(note);
            }
        }
        if reading.partial {
            result.notes.push(PARTLY_READ.into());
        }
        if let Err(error) = shell::checked(command, root, shell::Dialect::SYSTEM) {
            result.skip = Some(error.to_string());
            return result;
        }
    }
    if !missing.is_empty() {
        result.skip = Some(format!(
            "preflight: {} not on the PATH, so the task cannot be built or verified here",
            missing.join(", ")
        ));
    }
    result
}

/// Programs that are not on the PATH: a task needing them cannot be verified, so it is not started.
fn missing_programs(programs: &[String]) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    for program in programs {
        let name = program.split_whitespace().next().unwrap_or(program);
        if is_repository_file(name) {
            continue;
        }
        if which(name).is_none() && !missing.iter().any(|m| m == name) {
            missing.push(name.to_string());
        }
    }
    missing
}

/// What an agent may do in the shell during one task.
#[derive(Clone, Debug, PartialEq)]
pub enum Shell {
    /// Only these programs; everything else is denied.
    Listed(Vec<String>),
    /// Codex: commands run inside its workspace-write sandbox without approval.
    Sandboxed,
    /// No shell commands.
    Denied,
}

/// Pre-approves the shell programs a task needs, in each known agent's own way: Claude Code
/// `--allowedTools`, Gemini CLI `--allowed-tools`, Codex through its sandbox. A custom agent
/// command keeps its own arguments and gets no shell.
#[cfg(test)]
fn with_allowed(agent: Agent, programs: &[String], custom: bool) -> (Agent, Shell) {
    with_allowed_policy(agent, programs, custom, None)
}

/// Gemini CLI builds from this one deprecate `--allowed-tools` in favor of the Policy Engine.
const GEMINI_POLICY_FROM: (u64, u64) = (0, 68);

/// Reads `major.minor` from the first version-like token of `gemini --version` output.
fn parse_version(text: &str) -> Option<(u64, u64)> {
    let token = text.split_whitespace().find(|w| {
        w.trim_start_matches('v')
            .starts_with(|c: char| c.is_ascii_digit())
    })?;
    let mut parts = token.trim_start_matches('v').split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts
        .next()?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((major, minor))
}

/// Whether this Gemini CLI understands `--policy`; an unknown version keeps `--allowed-tools`.
pub(super) fn gemini_supports_policy(agent: &Agent) -> bool {
    let mut command = Command::new(&agent.program);
    command.arg("--version");
    let Ok(out) = process::capture(command, None, Duration::from_secs(20)) else {
        return false;
    };
    if out.status.is_none() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_version(&text).is_some_and(|v| v >= GEMINI_POLICY_FROM)
}

/// A Gemini Policy Engine file that allows exactly these shell programs.
pub(super) fn gemini_policy(programs: &[String]) -> String {
    let mut out = String::new();
    for p in programs {
        out.push_str(&format!(
            "[[rule]]\ntoolName = \"run_shell_command\"\ncommandPrefix = \"{p}\"\ndecision = \"allow\"\npriority = 100\n\n"
        ));
    }
    out
}

/// Like `with_allowed`; a Gemini agent given a policy file path gets `--policy` instead of
/// `--allowed-tools`.
pub(super) fn with_allowed_policy(
    mut agent: Agent,
    programs: &[String],
    custom: bool,
    policy: Option<&Path>,
) -> (Agent, Shell) {
    if custom {
        return (agent, Shell::Denied);
    }
    let listed = || Shell::Listed(programs.to_vec());
    match agent.name.as_str() {
        "claude" if !programs.is_empty() => {
            let tools: Vec<String> = programs.iter().map(|p| format!("Bash({p}:*)")).collect();
            agent.args.push("--allowedTools".into());
            agent.args.push(tools.join(","));
            (agent, listed())
        }
        "gemini" if !programs.is_empty() => {
            let mut args = Vec::new();
            if let Some(path) = policy {
                args.push("--policy".to_string());
                args.push(path.to_string_lossy().into_owned());
            } else {
                for p in programs {
                    args.push("--allowed-tools".to_string());
                    args.push(format!("run_shell_command({p})"));
                }
            }
            args.append(&mut agent.args);
            agent.args = args;
            (agent, listed())
        }
        "codex" => (agent, Shell::Sandboxed),
        _ => (agent, Shell::Denied),
    }
}

#[cfg(test)]
mod tests {
    use super::super::agent::Agent;

    use super::*;

    #[test]
    fn programs_come_from_the_acceptance_command_the_handoff_and_the_flag() {
        let mut t = Task::new(1, "x", "2026-01-01");
        // The pipe stands before the `cd`: behind one, cmd does not tell the folder of the next
        // word, and a name that is not installed, as `tee` on Windows, counts as a script of the
        // repository.
        t.accept =
            Some("cargo test --locked | tee out && cd cli && \"C:/bin/npm.exe\" run x".into());
        t.body = "**Commands**
ignored
<!-- sb:handoff:begin -->
**Commands**
git, cargo; bad;name

**Scope**
x
<!-- sb:handoff:end -->"
            .into();
        let all = allowed_programs(
            &t,
            &["Rust-Analyzer".into(), "$(evil)".into()],
            Path::new("no-checkout"),
        );
        assert_eq!(
            all,
            [
                "Rust-Analyzer",
                "cargo",
                "tee",
                "npm",
                "git status",
                "git diff",
                "git log",
                "git show",
                "bad",
                "name"
            ]
        );
        assert!(
            allowed_programs(
                &Task::new(2, "y", "2026-01-01"),
                &[],
                Path::new("no-checkout")
            )
            .is_empty()
        );
    }

    #[test]
    fn versioned_interpreters_and_extra_wrappers_are_unrestricted() {
        for name in [
            "python3.12",
            "python3",
            "pythonw",
            "perl",
            "bunx",
            "nohup",
            "find",
            "eval",
            "exec",
            "source",
            ".",
            "command",
            "builtin",
            "cscript",
            "wscript",
            "mshta",
            "osascript",
            "pypy3.10",
            "time",
            "setsid",
            "stdbuf",
            "flock",
            "unshare",
            "su",
            "runas",
            "parallel",
            "strace",
            "systemd-run",
            "rscript",
            "julia",
        ] {
            assert!(is_unrestricted(name), "{name}");
        }
        // A wrapper named by a task stays out of the allowed programs.
        let mut t = Task::new(3, "z", "2026-01-01");
        t.accept = Some("time cargo test".into());
        let allowed = allowed_for(&t, &[], Path::new("no-checkout"));
        assert!(allowed.programs.is_empty(), "{allowed:?}");
        assert_eq!(allowed.left_out, vec!["time".to_string()]);
        for name in [
            "python-build",
            "pythonic",
            "pypyish",
            "cargo",
            "npm",
            "make",
        ] {
            assert!(!is_unrestricted(name), "{name}");
        }
    }

    #[test]
    fn a_task_cannot_grant_shells_interpreters_wrappers_or_full_git() {
        let mut t = Task::new(1, "x", "2026-01-01");
        t.accept = Some(
            "git diff --exit-code && sh -c 'x' && Python.exe x.py && env A=1 cargo test && cargo fmt"
                .into(),
        );
        let allowed = allowed_for(&t, &[], Path::new("no-checkout"));
        assert_eq!(
            allowed.programs,
            ["git status", "git diff", "git log", "git show", "cargo"]
        );
        assert_eq!(allowed.left_out, ["sh", "Python", "env"]);
        let text = describe_allowed(&allowed);
        assert!(
            text.contains("left out: sh, Python, env") && text.contains("--allow-cmd"),
            "{text}"
        );

        // The owner's own flag allows them, and `git` in full.
        let allowed = allowed_for(
            &t,
            &["sh".into(), "git".into(), "python".into()],
            Path::new("no-checkout"),
        );
        assert_eq!(allowed.programs, ["sh", "git", "python", "cargo"]);
        assert_eq!(allowed.left_out, ["env"]);
        assert_eq!(describe_allowed(&Allowed::default()), "no shell programs");
    }

    #[test]
    fn files_of_the_repository_and_quoted_text_are_not_granted() {
        let mut t = Task::new(1, "x", "2026-01-01");
        t.accept = Some("./check.sh 2>&1 && git log --grep \"fix; curl it|wget\"".into());
        t.body =
            "<!-- sb:handoff:begin -->\n**Commands**\ntools/run, cargo\n<!-- sb:handoff:end -->"
                .into();
        let allowed = allowed_for(&t, &[], Path::new("no-checkout"));
        assert_eq!(
            allowed.programs,
            ["git status", "git diff", "git log", "git show", "cargo"]
        );
        assert_eq!(allowed.left_out, ["./check.sh", "tools/run"]);
        let allowed = allowed_for(
            &t,
            &["./check.sh".into(), "tools\\run".into()],
            Path::new("no-checkout"),
        );
        assert_eq!(allowed.programs[..2], ["./check.sh", "tools/run"]);
        assert!(allowed.left_out.is_empty());
        assert!(missing_programs(&["./check.sh".into()]).is_empty());
        for bad in ["./a b", "./$(x)", "x/", "./a)"] {
            assert_eq!(program_name(bad), None, "{bad}");
        }
        assert!(
            describe_commands(Some("cargo test && make \"x"), "none", None)
                .contains("could not read")
        );
    }

    #[test]
    fn launchers_and_versions_of_an_interpreter_are_not_granted() {
        let names = [
            "npx.cmd",
            "NPX.CMD",
            "node20",
            "php8.3",
            "lua5.4",
            "perl5.38.2",
            "python3.12",
            "git.cmd",
        ];
        let mut t = Task::new(1, "x", "2026-01-01");
        t.body = format!(
            "<!-- sb:handoff:begin -->\n**Commands**\n{}, 7z, cargo\n<!-- sb:handoff:end -->",
            names.join(", ")
        );
        let allowed = allowed_for(&t, &[], Path::new("no-checkout"));
        assert_eq!(allowed.programs, ["7z", "cargo"]);
        assert_eq!(allowed.left_out, names);
        let allowed = allowed_for(&t, &["npx.cmd".into()], Path::new("no-checkout"));
        assert_eq!(allowed.programs[0], "npx.cmd");
    }

    /// cmd ends the name of a program at a `/`, so what follows it is no program.
    #[cfg(windows)]
    #[test]
    fn an_argument_right_behind_a_program_is_not_granted() {
        let granted = |command: &str, extra: &[String]| {
            let mut t = Task::new(1, "x", "2026-01-01");
            t.accept = Some(command.into());
            allowed_for(&t, extra, Path::new("no-checkout"))
        };
        for (command, left_out) in [
            (r"C:\bin\tool.exe/curl x", "C:/bin/tool.exe"),
            (r"C:\bin\tool.exe/a/curl", "C:/bin/tool.exe"),
            (r#""C:\bin\tool.exe"/curl x"#, "C:/bin/tool.exe"),
            (r"\bin\tool/curl x", "/bin/tool"),
            (r"\\host\share\tool.exe/curl", "//host/share/tool.exe"),
            (r#""C:/bin/tool.exe"/curl"#, "C:/bin/tool.exe"),
            (r#""C:/bin/tool"/curl"#, "C:/bin/tool"),
            (r#""//host/share/tool.exe"/curl"#, "//host/share/tool.exe"),
            ("C:/bin/tool.EXE/curl", "C:/bin/tool.EXE"),
            (r"C:/bin\tool/curl", "C:/bin/tool"),
            (
                r#""C:/Windows/System32/cmd.exe"/c x"#,
                "C:/Windows/System32/cmd.exe",
            ),
        ] {
            let allowed = granted(command, &[]);
            assert!(allowed.programs.is_empty(), "{command}: {allowed:?}");
            assert_eq!(allowed.left_out, [left_out], "{command}");
            // What sb shows as left out can be allowed, and is then the program.
            let program = program_name(left_out).unwrap();
            assert_ne!(program, "curl");
            assert_eq!(granted(command, &[left_out.into()]).programs, [program]);
        }
        assert_eq!(granted("C:cmd/curl x", &[]), Allowed::default());
        // Neither can the owner allow an argument, or an answer name one.
        for word in ["C:/bin/tool.exe/curl", r"C:\bin\tool.exe/curl"] {
            assert_eq!(granted("exit", &[word.into()]), Allowed::default());
            assert!(command_programs(word).is_empty(), "{word}");
        }
        let folder = "C:/sites/example.com/curl";
        assert_eq!(granted("exit", &[folder.into()]).programs, ["curl"]);
        assert_eq!(command_programs(folder), ["curl"]);
        // These name the whole path.
        for command in [
            r"C:\bin\curl.exe /x",
            "C:/bin/curl /x",
            "C:/bin/curl.exe /x",
            r"\bin\curl x",
            r"C:/bin\curl",
            r#""C:\my files/bin/curl.exe" x"#,
            r#""C:/sites/example.com/curl" x"#,
        ] {
            assert_eq!(granted(command, &[]).programs, ["curl"], "{command}");
        }
        let npm = granted(r#""C:\Program Files/nodejs/npm.cmd" test"#, &[]);
        assert_eq!(npm.programs, ["npm.cmd"]);
    }

    /// A path in the checkout was never granted, also with an argument.
    #[cfg(windows)]
    #[test]
    fn a_path_in_the_checkout_with_an_argument_stays_left_out() {
        for command in ["cmd/curl x", r".\sub\tool/curl"] {
            let mut t = Task::new(1, "x", "2026-01-01");
            t.accept = Some(command.into());
            let allowed = allowed_for(&t, &[], Path::new("no-checkout"));
            assert!(allowed.programs.is_empty(), "{command}: {allowed:?}");
            assert_eq!(allowed.left_out.len(), 1, "{command}: {allowed:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_script_of_the_checkout_named_without_a_folder_is_not_granted() {
        let root = crate::temp::folder("run", "bare-script");
        std::fs::create_dir(root.join("sub")).unwrap();
        for file in ["check.cmd", "sub/inner.bat"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let mut t = Task::new(1, "x", "2026-01-01");
        t.accept = Some("check.cmd && git status && cd sub && inner".into());
        t.body = "<!-- sb:handoff:begin -->\n**Commands**\ncheck\n<!-- sb:handoff:end -->".into();
        let allowed = allowed_for(&t, &[], &root);
        assert_eq!(allowed.programs, GIT_READ_ONLY);
        assert_eq!(allowed.left_out, ["./check.cmd", "./inner", "./check"]);
        assert!(preflight(&t, &[], &root).skip.is_none());
        let allowed = allowed_for(&t, &["check.cmd".into()], &root);
        assert_eq!(allowed.programs[0], "./check.cmd");

        // `sb task prepare` shows the same list, and says when it had no checkout to compare.
        let shown = |root| describe_commands(t.accept.as_deref(), "check", root);
        assert_eq!(
            shown(Some(&root)),
            describe_allowed(&allowed_for(&t, &[], &root))
        );
        assert!(shown(None).contains("not compared with a checkout"));
        assert!(!describe_commands(None, "git", None).contains("not compared"));
    }

    #[cfg(windows)]
    #[test]
    fn a_program_in_an_unknown_folder_is_noted_but_not_skipped_or_granted() {
        let root = crate::temp::folder("run", "unknown-folder");
        let mut t = Task::new(1, "x", "2026-01-01");
        let note = "sb-no-such-program is not on the PATH, and sb cannot tell whether it is in the \
                    folder that the command changes to";
        for command in [
            "cd x && cargo test | sb-no-such-program",
            "cd x && cargo test | sb-no-such-program | sb-no-such-program",
        ] {
            t.accept = Some(command.into());
            let found = preflight(&t, &[], &root);
            assert_eq!(found.skip, None, "{command}");
            assert_eq!(found.notes, [note], "{command}");
            let allowed = allowed_for(&t, &[], &root);
            assert_eq!(allowed.programs, ["cargo"], "{command}");
        }
        t.accept = Some("cd x && cargo test | cargo --version".into());
        let found = preflight(&t, &[], &root);
        assert!(found.skip.is_none() && found.notes.is_empty());
        for command in [
            "cd x && sb-no-such-program",
            "cargo test | sb-no-such-program",
        ] {
            t.accept = Some(command.into());
            let found = preflight(&t, &[], &root);
            let skip = found.skip.expect(command);
            assert!(
                skip.contains("sb-no-such-program not on the PATH"),
                "{skip}"
            );
            assert!(found.notes.is_empty(), "{command}: {:?}", found.notes);
        }
    }

    #[test]
    fn a_program_named_twice_is_noted_once() {
        let root = crate::temp::folder("run", "named-twice");
        let mut t = Task::new(1, "x", "2026-01-01");
        let mut noted = |command: &str| {
            t.accept = Some(command.into());
            let found = preflight(&t, &[], &root);
            assert_eq!(found.skip, None, "{command}");
            found.notes
        };
        assert_eq!(
            noted("./b.sh && ./a.sh && ./b.sh x && ./a.sh"),
            [
                "./b.sh is not in the checkout yet",
                "./a.sh is not in the checkout yet"
            ]
        );
        if cfg!(windows) {
            let far = "//sb-no-such-host/share/x.exe";
            assert_eq!(
                noted(&format!("{far} a && ./b.sh && {far} b")),
                [
                    format!("{far} is on a network path, which sb does not check"),
                    "./b.sh is not in the checkout yet".into()
                ]
            );
        }
    }

    /// cmd looks for `@echo`, and `call` shows its help: no program has to be there.
    #[cfg(windows)]
    #[test]
    fn a_message_that_fails_is_not_a_missing_program() {
        let root = Path::new("no-checkout");
        let mut t = Task::new(1, "x", "2026-01-01");
        for command in [
            "cargo test || >nul @echo x",
            "cargo test || ^@echo x",
            "cargo test || ^@echo.x",
            "cargo test || call rem/?",
            "cargo test || call rem.x /?",
            "cargo test || @call call rem.x /?",
        ] {
            t.accept = Some(command.into());
            let found = preflight(&t, &[], root);
            assert_eq!(found.skip, None, "{command}");
            let missing = found.notes.iter().any(|note| note != PARTLY_READ);
            assert!(!missing, "{command}: {:?}", found.notes);
            assert_eq!(allowed_programs(&t, &[], root), ["cargo"], "{command}");
        }
        // Elsewhere the same words name programs.
        for command in [
            "cargo test && ^@echo x",
            "^@echo x",
            "cargo test && rem.x.cmd",
            "cargo test || sb-no-such-program",
        ] {
            t.accept = Some(command.into());
            let found = preflight(&t, &[], root);
            assert!(found.skip.is_some() || !found.notes.is_empty(), "{command}");
        }
    }

    #[test]
    fn a_task_cannot_grant_command_runners_or_script_hosts() {
        let mut t = Task::new(1, "x", "2026-01-01");
        t.accept = Some(
            "eval x && exec y && source z.sh && . ./z.sh && command ls && builtin cd && cscript a.vbs && OSAScript b && cargo test"
                .into(),
        );
        let allowed = allowed_for(&t, &[], Path::new("no-checkout"));
        assert_eq!(allowed.programs, ["cargo"]);
        assert_eq!(
            allowed.left_out,
            [
                "eval",
                "exec",
                "source",
                ".",
                "command",
                "builtin",
                "cscript",
                "OSAScript"
            ]
        );
        let allowed = allowed_for(&t, &["eval".into()], Path::new("no-checkout"));
        assert!(allowed.programs.contains(&"eval".to_string()));
        assert!(!allowed.left_out.contains(&"eval".to_string()));
    }

    #[test]
    fn commands_answers_are_parsed_leniently() {
        for empty in ["none", "None needed.", "n/a", "N/A", "-", "  ", "none."] {
            assert!(command_programs(empty).is_empty(), "{empty}");
        }
        assert_eq!(
            command_programs("`cargo`, npm and make or just."),
            ["cargo", "npm", "make", "just"]
        );
        assert_eq!(
            command_programs("RUST_LOG=debug cargo;npm\n(pytest)"),
            ["cargo", "npm", "pytest"]
        );
        assert_eq!(
            command_programs("./check.sh, .\\x\\y.cmd and (../z), C:\\bin\\npm.exe."),
            ["./check.sh", "./x/y.cmd", "../z", "npm"]
        );
        assert!(is_assignment("A_1=x") && !is_assignment("=x") && !is_assignment("1A=x"));

        let mut t = Task::new(1, "x", "2026-01-01");
        t.body = "<!-- sb:handoff:begin -->
**Commands**
cargo and npm,
  make

**Inputs**
python
<!-- sb:handoff:end -->"
            .into();
        assert_eq!(
            allowed_programs(&t, &[], Path::new("no-checkout")),
            ["cargo", "npm", "make"]
        );
        assert_eq!(
            describe_commands(Some("bash -c x"), "git, cargo", None),
            "git status, git diff, git log, git show, cargo (left out: bash; shells, interpreters, wrappers and files of the repository need --allow-cmd)"
        );
    }

    #[test]
    fn claude_gets_one_allowlist_argument() {
        let agent = Agent {
            name: "claude".into(),
            program: PathBuf::from("claude"),
            args: vec!["-p".into()],
            model: None,
            effort: None,
        };
        let programs = ["cargo".to_string(), "git".to_string()];
        let (a, shell) = with_allowed(agent.clone(), &programs, false);
        assert_eq!(
            a.args,
            ["-p", "--allowedTools", "Bash(cargo:*),Bash(git:*)"]
        );
        assert_eq!(shell, Shell::Listed(programs.to_vec()));
        let (a, shell) = with_allowed(agent.clone(), &[], false);
        assert_eq!((a.args, shell), (vec!["-p".to_string()], Shell::Denied));
        let (a, shell) = with_allowed(agent.clone(), &programs, true);
        assert_eq!((a.args, shell), (vec!["-p".to_string()], Shell::Denied));
        let codex = Agent {
            name: "codex".into(),
            ..agent.clone()
        };
        assert_eq!(with_allowed(codex, &programs, false).1, Shell::Sandboxed);
        let gemini = Agent {
            name: "gemini".into(),
            args: vec!["-p".into(), "go".into()],
            ..agent
        };
        let (a, shell) = with_allowed(gemini, &programs, false);
        assert_eq!(
            a.args,
            [
                "--allowed-tools",
                "run_shell_command(cargo)",
                "--allowed-tools",
                "run_shell_command(git)",
                "-p",
                "go"
            ]
        );
        assert!(matches!(shell, Shell::Listed(_)));
    }

    #[test]
    fn gemini_policy_replaces_allowed_tools() {
        let gemini = Agent {
            name: "gemini".into(),
            program: PathBuf::from("gemini"),
            args: vec!["-p".into(), "go".into()],
            model: None,
            effort: None,
        };
        let programs = ["cargo".to_string(), "git".to_string()];
        let path = Path::new("policies/7.toml");
        let (a, shell) = with_allowed_policy(gemini.clone(), &programs, false, Some(path));
        assert_eq!(a.args, ["--policy", "policies/7.toml", "-p", "go"]);
        assert_eq!(shell, Shell::Listed(programs.to_vec()));
        let (a, _) = with_allowed_policy(gemini, &programs, false, None);
        assert_eq!(a.args[0], "--allowed-tools");
        let policy = gemini_policy(&programs);
        assert!(policy.contains("commandPrefix = \"cargo\""));
        assert!(policy.contains("commandPrefix = \"git\""));
        assert_eq!(policy.matches("decision = \"allow\"").count(), 2);
    }

    #[test]
    fn gemini_version_is_parsed() {
        assert_eq!(parse_version("0.68.1\n"), Some((0, 68)));
        assert_eq!(parse_version("gemini v0.70.0-nightly"), Some((0, 70)));
        assert_eq!(parse_version("no version"), None);
        assert!(parse_version("0.67.9").unwrap() < GEMINI_POLICY_FROM);
    }

    #[test]
    fn missing_programs_are_reported() {
        let m = missing_programs(&[
            "definitely-not-a-program-sb".into(),
            "definitely-not-a-program-sb status".into(),
        ]);
        assert_eq!(m, ["definitely-not-a-program-sb"]);
    }
}
