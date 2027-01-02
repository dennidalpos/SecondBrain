//! Command-line interface: `sb <command>`.

use crate::check;
use crate::doctor;
use crate::findings;
use crate::guide;
use crate::kb;
use crate::mcp;
use crate::mcp_install;
use crate::ops;
use crate::portable;
use crate::profiles;
use crate::run;
use crate::skills;
use crate::start;
use crate::store::Home;
use crate::sync;
use crate::task::{Status, acceptance_command, one_line, parse_ids};
use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "sb",
    bin_name = "sb",
    version,
    about = "Private project context, decisions and tasks for coding agents"
)]
pub struct Cli {
    /// SecondBrain folder (default: SB_HOME, then repo_data next to sb)
    #[arg(long, global = true, value_name = "PATH")]
    pub home: Option<PathBuf>,
    /// Without a command, the start screen is shown
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Apply an available trusted local update, refresh managed files and show status, or browse command menus
    Start {
        /// Show full local diagnostics and executable information
        #[arg(long, conflicts_with = "area")]
        details: bool,
        /// Trust this local source checkout for automatic updates of this PATH installation; builds wait while its source has uncommitted changes
        #[arg(long, value_name = "CHECKOUT", conflicts_with = "area")]
        update_from: Option<PathBuf>,
        /// Revoke this user's automatic update consent for the PATH installation
        #[arg(long, conflicts_with_all = ["area", "update_from"])]
        forget_update_source: bool,
        /// Command area to browse
        #[arg(value_enum)]
        area: Option<start::Area>,
        /// Command and optional subcommands within the area
        #[arg(value_name = "COMMAND", requires = "area")]
        path: Vec<String>,
    },
    /// List every command with its parameters and descriptions
    Commands,
    /// Print a shell completion script for bash, zsh, fish, powershell or elvish
    Completions {
        /// The shell to complete in
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Create the SecondBrain folder
    Init,
    /// Add the current (or given) repository, link its agent files and install the pre-push hook that runs `sb check`
    Add {
        /// Repository folder (default: the current folder)
        path: Option<PathBuf>,
        /// Files to link: agents, claude, gemini
        #[arg(long, value_delimiter = ',', default_value = "agents,claude,gemini", value_parser = values::files(), ignore_case = true, hide_possible_values = true)]
        files: Vec<String>,
        /// Do not write any file in the working tree (the pre-push hook in the Git folder is still installed)
        #[arg(long)]
        no_files: bool,
        /// Enable greenfield mode for this repository (pause new database migrations; existing migrations stay untouched)
        #[arg(long)]
        greenfield: bool,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Remove the SecondBrain block and pointer files from a repository (the dossier stays)
    Unlink {
        /// Repository folder (default: the current folder)
        path: Option<PathBuf>,
    },
    /// Point a dossier at the folder it moved to, or rename it after its GitHub remote was added, removed or replaced
    Relink {
        /// Identity or name of the dossier, as listed by `sb repos`
        repo: String,
        /// The checkout's new folder (default: the current folder)
        path: Option<PathBuf>,
    },
    /// Delete a dossier that no checkout uses any more, after a backup in <home>/backups
    Forget {
        /// Identity or name of the dossier, as listed by `sb repos`
        repo: String,
        /// Show what would be deleted and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// List the repositories
    Repos,
    /// Enable, disable or show greenfield mode for a repository (pauses new database migrations while leaving existing ones untouched)
    Greenfield {
        /// on or off (omit to show the current state)
        #[arg(value_parser = values::greenfield_state(), ignore_case = true, hide_possible_values = true)]
        state: Option<String>,
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long)]
        repo: Option<String>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Show repository notes, tasks and Git recovery, or replace notes with --set (reads stdin)
    Context {
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long)]
        repo: Option<String>,
        /// Replace the context with non-blank text read from standard input
        #[arg(long)]
        set: bool,
        /// Save initial context only if the dossier still has none (requires --set)
        #[arg(long, requires = "set")]
        if_empty: bool,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR", requires = "set")]
        by: Option<String>,
        /// Keep the output within about this many tokens (a large state loses whole sections)
        #[arg(long, value_name = "TOKENS", conflicts_with = "set")]
        budget: Option<usize>,
        /// Shorthand for a small budget (1500 tokens unless --budget is given)
        #[arg(long, conflicts_with = "set")]
        compact: bool,
    },
    /// Record a durable decision
    Decide {
        /// Decision and its reason, on one line and without a date: sb adds the current UTC date
        text: String,
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long)]
        repo: Option<String>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Manage tasks, claims and unattended handoffs
    Task {
        /// Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one)
        #[arg(long, global = true)]
        repo: Option<String>,
        #[command(subcommand)]
        cmd: TaskCmd,
    },
    /// List the tasks waiting for input and how an agent interviews the owner to prepare them
    Prepare {
        /// Show one task instead of the whole queue
        id: Option<u32>,
        /// Print the queue as JSON
        #[arg(long)]
        json: bool,
        /// Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one)
        #[arg(long)]
        repo: Option<String>,
    },
    /// Findings: problems seen along the way that nobody asked to solve now, kept apart from the tasks
    Finding {
        /// Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one)
        #[arg(long, global = true)]
        repo: Option<String>,
        #[command(subcommand)]
        cmd: FindingCmd,
    },
    /// Print the open tasks and the guide for the chat agent to coordinate them with subagents
    Orchestrate {
        /// Open a round with this goal, one sentence: its list of tasks is closed, and new tasks become findings until --close
        #[arg(long, value_name = "GOAL", conflicts_with = "close")]
        start: Option<String>,
        /// Ids of the tasks in the round (comma separated; default: all open tasks)
        #[arg(long, value_name = "IDS", requires = "start")]
        tasks: Option<String>,
        /// Close the open round; its tasks stay as they are
        #[arg(long)]
        close: bool,
        /// Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one)
        #[arg(long)]
        repo: Option<String>,
    },
    /// Search context, decisions, tasks and sources
    Search {
        /// Words to search for in the dossiers
        query: String,
        /// Limit the search to one repository (default: all)
        #[arg(long)]
        repo: Option<String>,
    },
    /// Sources: extracted text of documents, notes and media kept per repository (PARA)
    Kb {
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long, global = true)]
        repo: Option<String>,
        #[command(subcommand)]
        cmd: KbCmd,
    },
    /// General and repository rules: show, set, sync
    Rules {
        #[command(subcommand)]
        cmd: RulesCmd,
    },
    /// Skills kept in SecondBrain, read by agents on demand: list, show, add, update, remove
    Skill {
        #[command(subcommand)]
        cmd: SkillCmd,
    },
    /// Explain the commands and workflows
    Guide {
        /// overview, commands, onboarding, tasks, prepare, chat, orchestrate, sources, rules, skills, run, check or mcp (default: overview)
        #[arg(value_parser = values::topic(), ignore_case = true, hide_possible_values = true)]
        topic: Option<String>,
    },
    /// Scan what a push would publish for secrets, personal data and dossier text (exit 2 on findings)
    Check {
        /// Repository folder (default: the current folder)
        path: Option<PathBuf>,
        /// Scan every commit of every branch, not only the unpushed ones
        #[arg(long)]
        history: bool,
        /// Print findings as machine-readable JSON
        #[arg(long)]
        json: bool,
        /// Install a Git pre-push hook that runs `sb check` (`sb add`, `sb start` and `sb doctor --fix` do it by default; an existing shell hook gets a managed block and a `.sb-backup` copy)
        #[arg(long, conflicts_with_all = ["uninstall_hook", "hook", "json", "history"])]
        install_hook: bool,
        /// Remove the pre-push hook installed by sb, or its block from an existing hook
        #[arg(long, conflicts_with_all = ["hook", "json", "history"])]
        uninstall_hook: bool,
        /// Used by the pre-push hook: reads the pushed refs on standard input
        #[arg(long, hide = true)]
        hook: bool,
        /// Used by the pre-push hook: the remote (or URL) being pushed to
        #[arg(long, hide = true, requires = "hook")]
        remote: Option<String>,
    },
    /// Work through open tasks unattended on an sb/run-* branch, with automatic review and correction rounds
    Run {
        /// claude, codex or gemini (asked when omitted)
        #[arg(long, value_parser = values::agent(), ignore_case = true, hide_possible_values = true)]
        agent: Option<String>,
        /// Any other agent: a command that reads the prompt on standard input. Like a known agent it needs --task, --limit or --all (asked for in a terminal). It chooses its own model, so --model and --effort are refused
        #[arg(long, conflicts_with_all = ["agent", "model", "effort"])]
        agent_cmd: Option<String>,
        /// Run only this task
        #[arg(long, conflicts_with = "limit")]
        task: Option<u32>,
        /// Run at most this many tasks (1 or more); tasks skipped before their agent starts do not count
        #[arg(long, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..))]
        limit: Option<usize>,
        /// Run every ready task
        #[arg(long, conflicts_with_all = ["limit", "task"])]
        all: bool,
        /// Model for a known agent, or "default" for the provider's own (asked for in a terminal, required otherwise)
        #[arg(long)]
        model: Option<String>,
        /// Effort level for Claude or Codex: low, medium, high, xhigh or max
        #[arg(long)]
        effort: Option<String>,
        /// Timeout in minutes (1 or more) for each agent invocation or acceptance check
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..))]
        timeout: u64,
        /// Maximum implementation rounds from 1 to 10 (default 2 for built-in agents). Use 0 for a single pass without review (default for custom commands)
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=10))]
        rounds: Option<u8>,
        /// Program Claude Code or Gemini CLI may run without asking (Gemini 0.68+ through a per-run policy file in the data folder, older builds through --allowed-tools), such as cargo (repeatable). The programs in each task's acceptance command and Commands handoff are added, except shells, interpreters, wrappers and script hosts (such as sh, bash, cmd, pwsh, python, perl, ruby, node, npx, bun, env, xargs, sudo, nohup, timeout, find, awk, eval, exec, source, cscript, mshta, osascript), also named with a version (such as node20) or as a Windows launcher (such as npx.cmd or git.cmd), and files of the repository (such as ./check.sh), which only this flag allows; git from a task is limited to git status, git diff, git log and git show, and `--allow-cmd git` allows all of git. The list limits only the agent's own shell, not the acceptance command or Git hooks that sb runs itself, and it is best effort: a build tool such as cargo or npm can still run code
        #[arg(long = "allow-cmd")]
        allow_cmd: Vec<String>,
        /// Run each acceptance check in a temporary Git worktree that holds exactly the candidate tree, so edits made in the checkout while it runs cannot affect the result. Ignored files (dependencies, build output, .env) are not there, so the check starts from a clean tree
        #[arg(long)]
        isolated_accept: bool,
        /// Run the agent inside its own OS sandbox: Claude Code with Seatbelt (macOS) or bubblewrap (Linux, WSL2) and no network unless allowed, Codex in workspace-write with network access off, Gemini CLI with sandbox-exec, Docker or Podman. The run stops if the agent has no sandbox here (Claude Code on native Windows, a custom --agent-cmd). The acceptance command and sb's own Git steps then run without credential helpers, askpass, SSH agent, GitHub tokens or network Git transports; Git hooks still run, and credentials stored in files stay readable. It also stops when GEMINI_SANDBOX=false or SANDBOX would switch off the Gemini sandbox, or the checkout's Claude settings list sandbox.excludedCommands
        #[arg(long)]
        sandbox: bool,
        /// Domain the Claude Code sandbox may reach, such as crates.io (repeatable, requires --sandbox); without it the sandbox has no network. Codex and Gemini CLI keep their own network profile
        #[arg(
            long = "sandbox-allow-domain",
            value_name = "DOMAIN",
            requires = "sandbox"
        )]
        sandbox_allow_domain: Vec<String>,
        /// List the tasks that would run and the programs each may run (and any left out), then stop
        #[arg(long)]
        dry_run: bool,
    },
    /// Find what drifted (folders, links, blocks, MCP registrations, recorded client profiles); --fix repairs the safe ones (exit 2 if problems remain)
    Doctor {
        /// Repair what can be repaired without a decision. Installs the pre-push hook that runs `sb check` where it is missing, or adds it to an existing shell hook with a backup. Missing CLAUDE.md or GEMINI.md files are reported, not recreated (`sb add <path> --files claude`); a checkout on a drive or share that is not available is kept and reported
        #[arg(long)]
        fix: bool,
    },
    /// Keep the data folder in a private Git remote and in step between machines (scans for secrets first)
    Sync {
        /// The private remote to use the first time (origin)
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
        /// Commit and merge, but do not push
        #[arg(long)]
        no_push: bool,
    },
    /// Add what a repository's AGENTS.md, CLAUDE.md, GEMINI.md, Cursor and Copilot files say to its rules (reads only)
    Import {
        /// Repository folder (default: the current folder)
        #[arg(conflicts_with_all = ["pack", "repo", "merge", "replace"])]
        path: Option<PathBuf>,
        /// Import a repository pack (.sbkb) written by `sb export --format sqlite`
        #[arg(long, value_name = "FILE")]
        pack: Option<PathBuf>,
        /// With --pack: the repository to import into (must match the pack's identity)
        #[arg(long, requires = "pack")]
        repo: Option<String>,
        /// With --pack: add what is missing and keep the local text (default); a pack source whose origin is already here becomes its newest revision, and the report lists each local source it replaces
        #[arg(long, requires = "pack", conflicts_with = "replace")]
        merge: bool,
        /// With --pack: make the dossier equal to the pack, after a backup in <home>/backups
        #[arg(long, requires = "pack")]
        replace: bool,
        /// Show what would be imported
        #[arg(long)]
        dry_run: bool,
    },
    /// Write a dossier (or every dossier) as Markdown or JSON, or one repository as a pack (sqlite)
    Export {
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long)]
        repo: Option<String>,
        /// Export every repository
        #[arg(long, conflicts_with = "repo")]
        all: bool,
        /// md, json or sqlite (a .sbkb pack with the sources, context, decisions, tasks and rules; needs --out)
        #[arg(long, default_value = "md", value_parser = values::export_format(), ignore_case = true, hide_possible_values = true)]
        format: String,
        /// Write to a new file instead of standard output (not inside a Git repository; an existing file is refused)
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Run the MCP server on standard input and output, or register it with a client
    Mcp {
        #[command(subcommand)]
        cmd: Option<McpCmd>,
    },
}

#[derive(Subcommand)]
pub enum KbCmd {
    /// Store extracted text as a source (reads standard input unless --text-file is given)
    Add {
        /// Short source title
        title: String,
        /// Read the extracted text from this file instead of standard input
        #[arg(long, value_name = "FILE")]
        text_file: Option<PathBuf>,
        /// file, web, note, chat, connector or media (default: file with --original, else note)
        #[arg(long, value_parser = values::kind(), ignore_case = true, hide_possible_values = true)]
        kind: Option<String>,
        /// Where the text came from (URL, connector item or path); the same origin makes a new revision
        #[arg(long)]
        origin: Option<String>,
        /// Copy this original file into the folder that only you read; sb never opens it afterwards
        #[arg(long, value_name = "FILE")]
        original: Option<PathBuf>,
        /// project, area, resource or archive (default: project with --task, else resource)
        #[arg(long, value_parser = values::para(), ignore_case = true, hide_possible_values = true)]
        para: Option<String>,
        /// Tags, comma separated
        #[arg(long, value_delimiter = ',')]
        tag: Vec<String>,
        /// Task this source belongs to
        #[arg(long)]
        task: Option<u32>,
        /// Three to five lines that say what the source holds
        #[arg(long)]
        summary: Option<String>,
        /// Keep the source although its text, title, summary or origin looks like it holds secrets or personal data
        #[arg(long)]
        allow_sensitive: bool,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// List the current sources
    List {
        /// Only this PARA group: project, area, resource or archive
        #[arg(long, value_parser = values::para(), ignore_case = true, hide_possible_values = true)]
        para: Option<String>,
        /// Only sources with this one tag
        #[arg(long)]
        tag: Option<String>,
        /// Only sources of this task
        #[arg(long)]
        task: Option<u32>,
        /// Print sources as machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one source with its summary and chunks
    Show {
        /// Source number
        id: i64,
        /// Show only this chunk (1-based)
        #[arg(long)]
        chunk: Option<usize>,
        /// Keep the output within about this many tokens
        #[arg(long, value_name = "TOKENS")]
        budget: Option<usize>,
    },
    /// Search the sources (ranked, with a snippet); archived sources rank lower
    Search {
        /// Words to search for
        query: String,
        /// Only this PARA group: project, area, resource or archive
        #[arg(long, value_parser = values::para(), ignore_case = true, hide_possible_values = true)]
        para: Option<String>,
        /// Show at most this many sources
        #[arg(long, default_value_t = 20, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..))]
        limit: usize,
    },
    /// Move a source to another PARA group
    Move {
        /// Source number
        id: i64,
        /// project, area, resource or archive
        #[arg(value_parser = values::para(), ignore_case = true, hide_possible_values = true)]
        para: String,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Add or remove tags on a source
    Tag {
        /// Source number
        id: i64,
        /// Tags to add, comma separated
        #[arg(long, value_delimiter = ',')]
        add: Vec<String>,
        /// Tags to remove, comma separated
        #[arg(long, value_delimiter = ',')]
        remove: Vec<String>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Delete a source and its chunks (the original file is never deleted)
    Rm {
        /// Source number
        id: i64,
    },
    /// Counts per PARA group, size, and originals without a source
    Stats,
    /// Drop superseded revisions and duplicate chunks, strip repeated headers and blobs, then vacuum
    Compact {
        /// Show what would be removed without changing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Write one Markdown file per source (with front matter) into an empty folder outside Git
    Export {
        /// Only md is supported
        #[arg(long, default_value = "md", value_parser = values::kb_format(), ignore_case = true, hide_possible_values = true)]
        format: String,
        /// The folder to write (empty and outside Git)
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
pub enum McpCmd {
    /// Add `sb mcp` to a client's configuration (asked when --client is omitted)
    Install {
        /// claude-desktop, claude-code, codex, cursor, vscode (alias for copilot), vscode-local (editor-managed VS Code), copilot, windsurf, devin, gemini or antigravity
        #[arg(long, value_parser = values::client(), ignore_case = true, hide_possible_values = true)]
        client: Option<String>,
        /// For claude-code: do not add the SecondBrain rules (one mcp__secondbrain__<tool> per tool, except prepare_task, prepare_queue, claim_task, promote_finding, start_round, close_round, link_repo, set_repo_rules and set_greenfield) to permissions.allow in the Claude Code user settings.json, so Claude Code keeps asking before each SecondBrain tool
        #[arg(long)]
        no_allow: bool,
    },
    /// Repoint an existing Codex, Claude, Gemini or Antigravity registration to the running executable
    Align {
        /// codex, claude-desktop, claude-code, gemini or antigravity
        #[arg(long, value_parser = values::align_client(), ignore_case = true, hide_possible_values = true)]
        client: String,
        /// Check the existing registration without writing
        #[arg(long)]
        check: bool,
    },
    /// Remove `sb mcp` from a client's configuration
    Uninstall {
        /// Client ID (see sb mcp clients)
        #[arg(long, value_parser = values::client(), ignore_case = true, hide_possible_values = true)]
        client: Option<String>,
    },
    /// Print the entry to add by hand, and the file it goes in
    Config {
        /// Client ID (see sb mcp clients)
        #[arg(long, value_parser = values::client(), ignore_case = true, hide_possible_values = true)]
        client: Option<String>,
    },
    /// List the supported clients and their configuration files
    Clients,
    /// Keep the client profiles of this computer that `sb doctor` checks besides the current one
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
}

#[derive(Subcommand)]
pub enum ProfileCmd {
    /// Record a profile folder and check its registration and global instructions (reads only)
    Add {
        /// claude-code, claude-desktop or codex
        #[arg(long, value_parser = values::profile_client(), ignore_case = true, hide_possible_values = true)]
        client: String,
        /// The folder that CLAUDE_CONFIG_DIR, CLAUDE_DESKTOP_CONFIG_DIR or CODEX_HOME names for this profile
        folder: PathBuf,
    },
    /// List the recorded profiles
    List,
    /// Stop checking a profile; its folder stays as it is
    Remove {
        /// claude-code, claude-desktop or codex
        #[arg(long, value_parser = values::profile_client(), ignore_case = true, hide_possible_values = true)]
        client: String,
        /// The recorded folder (see sb mcp profile list)
        folder: PathBuf,
    },
}

#[derive(Subcommand)]
pub enum TaskCmd {
    /// Create a task
    Add {
        /// Short task title
        title: String,
        /// Task scope, inputs and acceptance criteria
        #[arg(long)]
        body: Option<String>,
        /// 1 (highest) to 4
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(1..=4))]
        priority: Option<u8>,
        /// A person must act or decide
        #[arg(long)]
        needs_user: bool,
        /// Ids of tasks that must be done first (comma separated)
        #[arg(long, value_name = "IDS")]
        blocked_by: Option<String>,
        /// A one-line command that must exit 0 before an unattended run marks the task done
        #[arg(long, value_name = "COMMAND")]
        accept: Option<String>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// List open tasks (--all includes done ones)
    List {
        /// Include completed tasks
        #[arg(long)]
        all: bool,
        /// Print tasks as machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// List the tasks that can start now: todo, unblocked, free, not waiting on a person
    Ready {
        /// Print ready tasks as machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Take a ready task for a while (the lease runs out after --minutes)
    Claim {
        /// Task number in the repository
        id: u32,
        /// Who takes it (an agent or a person)
        #[arg(long)]
        by: String,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        author: Option<String>,
        /// Minutes before the task claim expires
        #[arg(long, default_value_t = 30)]
        minutes: u64,
    },
    /// Give a claimed task back
    Release {
        /// Task number in the repository
        id: u32,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Show one task
    Show {
        /// Task number in the repository
        id: u32,
    },
    /// Mark a task done
    Done {
        /// Task number in the repository
        id: u32,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Move old done tasks and old decisions to the archive (still searchable)
    Archive {
        /// Archive done tasks and decisions last touched more than this many days ago
        #[arg(long, value_name = "DAYS")]
        older_than: u64,
    },
    /// Interview the owner and prepare a task for unattended work
    Prepare {
        /// Task number in the repository
        id: u32,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Change a task
    Set {
        /// Task number in the repository
        id: u32,
        /// todo, doing, blocked or done
        #[arg(long, value_parser = values::status(), ignore_case = true, hide_possible_values = true)]
        status: Option<String>,
        /// Replace the task title
        #[arg(long)]
        title: Option<String>,
        /// New priority from 1 (highest) to 4
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(1..=4))]
        priority: Option<u8>,
        /// Whether a person must act or decide (true or false)
        #[arg(long)]
        needs_user: Option<bool>,
        /// Replace the task description and acceptance criteria
        #[arg(long)]
        body: Option<String>,
        /// Ids of tasks that must be done first (comma separated; empty clears)
        #[arg(long, value_name = "IDS")]
        blocked_by: Option<String>,
        /// The acceptance command (empty clears)
        #[arg(long, value_name = "COMMAND")]
        accept: Option<String>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum FindingCmd {
    /// Store a finding, or turn a task into one with --move-task
    Add {
        /// Short title
        #[arg(required_unless_present = "move_task")]
        title: Option<String>,
        /// What was seen and the evidence
        #[arg(long)]
        body: Option<String>,
        /// Task it was seen in
        #[arg(long, value_name = "ID")]
        found_in: Option<u32>,
        /// Why the work cannot go on without it: task (cannot be completed), build (is broken), data (is lost) or security (a hole this round introduced)
        #[arg(long, value_name = "REASON", value_parser = values::stops(), hide_possible_values = true)]
        stops: Option<String>,
        /// Turn this open task into a finding; it keeps its number and text
        #[arg(long, value_name = "ID", conflicts_with_all = ["title", "body", "found_in", "stops"])]
        move_task: Option<u32>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// List the stored findings (--all includes dropped ones)
    List {
        /// Include dropped findings
        #[arg(long)]
        all: bool,
        /// Print findings as machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one finding
    Show {
        /// Finding number in the repository
        id: u32,
    },
    /// Make a finding a task with the same number; in an open round only one that stops the work joins it
    Promote {
        /// Finding number in the repository
        id: u32,
        /// Why the work cannot go on without it: task, build, data or security
        #[arg(long, value_name = "REASON", value_parser = values::stops(), hide_possible_values = true)]
        stops: Option<String>,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Discard a finding; it stays readable with sb finding list --all
    Drop {
        /// Finding number in the repository
        id: u32,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum SkillCmd {
    /// List the skills
    List,
    /// Print a skill
    Show {
        /// Skill name
        name: String,
    },
    /// Store or replace a skill (text from --file or standard input); the skills shipped with
    /// sb are refreshed by `sb skill update` and cannot be replaced
    Add {
        /// Skill name
        name: String,
        /// Source Markdown file (default: read standard input)
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Install or refresh the skills shipped with sb
    Update {
        /// Only report outdated skills, change nothing
        #[arg(long)]
        check: bool,
    },
    /// Remove a skill you added; the skills shipped with sb are kept and cannot be removed
    Remove {
        /// Skill name
        name: String,
    },
}

#[derive(Subcommand)]
pub enum RulesCmd {
    /// Print the general rules and the repository's rules
    Show {
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long)]
        repo: Option<String>,
    },
    /// Replace the repository's rules (or the general ones with --general) from standard input
    Set {
        /// Repository identity, name or folder (default: current checkout)
        #[arg(long, conflicts_with = "general")]
        repo: Option<String>,
        /// Replace the general rules (rules.md) instead
        #[arg(long)]
        general: bool,
        /// Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6')
        #[arg(long, value_name = "ACTOR")]
        by: Option<String>,
    },
    /// Refresh managed instructions in linked repositories or explicit agent files
    Sync {
        /// Global agent instructions file (repeat to select more files)
        #[arg(long, value_name = "FILE")]
        agent_file: Vec<PathBuf>,
        /// Check the selected files without writing (exit 2 if any differ)
        #[arg(long, requires = "agent_file")]
        check: bool,
    },
}

impl Cmd {
    /// Whether standard output holds text for programs or files (JSON, an export, a completion
    /// script, or a skill, rules or client entry to save), which is never colored: the codes
    /// would break it.
    pub fn machine_readable(&self) -> bool {
        match self {
            Cmd::Completions { .. } => true,
            Cmd::Export { out, .. } => out.is_none(),
            Cmd::Check { json, .. } | Cmd::Prepare { json, .. } => *json,
            Cmd::Task { cmd, .. } => matches!(
                cmd,
                TaskCmd::List { json: true, .. } | TaskCmd::Ready { json: true }
            ),
            Cmd::Finding { cmd, .. } => matches!(cmd, FindingCmd::List { json: true, .. }),
            Cmd::Kb { cmd, .. } => matches!(cmd, KbCmd::List { json: true, .. }),
            Cmd::Skill { cmd } => matches!(cmd, SkillCmd::Show { .. }),
            Cmd::Rules { cmd } => matches!(cmd, RulesCmd::Show { .. }),
            Cmd::Mcp { cmd } => matches!(cmd, Some(McpCmd::Config { .. })),
            _ => false,
        }
    }
}

/// An outcome that is not an error but needs a non-zero exit code (for example `sb check` findings).
#[derive(Debug)]
pub struct Exit {
    pub code: i32,
    pub text: String,
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Exit {}

/// `hook` is set when the pre-push hook runs the check, with the remote it pushes to.
fn check(
    home: &Home,
    folder: &Path,
    history: bool,
    json: bool,
    hook: Option<Option<String>>,
) -> Result<String> {
    let (root, identity) = ops::checkout(folder)?;
    let root = PathBuf::from(root);
    let dossier = if home.is_initialized() {
        home.find_checkout(&identity, &root)?
    } else {
        None
    };
    let range = if let Some(remote) = &hook {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        check::Range::Push {
            revs: check::hook_revs(&input)?,
            remote: remote.clone(),
        }
    } else if history {
        check::Range::History
    } else {
        check::Range::Unpushed
    };
    let report = check::scan(&root, dossier.as_ref(), &range)?;
    let text = if json {
        // stdout stays a plain findings array; the other notes go to stderr.
        let notes = check::left_out_notes(&report);
        if !notes.is_empty() {
            crate::style::eprint(&notes);
        }
        if let Some(warning) = &report.ignore_warning {
            crate::style::eprint(&format!("Warning: {warning}\n"));
        }
        serde_json::to_string_pretty(&report.findings)? + "\n"
    } else {
        check::report_text(&report)
    };
    if report.findings.is_empty() {
        Ok(text)
    } else {
        let text = if hook.is_some() {
            format!("{text}Push blocked by `sb check`.\n")
        } else {
            text
        };
        Err(Exit { code: 2, text }.into())
    }
}

/// What an MCP client should start: this binary, plus SB_HOME when the home is not the default.
fn launch_for(home: &Home, custom_home: bool) -> Result<mcp_install::Launch> {
    let exe = std::env::current_exe()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let command = crate::portable::plain(&exe).display().to_string();
    let sb_home = if custom_home {
        Some(std::path::absolute(&home.root)?.display().to_string())
    } else {
        None
    };
    Ok(mcp_install::Launch { command, sb_home })
}

/// `done`, what was done with the Claude Code registration, and then the change of its
/// permission rules. When that fails, the error still says what was done.
fn with_allow_rules(done: String, dirs: &mcp_install::Dirs, add: bool) -> Result<String> {
    match mcp_install::claude_allow(dirs, add) {
        Ok(rules) => Ok(done + &rules),
        Err(error) => Err(error.context(format!(
            "{done}The permission rules in the Claude Code settings were not changed"
        ))),
    }
}

/// Accepted values for options kept as text, so clap lists them in errors and suggests the
/// closest one. Each list comes from the module that interprets the value.
mod values {
    use clap::builder::{PossibleValue, PossibleValuesParser};

    fn names(list: &[&'static str]) -> PossibleValuesParser {
        PossibleValuesParser::new(list.iter().map(|name| PossibleValue::new(*name)))
    }

    pub fn status() -> PossibleValuesParser {
        PossibleValuesParser::new([
            PossibleValue::new("todo").alias("open"),
            PossibleValue::new("doing").aliases(["in_progress", "in-progress"]),
            PossibleValue::new("blocked"),
            PossibleValue::new("done").alias("closed"),
        ])
    }

    pub fn stops() -> PossibleValuesParser {
        names(crate::findings::STOP_VALUES)
    }

    pub fn para() -> PossibleValuesParser {
        names(crate::kb::PARAS)
    }

    pub fn kind() -> PossibleValuesParser {
        names(crate::kb::KINDS)
    }

    pub fn files() -> PossibleValuesParser {
        names(&["agents", "claude", "gemini"])
    }

    pub fn greenfield_state() -> PossibleValuesParser {
        names(&["on", "off"])
    }

    pub fn topic() -> PossibleValuesParser {
        names(crate::guide::TOPICS)
    }

    pub fn agent() -> PossibleValuesParser {
        names(crate::run::KNOWN_AGENTS)
    }

    pub fn export_format() -> PossibleValuesParser {
        PossibleValuesParser::new([
            PossibleValue::new("md").alias("markdown"),
            PossibleValue::new("json"),
            PossibleValue::new("sqlite"),
        ])
    }

    pub fn kb_format() -> PossibleValuesParser {
        PossibleValuesParser::new([PossibleValue::new("md").alias("markdown")])
    }

    pub fn client() -> PossibleValuesParser {
        PossibleValuesParser::new(crate::mcp_install::CLIENTS.iter().map(|client| {
            let value = PossibleValue::new(client.id);
            if client.id == "copilot" {
                value.alias("vscode")
            } else {
                value
            }
        }))
    }

    pub fn align_client() -> PossibleValuesParser {
        names(crate::mcp_install::ALIGN_CLIENTS)
    }

    pub fn profile_client() -> PossibleValuesParser {
        names(crate::profiles::CLIENTS)
    }
}

/// Runs a command and returns what to print.
pub fn run(cli: Cli, cwd: &Path) -> Result<String> {
    let custom_home =
        cli.home.is_some() || std::env::var_os("SB_HOME").is_some_and(|v| !v.is_empty());
    let cmd = match cli.cmd {
        Some(Cmd::Commands) => return Ok(start::all_commands()),
        Some(Cmd::Completions { shell }) => {
            use clap::CommandFactory;
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut Cli::command(), "sb", &mut script);
            return Ok(String::from_utf8(script)?);
        }
        Some(Cmd::Start {
            area: Some(area),
            path,
            ..
        }) => return start::menu(area, &path),
        dashboard @ (None | Some(Cmd::Start { area: None, .. })) => {
            let home = Home::resolve(cli.home.as_deref())?;
            let (details, source, forget) = match dashboard {
                Some(Cmd::Start {
                    details,
                    update_from,
                    forget_update_source,
                    ..
                }) => (details, update_from, forget_update_source),
                _ => (false, None, false),
            };
            let launch = launch_for(&home, custom_home)?;
            let update = crate::executable::update::start(
                Path::new(&launch.command),
                cwd,
                cli.home.as_deref(),
                details,
                source.as_deref(),
                forget,
            );
            use crate::executable::update::Started;
            return match update {
                Ok(Started::Shown(out)) => Ok(out),
                Ok(Started::Dashboard { note }) => Ok(format!(
                    "{note}{}",
                    start::text(&home, cwd, &launch, details)
                )),
                Err(error) if source.is_none() && !forget => Ok(format!(
                    "SecondBrain update failed: {error:#}\n\n{}",
                    start::text(&home, cwd, &launch, details)
                )),
                Err(error) => Err(error),
            };
        }
        Some(cmd) => cmd,
    };
    let home = Home::resolve(cli.home.as_deref())?;
    match cmd {
        Cmd::Commands | Cmd::Completions { .. } | Cmd::Start { .. } => {
            unreachable!("handled before resolving the home")
        }
        Cmd::Init => {
            let done = home.init()?;
            let mut s = format!("SecondBrain is ready at {}\n", home.root.display());
            for d in done {
                s.push_str(&format!("- {d}\n"));
            }
            s.push_str("Next: run `sb add` inside each repository; for desktop apps, register `sb mcp` as an MCP server.\n");
            Ok(s)
        }
        Cmd::Add {
            path,
            files,
            no_files,
            greenfield,
            by,
        } => ops::link_checkout(
            &home,
            path.as_deref().unwrap_or(cwd),
            if no_files { &[] } else { &files },
            false,
            greenfield,
            by.as_deref(),
        ),
        Cmd::Unlink { path } => {
            home.require()?;
            let folder = path.unwrap_or_else(|| cwd.to_path_buf());
            let (root, identity) = ops::checkout(&folder)?;
            let mut s = String::new();
            for m in ops::unlink_files(Path::new(&root))? {
                s.push_str(&format!("- {m}\n"));
            }
            if let Some(d) = home.find_checkout(&identity, Path::new(&root))? {
                d.forget_checkout(&root)?;
            }
            s.push_str(&format!(
                "Unlinked {identity}; its dossier stays in SecondBrain.\n"
            ));
            Ok(s)
        }
        Cmd::Relink { repo, path } => ops::relink(&home, &repo, path.as_deref().unwrap_or(cwd)),
        Cmd::Forget { repo, dry_run } => ops::forget(&home, &repo, cwd, dry_run),
        Cmd::Repos => {
            home.require()?;
            ops::repos_text(&home)
        }
        Cmd::Greenfield { state, repo, by } => {
            let d = home.resolve_repo(repo.as_deref(), cwd)?;
            let actor = crate::actor::from_cli(by.as_deref());
            match state.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None => Ok(ops::greenfield_status(&d)),
                Some("on") => ops::set_greenfield_by(&d, true, &actor),
                Some("off") => ops::set_greenfield_by(&d, false, &actor),
                _ => unreachable!("validated by clap"),
            }
        }
        Cmd::Context {
            repo,
            set,
            if_empty,
            by,
            budget,
            compact,
        } => {
            let d = home.resolve_repo(repo.as_deref(), cwd)?;
            if set {
                let actor = crate::actor::from_cli(by.as_deref());
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text)?;
                if if_empty {
                    d.set_initial_context_by(&text, &actor)?;
                    return Ok(format!("Initial context of {} saved.\n", d.meta.identity));
                }
                d.set_context_by(&text, &actor)?;
                return Ok(format!("Context of {} replaced.\n", d.meta.identity));
            }
            ops::context_at(
                &home,
                &d,
                budget.filter(|b| *b > 0),
                compact && budget != Some(0),
                crate::checkpoint::location(cwd, repo.as_deref()),
            )
        }
        Cmd::Decide { text, repo, by } => {
            let d = home.resolve_repo(repo.as_deref(), cwd)?;
            let actor = crate::actor::from_cli(by.as_deref());
            Ok(format!("Recorded {}\n", d.add_decision_by(&text, &actor)?))
        }
        Cmd::Prepare { id, json, repo } => {
            let d = home.resolve_task_repo(repo.as_deref(), cwd)?;
            if json {
                return Ok(serde_json::to_string_pretty(&crate::prepare::queue(&d)?)?
                    + "
");
            }
            crate::prepare::instructions(&d, id)
        }
        Cmd::Orchestrate {
            start,
            tasks,
            close,
            repo,
        } => {
            let d = home.resolve_task_repo(repo.as_deref(), cwd)?;
            if close {
                d.close_round()?;
                return crate::round::closed_text(&d);
            }
            if let Some(goal) = start {
                let ids = tasks.as_deref().map(parse_ids).transpose()?;
                return Ok(crate::round::started_text(
                    &d.start_round(&goal, ids.as_deref())?,
                ));
            }
            crate::orchestrate::text(&d)
        }
        Cmd::Finding { repo, cmd } => {
            let d = home.resolve_task_repo(repo.as_deref(), cwd)?;
            match cmd {
                FindingCmd::Add {
                    move_task: Some(id),
                    by,
                    ..
                } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    Ok(format!(
                        "Moved to the findings: {}\n",
                        findings::summary(&d.move_to_findings_by(id, &actor)?)
                    ))
                }
                FindingCmd::Add {
                    title,
                    body,
                    found_in,
                    stops,
                    move_task: None,
                    by,
                } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let details = findings::Details {
                        body: body.unwrap_or_default(),
                        found_in,
                        stops,
                        by: Some(actor),
                    };
                    let finding = d.add_finding(&title.unwrap_or_default(), &details)?;
                    Ok(format!("Stored {}\n", findings::summary(&finding)))
                }
                FindingCmd::List { all, json } => {
                    let found = findings::list(&d, all)?;
                    if json {
                        return Ok(serde_json::to_string_pretty(&findings::to_json(&found))? + "\n");
                    }
                    Ok(findings::list_text(&found))
                }
                FindingCmd::Show { id } => Ok(findings::text(&d.finding(id)?)),
                FindingCmd::Promote { id, stops, by } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let (task, joined) = d.promote_finding_by(id, stops.as_deref(), &actor)?;
                    Ok(findings::promoted_text(&task, joined, d.round()?.is_some()))
                }
                FindingCmd::Drop { id, by } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    Ok(format!(
                        "Dropped {}\n",
                        findings::summary(&d.drop_finding_by(id, &actor)?)
                    ))
                }
            }
        }
        Cmd::Task { repo, cmd } => {
            let d = home.resolve_task_repo(repo.as_deref(), cwd)?;
            match cmd {
                TaskCmd::Add {
                    title,
                    body,
                    priority,
                    needs_user,
                    blocked_by,
                    accept,
                    by,
                } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let (t, stored) = d.create_task(&title, |task| {
                        task.body = body.as_deref().unwrap_or_default().trim().to_string();
                        task.priority = priority;
                        task.needs_user = needs_user;
                        task.created_by = Some(actor.clone());
                        task.updated_by = Some(actor);
                        if let Some(ids) = blocked_by {
                            task.blocked_by = parse_ids(&ids)?;
                        }
                        if let Some(command) = accept {
                            task.accept = acceptance_command(&command)?;
                        }
                        Ok(())
                    })?;
                    Ok(findings::created_text(&t, stored))
                }
                TaskCmd::Ready { json } => {
                    let tasks = d.ready_tasks()?;
                    if json {
                        return Ok(serde_json::to_string_pretty(&tasks)? + "\n");
                    }
                    Ok(ops::task_list_text(&tasks, &tasks))
                }
                TaskCmd::Claim {
                    id,
                    by,
                    author,
                    minutes,
                } => {
                    // The lease is at least a minute; report the length actually used.
                    let minutes = minutes.max(1);
                    let actor = author
                        .as_deref()
                        .and_then(crate::actor::normalize)
                        .or_else(|| {
                            std::env::var(crate::actor::ENV)
                                .ok()
                                .and_then(|v| crate::actor::normalize(&v))
                        })
                        .unwrap_or_else(|| crate::actor::from_cli(Some(&by)));
                    let t = d.claim_task_with_actor(id, &by, &actor, minutes)?;
                    let mut out = format!("Claimed {} for {minutes} min\n", t.summary());
                    crate::checkpoint::after_task(
                        &d,
                        crate::checkpoint::location(cwd, repo.as_deref()),
                        &t,
                        &mut out,
                    );
                    Ok(out)
                }
                TaskCmd::Release { id, by } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let t = d.release_task_with_actor(id, None, &actor)?;
                    let mut out = format!("Released {}\n", t.summary());
                    crate::checkpoint::after_task(
                        &d,
                        crate::checkpoint::location(cwd, repo.as_deref()),
                        &t,
                        &mut out,
                    );
                    Ok(out)
                }
                TaskCmd::List { all, json } => {
                    let mut tasks = d.tasks()?;
                    if !all {
                        tasks.retain(|t| t.is_open());
                        ops::sort_open(&mut tasks);
                    }
                    if json {
                        return Ok(serde_json::to_string_pretty(&tasks)? + "\n");
                    }
                    Ok(ops::task_list_text(&tasks, &tasks))
                }
                TaskCmd::Show { id } => Ok(ops::task_text(&d.task(id)?)),
                TaskCmd::Archive { older_than } => {
                    let (tasks, decisions, kept) = d.archive_old(older_than)?;
                    let mut out = format!(
                        "Archived {} done task(s) and {decisions} decision(s) older than {older_than} days\n",
                        tasks.len()
                    );
                    for t in &tasks {
                        out.push_str(&format!("  {}\n", t.summary()));
                    }
                    if kept > 0 {
                        out.push_str(&format!(
                            "Kept {kept} done task(s) that a remaining task still depends on\n"
                        ));
                    }
                    Ok(out)
                }
                TaskCmd::Prepare { id, by } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    crate::prepare::run(
                        &d,
                        id,
                        crate::checkpoint::location(cwd, repo.as_deref()),
                        &actor,
                        &mut std::io::stdin().lock(),
                        &mut crate::style::Shown {
                            terminal: std::io::stderr().is_terminal(),
                            inner: std::io::stderr().lock(),
                        },
                    )
                }
                TaskCmd::Done { id, by } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let t = d.set_status_by(id, Status::Done, &actor)?;
                    let mut out = format!("Done: {}\n", t.summary());
                    crate::checkpoint::after_task(
                        &d,
                        crate::checkpoint::location(cwd, repo.as_deref()),
                        &t,
                        &mut out,
                    );
                    Ok(out)
                }
                TaskCmd::Set {
                    id,
                    status,
                    title,
                    priority,
                    needs_user,
                    body,
                    blocked_by,
                    accept,
                    by,
                } => {
                    if status.is_none()
                        && title.is_none()
                        && priority.is_none()
                        && needs_user.is_none()
                        && body.is_none()
                        && blocked_by.is_none()
                        && accept.is_none()
                    {
                        bail!(
                            "nothing to change: pass --status, --title, --priority, --needs-user, --body, --blocked-by or --accept"
                        );
                    }
                    let actor = crate::actor::from_cli(by.as_deref());
                    let status_changed = status.is_some();
                    let t = d.update_task(id, |t| {
                        t.updated_by = Some(actor);
                        if let Some(ids) = blocked_by {
                            t.blocked_by = parse_ids(&ids)?;
                            t.blocker_keys.clear();
                        }
                        if let Some(a) = accept {
                            t.accept = acceptance_command(&a)?;
                        }
                        if let Some(s) = status {
                            t.status = Status::parse(&s)?;
                        }
                        if let Some(s) = title {
                            if s.trim().is_empty() {
                                bail!("the title is empty");
                            }
                            t.title = one_line(&s);
                        }
                        if priority.is_some() {
                            t.priority = priority;
                        }
                        if let Some(b) = needs_user {
                            t.needs_user = b;
                        }
                        if let Some(b) = body {
                            t.body = b.trim().to_string();
                        }
                        Ok(())
                    })?;
                    let mut out = format!("Updated {}\n", t.summary());
                    if status_changed {
                        crate::checkpoint::after_task(
                            &d,
                            crate::checkpoint::location(cwd, repo.as_deref()),
                            &t,
                            &mut out,
                        );
                    }
                    Ok(out)
                }
            }
        }
        Cmd::Search { query, repo } => {
            home.require()?;
            match repo {
                Some(r) => ops::search(&home, &[home.resolve_repo(Some(&r), cwd)?], &query),
                None => ops::search(&home, &home.dossiers()?, &query),
            }
        }
        Cmd::Rules { cmd } => match cmd {
            RulesCmd::Sync { agent_file, check } => {
                home.require()?;
                if agent_file.is_empty() {
                    return ops::sync_rules(&home);
                }
                let files = agent_file
                    .iter()
                    .map(|path| cwd.join(path))
                    .collect::<Vec<_>>();
                let (text, mismatch) = ops::sync_agent_rules(&home, &files, check)?;
                if mismatch {
                    return Err(Exit { code: 2, text }.into());
                }
                Ok(text)
            }
            RulesCmd::Show { repo } => {
                home.require()?;
                // Without --repo, a folder that is not a linked checkout gets the general rules
                // only; a repository that was named but does not resolve is an error.
                let d = match &repo {
                    Some(_) => Some(home.resolve_repo(repo.as_deref(), cwd)?),
                    None => home.checkout_dossier(cwd)?,
                };
                ops::rules_text(&home, d.as_ref())
            }
            RulesCmd::Set { repo, general, by } => {
                home.require()?;
                let actor = crate::actor::from_cli(by.as_deref());
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text)?;
                if general {
                    home.set_rules(&text)?;
                    return Ok("General rules replaced; run `sb rules sync` to update the linked repositories.\n".into());
                }
                let d = home.resolve_repo(repo.as_deref(), cwd)?;
                d.set_rules_by(&text, &actor)?;
                Ok(format!("Rules of {} replaced.\n", d.meta.identity))
            }
        },
        Cmd::Kb { repo, cmd } => {
            let d = home.resolve_repo(repo.as_deref(), cwd)?;
            match cmd {
                KbCmd::Add {
                    title,
                    text_file,
                    kind,
                    origin,
                    original,
                    para,
                    tag,
                    task,
                    summary,
                    allow_sensitive,
                    by,
                } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let text = match text_file {
                        Some(f) => {
                            let f = cwd.join(f);
                            let len = std::fs::metadata(&f)
                                .with_context(|| format!("reading {}", f.display()))?
                                .len();
                            if len > kb::MAX_TEXT_BYTES as u64 {
                                bail!(
                                    "{} is larger than {} bytes",
                                    f.display(),
                                    kb::MAX_TEXT_BYTES
                                );
                            }
                            std::fs::read_to_string(&f)
                                .with_context(|| format!("reading {}", f.display()))?
                        }
                        None => {
                            let mut text = String::new();
                            std::io::stdin()
                                .take(kb::MAX_TEXT_BYTES as u64 + 1)
                                .read_to_string(&mut text)?;
                            text
                        }
                    };
                    let original = original.map(|p| cwd.join(p));
                    let added = kb::add(
                        &home,
                        &d,
                        kb::NewSource {
                            title: &title,
                            text: &text,
                            kind: kind.as_deref(),
                            origin: origin.as_deref(),
                            original: original.as_deref(),
                            para: para.as_deref(),
                            tags: kb::parse_tags(&tag)?,
                            summary: summary.as_deref(),
                            task,
                            by: Some(&actor),
                            allow_sensitive,
                        },
                    )?;
                    Ok(added.text(&title))
                }
                KbCmd::List {
                    para,
                    tag,
                    task,
                    json,
                } => {
                    let sources = kb::list(
                        &d,
                        &kb::Filter {
                            para: para.as_deref(),
                            tag: tag.as_deref(),
                            task,
                        },
                    )?;
                    if json {
                        Ok(serde_json::to_string_pretty(&kb::list_json(&sources))? + "\n")
                    } else {
                        Ok(kb::list_text(&sources))
                    }
                }
                KbCmd::Show { id, chunk, budget } => {
                    kb::show(&d, id, chunk, budget.filter(|b| *b > 0))
                }
                KbCmd::Search { query, para, limit } => {
                    kb::search_text(&d, &query, para.as_deref(), limit)
                }
                KbCmd::Move { id, para, by } => {
                    let actor = crate::actor::from_cli(by.as_deref());
                    let s = kb::update(
                        &d,
                        id,
                        &kb::Update {
                            para: Some(para),
                            by: Some(actor),
                            ..Default::default()
                        },
                    )?;
                    Ok(format!("Moved {}\n", kb::line(&s)))
                }
                KbCmd::Tag {
                    id,
                    add,
                    remove,
                    by,
                } => {
                    if add.is_empty() && remove.is_empty() {
                        bail!("pass --add or --remove");
                    }
                    let actor = crate::actor::from_cli(by.as_deref());
                    let s = kb::update(
                        &d,
                        id,
                        &kb::Update {
                            add_tags: add,
                            remove_tags: remove,
                            by: Some(actor),
                            ..Default::default()
                        },
                    )?;
                    Ok(format!("Updated {}\n", kb::line(&s)))
                }
                KbCmd::Rm { id } => kb::remove(&home, &d, id),
                KbCmd::Stats => kb::stats(&home, &d),
                KbCmd::Compact { dry_run } => Ok(kb::compact(&d, dry_run)?.text()),
                KbCmd::Export { format: _, out } => {
                    let out = cwd.join(out);
                    portable::ensure_outside_repo(&home, &out)?;
                    kb::export_md(&d, &out)
                }
            }
        }
        Cmd::Skill { cmd } => {
            home.require()?;
            match cmd {
                SkillCmd::List => skills::list_text(&home),
                SkillCmd::Show { name } => skills::show(&home, &name),
                SkillCmd::Remove { name } => skills::remove(&home, &name),
                SkillCmd::Update { check } => skills::update(&home, check),
                SkillCmd::Add { name, file } => {
                    // Refuse before waiting on standard input.
                    skills::ensure_not_bundled(&name, "replaced")?;
                    let text = match file {
                        Some(f) => std::fs::read_to_string(&f)
                            .with_context(|| format!("reading {}", f.display()))?,
                        None => {
                            let mut t = String::new();
                            std::io::stdin().read_to_string(&mut t)?;
                            t
                        }
                    };
                    skills::add(&home, &name, &text)
                }
            }
        }
        Cmd::Guide { topic } => guide::text(topic.as_deref()).map_err(|e| anyhow::anyhow!(e)),
        Cmd::Check {
            path,
            history,
            json,
            install_hook,
            uninstall_hook,
            hook,
            remote,
        } => {
            let folder = path.unwrap_or_else(|| cwd.to_path_buf());
            if install_hook || uninstall_hook {
                let (root, _) = ops::checkout(&folder)?;
                let root = PathBuf::from(root);
                return if install_hook {
                    check::install_hook(&root, true)
                } else {
                    check::uninstall_hook(&root)
                };
            }
            check(&home, &folder, history, json, hook.then_some(remote))
        }
        Cmd::Run {
            agent,
            agent_cmd,
            task,
            limit,
            all,
            model,
            effort,
            timeout,
            rounds,
            allow_cmd,
            isolated_accept,
            sandbox,
            sandbox_allow_domain,
            dry_run,
        } => {
            let opts = run::RunOptions {
                agent,
                agent_cmd,
                task,
                limit,
                all,
                model,
                effort,
                timeout_minutes: timeout,
                rounds,
                allow_cmd,
                isolated_accept,
                sandbox,
                sandbox_allow_domain,
                dry_run,
            };
            let terminal = std::io::stdout().is_terminal();
            run::handle_signals();
            run::run(&home, cwd, opts, &mut |line| {
                use std::io::Write as _;
                // A reader that stops early (`sb run | head`) must not end the run halfway.
                let _ = writeln!(std::io::stdout(), "{}", crate::style::shown(line, terminal));
            })
        }
        Cmd::Doctor { fix } => {
            let dirs = mcp_install::Dirs::from_env()?;
            let launch = launch_for(&home, custom_home)?;
            let findings = doctor::run(
                &home,
                &doctor::Options {
                    fix,
                    launch: &launch,
                    dirs: &dirs,
                    external: true,
                },
            )?;
            let text = doctor::text(&findings, fix);
            if doctor::unresolved(&findings) {
                Err(Exit { code: 2, text }.into())
            } else {
                Ok(text)
            }
        }
        Cmd::Import {
            path,
            pack: Some(pack),
            repo,
            replace,
            dry_run,
            ..
        } => {
            debug_assert!(path.is_none());
            home.require()?;
            let pack = cwd.join(pack);
            let identity = kb::pack_identity(&pack)?;
            let dossier = match repo {
                Some(spec) => Some(home.resolve_repo(Some(&spec), cwd)?),
                None => home.find(&identity)?,
            };
            let mode = if replace {
                kb::PackMode::Replace
            } else {
                kb::PackMode::Merge
            };
            match dossier {
                Some(d) => kb::import_pack(&home, &d, &pack, mode, dry_run),
                None => kb::import_new_pack(&home, &identity, &pack, mode, dry_run),
            }
        }
        Cmd::Import {
            path,
            dry_run,
            pack: None,
            ..
        } => {
            home.require()?;
            let folder = path.unwrap_or_else(|| cwd.to_path_buf());
            let (root, identity) = ops::checkout(&folder)?;
            let d = home
                .find_checkout(&identity, Path::new(&root))?
                .ok_or_else(|| {
                    anyhow::anyhow!("{identity} is not added yet; run `sb add` first")
                })?;
            portable::import(&d, Path::new(&root), dry_run)
        }
        Cmd::Export {
            repo,
            all,
            format,
            out,
        } => {
            home.require()?;
            if format.eq_ignore_ascii_case("sqlite") {
                if all {
                    bail!("a pack holds one repository; drop --all");
                }
                let Some(file) = out else {
                    bail!("--format sqlite needs --out FILE.sbkb");
                };
                let file = cwd.join(file);
                portable::ensure_outside_repo(&home, &file)?;
                let d = home.resolve_repo(repo.as_deref(), cwd)?;
                let message = kb::export_pack(&d, &file)?;
                return Ok(message + &portable::left_out_note(std::slice::from_ref(&d)));
            }
            let dossiers = if all {
                home.dossiers()?
            } else {
                vec![home.resolve_repo(repo.as_deref(), cwd)?]
            };
            let text = portable::export(&dossiers, &format)?;
            let note = portable::left_out_note(&dossiers);
            match out {
                None => {
                    // Standard output carries the export alone, for pipes and JSON readers.
                    crate::style::eprint(&note);
                    Ok(text)
                }
                Some(file) => {
                    let file = cwd.join(file);
                    portable::ensure_outside_repo(&home, &file)?;
                    crate::store::write_new(&file, &text)?;
                    Ok(format!(
                        "Wrote {}
{note}",
                        file.display()
                    ))
                }
            }
        }
        Cmd::Sync { remote, no_push } => sync::run(&home, remote.as_deref(), no_push),
        Cmd::Mcp { cmd: None } => {
            mcp::serve(home)?;
            Ok(String::new())
        }
        Cmd::Mcp { cmd: Some(cmd) } => {
            let dirs = mcp_install::Dirs::from_env()?;
            let launch = launch_for(&home, custom_home)?;
            match cmd {
                McpCmd::Install { client, no_allow } => {
                    let client = mcp_install::choose(client.as_deref())?;
                    let text = mcp_install::install(&client, &dirs, &launch)?;
                    if client.id == "claude-code" && !no_allow {
                        return with_allow_rules(text, &dirs, true);
                    }
                    Ok(text)
                }
                McpCmd::Align { client, check } => {
                    mcp_install::align(&mcp_install::find(&client)?, &dirs, &launch.command, check)
                }
                McpCmd::Uninstall { client } => {
                    let client = mcp_install::choose(client.as_deref())?;
                    let text = mcp_install::uninstall(&client, &dirs)?;
                    if client.id == "claude-code" {
                        return with_allow_rules(text, &dirs, false);
                    }
                    Ok(text)
                }
                McpCmd::Config { client } => Ok(mcp_install::config_text(
                    &mcp_install::choose(client.as_deref())?,
                    &dirs,
                    &launch,
                )),
                McpCmd::Profile { cmd } => match cmd {
                    ProfileCmd::Add { client, folder } => {
                        profiles::add(&home, &client, &folder, cwd, &dirs, &launch.command)
                    }
                    ProfileCmd::List => profiles::list(&home),
                    ProfileCmd::Remove { client, folder } => {
                        profiles::remove(&home, &client, &folder, cwd)
                    }
                },
                McpCmd::Clients => {
                    let mut s = String::new();
                    for c in mcp_install::CLIENTS {
                        let place = mcp_install::config_path(c, &dirs)
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "via `claude mcp add`".into());
                        let name = if c.id == "copilot" {
                            format!("{} (alias: vscode)", c.name)
                        } else {
                            c.name.to_string()
                        };
                        s.push_str(&format!("{:<15} {:<26} {place}\n", c.id, name));
                    }
                    Ok(s)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn a_failed_change_of_the_rules_still_tells_what_was_done() {
        let home = crate::temp::folder("cli", "rules");
        let dirs = mcp_install::Dirs {
            config: home.join("config"),
            local: None,
            overrides: Default::default(),
            home,
        };
        let path = mcp_install::claude_settings_path(&dirs);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ // mine\n}").unwrap();
        for add in [true, false] {
            let error = with_allow_rules("Added it.\n".into(), &dirs, add).unwrap_err();
            let text = format!("{error:#}");
            assert!(
                text.starts_with("Added it.\nThe permission rules")
                    && text.contains("settings.json"),
                "{text}"
            );
        }
        std::fs::write(&path, "{}").unwrap();
        let text = with_allow_rules("Added it.\n".into(), &dirs, true).unwrap();
        assert!(text.starts_with("Added it.\nPre-approved"), "{text}");
    }

    /// The command paths, without `sb`, that have a `--json` option.
    fn json_commands(command: &clap::Command, path: &[String], found: &mut Vec<Vec<String>>) {
        if command
            .get_arguments()
            .any(|a| a.get_long() == Some("json"))
        {
            found.push(path.to_vec());
        }
        for sub in command.get_subcommands() {
            let mut path = path.to_vec();
            path.push(sub.get_name().to_string());
            json_commands(sub, &path, found);
        }
    }

    /// A new command with `--json` must be added to `Cmd::machine_readable`.
    #[test]
    fn every_command_with_a_json_option_is_machine_readable_with_it() {
        let mut found = Vec::new();
        json_commands(&Cli::command(), &[], &mut found);
        assert!(found.len() >= 5, "{found:?}");
        for path in found {
            let mut argv = vec!["sb".to_string()];
            argv.extend(path);
            let readable = |argv: &[String]| {
                let cli = Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
                cli.cmd.is_some_and(|cmd| cmd.machine_readable())
            };
            assert!(!readable(&argv), "{argv:?}");
            argv.push("--json".to_string());
            assert!(readable(&argv), "{argv:?}");
        }
    }
}
