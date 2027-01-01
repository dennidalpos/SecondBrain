//! The agent programs: which ones `sb run` knows, their model and effort, and how one is started.

use super::sandbox::{SANDBOXED, refuse_sandbox_exclusions};
use super::{RunOptions, process};
use anyhow::{Context as _, Result, anyhow, bail};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// A program and its fixed arguments; the prompt always goes to standard input.
#[derive(Clone, Debug)]
pub struct Agent {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Agent {
    /// `claude (opus, high)`: the agent with the model and effort it was started with.
    pub fn label(&self) -> String {
        match (&self.model, &self.effort) {
            (Some(m), Some(e)) => format!("{} ({m}, {e})", self.name),
            (Some(one), None) | (None, Some(one)) => format!("{} ({one})", self.name),
            (None, None) => self.name.clone(),
        }
    }

    /// The label for a commit message, which can be pushed: a custom program can be named by
    /// its full path, so only its file name stays.
    pub(super) fn commit_label(&self) -> String {
        let file = self.name.rsplit(['/', '\\']).next().unwrap_or_default();
        Agent {
            name: file.to_string(),
            ..self.clone()
        }
        .label()
    }
}

/// The models and effort levels sb offers for each known agent. Edit here when a provider
/// adds one; a run refuses a model that is not listed.
pub fn provider_choices(agent: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match agent {
        "claude" => (
            &[
                "opus",
                "sonnet",
                "haiku",
                "fable",
                "claude-opus-5-6",
                "claude-opus-5-5",
                "claude-sonnet-5-6",
                "claude-sonnet-5-5",
                "claude-haiku-5-5",
                "claude-fable-5-2",
            ],
            &["low", "medium", "high", "xhigh", "max"],
        ),
        "codex" => (
            &[
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6.1-terra",
                "gpt-6.1-sol",
                "gpt-6-astra",
                "gpt-6-sol",
                "gpt-6-luna",
                "gpt-5.6-sol",
                "gpt-5.6-terra",
                "gpt-5.6-luna",
            ],
            &["low", "medium", "high", "xhigh", "max"],
        ),
        "gemini" => (&["gemini-2.5-pro", "gemini-2.5-flash"], &[]),
        _ => (&[], &[]),
    }
}

/// The word that leaves the model to the provider's own default or automatic choice.
pub const DEFAULT_MODEL: &str = "default";

/// Puts the chosen model and effort on the agent's command line. `None` as the model adds no
/// model flag, so the provider uses its configured or automatic default.
pub(super) fn with_choices(mut agent: Agent, model: Option<&str>, effort: Option<&str>) -> Agent {
    let mut extra: Vec<String> = Vec::new();
    match agent.name.as_str() {
        "claude" => {
            if let Some(m) = model {
                extra.extend(["--model".into(), m.into()]);
            }
            if let Some(e) = effort {
                extra.extend(["--effort".into(), e.into()]);
            }
            agent.args.extend(extra);
        }
        "codex" => {
            if let Some(m) = model {
                extra.extend(["-m".into(), m.into()]);
            }
            if let Some(e) = effort {
                extra.extend(["-c".into(), format!("model_reasoning_effort=\"{e}\"")]);
            }
            // After the `exec` word, before the sandbox flags.
            let at = agent
                .args
                .iter()
                .position(|a| a == "exec")
                .map_or(0, |i| i + 1);
            for (i, a) in extra.into_iter().enumerate() {
                agent.args.insert(at + i, a);
            }
        }
        _ => {
            if let Some(m) = model {
                for (i, a) in ["-m".to_string(), m.to_string()].into_iter().enumerate() {
                    agent.args.insert(i, a);
                }
            }
        }
    }
    agent.model = model.map(str::to_string);
    agent.effort = effort.map(str::to_string);
    agent
}

/// What the person (or the flags) decided before the queue starts.
#[derive(Debug, PartialEq)]
pub struct Choices {
    /// `None` leaves the model to the provider's default.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// How many tasks to run at most; `None` is every ready task.
    pub count: Option<usize>,
}

/// The model to put on the command line of `agent` for `--model m`; `None` for `default`.
/// Refuses a name that is not listed, for a run and for its dry run alike.
pub(super) fn chosen_model(agent: &str, m: &str) -> Result<Option<String>> {
    let (models, _) = provider_choices(agent);
    if m == DEFAULT_MODEL {
        Ok(None)
    } else if models.contains(&m) {
        Ok(Some(m.to_string()))
    } else {
        bail!(
            "model '{m}' is not one sb knows for {agent} ({}, or {DEFAULT_MODEL})",
            models.join(", ")
        )
    }
}

/// Refuses `--effort e` for an agent without that setting or for a level that is not listed.
pub(super) fn chosen_effort(agent: &str, e: &str) -> Result<String> {
    let (_, efforts) = provider_choices(agent);
    if efforts.is_empty() {
        bail!("{agent} has no effort setting; leave --effort out");
    }
    if !efforts.contains(&e) {
        bail!(
            "effort '{e}' is not one sb knows for {agent} ({})",
            efforts.join(", ")
        );
    }
    Ok(e.to_string())
}

/// Decides model, effort and number of tasks for a known agent. In a terminal missing choices
/// are asked through `ask(question, options) -> answer`; without one they must be flags.
pub fn resolve_choices(
    agent: &str,
    opts: &RunOptions,
    ready: usize,
    interactive: bool,
    ask: &mut dyn FnMut(&str, &[String]) -> Result<String>,
) -> Result<Choices> {
    let (models, efforts) = provider_choices(agent);
    let list = |v: &[&str]| v.join(", ");

    let model = match &opts.model {
        Some(m) => chosen_model(agent, m)?,
        None if interactive => {
            let mut options: Vec<String> = models.iter().map(|s| s.to_string()).collect();
            options.push(DEFAULT_MODEL.into());
            let answer = ask(&format!("Which {agent} model?"), &options)?;
            (answer != DEFAULT_MODEL).then_some(answer)
        }
        None => bail!(
            "choose the model with --model ({}, or {DEFAULT_MODEL} for the provider's own)",
            list(models)
        ),
    };

    let effort = match &opts.effort {
        Some(e) => Some(chosen_effort(agent, e)?),
        None if interactive && !efforts.is_empty() => {
            let mut options: Vec<String> = efforts.iter().map(|s| s.to_string()).collect();
            options.push("default".into());
            let answer = ask(&format!("Which {agent} effort?"), &options)?;
            (answer != "default").then_some(answer)
        }
        None => None,
    };

    let count = choose_count(opts, ready, interactive, ask)?;
    Ok(Choices {
        model,
        effort,
        count,
    })
}

/// How many ready tasks to run (`None` for all), for a known agent or a custom
/// `--agent-cmd` alike: `--task`, `--all` or `--limit`, asked in a terminal, required otherwise.
pub fn choose_count(
    opts: &RunOptions,
    ready: usize,
    interactive: bool,
    ask: &mut dyn FnMut(&str, &[String]) -> Result<String>,
) -> Result<Option<usize>> {
    Ok(if opts.task.is_some() {
        Some(1)
    } else if opts.all {
        None
    } else if let Some(n) = opts.limit {
        Some(n)
    } else if interactive {
        let mut options: Vec<String> = (1..=ready.min(5)).map(|n| n.to_string()).collect();
        if ready > 5 {
            options.push(ready.to_string());
        }
        options.push("all".into());
        let answer = ask(&format!("How many of the {ready} ready tasks?"), &options)?;
        if answer == "all" {
            None
        } else {
            Some(
                answer
                    .parse::<usize>()
                    .map_err(|_| anyhow!("'{answer}' is not a number"))?,
            )
        }
    } else {
        bail!("say how many tasks to run with --limit N or --all ({ready} are ready)");
    })
}

/// A numbered question on the terminal; the answer is an option, or typed text.
pub(super) fn ask_choice(question: &str, options: &[String]) -> Result<String> {
    eprintln!("{question}");
    for (i, o) in options.iter().enumerate() {
        eprintln!("  {}. {o}", i + 1);
    }
    eprint!("Number: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let n: usize = line.trim().parse().map_err(|_| anyhow!("no choice made"))?;
    options
        .get(n.wrapping_sub(1))
        .cloned()
        .ok_or_else(|| anyhow!("no choice number {n}"))
}

pub const KNOWN_AGENTS: &[&str] = &["claude", "codex", "gemini"];

/// Fixed, edits-only arguments for each supported agent.
pub fn known_agent(name: &str) -> Result<Agent> {
    let args: &[&str] = match name {
        "claude" => &[
            "-p",
            "--output-format",
            "text",
            "--permission-mode",
            "acceptEdits",
        ],
        "codex" => &[
            "exec",
            "--sandbox",
            "workspace-write",
            "--skip-git-repo-check",
            "-",
        ],
        "gemini" => &[
            "--output-format",
            "text",
            "--approval-mode",
            "auto_edit",
            "-p",
            "Carry out the instructions above.",
        ],
        other => bail!("unknown agent '{other}' (use claude, codex, gemini or --agent-cmd)"),
    };
    let program = which(name).ok_or_else(|| anyhow!("{name} is not on the PATH"))?;
    Ok(Agent {
        name: name.to_string(),
        program,
        args: args.iter().map(|s| s.to_string()).collect(),
        model: None,
        effort: None,
    })
}

/// A custom agent: `program arg ...`, double quotes group words.
pub fn custom_agent(command: &str) -> Result<Agent> {
    let words = split_command(command);
    let (first, rest) = words
        .split_first()
        .ok_or_else(|| anyhow!("--agent-cmd is empty"))?;
    let program = if Path::new(first).is_file() {
        // The agent starts in the root of the checkout, which may be another folder.
        std::path::absolute(first).with_context(|| format!("resolving {first}"))?
    } else {
        which(first).ok_or_else(|| anyhow!("{first} is not on the PATH"))?
    };
    Ok(Agent {
        name: first.to_string(),
        program,
        args: rest.to_vec(),
        model: None,
        effort: None,
    })
}

/// Finds a program on the PATH. On Windows the executable extensions are tried, unless the
/// name already ends in one.
pub fn which(name: &str) -> Option<PathBuf> {
    which_in(&std::env::var_os("PATH")?, name)
}

fn which_in(path: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    const WINDOWS: &[&str] = &[".exe", ".cmd", ".bat", ".com"];
    let lower = name.to_ascii_lowercase();
    let exts = if cfg!(windows) && !WINDOWS.iter().any(|ext| lower.ends_with(ext)) {
        WINDOWS
    } else {
        &[""]
    };
    // An empty or relative entry would mean the current folder, usually a checkout: a program
    // that a repository brings along must not pass for an installed one.
    for dir in std::env::split_paths(path).filter(|dir| dir.is_absolute()) {
        for ext in exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if is_program(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Whether the shell would start this file: on Unix it passes over one that nobody may execute.
fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

fn split_command(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut has_word = false;
    for c in command.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                has_word = true;
            }
            c if c.is_whitespace() && !quoted => {
                if has_word {
                    words.push(std::mem::take(&mut current));
                    has_word = false;
                }
            }
            c => {
                current.push(c);
                has_word = true;
            }
        }
    }
    if has_word {
        words.push(current);
    }
    words
}

pub(super) fn ask_agent() -> Result<Agent> {
    if !std::io::stdin().is_terminal() {
        bail!("choose the agent with --agent claude|codex|gemini or --agent-cmd \"...\"");
    }
    let found: Vec<&str> = KNOWN_AGENTS
        .iter()
        .copied()
        .filter(|n| which(n).is_some())
        .collect();
    if found.is_empty() {
        bail!("none of claude, codex or gemini is on the PATH; install one or use --agent-cmd");
    }
    eprintln!("Which agent should work on the tasks?");
    for (i, n) in found.iter().enumerate() {
        eprintln!("  {}. {n}", i + 1);
    }
    eprint!("Number: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let choice: usize = line
        .trim()
        .parse()
        .map_err(|_| anyhow!("no agent chosen"))?;
    let name = found
        .get(choice.wrapping_sub(1))
        .ok_or_else(|| anyhow!("no agent number {choice}"))?;
    known_agent(name)
}

pub(super) struct Execution {
    pub(super) output: String,
    pub(super) stdout_len: usize,
    pub(super) exit: Option<i32>,
    pub(super) timed_out: bool,
}

pub(super) fn execute(
    agent: &Agent,
    root: &Path,
    input: &str,
    timeout: Duration,
) -> Result<Execution> {
    // Checked before every start: an earlier round may have changed the project settings.
    if SANDBOXED.get() {
        refuse_sandbox_exclusions(&agent.name, root)?;
    }
    let mut command = Command::new(&agent.program);
    command.args(&agent.args).current_dir(root).env(
        crate::actor::ENV,
        crate::actor::from_run(&agent.name, agent.model.as_deref()),
    );
    let capture = process::capture(command, Some(input), timeout)
        .with_context(|| format!("starting {}", agent.program.display()))?;
    let mut output = cut_note(capture.dropped[0]);
    output.push_str(&String::from_utf8_lossy(&capture.stdout));
    let stdout_len = output.len();
    if !capture.stderr.is_empty() || capture.dropped[1] > 0 {
        output.push_str("\n--- stderr ---\n");
        output.push_str(&cut_note(capture.dropped[1]));
        output.push_str(&String::from_utf8_lossy(&capture.stderr));
    }
    Ok(Execution {
        output,
        stdout_len,
        exit: capture.status.and_then(|status| status.code()),
        timed_out: capture.status.is_none(),
    })
}

/// The line that tells a reader of the run log that the start of a stream was not kept.
fn cut_note(dropped: u64) -> String {
    if dropped == 0 {
        String::new()
    } else {
        format!(
            "[sb kept only the last {} MiB of this output; {dropped} earlier bytes were dropped]\n",
            process::OUTPUT_LIMIT / (1024 * 1024)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::RunOptions;
    use super::*;

    #[test]
    fn execute_exports_sb_actor_for_child_agent() {
        let root = crate::temp::folder("agent", "sb-actor");
        let agent = if cfg!(windows) {
            Agent {
                name: "codex".into(),
                program: PathBuf::from("cmd.exe"),
                // Use `set` rather than `echo %SB_ACTOR%` so the `>` in `provider -> model` is not parsed as redirection.
                args: vec!["/c".into(), "set".into(), crate::actor::ENV.into()],
                model: Some("gpt-6.2-sol".into()),
                effort: None,
            }
        } else {
            Agent {
                name: "codex".into(),
                program: PathBuf::from("sh"),
                args: vec!["-c".into(), format!("printf %s \"${}\"", crate::actor::ENV)],
                model: Some("gpt-6.2-sol".into()),
                effort: None,
            }
        };
        let exec = execute(&agent, &root, "", Duration::from_secs(10)).unwrap();
        assert_eq!(exec.exit, Some(0), "{}", exec.output);
        let expected = if cfg!(windows) {
            format!("{}=openai -> gpt-6.2-sol", crate::actor::ENV)
        } else {
            "openai -> gpt-6.2-sol".into()
        };
        assert_eq!(exec.output.trim(), expected);
    }

    #[test]
    fn an_agent_command_from_a_subfolder_is_found_from_the_checkout() {
        // The tests run in `cli`, and an agent starts in the root of the checkout.
        let agent = custom_agent("src/main.rs --flag").unwrap();
        assert!(agent.program.is_absolute() && agent.program.is_file());
        assert_eq!(agent.args, ["--flag"]);
    }

    #[test]
    fn command_words() {
        assert_eq!(
            split_command(r#"node "C:\My Tools\agent.js" --flag  x"#),
            vec!["node", r"C:\My Tools\agent.js", "--flag", "x"]
        );
        assert_eq!(split_command(r#"a "" b"#), vec!["a", "", "b"]);
        assert!(split_command("   ").is_empty());
    }

    fn opts_for(model: Option<&str>, effort: Option<&str>) -> RunOptions {
        RunOptions {
            agent: Some("claude".into()),
            agent_cmd: None,
            task: None,
            limit: None,
            all: false,
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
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
    fn a_custom_agent_command_needs_an_explicit_task_count() {
        let never = &mut |_: &str, _: &[String]| -> Result<String> { panic!("asked") };
        let mut o = opts_for(None, None);
        o.agent = None;
        o.agent_cmd = Some("my-agent".into());
        let e = choose_count(&o, 3, false, never).unwrap_err();
        assert!(e.to_string().contains("--limit N or --all"), "{e}");
        o.limit = Some(2);
        assert_eq!(choose_count(&o, 3, false, never).unwrap(), Some(2));
        o.limit = None;
        o.all = true;
        assert_eq!(choose_count(&o, 3, false, never).unwrap(), None);
        o.all = false;
        o.task = Some(7);
        assert_eq!(choose_count(&o, 3, false, never).unwrap(), Some(1));
        // In a terminal it is asked, as for a known agent.
        o.task = None;
        let ask = &mut |_: &str, _: &[String]| -> Result<String> { Ok("1".into()) };
        assert_eq!(choose_count(&o, 3, true, ask).unwrap(), Some(1));
    }

    #[test]
    fn unattended_runs_need_every_choice_as_a_flag() {
        let never = &mut |_: &str, _: &[String]| -> Result<String> { panic!("asked") };
        let o = opts_for(None, None);
        let e = resolve_choices("claude", &o, 4, false, never).unwrap_err();
        assert!(e.to_string().contains("--model"), "{e}");

        let mut o = opts_for(Some("opus"), Some("high"));
        let e = resolve_choices("claude", &o, 4, false, never).unwrap_err();
        assert!(e.to_string().contains("--limit N or --all"), "{e}");

        o.limit = Some(2);
        let c = resolve_choices("claude", &o, 4, false, never).unwrap();
        assert_eq!(
            c,
            Choices {
                model: Some("opus".into()),
                effort: Some("high".into()),
                count: Some(2)
            }
        );
        o.limit = None;
        o.all = true;
        assert_eq!(
            resolve_choices("claude", &o, 4, false, never)
                .unwrap()
                .count,
            None
        );
    }

    #[test]
    fn claude_aliases_and_full_names_are_accepted() {
        let never = &mut |_: &str, _: &[String]| -> Result<String> { panic!("asked") };
        for model in [
            "opus",
            "sonnet",
            "haiku",
            "fable",
            "claude-opus-5-6",
            "claude-opus-5-5",
            "claude-sonnet-5-6",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
        ] {
            let mut o = opts_for(Some(model), None);
            o.all = true;
            let c = resolve_choices("claude", &o, 1, false, never).unwrap();
            assert_eq!(c.model.as_deref(), Some(model));
        }
    }

    #[test]
    fn unknown_models_and_efforts_are_refused() {
        let never = &mut |_: &str, _: &[String]| -> Result<String> { panic!("asked") };
        let mut o = opts_for(Some("gpt-9"), None);
        o.all = true;
        assert!(resolve_choices("claude", &o, 1, false, never).is_err());
        let mut o = opts_for(Some("opus"), Some("turbo"));
        o.all = true;
        assert!(resolve_choices("claude", &o, 1, false, never).is_err());
        let mut o = opts_for(Some("gemini-2.5-pro"), Some("high"));
        o.all = true;
        let e = resolve_choices("gemini", &o, 1, false, never).unwrap_err();
        assert!(e.to_string().contains("no effort"), "{e}");
    }

    #[test]
    fn a_terminal_run_asks_for_what_is_missing() {
        let mut asked = Vec::new();
        let ask = &mut |q: &str, options: &[String]| -> Result<String> {
            asked.push(q.to_string());
            Ok(if q.contains("model") {
                "sonnet".to_string()
            } else if q.contains("effort") {
                "default".to_string()
            } else {
                assert_eq!(options.last().unwrap(), "all");
                "3".to_string()
            })
        };
        let c = resolve_choices("claude", &opts_for(None, None), 9, true, ask).unwrap();
        assert_eq!(
            c,
            Choices {
                model: Some("sonnet".into()),
                effort: None,
                count: Some(3)
            }
        );
        assert_eq!(asked.len(), 3);
    }

    #[test]
    fn choices_reach_the_agent_command_line() {
        let base = |name: &str, args: &[&str]| Agent {
            name: name.into(),
            program: PathBuf::from(name),
            args: args.iter().map(|a| a.to_string()).collect(),
            model: None,
            effort: None,
        };
        let a = with_choices(base("claude", &["-p"]), Some("opus"), Some("high"));
        assert_eq!(a.args, ["-p", "--model", "opus", "--effort", "high"]);
        assert_eq!(a.label(), "claude (opus, high)");
        let a = with_choices(
            base("codex", &["exec", "--sandbox", "x", "-"]),
            Some("gpt-6.2-sol"),
            Some("low"),
        );
        assert_eq!(
            a.args,
            [
                "exec",
                "-m",
                "gpt-6.2-sol",
                "-c",
                "model_reasoning_effort=\"low\"",
                "--sandbox",
                "x",
                "-"
            ]
        );
        let a = with_choices(base("gemini", &["-p", "go"]), Some("gemini-2.5-pro"), None);
        assert_eq!(a.args, ["-m", "gemini-2.5-pro", "-p", "go"]);
    }

    #[test]
    fn the_default_model_adds_no_model_flag() {
        let base = |name: &str, args: &[&str]| Agent {
            name: name.into(),
            program: PathBuf::from(name),
            args: args.iter().map(|a| a.to_string()).collect(),
            model: None,
            effort: None,
        };
        let a = with_choices(base("gemini", &["-p", "go"]), None, None);
        assert_eq!(a.args, ["-p", "go"]);
        assert_eq!(a.model, None);
        assert_eq!(a.label(), "gemini");
        let a = with_choices(base("claude", &["-p"]), None, Some("high"));
        assert_eq!(a.args, ["-p", "--effort", "high"]);
        assert_eq!(a.label(), "claude (high)");
        let a = with_choices(
            base("codex", &["exec", "--sandbox", "x", "-"]),
            None,
            Some("low"),
        );
        assert_eq!(
            a.args,
            [
                "exec",
                "-c",
                "model_reasoning_effort=\"low\"",
                "--sandbox",
                "x",
                "-"
            ]
        );
        let a = with_choices(base("codex", &["exec", "-"]), None, None);
        assert_eq!(a.args, ["exec", "-"]);
    }

    #[test]
    fn model_default_is_accepted_without_a_listed_model() {
        let never = &mut |_: &str, _: &[String]| -> Result<String> { panic!("asked") };
        let mut o = opts_for(Some(DEFAULT_MODEL), None);
        o.all = true;
        for agent in ["claude", "codex", "gemini"] {
            let c = resolve_choices(agent, &o, 1, false, never).unwrap();
            assert_eq!(c.model, None, "{agent}");
        }
        // A listed model is still validated and kept; an unlisted one is still refused.
        let mut o = opts_for(Some("gemini-2.5-flash"), None);
        o.all = true;
        let c = resolve_choices("gemini", &o, 1, false, never).unwrap();
        assert_eq!(c.model.as_deref(), Some("gemini-2.5-flash"));
        let mut o = opts_for(Some("gemini-9"), None);
        o.all = true;
        assert!(resolve_choices("gemini", &o, 1, false, never).is_err());
    }

    #[test]
    fn a_terminal_run_can_pick_the_default_model() {
        let ask = &mut |q: &str, options: &[String]| -> Result<String> {
            if q.contains("model") {
                assert_eq!(options.last().unwrap(), DEFAULT_MODEL);
                Ok(DEFAULT_MODEL.to_string())
            } else {
                Ok("1".to_string())
            }
        };
        let c = resolve_choices("gemini", &opts_for(None, None), 3, true, ask).unwrap();
        assert_eq!(c.model, None);
        assert_eq!(c.count, Some(1));
    }

    #[test]
    fn which_accepts_a_name_with_its_extension() {
        let dir = crate::temp::folder("run", "which");
        for file in ["tool.exe", "script.CMD", "notes.txt"] {
            std::fs::write(dir.join(file), "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(dir.join(file), mode).unwrap();
            }
        }
        let find = |name: &str| which_in(dir.as_os_str(), name);
        assert_eq!(find("tool.exe"), Some(dir.join("tool.exe")));
        assert_eq!(find("script.CMD"), Some(dir.join("script.CMD")));
        assert_eq!(find("missing.exe"), None);
        if cfg!(windows) {
            assert_eq!(find("tool"), Some(dir.join("tool.exe")));
            assert_eq!(find("notes.txt"), None, "not a program");
        }
    }

    #[cfg(unix)]
    #[test]
    fn which_passes_over_a_file_that_nobody_may_execute() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::temp::folder("run", "which-mode");
        for (dir, mode) in [("first", 0o644), ("second", 0o755)] {
            let file = root.join(dir).join("tool");
            std::fs::create_dir(root.join(dir)).unwrap();
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let dirs = std::env::join_paths([root.join("first"), root.join("second")]).unwrap();
        assert_eq!(which_in(&dirs, "tool"), Some(root.join("second/tool")));
    }

    /// On Windows only names with a program extension are found, and the package folder, where
    /// `cargo test` runs, has none to look for.
    #[cfg(unix)]
    #[test]
    fn which_never_looks_in_the_current_folder() {
        let dirs = std::env::join_paths(["", "."]).unwrap();
        assert!(Path::new("Cargo.toml").is_file());
        assert_eq!(which_in(&dirs, "Cargo.toml"), None);
    }
}
