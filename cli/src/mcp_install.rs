//! `sb mcp install|uninstall|config`: registers `sb mcp` with an agent client.
//!
//! Each client has one known configuration file per OS; nothing on the computer is searched.
//! The entry uses the absolute path of this `sb` binary, because desktop apps do not see the
//! shell PATH. Other servers and settings in the file are kept as they are; the original file
//! is copied to a new `<file>.sb-backup.<token>` before each change of the registration.

mod claude_cli;
mod claude_rules;
mod codex;
mod files;
mod json;

use crate::store::{read_optional, same_path};
use anyhow::{Context as _, Result, anyhow, bail};
use claude_cli::{claude_install, claude_program, claude_registered, claude_uninstall};
pub use claude_rules::{
    CLAUDE_ASK_TOOLS, claude_allow, claude_allow_edit, claude_allow_missing,
    claude_allow_missing_in, claude_allow_rules,
};
use codex::{
    CODEX_SERVERS, codex_block, codex_disabled, codex_document, codex_edit, codex_text, toml_set,
};
use files::{backup_line, ensure_regular_or_missing, replace_with_backup};
pub use json::json_uninstall;
use json::{
    JSONC, VSCODE_SERVERS, json_install, json_registration, jsonc_set, jsonc_string, vscode_edit,
};
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use toml_edit::Item;

pub const SERVER: &str = "secondbrain";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    /// `{ "<key>": { "secondbrain": {...} } }`
    Json { key: &'static str, typed: bool },
    /// VS Code's editor-managed `servers` object permits comments and trailing commas.
    VsCodeJsonc,
    /// `[mcp_servers.secondbrain]` in a TOML file.
    CodexToml,
    /// The client's own `claude mcp add` command.
    ClaudeCli,
}

#[derive(Clone, Copy, Debug)]
pub struct Client {
    pub id: &'static str,
    pub name: &'static str,
    format: Format,
}

pub const CLIENTS: &[Client] = &[
    Client {
        id: "claude-desktop",
        name: "Claude Desktop",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
    Client {
        id: "claude-code",
        name: "Claude Code (user scope)",
        format: Format::ClaudeCli,
    },
    Client {
        id: "codex",
        name: "Codex",
        format: Format::CodexToml,
    },
    Client {
        id: "cursor",
        name: "Cursor",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
    Client {
        id: "vscode-local",
        name: "VS Code (editor-managed mcp.json)",
        format: Format::VsCodeJsonc,
    },
    Client {
        id: "copilot",
        name: "GitHub Copilot CLI and VS Code",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
    Client {
        id: "windsurf",
        name: "Windsurf",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
    Client {
        id: "devin",
        name: "Devin CLI and Devin Local",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
    Client {
        id: "gemini",
        name: "Gemini CLI",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
    Client {
        id: "antigravity",
        name: "Antigravity",
        format: Format::Json {
            key: "mcpServers",
            typed: false,
        },
    },
];

/// The base folders the client paths are built from.
pub struct Dirs {
    pub home: PathBuf,
    /// %APPDATA% on Windows, ~/Library/Application Support on macOS, $XDG_CONFIG_HOME or ~/.config elsewhere.
    pub config: PathBuf,
    pub local: Option<PathBuf>,
    pub overrides: Overrides,
}

/// Folders that the clients' own variables put in place of the default ones. Read once in
/// [`Dirs::from_env`], so that a `Dirs` built by hand never reaches the user's profiles.
#[derive(Default)]
pub struct Overrides {
    /// CLAUDE_CONFIG_DIR
    pub claude: Option<PathBuf>,
    /// CLAUDE_DESKTOP_CONFIG_DIR
    pub claude_desktop: Option<PathBuf>,
    /// CODEX_HOME
    pub codex: Option<PathBuf>,
    /// COPILOT_HOME
    pub copilot: Option<PathBuf>,
    /// DEVIN_CONFIG_HOME, or XDG_CONFIG_HOME on macOS
    pub devin: Option<PathBuf>,
    /// GEMINI_CLI_HOME
    pub gemini: Option<PathBuf>,
    /// ANTIGRAVITY_CONFIG_DIR
    pub antigravity: Option<PathBuf>,
}

impl Overrides {
    fn read(var: impl Fn(&str) -> Option<PathBuf>) -> Overrides {
        Overrides {
            claude: var("CLAUDE_CONFIG_DIR"),
            claude_desktop: var("CLAUDE_DESKTOP_CONFIG_DIR"),
            codex: var("CODEX_HOME"),
            copilot: var("COPILOT_HOME"),
            devin: var("DEVIN_CONFIG_HOME").or_else(|| {
                cfg!(target_os = "macos")
                    .then(|| var("XDG_CONFIG_HOME"))
                    .flatten()
            }),
            gemini: var("GEMINI_CLI_HOME"),
            antigravity: var("ANTIGRAVITY_CONFIG_DIR"),
        }
    }
}

impl Dirs {
    pub fn from_env() -> Result<Dirs> {
        let home = if cfg!(windows) {
            env_path("USERPROFILE").or_else(|| env_path("HOME"))
        } else {
            env_path("HOME")
        }
        .ok_or_else(|| anyhow!("cannot find your home folder"))?;
        let config = if cfg!(windows) {
            env_path("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"))
        } else if cfg!(target_os = "macos") {
            home.join("Library").join("Application Support")
        } else {
            env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))
        };
        let local = cfg!(windows)
            .then(|| env_path("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local")));
        Ok(Dirs {
            home,
            config,
            local,
            overrides: Overrides::read(env_path),
        })
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn claude_user_config(dirs: &Dirs) -> PathBuf {
    dirs.overrides
        .claude
        .as_ref()
        .unwrap_or(&dirs.home)
        .join(".claude.json")
}

/// Gemini CLI's global instructions file (`~/.gemini/GEMINI.md`, or `$GEMINI_CLI_HOME/.gemini/GEMINI.md`).
pub fn gemini_instructions_path(dirs: &Dirs) -> PathBuf {
    dirs.overrides
        .gemini
        .as_ref()
        .unwrap_or(&dirs.home)
        .join(".gemini")
        .join("GEMINI.md")
}

/// Antigravity's global configuration folder (`~/.gemini/config`, or `ANTIGRAVITY_CONFIG_DIR`).
pub fn antigravity_dir(dirs: &Dirs) -> PathBuf {
    dirs.overrides
        .antigravity
        .clone()
        .unwrap_or_else(|| dirs.home.join(".gemini").join("config"))
}

/// Antigravity's global instructions file (`~/.gemini/config/GEMINI.md`).
pub fn antigravity_instructions_path(dirs: &Dirs) -> PathBuf {
    antigravity_dir(dirs).join("GEMINI.md")
}

/// Claude Code's user settings, where its permission rules live.
pub fn claude_settings_path(dirs: &Dirs) -> PathBuf {
    dirs.overrides
        .claude
        .clone()
        .unwrap_or_else(|| dirs.home.join(".claude"))
        .join("settings.json")
}

pub fn find(id: &str) -> Result<Client> {
    // `--client` ignores case, and clap hands on what was typed.
    let id = id.to_ascii_lowercase();
    let canonical = if id == "vscode" { "copilot" } else { &id };
    CLIENTS
        .iter()
        .copied()
        .find(|c| c.id == canonical)
        .ok_or_else(|| {
            anyhow!(
                "unknown client '{id}'; use vscode (an alias for copilot) or one of: {}",
                CLIENTS.iter().map(|c| c.id).collect::<Vec<_>>().join(", ")
            )
        })
}

/// The configuration file of a client (None for clients configured through their own command).
pub fn config_path(client: &Client, dirs: &Dirs) -> Option<PathBuf> {
    let overrides = &dirs.overrides;
    Some(match client.id {
        "claude-desktop" => claude_desktop_path(dirs),
        "codex" => overrides
            .codex
            .clone()
            .unwrap_or_else(|| dirs.home.join(".codex"))
            .join("config.toml"),
        "cursor" => dirs.home.join(".cursor").join("mcp.json"),
        "vscode-local" => dirs.config.join("Code").join("User").join("mcp.json"),
        "copilot" => overrides
            .copilot
            .clone()
            .unwrap_or_else(|| dirs.home.join(".copilot"))
            .join("mcp-config.json"),
        "windsurf" => dirs
            .home
            .join(".codeium")
            .join("windsurf")
            .join("mcp_config.json"),
        "devin" => {
            let config = overrides.devin.clone().unwrap_or_else(|| {
                if cfg!(target_os = "macos") {
                    dirs.home.join(".config")
                } else {
                    dirs.config.clone()
                }
            });
            config.join("devin/mcp_config.json")
        }
        "gemini" => overrides
            .gemini
            .as_ref()
            .unwrap_or(&dirs.home)
            .join(".gemini")
            .join("settings.json"),
        "antigravity" => antigravity_dir(dirs).join("mcp_config.json"),
        _ => return None,
    })
}

fn claude_desktop_path(dirs: &Dirs) -> PathBuf {
    const FILE: &str = "claude_desktop_config.json";
    if let Some(profile) = &dirs.overrides.claude_desktop {
        return profile.join(FILE);
    }
    let roaming = dirs.config.join("Claude").join(FILE);
    let mut packages: Vec<_> = dirs
        .local
        .as_ref()
        .into_iter()
        .flat_map(|local| fs::read_dir(local.join("Packages")).into_iter().flatten())
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_name().to_string_lossy().starts_with("Claude_") && entry.path().is_dir()
        })
        .map(|entry| entry.path().join("LocalCache/Roaming/Claude").join(FILE))
        .collect();
    packages.sort();
    packages
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .or_else(|| roaming.is_file().then(|| roaming.clone()))
        .or_else(|| packages.into_iter().next())
        .unwrap_or(roaming)
}

/// What the client should start: this binary with `mcp`, plus SB_HOME when it is not the default.
pub struct Launch {
    pub command: String,
    pub sb_home: Option<String>,
}

/// How much of an existing registration to change. Its other settings always stay.
#[derive(Clone, Copy, Debug)]
enum Change {
    /// Command, arguments and SB_HOME become those of the launch.
    Install,
    /// Only the named parts, which are broken. SB_HOME or `--home` of a working part stays, so
    /// that the client keeps reading the same data.
    Repair { command: bool, home: bool },
}

impl Change {
    fn command(self) -> bool {
        matches!(self, Self::Install | Self::Repair { command: true, .. })
    }

    fn home(self) -> bool {
        matches!(self, Self::Install | Self::Repair { home: true, .. })
    }

    /// Whether to write `["mcp"]` over the present arguments, None when they are not a list of
    /// strings.
    fn args(self, present: Option<&[&str]>) -> bool {
        match self {
            Self::Install => present != Some(&["mcp"]),
            Self::Repair { command, .. } => command && !present.is_some_and(sb_mcp_args),
        }
    }
}

const REMOTE: &str = "'secondbrain' is configured as a remote server; remove that entry before registering a local server";

fn entry(launch: &Launch, typed: bool) -> Value {
    let mut e = Map::new();
    if typed {
        e.insert("type".into(), json!("stdio"));
    }
    e.insert("command".into(), json!(launch.command));
    e.insert("args".into(), json!(["mcp"]));
    if let Some(h) = &launch.sb_home {
        e.insert("env".into(), json!({ "SB_HOME": h }));
    }
    Value::Object(e)
}

fn client_entry(client: &Client, launch: &Launch, typed: bool) -> Value {
    let mut value = entry(launch, typed);
    if client.id == "copilot" {
        value["type"] = json!("stdio");
        value["tools"] = json!(["*"]);
    }
    value
}

/// The entry after `change`: the one of a new registration when there is none yet, otherwise
/// the present one with only the changed parts replaced. A remote server is refused.
fn merged_entry(
    old: Option<&Value>,
    client: &Client,
    launch: &Launch,
    typed: bool,
    change: Change,
) -> Result<Value> {
    let new = client_entry(client, launch, typed);
    let Some(old) = old else {
        return Ok(new);
    };
    let mut value = old.clone();
    let server = value
        .as_object_mut()
        .ok_or_else(|| anyhow!("'{SERVER}' is not a JSON object"))?;
    // Windsurf and Gemini CLI have names of their own for the address.
    let remote = ["url", "serverUrl", "httpUrl"]
        .iter()
        .any(|key| server.contains_key(*key))
        || server
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| !matches!(kind, "stdio" | "local"));
    if remote {
        bail!(REMOTE);
    }
    if change.command() {
        server.insert("command".into(), json!(launch.command));
    }
    let present = server
        .get("args")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
    if change.args(present.as_deref()) {
        server.insert("args".into(), json!(["mcp"]));
    }
    if change.home() {
        if let Some(home) = &launch.sb_home {
            server
                .entry("env")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| anyhow!("'env' is not a JSON object"))?
                .insert("SB_HOME".into(), json!(home));
        } else if let Some(env) = server.get_mut("env").and_then(Value::as_object_mut)
            && env.shift_remove("SB_HOME").is_some()
            && env.is_empty()
        {
            server.shift_remove("env");
        }
    }
    if matches!(change, Change::Install) {
        for key in ["type", "tools"] {
            if let Some(default) = new.get(key)
                && !server.contains_key(key)
            {
                server.insert(key.into(), default.clone());
            }
        }
    }
    Ok(value)
}

/// The line that tells that a registered entry does not start; empty for every other one.
fn disabled_line(client: &Client, text: &str) -> &'static str {
    if client.format == Format::CodexToml && codex_disabled(text) {
        "The entry has enabled = false, so Codex does not start it: set it to true there to use SecondBrain.\n"
    } else {
        ""
    }
}

fn sb_mcp_args(args: &[&str]) -> bool {
    matches!(args, ["mcp"] | ["--home", _, "mcp"])
        || matches!(args, [home, "mcp"] if home.starts_with("--home="))
}

fn align_text(text: &str, format: Format, command: &str) -> Result<String> {
    if format == Format::CodexToml {
        let mut document = codex_document(text)?;
        let server = document
            .get_mut(CODEX_SERVERS)
            .and_then(|servers| servers.get_mut(SERVER))
            .and_then(Item::as_table_like_mut)
            .ok_or(NotRegistered)?;
        let args = server
            .get("args")
            .and_then(Item::as_array)
            .and_then(|args| {
                args.iter()
                    .map(toml_edit::Value::as_str)
                    .collect::<Option<Vec<_>>>()
            });
        anyhow::ensure!(
            !server.contains_key("url")
                && server.get("command").and_then(Item::as_str).is_some()
                && args.as_deref().is_some_and(sb_mcp_args),
            "existing registration is not a local sb mcp command"
        );
        if server.get("command").and_then(Item::as_str) == Some(command) {
            return Ok(text.to_owned());
        }
        toml_set(server, "command", command.into());
        return codex_text(text, &document.to_string());
    }

    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let document = CstRootNode::parse(content, &JSONC)
        .map_err(|_| anyhow!("invalid client JSON configuration"))?;
    let server = document
        .object_value()
        .and_then(|root| root.object_value("mcpServers"))
        .and_then(|servers| servers.object_value(SERVER))
        .ok_or(NotRegistered)?;
    let args = server
        .get("args")
        .and_then(|prop| prop.value())
        .and_then(|node| serde_json::from_str::<Vec<String>>(&node.to_string()).ok())
        .unwrap_or_default();
    let previous = jsonc_string(&server, "command");
    anyhow::ensure!(
        previous.is_some()
            && sb_mcp_args(&args.iter().map(String::as_str).collect::<Vec<_>>())
            && jsonc_string(&server, "type").is_none_or(|kind| kind == "stdio")
            && server.get("url").is_none(),
        "existing registration is not a local sb mcp command"
    );
    if previous.as_deref() == Some(command) {
        return Ok(text.to_owned());
    }
    jsonc_set(
        &server,
        "command",
        CstInputValue::String(command.into()),
        json!(command),
    );
    let updated = document.to_string();
    Ok(if content.len() == text.len() {
        updated
    } else {
        format!("\u{feff}{updated}")
    })
}

/// Clients whose existing registration `align` can repoint.
pub const ALIGN_CLIENTS: &[&str] = &[
    "codex",
    "claude-desktop",
    "claude-code",
    "gemini",
    "antigravity",
];

/// The file that [`align`] reads and changes; None for a client it does not support.
pub(crate) fn align_file(client: &Client, dirs: &Dirs) -> Option<PathBuf> {
    match client.id {
        "claude-code" => Some(claude_user_config(dirs)),
        id if ALIGN_CLIENTS.contains(&id) => config_path(client, dirs),
        _ => None,
    }
}

/// Repoints one existing first-party registration, leaving args, env and other tools intact.
pub fn align(client: &Client, dirs: &Dirs, command: &str, check: bool) -> Result<String> {
    let path = align_file(client, dirs).ok_or_else(|| {
        anyhow!("alignment supports codex, claude-desktop, claude-code, gemini and antigravity")
    })?;
    align_path(client, &path, command, check)
}

/// How the registration of a client compares with the program it should start.
#[derive(Debug, PartialEq)]
pub(crate) enum Alignment {
    Aligned,
    /// It starts this other program.
    Other(String),
    /// There is no entry, or no file yet.
    Missing,
}

/// [`align`] with `check`, as a value. A file that cannot be read or is not valid, and an entry
/// that is not a local `sb mcp`, are errors.
pub(crate) fn alignment(client: &Client, dirs: &Dirs, command: &str) -> Result<Alignment> {
    let path = align_file(client, dirs)
        .ok_or_else(|| anyhow!("sb cannot align the registration of {}", client.name))?;
    let Some(text) = read_optional(&path)? else {
        return Ok(Alignment::Missing);
    };
    match align_text(&text, client.format, command) {
        Ok(new) if new == text => Ok(Alignment::Aligned),
        Ok(_) => {
            let found = registration(client, dirs, false)?
                .map_or_else(|| "another program".into(), |found| found.command);
            // The same file under another spelling, such as `C:/…` or a linked folder.
            Ok(if same_path(&found, command) {
                Alignment::Aligned
            } else {
                Alignment::Other(found)
            })
        }
        Err(error) if error.is::<NotRegistered>() => Ok(Alignment::Missing),
        Err(error) => Err(error).with_context(|| format!("{}", path.display())),
    }
}

/// The error of [`align_text`] for a configuration without an entry for `secondbrain`.
#[derive(Debug)]
struct NotRegistered;

impl std::fmt::Display for NotRegistered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no existing local SecondBrain registration")
    }
}

impl std::error::Error for NotRegistered {}

fn align_path(client: &Client, path: &Path, command: &str, check: bool) -> Result<String> {
    let path = path.to_path_buf();
    let metadata =
        fs::symlink_metadata(&path).with_context(|| format!("inspecting {}", path.display()))?;
    anyhow::ensure!(
        metadata.file_type().is_file(),
        "{} must be a regular file",
        path.display()
    );
    let old = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let new =
        align_text(&old, client.format, command).with_context(|| format!("{}", path.display()))?;
    if new == old {
        return Ok(format!(
            "{} is aligned: {}\n{}",
            client.name,
            path.display(),
            disabled_line(client, &old)
        ));
    }
    if check {
        return Ok(format!(
            "{} would be aligned: {}\n",
            client.name,
            path.display()
        ));
    }
    let backup = replace_with_backup(&path, Some(&old), &new)?;
    Ok(format!(
        "Aligned {}: {}\n{}{RESTART}\n{}",
        client.name,
        path.display(),
        backup_line(backup.as_deref()),
        disabled_line(client, &new)
    ))
}

/// A configuration of Claude Code other than that of the user.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scope {
    Project,
    Local,
    /// One that sb does not know by name.
    Other,
}

/// What a client has for `secondbrain`.
#[derive(Debug, Default, PartialEq)]
pub struct Registration {
    pub command: String,
    pub args: Vec<String>,
    /// `SB_HOME` of the entry.
    pub home: Option<String>,
    /// Where Claude Code has it, when that is not the user configuration, the only one sb
    /// changes.
    pub scope: Option<Scope>,
    /// Codex keeps the entry and does not start it.
    pub disabled: bool,
}

impl Registration {
    /// The folder that `--home` names in the arguments. It wins over `SB_HOME`.
    pub fn home_argument(&self) -> Option<&str> {
        let next = |i: usize| self.args.get(i + 1).map(String::as_str);
        self.args.iter().enumerate().find_map(|(i, arg)| {
            arg.strip_prefix("--home=")
                .or_else(|| (arg == "--home").then(|| next(i)).flatten())
        })
    }
}

/// What a client currently runs for `secondbrain`, when registered. A configuration that cannot
/// be read is an error. `external` also asks `claude mcp get` for Claude Code, which keeps its
/// own configuration.
pub fn registration(client: &Client, dirs: &Dirs, external: bool) -> Result<Option<Registration>> {
    if client.format == Format::ClaudeCli {
        let entry = json_registration(&claude_user_config(dirs), "mcpServers")?;
        return Ok(
            entry.or_else(|| external.then(|| claude_registered(&claude_program().ok()?, dirs))?)
        );
    }
    let Some(path) = config_path(client, dirs) else {
        return Ok(None);
    };
    if let Format::Json { key, .. } = client.format {
        return json_registration(&path, key);
    }
    if client.format == Format::VsCodeJsonc {
        return json_registration(&path, VSCODE_SERVERS);
    }
    let Some(text) = read_optional(&path)? else {
        return Ok(None);
    };
    let document = codex_document(&text).with_context(|| format!("{}", path.display()))?;
    let server = document
        .get(CODEX_SERVERS)
        .and_then(|servers| servers.get(SERVER));
    let string = |item: Option<&Item>| item.and_then(Item::as_str).map(String::from);
    let Some((server, command)) =
        server.and_then(|server| Some((server, string(server.get("command"))?)))
    else {
        return Ok(None);
    };
    Ok(Some(Registration {
        command,
        args: server
            .get("args")
            .and_then(Item::as_array)
            .into_iter()
            .flatten()
            .filter_map(|arg| arg.as_str().map(String::from))
            .collect(),
        home: string(server.get("env").and_then(|env| env.get("SB_HOME"))),
        disabled: codex_disabled(&text),
        ..Default::default()
    }))
}

const RESTART: &str = "Restart the client so it loads the change.";

/// Registers `launch` with the client. In an existing entry only the command, the arguments and
/// SB_HOME change.
pub fn install(client: &Client, dirs: &Dirs, launch: &Launch) -> Result<String> {
    apply(client, dirs, launch, Change::Install).map(|(text, _)| text)
}

/// Replaces only the broken parts of a registration. Returns the backup of the changed file,
/// None when the client keeps its own configuration.
pub(crate) fn repair(
    client: &Client,
    dirs: &Dirs,
    launch: &Launch,
    command: bool,
    home: bool,
) -> Result<Option<PathBuf>> {
    apply(client, dirs, launch, Change::Repair { command, home }).map(|(_, backup)| backup)
}

fn apply(
    client: &Client,
    dirs: &Dirs,
    launch: &Launch,
    change: Change,
) -> Result<(String, Option<PathBuf>)> {
    if client.format == Format::ClaudeCli {
        let text = claude_install(&claude_program()?, client, dirs, launch, change)?;
        return Ok((text, None));
    }
    let path = config_path(client, dirs).expect("file-based client");
    ensure_regular_or_missing(&path)?;
    let old = read_optional(&path)?;
    let text = old.as_deref().unwrap_or_default();
    let new = match client.format {
        Format::Json { key, typed } => json_install(text, key, |old| {
            merged_entry(old, client, launch, typed, change)
        }),
        Format::VsCodeJsonc => vscode_edit(text, Some((launch, change))),
        Format::CodexToml => codex_edit(text, Some((launch, change))),
        Format::ClaudeCli => unreachable!(),
    }
    .with_context(|| format!("{}", path.display()))?;
    let Some(new) = new else {
        let text = format!(
            "{} already has {SERVER}: {}\n{}",
            client.name,
            path.display(),
            disabled_line(client, text)
        );
        return Ok((text, None));
    };
    let backup = replace_with_backup(&path, old.as_deref(), &new)?;
    let text = format!(
        "Added {SERVER} to {}: {}. {RESTART}\n{}{}",
        client.name,
        path.display(),
        backup_line(backup.as_deref()),
        disabled_line(client, &new)
    );
    Ok((text, backup))
}

pub fn uninstall(client: &Client, dirs: &Dirs) -> Result<String> {
    let mut backup = None;
    let changed = match client.format {
        Format::ClaudeCli => claude_uninstall(&claude_program()?, dirs)?,
        format => {
            let path = config_path(client, dirs).expect("file-based client");
            ensure_regular_or_missing(&path)?;
            let old = read_optional(&path)?;
            let text = old.as_deref().unwrap_or_default();
            let new = match format {
                Format::Json { key, .. } => json_uninstall(text, key),
                Format::VsCodeJsonc => vscode_edit(text, None),
                Format::CodexToml => codex_edit(text, None),
                Format::ClaudeCli => unreachable!(),
            }
            .with_context(|| format!("{}", path.display()))?;
            match new {
                Some(new) => {
                    backup = replace_with_backup(&path, old.as_deref(), &new)?;
                    true
                }
                None => false,
            }
        }
    };
    Ok(if changed {
        format!(
            "Removed {SERVER} from {}. {RESTART}\n{}",
            client.name,
            backup_line(backup.as_deref())
        )
    } else {
        format!("{} has no {SERVER} entry.\n", client.name)
    })
}

/// The entry to paste by hand, and where it goes.
pub fn config_text(client: &Client, dirs: &Dirs, launch: &Launch) -> String {
    match client.format {
        Format::ClaudeCli => {
            let env = launch
                .sb_home
                .as_ref()
                .map(|h| format!("-e SB_HOME=\"{h}\" "))
                .unwrap_or_default();
            format!(
                "Run:\nclaude mcp add --scope user {env}--transport stdio {SERVER} -- \"{}\" mcp\n\
                 To stop Claude Code asking before each SecondBrain tool, add to permissions.allow in {}:\n{}\n",
                launch.command,
                claude_settings_path(dirs).display(),
                serde_json::to_string_pretty(&claude_allow_rules()).unwrap_or_default()
            )
        }
        Format::Json { key, typed } => {
            let path = config_path(client, dirs).expect("json clients have a path");
            let snippet = json!({ key: { SERVER: client_entry(client, launch, typed) } });
            format!(
                "Add to {}:\n{}\n",
                path.display(),
                serde_json::to_string_pretty(&snippet).unwrap_or_default()
            )
        }
        Format::VsCodeJsonc => {
            let path = config_path(client, dirs).expect("VS Code has a path");
            let snippet = json!({VSCODE_SERVERS: {SERVER: entry(launch, true)}});
            format!("Add to {}:\n{snippet:#}\n", path.display())
        }
        Format::CodexToml => {
            let path = config_path(client, dirs).expect("codex has a path");
            format!("Add to {}:\n{}", path.display(), codex_block(launch))
        }
    }
}

/// `--client`, or a choice from the list when a terminal is attached.
pub fn choose(id: Option<&str>) -> Result<Client> {
    if let Some(id) = id {
        return find(id);
    }
    if !std::io::stdin().is_terminal() {
        bail!(
            "choose the client with --client ({})",
            CLIENTS.iter().map(|c| c.id).collect::<Vec<_>>().join(", ")
        );
    }
    eprintln!("Which client should use SecondBrain?");
    for (i, c) in CLIENTS.iter().enumerate() {
        eprintln!("  {}. {} ({})", i + 1, c.name, c.id);
    }
    eprint!("Number: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let n: usize = line
        .trim()
        .parse()
        .map_err(|_| anyhow!("no client chosen"))?;
    CLIENTS
        .get(n.wrapping_sub(1))
        .copied()
        .ok_or_else(|| anyhow!("no client number {n}"))
}

#[cfg(test)]
mod tests {
    use super::claude_cli::missing_settings;
    use super::claude_rules::claude_allow_in;
    use super::files::write_with_backup;
    use super::*;

    pub(super) fn launch(home: Option<&str>) -> Launch {
        Launch {
            command: r"C:\Tools\sb.exe".into(),
            sb_home: home.map(String::from),
        }
    }

    fn registered(
        client: &Client,
        dirs: &Dirs,
        external: bool,
    ) -> Option<(String, Option<String>)> {
        registration(client, dirs, external)
            .unwrap()
            .map(|found| (found.command, found.home))
    }

    #[test]
    fn a_client_is_found_in_any_case() {
        for (typed, id) in [
            ("Codex", "codex"),
            ("CLAUDE-Code", "claude-code"),
            ("VSCode", "copilot"),
        ] {
            assert_eq!(find(typed).unwrap().id, id);
        }
        assert!(find("other").is_err());
    }

    #[test]
    fn a_disabled_codex_entry_is_named() {
        let dirs = temp_dirs("disabled");
        let client = find("codex").unwrap();
        let path = config_path(&client, &dirs).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entry = "[mcp_servers.secondbrain]\ncommand = 'old'\nargs = ['mcp']\n";
        for (disabled, text) in [
            (false, entry.into()),
            (true, format!("{entry}enabled = false\n")),
        ] {
            fs::write(&path, text).unwrap();
            let found = registration(&client, &dirs, false).unwrap().unwrap();
            assert_eq!(found.disabled, disabled);
            let new = launch(None);
            for out in [
                align(&client, &dirs, "old", false).unwrap(),
                align(&client, &dirs, "new", false).unwrap(),
                install(&client, &dirs, &new).unwrap(),
                install(&client, &dirs, &new).unwrap(),
            ] {
                assert_eq!(out.contains("enabled = false"), disabled, "{out}");
            }
        }
    }

    #[test]
    fn a_registration_beside_a_comment_is_found() {
        let dirs = temp_dirs("commented");
        let client = find("gemini").unwrap();
        let path = config_path(&client, &dirs).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "{ // mine\n \"mcpServers\": {\"secondbrain\": {\"command\": \"gone\", \"args\": [\"mcp\"],}}}",
        )
        .unwrap();
        assert_eq!(
            registered(&client, &dirs, false),
            Some(("gone".into(), None))
        );
    }

    fn temp_dirs(name: &str) -> Dirs {
        let home = crate::temp::folder("mcp", name);
        Dirs {
            config: home.join("cfg"),
            home,
            local: None,
            overrides: Overrides::default(),
        }
    }

    /// A `claude` that notes its arguments in `calls` of its profile, saves what `add-json`
    /// reads in `restored`, prints `<subcommand>.out` and fails when `<subcommand>.fail` exists.
    fn fake_claude(dirs: &Dirs) -> PathBuf {
        #[cfg(windows)]
        let (name, script) = (
            "claude.cmd",
            concat!(
                "@echo off\r\n",
                "set \"profile=%USERPROFILE%\"\r\n",
                "if defined CLAUDE_CONFIG_DIR set \"profile=%CLAUDE_CONFIG_DIR%\"\r\n",
                "cd /d \"%profile%\" || exit /b 9\r\n",
                ">>calls echo %*\r\n",
                "if \"%~2\"==\"add-json\" findstr \"^\" >restored\r\n",
                "if exist \"%~2.out\" type \"%~2.out\"\r\n",
                "if exist \"%~2.fail\" exit /b 1\r\n",
                "exit /b 0\r\n",
            ),
        );
        #[cfg(not(windows))]
        let (name, script) = (
            "claude",
            concat!(
                "#!/bin/sh\n",
                "cd \"${CLAUDE_CONFIG_DIR:-$HOME}\" || exit 9\n",
                "printf '%s\\n' \"$*\" >>calls\n",
                "if [ \"$2\" = add-json ]; then cat >restored; fi\n",
                "if [ -e \"$2.out\" ]; then cat \"$2.out\"; fi\n",
                "[ ! -e \"$2.fail\" ]\n",
            ),
        );
        let program = dirs.home.join(name);
        fs::write(&program, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        program
    }

    #[test]
    fn claude_code_is_registered_through_its_own_command() {
        // Writes a program and runs it: no other test may fork meanwhile.
        #[cfg(unix)]
        if !crate::executable::in_own_home(
            "mcp_install::tests::claude_code_is_registered_through_its_own_command",
        ) {
            return;
        }
        let dirs = temp_dirs("claude");
        let program = fake_claude(&dirs);
        let client = find("claude-code").unwrap();
        let set = |name: &str, text: &str| fs::write(dirs.home.join(name), text).unwrap();
        let unset = |name: &str| fs::remove_file(dirs.home.join(name)).unwrap();
        // The calls since the last look; the batch file keeps the quotes of its command line.
        let calls = || -> Vec<String> {
            let text = fs::read_to_string(dirs.home.join("calls")).unwrap();
            unset("calls");
            text.lines().map(|l| l.trim().replace('"', "")).collect()
        };
        let remove = "mcp remove --scope user secondbrain";
        let add = r"mcp add --scope user --transport stdio secondbrain -- C:\Tools\sb.exe mcp";

        // Add: nothing to remove yet.
        set("remove.out", "No MCP server found\n");
        set("remove.fail", "");
        let out = claude_install(&program, &client, &dirs, &launch(None), Change::Install).unwrap();
        assert!(out.starts_with("Registered secondbrain"), "{out}");
        assert_eq!(calls(), [remove, add]);

        // A failed add with nothing removed only reports the failure.
        set("add.out", "boom\n");
        set("add.fail", "");
        let error =
            claude_install(&program, &client, &dirs, &launch(None), Change::Install).unwrap_err();
        assert_eq!(error.to_string(), "claude mcp add failed: boom");
        assert_eq!(calls(), [remove, add]);

        // A failed add after a removal puts the old registration back, unchanged.
        unset("remove.fail");
        let previous = json!({"type": "stdio", "command": "C:/old/sb.exe", "args": ["mcp"]});
        set(
            ".claude.json",
            &json!({"mcpServers": {SERVER: previous}}).to_string(),
        );
        let error =
            claude_install(&program, &client, &dirs, &launch(None), Change::Install).unwrap_err();
        assert!(error.to_string().contains("was restored"), "{error}");
        assert_eq!(
            calls(),
            [remove, add, "mcp add-json --scope user secondbrain -"]
        );
        let restored = fs::read_to_string(dirs.home.join("restored")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&restored).unwrap(), previous);

        // Replace, with a data folder that is not the default one.
        unset("add.fail");
        claude_install(
            &program,
            &client,
            &dirs,
            &launch(Some("D:/brain")),
            Change::Install,
        )
        .unwrap();
        let add_home = add.replace("user ", "user -e SB_HOME=D:/brain ");
        assert_eq!(calls(), [remove, add_home.as_str()]);

        // An entry with settings of the user goes back in with them, as JSON on standard input.
        let add_json = "mcp add-json --scope user secondbrain -";
        let mut custom = json!({
            "type": "stdio",
            "command": "C:/old/sb.exe",
            "args": ["mcp"],
            "env": {"SB_HOME": "D:/data", "TOKEN": "x"},
            "timeout": 5000,
        });
        let store = |entry: &Value| {
            set(
                ".claude.json",
                &json!({"mcpServers": {SERVER: entry}}).to_string(),
            );
        };
        let sent = || -> Value {
            serde_json::from_str(&fs::read_to_string(dirs.home.join("restored")).unwrap()).unwrap()
        };
        store(&custom);
        let previous = custom.clone();
        custom["command"] = json!(r"C:\Tools\sb.exe");
        let out = claude_install(&program, &client, &dirs, &launch(None), BROKEN_COMMAND).unwrap();
        assert!(out.contains("and its present settings"), "{out}");
        assert_eq!(calls(), [remove, add_json]);
        assert_eq!(sent(), custom);

        // When that fails, the old one is put back.
        set("add-json.fail", "");
        let error =
            claude_install(&program, &client, &dirs, &launch(None), BROKEN_COMMAND).unwrap_err();
        let error = error.to_string();
        assert!(!error.contains("TOKEN"), "{error}");
        assert_eq!(calls(), [remove, add_json, add_json]);
        assert_eq!(sent(), previous);
        unset("add-json.fail");
        // It stays in one private file, which the error names; successful runs left none.
        let kept: Vec<PathBuf> = fs::read_dir(&dirs.home)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains(".sb-backup."))
            .collect();
        let [kept] = &kept[..] else {
            panic!("expected one file: {kept:?}");
        };
        assert!(error.contains(&kept.display().to_string()), "{error}");
        let text = fs::read_to_string(kept).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), previous);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(kept).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Nothing to change, a remote server and an unreadable configuration: nothing is removed.
        store(&custom);
        let out = claude_install(&program, &client, &dirs, &launch(None), BROKEN_COMMAND).unwrap();
        assert!(out.contains("already has"), "{out}");
        store(&json!({"type": "http", "url": "https://example.invalid/mcp"}));
        let install = || claude_install(&program, &client, &dirs, &launch(None), Change::Install);
        assert!(install().unwrap_err().to_string().contains("remote server"));
        set(".claude.json", "{");
        assert!(install().is_err());
        assert!(!dirs.home.join("calls").exists());
        store(&previous);

        // Get: the details Claude Code prints, no command, and no registration.
        set(
            "get.out",
            "secondbrain:\n  Type: stdio\n  Command: D:/bin/sb.exe\n  Args: mcp\n  Environment:\n    SB_HOME=D:/brain\n",
        );
        let mut found = Registration {
            command: "D:/bin/sb.exe".into(),
            args: vec!["mcp".into()],
            home: Some("D:/brain".into()),
            ..Default::default()
        };
        assert_eq!(claude_registered(&program, &dirs).as_ref(), Some(&found));
        assert_eq!(calls(), ["mcp get secondbrain"]);
        for (scope, other) in [
            ("User config (available in all your projects)", None),
            (
                "Project config (shared via .mcp.json)",
                Some(Scope::Project),
            ),
            (
                "Local config (private to you in this project)",
                Some(Scope::Local),
            ),
            ("local;echo config", Some(Scope::Other)),
        ] {
            set(
                "get.out",
                &format!(
                    "secondbrain:\n  Scope: {scope}\n  Command: D:/bin/sb.exe\n  Args: mcp\n  Environment:\n    SB_HOME=D:/brain\n"
                ),
            );
            found.scope = other;
            assert_eq!(claude_registered(&program, &dirs).as_ref(), Some(&found));
        }
        set(
            "get.out",
            "secondbrain:\n  Command: D:/bin/sb.exe\n  Args: --home D:/my brain mcp\n",
        );
        let named = claude_registered(&program, &dirs).unwrap();
        assert_eq!(named.home_argument(), Some("D:/my brain"));
        set("get.out", "secondbrain:\n  Type: http\n");
        assert_eq!(claude_registered(&program, &dirs), None);
        set("get.fail", "");
        assert_eq!(claude_registered(&program, &dirs), None);
        calls();

        // Remove: done, then a failure with the entry still there, whatever the text says.
        assert!(claude_uninstall(&program, &dirs).unwrap());
        assert_eq!(calls(), [remove]);
        set("remove.fail", "");
        for text in ["access denied", "no permission", "No MCP server found"] {
            set("remove.out", text);
            let error = claude_uninstall(&program, &dirs).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("claude mcp remove failed: {text}")
            );
        }

        // Nothing there: another server, no servers, or no configuration at all.
        set("remove.out", "not registered\n");
        for config in [r#"{"mcpServers": {"other": {"command": "x"}}}"#, "{}"] {
            set(".claude.json", config);
            assert!(!claude_uninstall(&program, &dirs).unwrap(), "{config}");
        }
        unset(".claude.json");
        assert!(!claude_uninstall(&program, &dirs).unwrap());

        // A configuration that is not JSON or cannot be read does not prove the entry is gone.
        let unknown = |error: anyhow::Error| {
            let error = error.to_string();
            assert!(
                error.starts_with("claude mcp remove failed: not registered\nCannot tell"),
                "{error}"
            );
        };
        set(".claude.json", "{");
        unknown(claude_uninstall(&program, &dirs).unwrap_err());
        unset(".claude.json");
        fs::create_dir(dirs.home.join(".claude.json")).unwrap();
        unknown(claude_uninstall(&program, &dirs).unwrap_err());

        // A program that does not start is an error.
        let error = claude_uninstall(&dirs.home.join("missing"), &dirs).unwrap_err();
        assert_eq!(error.to_string(), "running claude mcp");
    }

    #[test]
    fn install_and_uninstall_edit_a_regular_config() {
        let dirs = temp_dirs("regular");
        let client = find("cursor").unwrap();
        let path = config_path(&client, &dirs).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"mcpServers": {"other": {"command": "x"}}}"#).unwrap();
        install(&client, &dirs, &launch(None)).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains(SERVER));
        uninstall(&client, &dirs).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains(SERVER));
    }

    #[test]
    fn install_registers_and_uninstall_forgets_file_based_clients() {
        let dirs = temp_dirs("round-trip");
        for client in CLIENTS.iter().filter(|c| c.format != Format::ClaudeCli) {
            let id = client.id;
            assert_eq!(registered(client, &dirs, false), None, "{id}");
            let with_home = launch(Some("D:/brain"));
            let out = install(client, &dirs, &with_home).unwrap();
            assert!(out.contains("Added secondbrain to"), "{out}");
            assert_eq!(
                registered(client, &dirs, false),
                Some((with_home.command.clone(), Some("D:/brain".into()))),
                "{id}"
            );
            let out = install(client, &dirs, &with_home).unwrap();
            assert!(out.contains("already has secondbrain"), "{out}");
            // The default data folder needs no SB_HOME: a stale one goes away.
            install(client, &dirs, &launch(None)).unwrap();
            assert_eq!(
                registered(client, &dirs, false),
                Some((with_home.command, None)),
                "{id}"
            );
            assert!(uninstall(client, &dirs).unwrap().contains("Removed"));
            assert_eq!(registered(client, &dirs, false), None, "{id}");
            assert!(uninstall(client, &dirs).unwrap().contains("has no"));
        }
    }

    #[test]
    fn a_remote_server_entry_is_not_overwritten() {
        let vscode = r#"{"servers": {"secondbrain": {"url": "https://example.invalid/mcp"}}}"#;
        let error = vscode_edit(vscode, Some((&launch(None), Change::Install))).unwrap_err();
        assert!(error.to_string().contains("remote server"), "{error}");
        let codex = "[mcp_servers.secondbrain]\nurl = 'https://example.invalid/mcp'\n";
        let error = codex_edit(codex, Some((&launch(None), Change::Install))).unwrap_err();
        assert!(error.to_string().contains("remote server"), "{error}");
        let json = r#"{"mcpServers": {"secondbrain": {"command": "sb", "args": ["mcp"], "url": "https://example.invalid/mcp"}}}"#;
        let client = find("windsurf").unwrap();
        for entry in [
            json!({"url": "https://example.invalid/mcp", "headers": {}}),
            json!({"serverUrl": "https://example.invalid/mcp"}),
            json!({"httpUrl": "https://example.invalid/mcp"}),
            json!({"type": "sse"}),
        ] {
            let launch = launch(None);
            let error = merged_entry(Some(&entry), &client, &launch, false, Change::Install);
            let error = error.unwrap_err().to_string();
            assert!(error.contains("remote server"), "{entry}: {error}");
        }
        for (text, format) in [(json, Format::ClaudeCli), (codex, Format::CodexToml)] {
            let error = align_text(text, format, "new").unwrap_err();
            assert!(
                error.to_string().contains("not a local sb mcp command"),
                "{error}"
            );
        }
    }

    const BROKEN_COMMAND: Change = Change::Repair {
        command: true,
        home: false,
    };

    #[test]
    fn json_clients_keep_the_other_settings_of_an_entry() {
        let copilot = find("copilot").unwrap();
        let old = json!({
            "command": "C:/gone/sb.exe",
            "args": ["--home", "D:/data", "mcp"],
            "tools": ["get_context"],
            "timeout": 5000,
            "env": {"SB_HOME": "D:/data", "TOKEN": "x"},
        });
        let merge = |old: &Value, home, change| {
            merged_entry(Some(old), &copilot, &launch(home), false, change).unwrap()
        };

        // Only the command is broken: the data folder stays, in both forms.
        let mut expected = old.clone();
        expected["command"] = json!(r"C:\Tools\sb.exe");
        assert_eq!(merge(&old, None, BROKEN_COMMAND), expected);
        assert_eq!(merge(&old, Some("D:/brain"), BROKEN_COMMAND), expected);

        // Arguments that do not start the server go with the broken command.
        let mut unknown = old.clone();
        unknown["args"] = json!(["serve"]);
        assert_eq!(
            merge(&unknown, None, BROKEN_COMMAND)["args"],
            json!(["mcp"])
        );

        // Only the data folder is broken.
        let home = Change::Repair {
            command: false,
            home: true,
        };
        let mut expected = old.clone();
        expected["env"]["SB_HOME"] = json!("D:/brain");
        assert_eq!(merge(&old, Some("D:/brain"), home), expected);

        // An install takes over command, arguments and data folder, and adds what is missing.
        let expected = json!({
            "type": "stdio",
            "command": r"C:\Tools\sb.exe",
            "args": ["mcp"],
            "tools": ["get_context"],
            "timeout": 5000,
            "env": {"TOKEN": "x"},
        });
        assert_eq!(merge(&old, None, Change::Install), expected);
        let bare = merge(&json!({"command": "sb"}), None, Change::Install);
        assert_eq!(bare, client_entry(&copilot, &launch(None), false));
    }

    #[test]
    fn a_repair_keeps_the_data_folder_in_vscode_and_codex() {
        let launch = launch(None);
        let text = r#"{"servers": {"secondbrain": {"command": "C:/gone/sb.exe", "args": ["--home=D:/data", "mcp"], "env": {"SB_HOME": "D:/data"}}}} // note"#;
        assert_eq!(
            vscode_edit(text, Some((&launch, BROKEN_COMMAND)))
                .unwrap()
                .unwrap(),
            text.replace("C:/gone/sb.exe", r"C:\\Tools\\sb.exe")
        );
        let text = "[mcp_servers.secondbrain]\ncommand = 'C:/gone/sb.exe'\nargs = ['--home', 'D:/data', 'mcp']\nenv = { SB_HOME = 'D:/data' }\nenabled_tools = ['get_context']\n";
        let new = codex_edit(text, Some((&launch, BROKEN_COMMAND)))
            .unwrap()
            .unwrap();
        let line = |text: &str, n: usize| text.lines().nth(n).unwrap().to_string();
        assert!(line(&new, 1).contains("Tools"), "{new}");
        for n in [0, 2, 3, 4] {
            assert_eq!(line(&new, n), line(text, n));
        }
    }

    #[test]
    fn each_change_of_a_registration_has_a_backup_of_its_own() {
        let dirs = temp_dirs("backups");
        let client = find("cursor").unwrap();
        let path = config_path(&client, &dirs).unwrap();
        let out = install(&client, &dirs, &launch(None)).unwrap();
        assert!(!out.contains("Backup:"), "there was no file: {out}");
        let backup = |out: &str| {
            let line = out.lines().find_map(|l| l.strip_prefix("Backup: "));
            PathBuf::from(line.unwrap_or_else(|| panic!("no backup: {out}")))
        };
        let mut before = Vec::new();
        for home in [Some("D:/one"), Some("D:/two")] {
            let text = fs::read_to_string(&path).unwrap();
            let out = install(&client, &dirs, &launch(home)).unwrap();
            before.push((backup(&out), text));
        }
        let text = fs::read_to_string(&path).unwrap();
        before.push((backup(&uninstall(&client, &dirs).unwrap()), text));
        for (backup, text) in &before {
            assert_eq!(&fs::read_to_string(backup).unwrap(), text);
        }

        // A file that the client changed in between is left alone, without a stray copy.
        let count = || fs::read_dir(path.parent().unwrap()).unwrap().count();
        let files = count();
        let error = replace_with_backup(&path, Some("other"), "new").unwrap_err();
        assert!(error.to_string().contains("changed meanwhile"), "{error}");
        assert!(replace_with_backup(&path, None, "new").is_err());
        assert_eq!(count(), files);
    }

    #[test]
    fn claude_settings_that_are_not_kept_are_named() {
        let wanted = json!({"command": "sb", "timeout": 5000, "env": {"A": "1"}});
        let stored = json!({"type": "stdio", "command": "sb", "env": {}});
        assert_eq!(missing_settings(&wanted, &stored), ["timeout", "env"]);
        assert!(missing_settings(&wanted, &wanted).is_empty());
    }

    #[test]
    fn align_previews_then_writes_once_with_a_backup() {
        let dirs = temp_dirs("align-write");
        let client = find("gemini").unwrap();
        let path = dirs.home.join("settings.json");
        let error = align_path(&client, &path, "new", false).unwrap_err();
        assert!(format!("{error:#}").contains("inspecting"), "{error:#}");
        let error = align_path(&client, &dirs.home, "new", false).unwrap_err();
        assert!(
            error.to_string().contains("must be a regular file"),
            "{error:#}"
        );

        let old = "\u{feff}{\"mcpServers\": {\"secondbrain\": {\"command\": \"old\", \"args\": [\"mcp\"]}}} // note\n";
        fs::write(&path, old).unwrap();
        let backups = || {
            fs::read_dir(&dirs.home)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|p| p.to_string_lossy().contains(".sb-backup."))
                .collect::<Vec<_>>()
        };
        let out = align_path(&client, &path, "new", true).unwrap();
        assert!(out.contains("would be aligned"), "{out}");
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        assert!(backups().is_empty(), "a check writes nothing");

        let out = align_path(&client, &path, "new", false).unwrap();
        assert!(out.starts_with("Aligned Gemini CLI"), "{out}");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            old.replace("\"old\"", "\"new\"")
        );
        let [backup] = &backups()[..] else {
            panic!("expected one backup: {:?}", backups());
        };
        assert_eq!(fs::read_to_string(backup).unwrap(), old);

        let out = align_path(&client, &path, "new", false).unwrap();
        assert!(out.contains("is aligned"), "{out}");
        assert_eq!(backups().len(), 1, "an aligned file is not written again");

        let dirs_only = find("cursor").unwrap();
        let error = align(&dirs_only, &dirs, "new", true).unwrap_err();
        assert!(error.to_string().contains("alignment supports"), "{error}");
    }

    #[test]
    fn allow_rules_are_written_with_a_backup_of_the_first_settings() {
        let dirs = temp_dirs("allow");
        let path = dirs.home.join("settings.json");
        assert_eq!(claude_allow_in(&path, false).unwrap(), "");
        assert!(!path.exists(), "removing from nothing writes nothing");

        let original = r#"{"model": "x", "permissions": {"allow": ["Bash(ls:*)"]}}"#;
        fs::write(&path, original).unwrap();
        let out = claude_allow_in(&path, true).unwrap();
        assert!(
            out.starts_with("Pre-approved") && out.contains("claim_task"),
            "{out}"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            claude_allow_missing_in(&text, &claude_allow_rules()).unwrap(),
            0
        );
        let out = claude_allow_in(&path, true).unwrap();
        assert!(out.contains("already pre-approves"), "{out}");

        let out = claude_allow_in(&path, false).unwrap();
        assert!(out.starts_with("Removed"), "{out}");
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            value,
            serde_json::from_str::<Value>(original).unwrap(),
            "only the managed rules are gone"
        );
        // The backup keeps the text from before the first change.
        assert_eq!(
            fs::read_to_string(dirs.home.join("settings.json.sb-backup")).unwrap(),
            original
        );

        // A rule of the user that covers the tools that should ask is named, and stays.
        let named = |rule: &str, add| {
            let text = json!({"permissions": {"allow": [rule]}}).to_string();
            fs::write(&path, &text).unwrap();
            let out = claude_allow_in(&path, add).unwrap();
            assert!(fs::read_to_string(&path).unwrap().contains(rule));
            out
        };
        for rule in ["mcp__secondbrain", "mcp__secondbrain__*"] {
            let out = named(rule, true);
            assert!(
                out.contains("except none:") && out.contains(&format!("stay: {rule}.")),
                "{out}"
            );
            assert!(named(rule, false).contains(&format!("stay: {rule}.")));
        }
        let out = named("mcp__secondbrain__prep*k", true);
        assert!(
            out.contains("except prepare_queue, claim_task")
                && out.contains("also approve prepare_task,"),
            "{out}"
        );
        for rule in ["mcp__secondbrain__get_*", "mcp__other", "mcp__secondbrain2"] {
            assert!(!named(rule, true).contains("stay:"), "{rule}");
        }

        // A change made after the file was read is not lost.
        fs::write(&path, "changed").unwrap();
        let backup = dirs.home.join("settings.json.sb-backup");
        fs::remove_file(&backup).unwrap();
        let error = write_with_backup(&path, Some("read before"), "new").unwrap_err();
        assert!(error.to_string().contains("changed meanwhile"), "{error}");
        assert!(!backup.exists(), "the copy belongs to a change");
        assert_eq!(fs::read_to_string(&path).unwrap(), "changed");

        // A file sb cannot edit safely stays as it is.
        let commented = "{ // mine\n}";
        fs::write(&path, commented).unwrap();
        assert!(claude_allow_in(&path, true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), commented);
    }

    #[test]
    fn the_text_to_paste_is_what_install_would_write() {
        let dirs = temp_dirs("paste");
        let launch = launch(Some("D:/brain"));
        let block = codex_block(&launch);
        assert!(
            codex_edit(&block, Some((&launch, Change::Install)))
                .unwrap()
                .is_none()
        );

        for client in CLIENTS {
            let text = config_text(client, &dirs, &launch);
            let (intro, body) = text.split_once('\n').unwrap();
            match client.format {
                Format::ClaudeCli => {
                    assert_eq!(intro, "Run:");
                    assert!(
                        body.starts_with("claude mcp add --scope user -e SB_HOME=\"D:/brain\" "),
                        "{body}"
                    );
                    assert!(body.contains("mcp__secondbrain__get_context"), "{body}");
                }
                Format::CodexToml => assert_eq!(body, block),
                Format::VsCodeJsonc => {
                    assert!(
                        vscode_edit(body, Some((&launch, Change::Install)))
                            .unwrap()
                            .is_none(),
                        "{body}"
                    )
                }
                Format::Json { key, typed } => assert!(
                    json_install(body, key, |_| Ok(client_entry(client, &launch, typed)))
                        .unwrap()
                        .is_none(),
                    "{body}"
                ),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn install_and_uninstall_refuse_a_symlinked_config() {
        let dirs = temp_dirs("symlink");
        let client = find("cursor").unwrap();
        let path = config_path(&client, &dirs).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let target = dirs.home.join("shared-mcp.json");
        let original = r#"{"mcpServers": {"other": {"command": "x"}}}"#;
        fs::write(&target, original).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let error = install(&client, &dirs, &launch(None)).unwrap_err();
        assert!(
            format!("{error:#}").contains("must be a regular file"),
            "{error:#}"
        );
        fs::write(
            &target,
            r#"{"mcpServers": {"secondbrain": {"command": "sb", "args": ["mcp"]}}}"#,
        )
        .unwrap();
        let error = uninstall(&client, &dirs).unwrap_err();
        assert!(
            format!("{error:#}").contains("must be a regular file"),
            "{error:#}"
        );
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(fs::read_to_string(&target).unwrap().contains(SERVER));
    }

    #[cfg(unix)]
    #[test]
    fn align_backup_keeps_the_original_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dirs = temp_dirs("align");
        let client = find("gemini").unwrap();
        let path = dirs.home.join("settings.json");
        fs::write(
            &path,
            r#"{"mcpServers": {"secondbrain": {"command": "old", "args": ["mcp"]}}}"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        align_path(&client, &path, "new", false).unwrap();
        let backup = fs::read_dir(&dirs.home)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().contains(".sb-backup."))
            .expect("backup file");
        let mode = fs::metadata(&backup).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(fs::read_to_string(&backup).unwrap().contains("\"old\""));
    }

    #[test]
    fn paths_per_client() {
        let dirs = Dirs {
            home: PathBuf::from("/h"),
            config: PathBuf::from("/c"),
            local: None,
            overrides: Overrides::default(),
        };
        let p = |id| {
            config_path(&find(id).unwrap(), &dirs).map(|p| p.to_string_lossy().replace('\\', "/"))
        };
        assert_eq!(
            p("claude-desktop").unwrap(),
            "/c/Claude/claude_desktop_config.json"
        );
        assert_eq!(p("vscode-local").unwrap(), "/c/Code/User/mcp.json");
        let copilot = dirs.home.join(".copilot").join("mcp-config.json");
        let client = find("copilot").unwrap();
        assert_eq!(config_path(&client, &dirs), Some(copilot.clone()));
        let vscode = find("vscode").unwrap();
        assert_eq!(vscode.id, client.id);
        assert_eq!(config_path(&vscode, &dirs), Some(copilot));
        let config = client_entry(&client, &launch(Some("D:/brain")), false);
        assert_eq!(config["type"], "stdio");
        assert_eq!(config["tools"], json!(["*"]));
        assert_eq!(p("cursor").unwrap(), "/h/.cursor/mcp.json");
        assert_eq!(p("codex").unwrap(), "/h/.codex/config.toml");
        assert_eq!(p("gemini").unwrap(), "/h/.gemini/settings.json");
        assert_eq!(
            gemini_instructions_path(&dirs)
                .to_string_lossy()
                .replace('\\', "/"),
            "/h/.gemini/GEMINI.md"
        );
        assert_eq!(
            p("antigravity").unwrap(),
            "/h/.gemini/config/mcp_config.json"
        );
        assert_eq!(
            antigravity_instructions_path(&dirs)
                .to_string_lossy()
                .replace('\\', "/"),
            "/h/.gemini/config/GEMINI.md"
        );
        assert!(p("claude-code").is_none());
        assert!(find("nope").is_err());
    }

    #[test]
    fn client_variables_move_the_paths() {
        let dirs = Dirs {
            home: PathBuf::from("/h"),
            config: PathBuf::from("/c"),
            local: None,
            overrides: Overrides::read(|name| Some(PathBuf::from("/o").join(name))),
        };
        let text = |path: PathBuf| path.to_string_lossy().replace('\\', "/");
        for (id, expected) in [
            (
                "claude-desktop",
                "/o/CLAUDE_DESKTOP_CONFIG_DIR/claude_desktop_config.json",
            ),
            ("codex", "/o/CODEX_HOME/config.toml"),
            ("copilot", "/o/COPILOT_HOME/mcp-config.json"),
            ("devin", "/o/DEVIN_CONFIG_HOME/devin/mcp_config.json"),
            ("gemini", "/o/GEMINI_CLI_HOME/.gemini/settings.json"),
            ("antigravity", "/o/ANTIGRAVITY_CONFIG_DIR/mcp_config.json"),
        ] {
            let path = config_path(&find(id).unwrap(), &dirs).unwrap();
            assert_eq!(text(path), expected, "{id}");
        }
        assert_eq!(
            text(claude_user_config(&dirs)),
            "/o/CLAUDE_CONFIG_DIR/.claude.json"
        );
        assert_eq!(
            text(claude_settings_path(&dirs)),
            "/o/CLAUDE_CONFIG_DIR/settings.json"
        );
        assert_eq!(
            text(gemini_instructions_path(&dirs)),
            "/o/GEMINI_CLI_HOME/.gemini/GEMINI.md"
        );

        // Devin follows XDG_CONFIG_HOME on macOS only; elsewhere `config` already does.
        let xdg = Overrides::read(|name| (name == "XDG_CONFIG_HOME").then(|| "/x".into()));
        assert_eq!(
            xdg.devin,
            cfg!(target_os = "macos").then(|| PathBuf::from("/x"))
        );
    }

    #[test]
    fn aligns_only_the_existing_command_and_preserves_client_options() {
        let json = "{\n  \"mcpServers\": {\n    \"secondbrain\": { \"command\": \"old\", \"args\": [\"--home\", \"shared\", \"mcp\"], \"env\": {\"SB_HOME\": \"shared\"} },\n    \"other\": {}\n  }\n}\n";
        assert_eq!(
            align_text(json, Format::ClaudeCli, "new").unwrap(),
            json.replace("\"old\"", "\"new\"")
        );
        let toml = "[mcp_servers.secondbrain]\ncommand = \"old\" # retained\nargs = [\"mcp\"]\nenv = { SB_HOME = \"shared\" }\nstartup_timeout_sec = 10\n";
        assert_eq!(
            align_text(toml, Format::CodexToml, "new").unwrap(),
            toml.replace("\"old\"", "\"new\"")
        );
        assert!(align_text("{}", Format::ClaudeCli, "new").is_err());
        assert!(
            align_text(
                &json.replace("\"mcp\"", "\"other\""),
                Format::ClaudeCli,
                "new"
            )
            .is_err()
        );
    }
}
