//! The start screen: `sb start`, and `sb` without a command.
//!
//! The dashboard checks local setup and realigns managed checkout files. Command menus are
//! available without reading or changing the home or repository.

use crate::cli::Cli;
use crate::doctor;
use crate::executable;
use crate::mcp_install::{Dirs, Launch};
use crate::ops;
use crate::store::{Dossier, Home};
use anyhow::{Result, bail};
use clap::{CommandFactory, ValueEnum};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

mod examples;

const COMMON_OPTIONS: &str = "\nCommon options\n  --home <PATH>  Use a different data folder (default: SB_HOME, then repo_data next to sb)\n  -h, --help     Show command help, such as sb task add --help\n  -V, --version  Show the installed version\n";

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Area {
    Setup,
    Work,
    Rules,
    Publish,
    Help,
}

struct Group {
    area: Area,
    title: &'static str,
    description: &'static str,
    commands: &'static [(&'static str, &'static str)],
}

impl Group {
    fn route(&self) -> String {
        let value = self.area.to_possible_value().expect("visible area");
        format!("sb start {}", value.get_name())
    }
}

const GROUPS: &[Group] = &[
    Group {
        area: Area::Setup,
        title: "Set up",
        description: "Initialize, link and diagnose repositories",
        commands: &[
            ("init", "Create the SecondBrain folder"),
            ("add", "Add the current repository and link its agent files"),
            ("unlink", "Remove the SecondBrain block from a repository"),
            (
                "relink",
                "Point a dossier at its new folder or a checkout without its remote",
            ),
            (
                "forget",
                "Delete a dossier no checkout uses, after a backup",
            ),
            ("repos", "List the repositories"),
            (
                "greenfield",
                "Enable, disable or show greenfield mode (pause new migrations)",
            ),
            (
                "doctor",
                "Find and repair drifted folders, links and MCP registrations",
            ),
        ],
    },
    Group {
        area: Area::Work,
        title: "Work",
        description: "Context, decisions, tasks, search and runs",
        commands: &[
            (
                "context",
                "Print the repository context (--set replaces it)",
            ),
            ("decide", "Record a durable decision"),
            ("task", "Manage tasks, claims and unattended handoffs"),
            (
                "finding",
                "Problems seen along the way, kept apart from the tasks",
            ),
            (
                "prepare",
                "List tasks waiting for input and how an agent interviews you to prepare them",
            ),
            (
                "orchestrate",
                "Coordinate the open tasks from the current chat with subagents",
            ),
            ("search", "Search context, decisions, tasks and sources"),
            (
                "kb",
                "Keep sources per repository: add, search, organize with PARA",
            ),
            (
                "run",
                "Work through open tasks with automatic review and correction rounds",
            ),
        ],
    },
    Group {
        area: Area::Rules,
        title: "Rules and skills",
        description: "Manage rules and reusable skills",
        commands: &[
            ("rules", "General and repository rules: show, set, sync"),
            (
                "skill",
                "Skills kept in SecondBrain: list, show, add, update, remove",
            ),
        ],
    },
    Group {
        area: Area::Publish,
        title: "Publish and connect",
        description: "Check changes, sync data and connect clients",
        commands: &[
            (
                "check",
                "Scan a push for secrets, personal data and dossier text",
            ),
            ("mcp", "Run the MCP server or register it with a client"),
            (
                "import",
                "Add a repository's agent instruction files to its rules, or import a pack",
            ),
            ("export", "Write a dossier as Markdown, JSON or a pack"),
            (
                "sync",
                "Keep the data folder in a private Git remote, scanned for secrets",
            ),
        ],
    },
    Group {
        area: Area::Help,
        title: "Help",
        description: "Start screen, full command list and guides",
        commands: &[
            (
                "start",
                "Show the start screen: status, every command and the next step",
            ),
            ("commands", "List every command with its parameters"),
            ("guide", "Explain commands and workflows"),
            ("completions", "Print a shell completion script"),
        ],
    },
];

fn command_tree() -> clap::Command {
    let mut root = Cli::command();
    root.build();
    root
}

/// Every command with its description, by area.
pub fn all_commands() -> String {
    let width = width();
    let mut s = String::new();
    let root = command_tree();
    for (i, group) in GROUPS.iter().enumerate() {
        if i > 0 {
            s.push('\n');
        }
        s.push_str(&format!("{}\n", group.title));
        for (name, about) in group.commands {
            if let Some(cmd) = root.find_subcommand(name) {
                let path = format!("sb {name}");
                let example = examples::invocation(&path, cmd, None);
                table(
                    &mut s,
                    "  ",
                    &[(path.clone(), format!("{about}\nExample: {example}"))],
                    width,
                );
                push_usage(&mut s, &path, cmd, width);
            }
        }
        if group.area == Area::Help {
            table(
                &mut s,
                "  ",
                &[
                    ("sb".into(), "Open the start screen\nExample: sb".into()),
                    (
                        "sb help [COMMAND...]".into(),
                        "Show help for a command path\nExample: sb help task add".into(),
                    ),
                ],
                width,
            );
        }
    }
    s.push_str(COMMON_OPTIONS);
    s
}

/// Every command by area, one row each, for the start screen.
fn command_overview() -> String {
    let width = width();
    // One column for the whole list, not one for each area.
    let label_width = GROUPS
        .iter()
        .flat_map(|group| group.commands)
        .map(|(name, _)| name.len() + "sb ".len())
        .max()
        .unwrap_or(0);
    let mut s = String::new();
    for group in GROUPS {
        s.push_str(&format!("\n{}\n", group.title));
        let rows: Vec<_> = group
            .commands
            .iter()
            .map(|(name, about)| {
                let label = format!("sb {name}");
                (format!("{label:<label_width$}"), about.to_string())
            })
            .collect();
        table(&mut s, "  ", &rows, width);
    }
    s
}

/// Walk the same command tree used by clap, without running any of its commands.
pub fn menu(area: Area, path: &[String]) -> Result<String> {
    let width = width();
    let group = GROUPS
        .iter()
        .find(|group| group.area == area)
        .expect("listed area");
    let route = group.route();
    let root = command_tree();
    if path.is_empty() {
        let mut s = format!("{} - {}\n", group.title, group.description);
        if area == Area::Help {
            s.push_str("\nAreas\n");
            let rows: Vec<_> = GROUPS
                .iter()
                .map(|group| (group.route(), group.description.to_string()))
                .collect();
            table(&mut s, "  ", &rows, width);
        }
        s.push_str("\nCommands\n");
        let rows: Vec<_> = group
            .commands
            .iter()
            .filter(|(name, _)| root.find_subcommand(name).is_some())
            .map(|(name, about)| (format!("sb {name}"), about.to_string()))
            .collect();
        table(&mut s, "  ", &rows, width);
        if area == Area::Help {
            s.push_str(COMMON_OPTIONS);
        }
        s.push_str(&format!("\nDetails: {route} <command>\nBack: sb start\n"));
        return Ok(s);
    }

    let first = &path[0];
    let Some((_, about)) = group.commands.iter().find(|(name, _)| name == first) else {
        let hint = did_you_mean(first, group.commands.iter().map(|(name, _)| *name));
        bail!("'{first}' is not in {}.{hint} See {route}.", group.title);
    };
    let mut cmd = root.find_subcommand(first).expect("listed command");
    let mut parent = route.clone();
    let mut current = format!("{route} {first}");
    let mut invocation = format!("sb {first}");
    for name in &path[1..] {
        let Some(child) = visible_subcommands(cmd).find(|child| child.get_name() == name) else {
            let hint = did_you_mean(name, visible_subcommands(cmd).map(clap::Command::get_name));
            bail!("'{name}' is not a subcommand of '{invocation}'.{hint} See {current}.");
        };
        cmd = child;
        parent = current.clone();
        current.push_str(&format!(" {name}"));
        invocation.push_str(&format!(" {name}"));
    }

    let description = if path.len() == 1 {
        about.to_string()
    } else {
        cmd.get_about().map(ToString::to_string).unwrap_or_default()
    };
    let example = examples::invocation(&invocation, cmd, None);
    let mut s = format!("{invocation} - {description}\nExample: {example}\n");
    let parameters = parameter_rows(cmd, false);
    if !parameters.is_empty() {
        s.push_str("\nParameters\n");
        table(&mut s, "  ", &parameters, width);
    }
    if visible_subcommands(cmd).next().is_some() {
        s.push_str("\nSubcommands\n");
        let rows: Vec<_> = visible_subcommands(cmd)
            .map(|child| {
                let about = child
                    .get_about()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                (format!("{invocation} {}", child.get_name()), about)
            })
            .collect();
        table(&mut s, "  ", &rows, width);
        s.push_str(&format!("\nDetails: {current} <subcommand>\n"));
    }
    s.push_str(&format!("\nUsage: {invocation} --help\nBack: {parent}\n"));
    Ok(s)
}

/// Columns for menus: 100, or a narrower `COLUMNS` when printing to a terminal. Output for
/// MCP, files and pipes stays the same everywhere.
fn width() -> usize {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return 100;
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .map_or(100, |columns| columns.clamp(60, 100))
}

/// Rows of `label  text`, the text aligned in one column and wrapped to `width`.
fn table(out: &mut String, indent: &str, rows: &[(String, String)], width: usize) {
    const MAX_LABEL: usize = 28;
    let label_width = rows
        .iter()
        .map(|(label, _)| label.chars().count())
        .filter(|len| *len <= MAX_LABEL)
        .max()
        .unwrap_or(0);
    let text_indent = indent.chars().count() + label_width + 2;
    let available = width.saturating_sub(text_indent).max(30);
    let pad = " ".repeat(text_indent);
    for (label, text) in rows {
        let lines: Vec<String> = text
            .split('\n')
            // An example stays on one line, so it can be copied as it is.
            .flat_map(|paragraph| {
                if paragraph.starts_with("Example: ") {
                    vec![paragraph.to_string()]
                } else {
                    wrap(paragraph, available)
                }
            })
            .collect();
        let len = label.chars().count();
        if len > label_width {
            out.push_str(&format!("{indent}{label}\n"));
            for line in &lines {
                out.push_str(&format!("{pad}{line}\n"));
            }
            continue;
        }
        let mut lines = lines.iter();
        let first = lines.next().map_or("", String::as_str);
        let gap = " ".repeat(label_width - len + 2);
        out.push_str(format!("{indent}{label}{gap}{first}").trim_end());
        out.push('\n');
        for line in lines {
            out.push_str(&format!("{pad}{line}\n"));
        }
    }
}

/// Splits text on spaces into lines of at most `width` characters (a longer word stays whole).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let needed = line.chars().count() + usize::from(!line.is_empty()) + word.chars().count();
        if !line.is_empty() && needed > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// " Did you mean 'x'?" for the closest name within a small edit distance, else "".
fn did_you_mean<'a>(typed: &str, names: impl Iterator<Item = &'a str>) -> String {
    names
        .map(|name| (edit_distance(typed, name), name))
        .filter(|(distance, name)| *distance <= name.chars().count().div_ceil(3))
        .min_by_key(|(distance, _)| *distance)
        .map_or_else(String::new, |(_, name)| format!(" Did you mean '{name}'?"))
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let replaced = previous + usize::from(ca != *cb);
            previous = row[j + 1];
            row[j + 1] = replaced.min(row[j] + 1).min(previous + 1);
        }
    }
    row[b.len()]
}

fn visible_subcommands(cmd: &clap::Command) -> impl Iterator<Item = &clap::Command> {
    cmd.get_subcommands()
        .filter(|child| child.get_name() != "help" && !child.is_hide_set())
}

/// One row per visible parameter: its flag or value name, then help, required and default.
/// `skip_inherited` leaves out options a parent command already lists (global ones).
fn parameter_rows(cmd: &clap::Command, skip_inherited: bool) -> Vec<(String, String)> {
    visible_parameters(cmd, skip_inherited)
        .map(|arg| (parameter_label(arg), parameter_text(arg)))
        .collect()
}

fn visible_parameters(
    cmd: &clap::Command,
    skip_inherited: bool,
) -> impl Iterator<Item = &clap::Arg> {
    cmd.get_arguments().filter(move |arg| {
        !arg.is_hide_set()
            && !matches!(arg.get_id().as_str(), "help" | "version" | "home")
            && !(skip_inherited && arg.is_global_set())
    })
}

const REFERENCE_BEGIN: &str = "<!-- sb:commands ";
const REFERENCE_END: &str = "<!-- sb:end -->";
const TOOLS_BEGIN: &str = "<!-- sb:mcp-tools -->";

/// Rewrites the generated tables of COMMANDS.md. Each block starts with
/// `<!-- sb:commands NAME... -->` and ends with `<!-- sb:end -->`; the MCP tools table sits
/// between `<!-- sb:mcp-tools -->` and `<!-- sb:end -->`. Text outside the blocks is kept as
/// written.
pub fn update_reference(doc: &str) -> Result<String> {
    let root = command_tree();
    let mut out = String::with_capacity(doc.len());
    let mut rest = doc;
    while let Some(start) = rest.find(REFERENCE_BEGIN) {
        let open_end = rest[start..]
            .find("-->")
            .map(|i| start + i + 3)
            .ok_or_else(|| anyhow::anyhow!("unclosed {REFERENCE_BEGIN} marker"))?;
        let names = rest[start + REFERENCE_BEGIN.len()..open_end - 3].trim();
        let close = rest[open_end..]
            .find(REFERENCE_END)
            .map(|i| open_end + i)
            .ok_or_else(|| anyhow::anyhow!("block '{names}' has no {REFERENCE_END}"))?;
        out.push_str(&rest[..open_end]);
        out.push_str("\n\n| Command or parameter | Description | Example |\n|---|---|---|\n");
        for name in names.split_whitespace() {
            let Some(cmd) = root.find_subcommand(name) else {
                bail!("COMMANDS.md names an unknown command '{name}'");
            };
            push_reference(&mut out, &format!("sb {name}"), cmd, false);
        }
        out.push('\n');
        rest = &rest[close..];
    }
    out.push_str(rest);
    // The MCP tools table: one `<!-- sb:mcp-tools -->` block, built from the tool schemas.
    let Some(start) = out.find(TOOLS_BEGIN) else {
        bail!("COMMANDS.md has no {TOOLS_BEGIN} block");
    };
    let open_end = start + TOOLS_BEGIN.len();
    let close = out[open_end..]
        .find(REFERENCE_END)
        .map(|i| open_end + i)
        .ok_or_else(|| anyhow::anyhow!("{TOOLS_BEGIN} block has no {REFERENCE_END}"))?;
    let table = crate::mcp::reference_table()?;
    Ok(format!(
        "{}\n\n{table}\n{}",
        &out[..open_end],
        &out[close..]
    ))
}

/// Commands that `update_reference` would place, in the order the blocks name them.
pub fn reference_commands(doc: &str) -> Vec<String> {
    doc.match_indices(REFERENCE_BEGIN)
        .filter_map(|(at, _)| {
            let names = &doc[at + REFERENCE_BEGIN.len()..];
            names.find("-->").map(|end| names[..end].to_string())
        })
        .flat_map(|names| {
            names
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn push_reference(out: &mut String, path: &str, cmd: &clap::Command, inherited: bool) {
    let cell = |text: &str| text.replace('|', "\\|");
    let about = cmd.get_about().map(ToString::to_string).unwrap_or_default();
    let example = examples::invocation(path, cmd, None);
    out.push_str(&format!(
        "| `{path}` | {} | `{}` |\n",
        cell(&about),
        cell(&example)
    ));
    for arg in visible_parameters(cmd, inherited) {
        let example = examples::invocation(path, cmd, Some(arg));
        out.push_str(&format!(
            "| ↳ `{}` | {} | `{}` |\n",
            parameter_label(arg),
            cell(&parameter_text(arg)),
            cell(&example)
        ));
    }
    for child in visible_subcommands(cmd) {
        push_reference(out, &format!("{path} {}", child.get_name()), child, true);
    }
}

fn parameter_label(arg: &clap::Arg) -> String {
    let mut value = arg
        .get_value_names()
        .and_then(|names| names.first())
        .map_or_else(|| arg.get_id().as_str().to_uppercase(), ToString::to_string);
    if arg.is_positional()
        && arg
            .get_num_args()
            .is_some_and(|count| count.max_values() > 1)
    {
        value.push_str("...");
    }
    match arg.get_long() {
        Some(long) => {
            let mut label = format!("--{long}");
            if let Some(short) = arg.get_short() {
                label = format!("-{short}, {label}");
            }
            if arg.get_action().takes_values() {
                label.push_str(&format!(" <{value}>"));
            }
            label
        }
        None => format!("<{value}>"),
    }
}

fn parameter_text(arg: &clap::Arg) -> String {
    let help = arg.get_help().map(ToString::to_string).unwrap_or_default();
    let required = if arg.is_required_set() {
        " (required)"
    } else {
        ""
    };
    let defaults = arg.get_default_values();
    let default = if arg.get_action().takes_values() && !defaults.is_empty() {
        let values = defaults
            .iter()
            .map(|value| value.to_string_lossy())
            .collect::<Vec<_>>()
            .join(", ");
        format!(" (default: {values})")
    } else {
        String::new()
    };
    format!("{help}{required}{default}")
}

fn push_usage(out: &mut String, prefix: &str, cmd: &clap::Command, width: usize) {
    table(out, "      ", &parameter_rows(cmd, false), width);
    for child in visible_subcommands(cmd) {
        let about = child
            .get_about()
            .map(ToString::to_string)
            .unwrap_or_default();
        let child_path = format!("{prefix} {}", child.get_name());
        let example = examples::invocation(&child_path, child, None);
        table(
            out,
            "    ",
            &[(child_path, format!("{about}\nExample: {example}"))],
            width,
        );
        table(out, "        ", &parameter_rows(child, true), width);
    }
}

struct Checkout {
    root: String,
    identity: String,
    github: Option<String>,
    hook: &'static str,
    dossier: Option<Repo>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Ready,
    NeedsInput,
    Doing,
    Blocked,
}

struct TaskLine {
    id: u32,
    title: String,
    priority: Option<u8>,
    kind: Kind,
    waiting_on: Vec<u32>,
}

struct Repo {
    recorded: bool,
    greenfield: bool,
    greenfield_updated_by: Option<String>,
    context_updated_by: Option<String>,
    open: usize,
    ready: usize,
    needs_user: usize,
    prepare: Option<u32>,
    context: ContextStatus,
    checkpoint: Result<usize, String>,
    queue_error: Option<String>,
    /// The open round and the number of findings, or why they cannot be read.
    round: String,
    /// Open tasks: ready first, then waiting on a person, in progress and blocked.
    lines: Vec<TaskLine>,
}

enum ContextStatus {
    Empty,
    Updated(Option<String>),
    Unreadable(String),
}

impl ContextStatus {
    fn text(&self) -> String {
        match self {
            Self::Empty => "empty".into(),
            Self::Updated(Some(date)) => format!("updated {date}"),
            Self::Updated(None) => "update date unavailable".into(),
            Self::Unreadable(error) => format!("unreadable ({error})"),
        }
    }
}

const TASK_ROWS: usize = 3;
const DETAILS_TASK_ROWS: usize = 8;

struct Facts {
    initialized: bool,
    home: String,
    checkout: Option<Checkout>,
    /// Why Git could not say whether the current folder is in a checkout.
    git_error: Option<String>,
    health: Option<doctor::StartupHealth>,
    dossier_error: Option<String>,
    executable: executable::Status,
    /// COMMANDS.md in a known source checkout of SecondBrain, when one exists.
    commands_doc: Option<String>,
    skills: Option<SkillsStatus>,
}

enum SkillsStatus {
    Paused(usize),
    Checked(crate::skills::Refresh),
    Unavailable(String),
}

impl SkillsStatus {
    fn text(&self) -> String {
        match self {
            Self::Paused(stale) => format!(
                "checked against this build ({stale} differ). Updates paused for the newer build."
            ),
            Self::Checked(result) if !result.failed.is_empty() => format!(
                "{} updated, {} failed. See sb start --details.",
                result.updated.len(),
                result.failed.len()
            ),
            Self::Checked(result) if !result.updated.is_empty() => format!(
                "{} bundled skill(s) installed or refreshed.",
                result.updated.len()
            ),
            Self::Checked(result) if !result.removed.is_empty() => format!(
                "{} skill(s) no longer shipped removed.",
                result.removed.len()
            ),
            Self::Checked(_) => "bundled skills are up to date.".into(),
            Self::Unavailable(error) => format!("check unavailable ({error})"),
        }
    }
}

impl Facts {
    fn repo(&self) -> Option<&Repo> {
        self.checkout.as_ref()?.dossier.as_ref()
    }

    fn problems(&self) -> usize {
        let skill_errors = match &self.skills {
            Some(SkillsStatus::Checked(result)) => result.failed.len(),
            Some(SkillsStatus::Unavailable(_)) => 1,
            _ => 0,
        };
        skill_errors
            + self.health.as_ref().map_or(0, |h| {
                h.findings
                    .iter()
                    .filter(|f| f.state != doctor::State::Fixed)
                    .count()
            })
            + usize::from(self.dossier_error.is_some())
            + usize::from(self.git_error.is_some())
    }
}

fn repo_facts(d: &Dossier, root: &str) -> Repo {
    let (tasks, queue_error) = match d.tasks() {
        Ok(tasks) => {
            let error = crate::store::validate_graph(&tasks)
                .err()
                .map(|e| format!("{e:#}"));
            (tasks, error)
        }
        Err(error) => (Vec::new(), Some(format!("{error:#}"))),
    };
    let open = tasks.iter().filter(|t| t.is_open()).count();
    let now = crate::date::now_secs();
    let ready = |task| queue_error.is_none() && crate::store::is_ready(task, &tasks, now);
    let ready_count = tasks.iter().filter(|task| ready(task)).count();
    let needs_input = |t: &crate::task::Task| t.needs_user || !t.interview_ready();
    let needs_user = tasks
        .iter()
        .filter(|t| t.is_open() && needs_input(t))
        .count();
    let prepare = tasks
        .iter()
        .filter(|t| needs_input(t) && crate::prepare::can_prepare(t, now))
        .min_by_key(|t| (t.priority.unwrap_or(9), t.id))
        .map(|t| t.id);
    let context = match d.context() {
        Ok(text) if text.trim().is_empty() => ContextStatus::Empty,
        Ok(_) => {
            let date = fs::metadata(d.dir.join("context.md"))
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|elapsed| crate::date::from_days((elapsed.as_secs() / 86_400) as i64));
            ContextStatus::Updated(date)
        }
        Err(error) => ContextStatus::Unreadable(format!("{error:#}")),
    };
    let mut lines: Vec<TaskLine> = tasks
        .iter()
        .filter(|t| t.is_open())
        .map(|t| {
            let waiting_on: Vec<u32> = t
                .blocked_by
                .iter()
                .copied()
                .filter(|id| tasks.iter().any(|o| o.id == *id && o.is_open()))
                .collect();
            let kind = if ready(t) {
                Kind::Ready
            } else if t.status == crate::task::Status::Doing
                && (t.is_claimed(now) || (t.claimed_until.is_none() && t.interview_ready()))
            {
                Kind::Doing
            } else if needs_input(t) {
                Kind::NeedsInput
            } else {
                Kind::Blocked
            };
            TaskLine {
                id: t.id,
                title: t.title.clone(),
                priority: t.priority,
                kind,
                waiting_on,
            }
        })
        .collect();
    lines.sort_by_key(|l| (l.kind as u8, l.priority.unwrap_or(9), l.id));
    Repo {
        recorded: d.has_path(root),
        greenfield: d.meta.greenfield,
        greenfield_updated_by: d.meta.greenfield_updated_by.clone(),
        context_updated_by: d.meta.context_updated_by.clone(),
        checkpoint: crate::checkpoint::record(d, Path::new(root))
            .map(|state| state.changed_paths())
            .map_err(|error| format!("{error:#}")),
        open,
        ready: ready_count,
        needs_user,
        prepare,
        context,
        queue_error,
        round: crate::round::overview(d).unwrap_or_else(|error| format!("{error:#}\n")),
        lines,
    }
}

fn github_url(identity: &str) -> Option<String> {
    let path = identity.strip_prefix("github.com/")?;
    let (owner, repo) = path.split_once('/')?;
    let safe = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    (safe(owner) && safe(repo)).then(|| format!("https://github.com/{path}"))
}

fn gather(home: &Home, cwd: &Path, launch: &Launch) -> Facts {
    let initialized = home.is_initialized();
    let (location, git_error) = match ops::find_checkout(cwd) {
        Ok(location) => (location, None),
        Err(error) => (None, Some(format!("{error:#}"))),
    };
    let source_identity = crate::git::normalize_remote(env!("CARGO_PKG_REPOSITORY"));
    let mut sources: Vec<PathBuf> = source_identity
        .as_ref()
        .and_then(|identity| home.find(identity).ok().flatten())
        .into_iter()
        .flat_map(|dossier| dossier.meta.paths)
        .filter_map(|path| {
            let root = PathBuf::from(path);
            let (actual, identity) = ops::checkout(&root).ok()?;
            (source_identity.as_ref() == Some(&identity)).then(|| PathBuf::from(actual))
        })
        .collect();
    if let Some((root, identity)) = &location
        && source_identity.as_ref() == Some(identity)
    {
        sources.push(PathBuf::from(root));
    }
    sources.sort();
    sources.dedup();
    let commands_doc = sources
        .iter()
        .map(|root| root.join("COMMANDS.md"))
        .find(|path| path.is_file())
        .map(|path| path.display().to_string());
    let executable = executable::Status::inspect(&launch.command, &sources);
    let skills = initialized.then(|| {
        if executable.newer_path().is_some() {
            SkillsStatus::Paused(crate::skills::outdated(home).len())
        } else {
            match crate::skills::refresh(home) {
                Ok(result) => SkillsStatus::Checked(result),
                Err(error) => SkillsStatus::Unavailable(format!("{error:#}")),
            }
        }
    });
    let dossier = if initialized {
        location
            .as_ref()
            .map(|(root, identity)| home.find_checkout(identity, Path::new(root)))
            .transpose()
            .map(Option::flatten)
    } else {
        Ok(None)
    };
    let found = dossier.as_ref().ok().and_then(Option::as_ref);
    let health = Dirs::from_env().ok().filter(|_| initialized).map(|dirs| {
        let current = location
            .as_ref()
            .zip(found)
            .map(|((root, _), d)| (Path::new(root), d));
        doctor::startup_health(home, &dirs, launch, current, &executable)
    });
    let facts = location
        .as_ref()
        .zip(found)
        .map(|((root, _), d)| repo_facts(d, root));
    let dossier_error = dossier.err().map(|error| format!("{error:#}"));
    let checkout = location.map(|(root, identity)| Checkout {
        github: github_url(&identity),
        hook: crate::check::hook_status(Path::new(&root)),
        dossier: facts,
        root,
        identity,
    });
    Facts {
        initialized,
        home: home.root.display().to_string(),
        checkout,
        git_error,
        health,
        dossier_error,
        executable,
        commands_doc,
        skills,
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn row(s: &mut String, label: &str, value: impl std::fmt::Display) {
    s.push_str(&format!("- {label:<11} {value}\n"));
}

fn alignment(s: &mut String, f: &Facts) {
    s.push_str("\nAlignment (local)\n");
    if let Some(c) = &f.checkout {
        let link = match &c.dossier {
            Some(repo) if repo.recorded => "checkout recorded in the dossier",
            Some(_) => "dossier found, checkout path not recorded",
            None if f.dossier_error.is_some() => "dossier could not be read",
            None => "checkout has no linked dossier",
        };
        row(s, "Link", link);
        row(s, "Pre-push", c.hook);
    }
    if let Some(h) = &f.health {
        if let Some(repo) = f.repo() {
            let instructions = if h.instruction_issues > 0 {
                format!(
                    "{} to review",
                    plural(h.instruction_issues, "finding", "findings")
                )
            } else if h.has_block {
                "managed AGENTS.md block and agent pointers aligned".into()
            } else if !repo.recorded {
                "run `sb add` to link this checkout before checking agent files".into()
            } else {
                "no managed AGENTS.md block".into()
            };
            row(s, "Agent files", instructions);
            if h.task_issues > 0 {
                row(
                    s,
                    "Task files",
                    plural(h.task_issues, "finding", "findings"),
                );
            }
        }
        let mut mcp = if h.agents.is_empty() {
            "none registered".into()
        } else {
            h.agents.join(", ")
        };
        if h.mcp_issues > 0 {
            mcp.push_str(&format!(
                " ({})",
                plural(h.mcp_issues, "finding", "findings")
            ));
        }
        row(s, "MCP", format!("{mcp} [configuration]"));
    }
    let count = f.problems();
    let fixed = f.health.as_ref().map_or(0, |h| {
        h.findings
            .iter()
            .filter(|f| f.state == doctor::State::Fixed)
            .count()
    });
    let status = if count > 0 {
        format!("{} to review", plural(count, "finding", "findings"))
    } else if f.health.is_some() {
        "quick check passed".into()
    } else {
        "quick check unavailable".into()
    };
    let repaired = if fixed > 0 {
        format!("{fixed} repaired. ")
    } else {
        String::new()
    };
    let checked = f.health.as_ref().map_or_else(String::new, |h| {
        format!(" {} checked.", plural(h.checkouts, "checkout", "checkouts"))
    });
    row(
        s,
        "Health",
        format!("{repaired}{status}.{checked} Full scan: sb doctor"),
    );
    if let Some(error) = &f.dossier_error {
        s.push_str(&format!(
            "  - Review the dossier error with `sb doctor`: {error}\n"
        ));
    }
    if let Some(h) = &f.health {
        // Registrations that all point to the same older build are one problem, not many.
        const OLDER: &str = "points to an older SecondBrain build";
        const OLDER_PLURAL: &str = "point to an older SecondBrain build";
        let stale: Vec<&str> = h
            .findings
            .iter()
            .filter(|f| f.text.contains(OLDER))
            .filter_map(|f| f.scope.strip_prefix("mcp "))
            .collect();
        let grouped = stale.len() > 2;
        if grouped {
            s.push_str(&format!(
                "  - Action needed [mcp]: {} registrations {OLDER_PLURAL}. Update each and restart the client: sb mcp install --client <CLIENT> ({})\n",
                stale.len(),
                stale.join(", ")
            ));
        }
        for finding in h
            .findings
            .iter()
            .filter(|f| !(grouped && f.text.contains(OLDER) && f.scope.starts_with("mcp ")))
        {
            let label = match finding.state {
                doctor::State::Fixed => "Repaired",
                doctor::State::Fixable | doctor::State::Manual => "Action needed",
            };
            s.push_str(&format!(
                "  - {label} [{}]: {}\n",
                finding.scope, finding.text
            ));
        }
    }
}

fn short(title: &str, width: usize) -> String {
    if title.chars().count() <= width {
        return title.to_string();
    }
    let cut: String = title.chars().take(width - 1).collect();
    format!("{}…", cut.trim_end())
}

fn state_label(line: &TaskLine) -> String {
    match line.kind {
        Kind::Ready => "ready".into(),
        Kind::NeedsInput => "needs input".into(),
        Kind::Doing => "in progress".into(),
        Kind::Blocked if line.waiting_on.is_empty() => "blocked".into(),
        Kind::Blocked => {
            let ids: Vec<String> = line.waiting_on.iter().map(|id| format!("#{id}")).collect();
            format!("waits for {}", ids.join(","))
        }
    }
}

fn tasks_section(s: &mut String, f: &Facts, repo: &Repo, limit: usize) {
    if let Some(error) = &repo.queue_error {
        let detail = f
            .health
            .as_ref()
            .and_then(|health| health.findings[health.current_tasks.clone()].first());
        let message = detail.map_or(error.as_str(), |finding| finding.text.as_str());
        s.push_str(&format!("\nTasks: queue unavailable\n- {message}\n"));
        return;
    }
    let mut counts = format!("{} open, {} ready", repo.open, repo.ready);
    if repo.needs_user > 0 {
        let verb = if repo.needs_user == 1 {
            "needs"
        } else {
            "need"
        };
        counts.push_str(&format!(", {} {verb} input", repo.needs_user));
    }
    s.push_str(&format!("\nTasks: {counts}\n"));
    for line in repo.lines.iter().take(limit) {
        let priority = line
            .priority
            .map_or_else(|| "  ".into(), |p| format!("P{p}"));
        let state = short(&state_label(line), 24);
        let id = format!("#{}", line.id);
        let prefix = format!("- {id:<5} {state:<14} {priority}  ");
        let title = short(&line.title, 80 - prefix.chars().count());
        s.push_str(&format!("{prefix}{title}\n"));
    }
    if repo.lines.len() > limit {
        s.push_str(&format!(
            "- +{} more: sb task list\n",
            repo.lines.len() - limit
        ));
    }
    s.push_str(&repo.round);
}

fn next_action(f: &Facts) -> String {
    if !f.initialized {
        return "sb init".into();
    }
    if f.dossier_error.is_some() {
        return "sb doctor".into();
    }
    if f.git_error.is_some() {
        return "git status".into();
    }
    let Some(checkout) = &f.checkout else {
        return "sb repos".into();
    };
    let Some(repo) = &checkout.dossier else {
        return "sb add".into();
    };
    if repo.queue_error.is_some() || matches!(repo.context, ContextStatus::Unreadable(_)) {
        return "sb doctor".into();
    }
    if !repo.recorded {
        return "sb add".into();
    }
    if let Some(path) = f.executable.newer_path() {
        return format!("Run start with the newer executable\n  {}", path.display());
    }
    if f.health.as_ref().is_some_and(|h| h.instruction_issues != 0) {
        return "sb doctor".into();
    }
    if matches!(repo.context, ContextStatus::Empty) && repo.prepare.is_none() {
        if repo.open > 0 {
            return "sb context".into();
        }
        return "sb guide onboarding".into();
    }
    if repo.ready > 0 {
        return "sb run --dry-run".into();
    }
    if let Some(id) = repo.prepare {
        return format!("sb task prepare {id}");
    }
    if repo.open == 0 {
        return "sb task add \"Title\"".into();
    }
    "sb task list".into()
}

fn compact_health(s: &mut String, f: &Facts) {
    if f.executable.newer_path().is_some() {
        s.push_str("Build: newer executable found. Managed file repairs are paused.\n");
    }
    if let Some(warning) = f.executable.path_warning() {
        s.push_str(&format!("PATH: {warning}\n"));
    }
    if let Some(skills) = &f.skills {
        s.push_str(&format!("Skills: {}\n", skills.text()));
    }
    let Some(h) = &f.health else { return };
    let current = &h.findings[h.current_instructions.clone()];
    if let Some(issue) = current.iter().find(|f| f.state != doctor::State::Fixed) {
        s.push_str(&format!("Agent files: {}\n", issue.text));
    } else if f.repo().is_some_and(|r| r.recorded) && !h.has_block {
        s.push_str("Agent files: no managed AGENTS.md block.\n");
    }
    let mut repairs = std::collections::BTreeMap::new();
    for finding in &h.findings {
        if finding.state == doctor::State::Fixed {
            *repairs.entry(&finding.scope).or_insert(0) += 1;
        }
    }
    for (checkout, count) in repairs {
        s.push_str(&format!("Repaired {count} agent file(s) in {checkout}\n"));
    }
    if h.mcp_issues > 0 {
        s.push_str(&format!(
            "MCP configuration: {}. See sb start --details.\n",
            plural(h.mcp_issues, "finding", "findings")
        ));
    }
    let other = h
        .findings
        .iter()
        .filter(|f| f.state != doctor::State::Fixed)
        .count()
        - h.instruction_issues
        - h.task_issues
        - h.mcp_issues;
    if other > 0 {
        s.push_str(&format!(
            "Other local checks: {}. See sb doctor.\n",
            plural(other, "finding", "findings")
        ));
    }
}

fn render_compact(f: &Facts) -> String {
    let mut s = format!(
        "SecondBrain {} ({})\n\n",
        env!("CARGO_PKG_VERSION"),
        f.executable.build_tag()
    );
    if !f.initialized {
        s.push_str("Data folder: not set up\n");
    }
    if let Some(checkout) = &f.checkout {
        let state = match &checkout.dossier {
            Some(repo) if repo.recorded => "linked",
            Some(_) => "checkout path not recorded",
            None if f.dossier_error.is_some() => "dossier unavailable",
            None => "none linked here",
        };
        s.push_str(&format!("Project: {} ({state})\n", checkout.identity));
    } else if let Some(error) = &f.git_error {
        s.push_str(&format!("Project: unknown, {error}\n"));
    } else {
        s.push_str("Project: outside a Git checkout\n");
    }
    if let Some(error) = &f.dossier_error {
        s.push_str(&format!("Dossier: {error}\n"));
    }
    if let Some(repo) = f.repo() {
        if repo.greenfield {
            s.push_str(
                "Greenfield: enabled (migrations paused; existing migrations stay untouched)\n",
            );
        }
        s.push_str(&format!("Context: {}\n", repo.context.text()));
        match &repo.checkpoint {
            Ok(count) if *count > 0 => s.push_str(&format!(
                "Checkpoint: {count} changed path(s) saved locally. See sb context.\n"
            )),
            Ok(_) => {}
            Err(error) => s.push_str(&format!("Checkpoint: unavailable ({error})\n")),
        }
    }
    compact_health(&mut s, f);
    if let Some(repo) = f.repo() {
        tasks_section(&mut s, f, repo, TASK_ROWS);
    }
    s.push_str(&command_overview());
    s.push_str(&format!("\nNext: {}\n", next_action(f)));
    s.push_str("Help: sb start help · Details: sb start --details\n");
    s
}

fn render_details(f: &Facts, directive_version: &str) -> String {
    let mut s = format!(
        "SecondBrain {}\nPrivate context, decisions and tasks for your coding agents.\n\nStatus\n",
        env!("CARGO_PKG_VERSION")
    );
    let home = if f.initialized {
        f.home.clone()
    } else {
        format!("{} (not set up)", f.home)
    };
    row(&mut s, "Home", home);
    s.push_str(&f.executable.text());
    row(&mut s, "Directive", directive_version);
    if let Some(skills) = &f.skills {
        row(&mut s, "Skills", skills.text());
        if let SkillsStatus::Checked(result) = skills {
            if !result.updated.is_empty() {
                row(&mut s, "Updated", result.updated.join(", "));
            }
            if !result.removed.is_empty() {
                row(&mut s, "Removed", result.removed.join(", "));
            }
            for (name, error) in &result.failed {
                row(&mut s, "Skill error", format!("{name}: {error}"));
            }
        }
    }
    if let Some(c) = &f.checkout {
        row(&mut s, "Path", &c.root);
        if let Some(url) = &c.github {
            row(&mut s, "GitHub", url);
        }
        let state = if c.dossier.is_some() {
            "linked"
        } else if f.dossier_error.is_some() {
            "dossier unavailable"
        } else {
            "none linked here"
        };
        row(&mut s, "Repository", format!("{} ({state})", c.identity));
        if let Some(repo) = &c.dossier {
            if repo.greenfield {
                let mut gf =
                    "enabled (migrations paused; existing migrations stay untouched)".to_string();
                if let Some(by) = &repo.greenfield_updated_by {
                    gf.push_str(&format!(" (by {by})"));
                }
                row(&mut s, "Greenfield", gf);
            }
            let mut ctx = repo.context.text();
            if let Some(by) = &repo.context_updated_by {
                ctx.push_str(&format!(" (by {by})"));
            }
            row(&mut s, "Context", ctx);
            let checkpoint = match &repo.checkpoint {
                Ok(count) => format!("{count} changed path(s) saved locally. See sb context."),
                Err(error) => format!("unavailable ({error})"),
            };
            row(&mut s, "Checkpoint", checkpoint);
        }
        alignment(&mut s, f);
    } else {
        match &f.git_error {
            Some(error) => row(&mut s, "Repository", format!("unknown, {error}")),
            None => row(&mut s, "Repository", "outside a Git checkout"),
        }
        if f.initialized {
            alignment(&mut s, f);
        }
    }
    if let Some(repo) = f.repo() {
        tasks_section(&mut s, f, repo, DETAILS_TASK_ROWS);
    }
    s.push_str(&command_overview());
    s.push_str(&format!("\nNext: {}\n", next_action(f)));
    if let Some(path) = &f.commands_doc {
        s.push_str(&format!("Command reference: {path}\n"));
    }
    s.push_str("Help: sb start help\n");
    s
}

pub fn text(home: &Home, cwd: &Path, launch: &Launch, details: bool) -> String {
    let facts = gather(home, cwd, launch);
    if details {
        // The home checks report rules that cannot be read.
        let body = home.rules().map(|rules| crate::block::body(&rules));
        let version = body
            .as_deref()
            .ok()
            .and_then(crate::block::directive_version)
            .unwrap_or("unknown");
        render_details(&facts, version)
    } else {
        render_compact(&facts)
    }
}

#[cfg(test)]
mod tests {
    use super::github_url;

    #[test]
    fn github_links_require_a_normalized_owner_and_repository() {
        assert_eq!(
            github_url("github.com/a/b").as_deref(),
            Some("https://github.com/a/b")
        );
        for identity in [
            "local/project",
            "github.com/a/b?extra",
            "github.com/a/b/c",
            "github.com/a/..",
        ] {
            assert_eq!(github_url(identity), None);
        }
    }
}
