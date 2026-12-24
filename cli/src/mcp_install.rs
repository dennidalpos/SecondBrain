//! `sb mcp install|uninstall|config`: registers `sb mcp` with an agent client.
//!
//! Each client has one known configuration file per OS; nothing on the computer is searched.
//! The entry uses the absolute path of this `sb` binary, because desktop apps do not see the
//! shell PATH. Other servers and settings in the file are kept as they are; the original file
//! is copied to a new `<file>.sb-backup.<token>` before each change of the registration.

use crate::store::{read_optional, write_atomic};
use anyhow::{Context as _, Result, anyhow, bail};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike};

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

/// Claude Code's user settings, where its permission rules live.
pub fn claude_settings_path(dirs: &Dirs) -> PathBuf {
    dirs.overrides
        .claude
        .clone()
        .unwrap_or_else(|| dirs.home.join(".claude"))
        .join("settings.json")
}

/// Tools that grant authority (confirm a handoff or a commit, claim work, write files into a
/// checkout, rewrite the rules later agents follow): Claude Code keeps asking before these, so
/// text an agent reads cannot approve them.
pub const CLAUDE_ASK_TOOLS: &[&str] = &[
    "prepare_task",
    "prepare_queue",
    "claim_task",
    "link_repo",
    "set_repo_rules",
];

/// The Claude Code permission rules sb manages: one per SecondBrain tool, except
/// [`CLAUDE_ASK_TOOLS`].
pub fn claude_allow_rules() -> Vec<String> {
    crate::mcp::tool_names()
        .into_iter()
        .filter(|name| !CLAUDE_ASK_TOOLS.contains(&name.as_str()))
        .map(|name| format!("mcp__{SERVER}__{name}"))
        .collect()
}

/// Adds (`add`) the missing `rules` to `permissions.allow` of a Claude Code settings text, or
/// removes them; None when nothing changes. Other settings and rules are kept in order.
/// A UTF-8 byte order mark is accepted and kept.
pub fn claude_allow_edit(text: &str, rules: &[String], add: bool) -> Result<Option<String>> {
    let (text, bom) = split_bom(text);
    if text.trim().is_empty() && !add {
        return Ok(None);
    }
    let mut root: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).context(
            "the file is not plain JSON (comments or trailing commas?); edit permissions.allow by hand",
        )?
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("the file is not a JSON object"))?;
    if !add && !obj.contains_key("permissions") {
        return Ok(None);
    }
    let permissions = obj
        .entry("permissions".to_string())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow!("'permissions' is not a JSON object"))?;
    if !add && !permissions.contains_key("allow") {
        return Ok(None);
    }
    let allow = permissions
        .entry("allow".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| anyhow!("'permissions.allow' is not a JSON array"))?;
    let managed = |rule: &Value| rules.iter().any(|r| rule == r.as_str());
    let before = allow.len();
    if add {
        for rule in rules {
            if !allow.iter().any(|r| r == rule.as_str()) {
                allow.push(json!(rule));
            }
        }
    } else {
        allow.retain(|rule| !managed(rule));
    }
    if allow.len() == before {
        return Ok(None);
    }
    Ok(Some(format!(
        "{bom}{}\n",
        serde_json::to_string_pretty(&root)?
    )))
}

/// How many of `rules` a Claude Code settings text lacks in `permissions.allow`. An empty
/// text lacks them all.
pub fn claude_allow_missing_in(text: &str, rules: &[String]) -> Result<usize> {
    let (text, _) = split_bom(text);
    if text.trim().is_empty() {
        return Ok(rules.len());
    }
    let root: Value = serde_json::from_str(text).context("the file is not plain JSON")?;
    let allow = root
        .get("permissions")
        .and_then(|p| p.get("allow"))
        .and_then(Value::as_array);
    Ok(rules
        .iter()
        .filter(|rule| !allow.is_some_and(|a| a.iter().any(|r| r == rule.as_str())))
        .count())
}

/// The Claude Code user settings file, how many SecondBrain allow rules it lacks and how many
/// sb manages. Reads only: `sb doctor` reports, and only `sb mcp install` adds them.
pub fn claude_allow_missing(dirs: &Dirs) -> Result<(PathBuf, usize, usize)> {
    let path = claude_settings_path(dirs);
    let text = read_optional(&path)?.unwrap_or_default();
    let rules = claude_allow_rules();
    let missing =
        claude_allow_missing_in(&text, &rules).with_context(|| format!("{}", path.display()))?;
    Ok((path, missing, rules.len()))
}

/// The rules of the user in `permissions.allow` that cover some of [`CLAUDE_ASK_TOOLS`], and
/// those tools. A bare `mcp__secondbrain` covers the whole server, and `*` stands for any text
/// after `mcp__secondbrain__` (https://code.claude.com/docs/en/permissions, read 2026-12-24).
fn claude_broad_rules(text: &str) -> (Vec<String>, Vec<&'static str>) {
    let root: Value = serde_json::from_str(split_bom(text).0).unwrap_or_default();
    let server = format!("mcp__{SERVER}");
    let covers = |rule: &str, tool: &str| {
        rule == server
            || rule
                .strip_prefix(&server)
                .and_then(|rest| rest.strip_prefix("__"))
                .is_some_and(|pattern| matches_wildcard(pattern, tool))
    };
    let rules: Vec<String> = root["permissions"]["allow"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|rule| CLAUDE_ASK_TOOLS.iter().any(|tool| covers(rule, tool)))
        .map(String::from)
        .collect();
    let tools = CLAUDE_ASK_TOOLS
        .iter()
        .copied()
        .filter(|tool| rules.iter().any(|rule| covers(rule, tool)))
        .collect();
    (rules, tools)
}

/// Whether `pattern`, where `*` stands for any text, matches all of `text`.
fn matches_wildcard(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut text) = text
        .strip_prefix(start)
        .and_then(|text| text.strip_suffix(end))
    else {
        return false;
    };
    // The first place of each part leaves the most text for the next ones.
    middle.split('*').all(|part| match text.split_once(part) {
        Some((_, left)) => {
            text = left;
            true
        }
        None => false,
    })
}

/// Pre-approves (`add`) or stops pre-approving the SecondBrain tools in Claude Code, so it
/// no longer asks before each call; [`CLAUDE_ASK_TOOLS`] still ask, unless a rule of the user
/// covers them, which the text then names. The settings file is backed up before the first
/// change.
pub fn claude_allow(dirs: &Dirs, add: bool) -> Result<String> {
    claude_allow_in(&claude_settings_path(dirs), add)
}

fn claude_allow_in(path: &Path, add: bool) -> Result<String> {
    ensure_regular_or_missing(path)?;
    let old = read_optional(path)?;
    let text = old.as_deref().unwrap_or_default();
    let new = claude_allow_edit(text, &claude_allow_rules(), add)
        .with_context(|| format!("{}", path.display()))?;
    let (rules, covered) = claude_broad_rules(text);
    let asks: Vec<&str> = CLAUDE_ASK_TOOLS
        .iter()
        .copied()
        .filter(|tool| !covered.contains(tool))
        .collect();
    let asks = if asks.is_empty() {
        "none".to_string()
    } else {
        asks.join(", ")
    };
    let mut out = match (new, add) {
        (Some(new), true) => {
            write_with_backup(path, old.as_deref(), &new)?;
            format!(
                "Pre-approved the {SERVER} tools in Claude Code, except {asks}: {}\n",
                path.display()
            )
        }
        (Some(new), false) => {
            write_with_backup(path, old.as_deref(), &new)?;
            format!(
                "Removed the {SERVER} rules from permissions.allow: {}\n",
                path.display()
            )
        }
        (None, true) => format!(
            "Claude Code already pre-approves the {SERVER} tools, except {asks}: {}\n",
            path.display()
        ),
        (None, false) => String::new(),
    };
    if !rules.is_empty() {
        out.push_str(&format!(
            "Your own rule(s) in permissions.allow stay: {}. They also approve {}, which confirm work, claim it or write into a checkout; remove them there if Claude Code should ask first.\n",
            rules.join(", "),
            covered.join(", ")
        ));
    }
    Ok(out)
}

pub fn find(id: &str) -> Result<Client> {
    let canonical = if id == "vscode" { "copilot" } else { id };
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

/// The text without a leading UTF-8 byte order mark, and the mark to put back on write.
fn split_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => (rest, "\u{feff}"),
        None => (text, ""),
    }
}

/// Sets the server in a JSON config text to what `entry` makes of the present one; None when
/// it is already identical. A UTF-8 byte order mark is accepted and kept.
fn json_install(
    text: &str,
    key: &str,
    entry: impl FnOnce(Option<&Value>) -> Result<Value>,
) -> Result<Option<String>> {
    let (text, bom) = split_bom(text);
    let mut root: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).context(
            "the file is not plain JSON (comments or trailing commas?); add the entry by hand",
        )?
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("the file is not a JSON object"))?;
    let servers = obj.entry(key.to_string()).or_insert_with(|| json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or_else(|| anyhow!("'{key}' is not a JSON object"))?;
    let value = entry(servers.get(SERVER))?;
    if servers.get(SERVER) == Some(&value) {
        return Ok(None);
    }
    servers.insert(SERVER.into(), value);
    Ok(Some(format!(
        "{bom}{}\n",
        serde_json::to_string_pretty(&root)?
    )))
}

/// Removes the server from a JSON config text; None when it is not there. A UTF-8 byte order
/// mark is accepted and kept.
pub fn json_uninstall(text: &str, key: &str) -> Result<Option<String>> {
    let (text, bom) = split_bom(text);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut root: Value = serde_json::from_str(text)
        .context("the file is not plain JSON; remove the entry by hand")?;
    let removed = root
        .get_mut(key)
        .and_then(Value::as_object_mut)
        .and_then(|s| s.shift_remove(SERVER))
        .is_some();
    Ok(removed
        .then(|| serde_json::to_string_pretty(&root).map(|t| format!("{bom}{t}\n")))
        .transpose()?)
}

const VSCODE_SERVERS: &str = "servers";
const JSONC: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

fn jsonc_string(object: &jsonc_parser::cst::CstObject, key: &str) -> Option<String> {
    object
        .get(key)?
        .value()?
        .as_string_lit()?
        .decoded_value()
        .ok()
}

fn jsonc_strings(object: &jsonc_parser::cst::CstObject, key: &str) -> Option<Vec<String>> {
    let text = object.get(key)?.value()?.to_string();
    jsonc_parser::parse_to_serde_value(&text, &JSONC).ok()
}

fn jsonc_set(
    object: &jsonc_parser::cst::CstObject,
    key: &str,
    value: CstInputValue,
    expected: Value,
) {
    if let Some(prop) = object.get(key) {
        let old = prop.value().and_then(|node| {
            jsonc_parser::parse_to_serde_value::<Value>(&node.to_string(), &JSONC).ok()
        });
        if old.as_ref() != Some(&expected) {
            prop.set_value(value);
        }
    } else {
        object.append(key, value);
    }
}

/// Without a `launch` the server is removed.
fn vscode_edit(text: &str, launch: Option<(&Launch, Change)>) -> Result<Option<String>> {
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let document = CstRootNode::parse(content, &JSONC).context("parsing VS Code MCP JSONC")?;
    if let Some((launch, change)) = launch {
        let root = document
            .object_value_or_create()
            .context("the file is not a JSON object")?;
        let servers = root
            .object_value_or_create(VSCODE_SERVERS)
            .context("'servers' is not a JSON object")?;
        let server = servers
            .object_value_or_create(SERVER)
            .context("'secondbrain' is not a JSON object")?;
        if server.get("url").is_some() {
            bail!(REMOTE);
        }
        if matches!(change, Change::Install) {
            jsonc_set(&server, "type", "stdio".into(), json!("stdio"));
        }
        if change.command() {
            jsonc_set(
                &server,
                "command",
                launch.command.as_str().into(),
                json!(launch.command),
            );
        }
        let present = jsonc_strings(&server, "args");
        let present = present
            .as_ref()
            .map(|args| args.iter().map(String::as_str).collect::<Vec<_>>());
        if change.args(present.as_deref()) {
            jsonc_set(&server, "args", vec!["mcp"].into(), json!(["mcp"]));
        }
        if !change.home() {
            // The present data folder stays.
        } else if let Some(home) = &launch.sb_home {
            let env = server
                .object_value_or_create("env")
                .context("'env' is not a JSON object")?;
            jsonc_set(&env, "SB_HOME", home.as_str().into(), json!(home));
        } else if let Some(env) = server.object_value("env")
            && let Some(prop) = env.get("SB_HOME")
        {
            prop.remove();
            // Keep an object that still holds other keys or a comment of the user.
            let empty = env.to_string();
            if empty.trim_matches(['{', '}']).trim().is_empty()
                && let Some(prop) = server.get("env")
            {
                prop.remove();
            }
        }
    } else if let Some(prop) = document
        .object_value()
        .and_then(|root| root.object_value(VSCODE_SERVERS))
        .and_then(|servers| servers.get(SERVER))
    {
        prop.remove();
    }
    let edited = document.to_string();
    if edited == content {
        return Ok(None);
    }
    CstRootNode::parse(&edited, &JSONC).context("validating edited VS Code MCP JSONC")?;
    Ok(Some(format!(
        "{}{}",
        &text[..text.len() - content.len()],
        edited
    )))
}

const CODEX_SERVERS: &str = "mcp_servers";

fn toml_table<'a>(parent: &'a mut dyn TableLike, key: &str) -> Result<&'a mut dyn TableLike> {
    if !parent.contains_key(key) {
        let mut table = Table::new();
        table.set_implicit(true);
        parent.insert(key, Item::Table(table));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| anyhow!("'{key}' is not a TOML table"))
}

fn toml_set(table: &mut dyn TableLike, key: &str, mut value: toml_edit::Value) {
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *value.decor_mut() = old.decor().clone();
    }
    if let Some(old) = table.get_mut(key) {
        *old = Item::Value(value);
    } else {
        table.insert(key, Item::Value(value));
    }
}

fn codex_block(launch: &Launch) -> String {
    let mut document = DocumentMut::new();
    let mut servers = Table::new();
    servers.set_implicit(true);
    let mut server = Table::new();
    configure_codex(&mut server, launch, Change::Install).expect("new Codex table");
    servers.insert(SERVER, Item::Table(server));
    document.insert(CODEX_SERVERS, Item::Table(servers));
    document.to_string()
}

fn configure_codex(server: &mut dyn TableLike, launch: &Launch, change: Change) -> Result<()> {
    if server.contains_key("url") {
        bail!(REMOTE);
    }
    if change.command()
        && server.get("command").and_then(Item::as_str) != Some(launch.command.as_str())
    {
        toml_set(server, "command", launch.command.as_str().into());
    }
    let present = server
        .get("args")
        .and_then(Item::as_array)
        .and_then(|args| {
            args.iter()
                .map(toml_edit::Value::as_str)
                .collect::<Option<Vec<_>>>()
        });
    if change.args(present.as_deref()) {
        let mut args = Array::new();
        args.push("mcp");
        toml_set(server, "args", args.into());
    }
    if !change.home() {
        return Ok(());
    }
    if let Some(home) = &launch.sb_home {
        if !server.contains_key("env") {
            toml_set(server, "env", InlineTable::new().into());
        }
        let env = toml_table(server, "env")?;
        if env.get("SB_HOME").and_then(Item::as_str) != Some(home.as_str()) {
            toml_set(env, "SB_HOME", home.as_str().into());
        }
    } else if let Some(env) = server.get_mut("env").and_then(Item::as_table_like_mut)
        && env.remove("SB_HOME").is_some()
        && env.is_empty()
    {
        server.remove("env");
    }
    Ok(())
}

/// Without a `launch` the server is removed.
fn codex_edit(text: &str, launch: Option<(&Launch, Change)>) -> Result<Option<String>> {
    let mut document = codex_document(text)?;
    let original = document.to_string();
    if let Some((launch, change)) = launch {
        let servers = toml_table(document.as_table_mut(), CODEX_SERVERS)?;
        let server = toml_table(servers, SERVER)?;
        configure_codex(server, launch, change)?;
    } else if let Some(servers) = document
        .get_mut(CODEX_SERVERS)
        .and_then(Item::as_table_like_mut)
    {
        servers.remove(SERVER);
    }
    let edited = document.to_string();
    if edited == original {
        return Ok(None);
    }
    codex_text(text, &edited).map(Some)
}

/// The document of a Codex configuration, whose text form has `\n` line endings and no byte
/// order mark: toml_edit does not keep them. [`codex_text`] puts them back.
fn codex_document(text: &str) -> Result<DocumentMut> {
    // First as it is, so that an error names the place in the file.
    parse_codex(text)?;
    parse_codex(&split_bom(text).0.replace("\r\n", "\n"))
}

/// The `edited` text of [`codex_document`] with the byte order mark and the line endings of
/// `old`. Lines before and after the change stay as they are; the changed part gets the ending
/// that most lines have.
fn codex_text(old: &str, edited: &str) -> Result<String> {
    let (content, bom) = split_bom(old);
    // toml_edit ends the last line, which would make it a changed one.
    let edited = match edited.strip_suffix('\n') {
        Some(rest) if !content.ends_with('\n') => rest,
        _ => edited,
    };
    let old_lines: Vec<&str> = content.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = edited.split_inclusive('\n').collect();
    let same = |(old, new): &(&&str, &&str)| old.replace("\r\n", "\n") == ***new;
    let start = old_lines.iter().zip(&new_lines).take_while(same).count();
    let end = old_lines[start..]
        .iter()
        .rev()
        .zip(new_lines[start..].iter().rev())
        .take_while(same)
        .count();
    let crlf = old_lines.iter().filter(|l| l.ends_with("\r\n")).count() * 2 > old_lines.len();
    let mut text = format!("{bom}{}", old_lines[..start].concat());
    let changed = new_lines[start..new_lines.len() - end].concat();
    text.push_str(&if crlf {
        changed.replace('\n', "\r\n")
    } else {
        changed
    });
    text.push_str(&old_lines[old_lines.len() - end..].concat());
    parse_codex(&text).context("validating edited Codex MCP TOML")?;
    Ok(text)
}

/// Whether the Codex entry has `enabled = false`: Codex keeps it and does not start it.
fn codex_disabled(text: &str) -> bool {
    text.parse::<DocumentMut>().is_ok_and(|document| {
        document
            .get(CODEX_SERVERS)
            .and_then(|servers| servers.get(SERVER))
            .and_then(|server| server.get("enabled"))
            .and_then(Item::as_bool)
            == Some(false)
    })
}

/// The line that tells that a registered entry does not start; empty for every other one.
fn disabled_line(client: &Client, text: &str) -> &'static str {
    if client.format == Format::CodexToml && codex_disabled(text) {
        "The entry has enabled = false, so Codex does not start it: set it to true there to use SecondBrain.\n"
    } else {
        ""
    }
}

fn parse_codex(text: &str) -> Result<DocumentMut> {
    text.parse::<DocumentMut>().map_err(|error| {
        // The parser's full diagnostic echoes the line, which may contain credentials.
        if let Some(span) = error.span() {
            anyhow!(
                "invalid Codex MCP TOML at byte {}: {}",
                span.start,
                error.message()
            )
        } else {
            anyhow!("invalid Codex MCP TOML: {}", error.message())
        }
    })
}

/// Refuses a client configuration that exists but is not a regular file: replacing a symbolic
/// link would turn it into a separate copy and leave its target unchanged.
fn ensure_regular_or_missing(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.file_type().is_file(),
                "{} must be a regular file; edit the target of the link instead",
                path.display()
            );
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("inspecting {}", path.display())),
    }
}

/// Writes `new` over the `old` text of a client configuration after copying it to a new
/// `<file>.sb-backup.<token>`, whose path is returned; None when there was no file. A file
/// that changed since it was read is left alone.
fn replace_with_backup(path: &Path, old: Option<&str>, new: &str) -> Result<Option<PathBuf>> {
    let backup = match old {
        None => None,
        Some(old) => {
            let metadata = fs::symlink_metadata(path)
                .with_context(|| format!("inspecting {}", path.display()))?;
            let mut backup = path.as_os_str().to_owned();
            backup.push(format!(".sb-backup.{}", crate::store::unique_token()));
            let backup = PathBuf::from(backup);
            write_backup(&backup, old, Some(&metadata))?;
            Some(backup)
        }
    };
    if read_optional(path)?.as_deref() != old {
        if let Some(backup) = &backup {
            let _ = fs::remove_file(backup);
        }
        bail!("{} changed meanwhile; retry", path.display());
    }
    write_atomic(path, new)?;
    Ok(backup)
}

/// Writes `new` over the `old` text and copies the file to `<file>.sb-backup` before the first
/// change only. A file that changed since it was read is left alone.
fn write_with_backup(path: &Path, old: Option<&str>, new: &str) -> Result<()> {
    if read_optional(path)?.as_deref() != old {
        bail!("{} changed meanwhile; retry", path.display());
    }
    if path.exists() {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".sb-backup");
        let backup = PathBuf::from(backup);
        if !backup.exists() {
            fs::copy(path, &backup).with_context(|| format!("backing up {}", path.display()))?;
        }
    }
    write_atomic(path, new)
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
            .ok_or_else(|| anyhow!("no existing local SecondBrain registration"))?;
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
        .ok_or_else(|| anyhow!("no existing local SecondBrain registration"))?;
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

/// Repoints one existing first-party registration, leaving args, env and other tools intact.
/// Clients whose existing registration `align` can repoint.
pub const ALIGN_CLIENTS: &[&str] = &["codex", "claude-desktop", "claude-code", "gemini"];

pub fn align(client: &Client, dirs: &Dirs, command: &str, check: bool) -> Result<String> {
    let path = match client.id {
        "claude-code" => claude_user_config(dirs),
        "codex" | "claude-desktop" | "gemini" => {
            config_path(client, dirs).expect("file-based client")
        }
        _ => bail!("alignment supports codex, claude-desktop, claude-code and gemini"),
    };
    align_path(client, &path, command, check)
}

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

fn backup_line(backup: Option<&Path>) -> String {
    backup.map_or_else(String::new, |path| format!("Backup: {}\n", path.display()))
}

/// Writes a new backup of a client configuration with the original file's permissions on Unix,
/// so credentials in the configuration are not exposed by a wider default mode. Without an
/// `original` only the owner can read it.
#[cfg(unix)]
fn write_backup(backup: &Path, content: &str, original: Option<&fs::Metadata>) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(backup)
        .with_context(|| format!("creating {}", backup.display()))?;
    let mode = original.map_or(0o600, |file| file.permissions().mode() & 0o777);
    let written = file
        .set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|()| file.write_all(content.as_bytes()))
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(backup);
        return Err(error).with_context(|| format!("writing {}", backup.display()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_backup(backup: &Path, content: &str, _original: Option<&fs::Metadata>) -> Result<()> {
    write_atomic(backup, content)
}

/// The `claude` process, pinned to the profile in `dirs` so an isolated profile
/// (USERPROFILE, HOME or CLAUDE_CONFIG_DIR) never reaches the real user config.
fn claude_command(program: impl AsRef<std::ffi::OsStr>, dirs: &Dirs, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .env("HOME", &dirs.home)
        .env("USERPROFILE", &dirs.home)
        .env(
            "CLAUDE_CONFIG_DIR",
            claude_user_config(dirs).parent().unwrap_or(&dirs.home),
        );
    command
}

fn claude_program() -> Result<PathBuf> {
    crate::run::which("claude")
        .ok_or_else(|| anyhow!("claude is not on the PATH; install Claude Code first"))
}

fn claude_cli(program: &Path, dirs: &Dirs, args: &[&str]) -> Result<(bool, String)> {
    claude_cli_with_input(program, dirs, args, None)
}

/// Runs `claude` with `input`, when given, on standard input.
fn claude_cli_with_input(
    program: &Path,
    dirs: &Dirs,
    args: &[&str],
    input: Option<&str>,
) -> Result<(bool, String)> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut command = claude_command(program, dirs, args);
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().context("running claude mcp")?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(text.as_bytes())
            .context("writing to claude mcp")?;
    }
    let out = child.wait_with_output().context("running claude mcp")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), text.trim().to_string()))
}

/// A configuration of Claude Code other than that of the user.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scope {
    Project,
    Local,
    /// One that sb does not know by name.
    Other,
}

/// What a client has for `secondbrain`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Registration {
    pub command: String,
    /// `SB_HOME` of the entry.
    pub home: Option<String>,
    /// Where Claude Code has it, when that is not the user configuration, the only one sb
    /// changes.
    pub scope: Option<Scope>,
    /// Codex keeps the entry and does not start it.
    pub disabled: bool,
}

/// What a client currently runs for `secondbrain`: the command and `SB_HOME`, when registered.
/// `external` also asks `claude mcp get` for Claude Code, which keeps its own configuration.
pub fn registered(
    client: &Client,
    dirs: &Dirs,
    external: bool,
) -> Option<(String, Option<String>)> {
    registration(client, dirs, external).map(|found| (found.command, found.home))
}

/// [`registered`] with everything sb knows about the entry.
pub(crate) fn registration(client: &Client, dirs: &Dirs, external: bool) -> Option<Registration> {
    match client.format {
        Format::Json { key, .. } => json_registration(&config_path(client, dirs)?, key),
        Format::VsCodeJsonc => {
            let text = fs::read_to_string(config_path(client, dirs)?).ok()?;
            let content = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let document = CstRootNode::parse(content, &JSONC).ok()?;
            let server = document
                .object_value()?
                .object_value(VSCODE_SERVERS)?
                .object_value(SERVER)?;
            let home = server
                .object_value("env")
                .and_then(|env| jsonc_string(&env, "SB_HOME"));
            Some(Registration {
                command: jsonc_string(&server, "command")?,
                home,
                ..Default::default()
            })
        }
        Format::CodexToml => {
            let text = fs::read_to_string(config_path(client, dirs)?).ok()?;
            let document = text.parse::<DocumentMut>().ok()?;
            let server = document.get(CODEX_SERVERS)?.get(SERVER)?;
            let command = server.get("command")?.as_str()?.to_string();
            let home = server
                .get("env")
                .and_then(|env| env.get("SB_HOME"))
                .and_then(Item::as_str)
                .map(String::from);
            Some(Registration {
                command,
                home,
                disabled: codex_disabled(&text),
                ..Default::default()
            })
        }
        Format::ClaudeCli => {
            if let Some(entry) = json_registration(&claude_user_config(dirs), "mcpServers") {
                return Some(entry);
            }
            if !external {
                return None;
            }
            claude_registered(&claude_program().ok()?, dirs)
        }
    }
}

/// What `claude mcp get` reports for `secondbrain`: the command, `SB_HOME` and a line such as
/// `Scope: Project config (shared via .mcp.json)` (Claude Code 2.1.356, read 2026-12-24).
fn claude_registered(program: &Path, dirs: &Dirs) -> Option<Registration> {
    let (ok, text) = claude_cli(program, dirs, &["mcp", "get", SERVER]).ok()?;
    if !ok {
        return None;
    }
    let mut command = None;
    let mut home = None;
    let mut scope = None;
    for line in text.lines().map(str::trim) {
        if let Some(c) = line.strip_prefix("Command:") {
            command = Some(c.trim().to_string());
        } else if let Some(h) = line.strip_prefix("SB_HOME=") {
            home = Some(h.trim().to_string());
        } else if let Some(s) = line.strip_prefix("Scope:") {
            let word = s.split_whitespace().next().unwrap_or_default();
            scope = match word.to_lowercase().as_str() {
                "" | "user" => None,
                "project" => Some(Scope::Project),
                "local" => Some(Scope::Local),
                _ => Some(Scope::Other),
            };
        }
    }
    Some(Registration {
        command: command?,
        home,
        scope,
        ..Default::default()
    })
}

/// The user-scope `secondbrain` entry in Claude Code's own configuration, as stored.
fn claude_user_entry(dirs: &Dirs) -> Result<Option<Value>> {
    let path = claude_user_config(dirs);
    let Some(text) = read_optional(&path)? else {
        return Ok(None);
    };
    let root: Value =
        serde_json::from_str(split_bom(&text).0).with_context(|| format!("{}", path.display()))?;
    Ok(root
        .get("mcpServers")
        .and_then(|servers| servers.get(SERVER))
        .cloned())
}

/// Whether `claude mcp add` with the options of sb makes this entry, so that nothing is lost.
fn claude_adds(value: &Value, launch: &Launch) -> bool {
    let mut value = value.clone();
    let Some(server) = value.as_object_mut() else {
        return false;
    };
    server.entry("type").or_insert_with(|| json!("stdio"));
    if server.get("env") == Some(&json!({})) {
        server.shift_remove("env");
    }
    value == entry(launch, true)
}

/// The settings of `wanted` that `stored` does not have.
fn missing_settings(wanted: &Value, stored: &Value) -> Vec<String> {
    wanted
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, value)| stored.get(key.as_str()) != Some(*value))
        .map(|(key, _)| key.clone())
        .collect()
}

/// The error for a failed `claude mcp add`. When the old registration was removed first, it
/// is put back through `restore` (`claude mcp add-json` reading the JSON on standard input),
/// and the error says whether that worked and, if not, how to restore it by hand from `saved`,
/// the file that holds the old entry. The entry itself is never shown: it can hold credentials.
/// The file goes when it is not needed any more.
fn claude_add_failure(
    text: &str,
    removed: bool,
    saved: Option<(&Value, &Path)>,
    restore: &mut dyn FnMut(&str) -> Result<(bool, String)>,
) -> anyhow::Error {
    let failed = format!("claude mcp add failed: {text}");
    if !removed {
        if let Some((_, file)) = saved {
            let _ = fs::remove_file(file);
        }
        return anyhow!("{failed}");
    }
    let rerun = "Run `sb mcp install --client claude-code` again once the cause is fixed";
    let Some((previous, file)) = saved else {
        return anyhow!(
            "{failed}\nThe previous {SERVER} registration was removed and could not be restored. {rerun}."
        );
    };
    let why = match restore(&previous.to_string()) {
        Ok((true, _)) => {
            let _ = fs::remove_file(file);
            return anyhow!("{failed}\nThe previous {SERVER} registration was restored.");
        }
        Ok((false, out)) => out,
        Err(e) => format!("{e:#}"),
    };
    let add = format!("claude mcp add-json --scope user {SERVER} -");
    let file = file.display();
    let by_hand = if cfg!(windows) {
        format!("Get-Content -Raw \"{file}\" | {add}")
    } else {
        format!("{add} < \"{file}\"")
    };
    anyhow!(
        "{failed}\nThe previous {SERVER} registration was removed and restoring it failed: {why}\n\
         It is saved in {file}, which can hold credentials. {rerun}, or restore it with Claude Code 2.1.327 or later: {by_hand}"
    )
}

fn json_registration(path: &Path, key: &str) -> Option<Registration> {
    let text = fs::read_to_string(path).ok()?;
    // Gemini CLI accepts comments in its settings.
    let root: Value = jsonc_parser::parse_to_serde_value(split_bom(&text).0, &JSONC).ok()?;
    let entry = root.get(key)?.get(SERVER)?;
    let command = entry.get("command")?.as_str()?.to_string();
    let home = entry
        .get("env")
        .and_then(|env| env.get("SB_HOME"))
        .and_then(Value::as_str);
    Some(Registration {
        command,
        home: home.map(String::from),
        ..Default::default()
    })
}

const RESTART: &str = "Restart the client so it loads the change.";

fn claude_install(
    program: &Path,
    client: &Client,
    dirs: &Dirs,
    launch: &Launch,
    change: Change,
) -> Result<String> {
    // `claude mcp add` refuses an existing name, so the old entry goes first; keep a
    // copy so a failed add can put it back. An entry that cannot be read is not removed.
    let previous = claude_user_entry(dirs)?;
    let merged = previous
        .as_ref()
        .map(|old| merged_entry(Some(old), client, launch, true, change))
        .transpose()?;
    if merged.is_some() && merged == previous {
        return Ok(format!(
            "{} already has {SERVER}: {}\n",
            client.name,
            claude_user_config(dirs).display()
        ));
    }
    // `claude mcp add` knows only the options of sb: an entry with more goes in as JSON, on
    // standard input, because it can hold credentials.
    let custom = merged.filter(|value| !claude_adds(value, launch));
    let saved = previous
        .as_ref()
        .map(|entry| -> Result<PathBuf> {
            let mut file = claude_user_config(dirs).into_os_string();
            file.push(format!(".sb-backup.{}", crate::store::unique_token()));
            let file = PathBuf::from(file);
            write_backup(&file, &entry.to_string(), None)?;
            Ok(file)
        })
        .transpose()?;
    let removed = matches!(
        claude_cli(program, dirs, &["mcp", "remove", "--scope", "user", SERVER]),
        Ok((true, _))
    );
    let mut args = vec!["mcp", "add", "--scope", "user"];
    let env;
    if let Some(h) = &launch.sb_home {
        env = format!("SB_HOME={h}");
        args.extend(["-e", env.as_str()]);
    }
    args.extend([
        "--transport",
        "stdio",
        SERVER,
        "--",
        launch.command.as_str(),
        "mcp",
    ]);
    const ADD_JSON: [&str; 6] = ["mcp", "add-json", "--scope", "user", SERVER, "-"];
    let added = match &custom {
        Some(value) => claude_cli_with_input(program, dirs, &ADD_JSON, Some(&value.to_string())),
        None => claude_cli(program, dirs, &args),
    };
    let (ok, text) = match added {
        Ok(result) => result,
        Err(e) => (false, format!("{e:#}")),
    };
    if !ok {
        return Err(claude_add_failure(
            &text,
            removed,
            previous.as_ref().zip(saved.as_deref()),
            &mut |json| claude_cli_with_input(program, dirs, &ADD_JSON, Some(json)),
        ));
    }
    if let Some(file) = &saved {
        let _ = fs::remove_file(file);
    }
    let Some(custom) = custom else {
        return Ok(format!(
            "Registered {SERVER} with {} (claude mcp add --scope user). {RESTART}\n",
            client.name
        ));
    };
    let mut out = format!(
        "Registered {SERVER} with {} and its present settings (claude mcp add-json --scope user). {RESTART}\n",
        client.name
    );
    if let Ok(Some(stored)) = claude_user_entry(dirs) {
        let missing = missing_settings(&custom, &stored);
        if !missing.is_empty() {
            out.push_str(&format!(
                "Claude Code did not keep these settings as they were: {}\n",
                missing.join(", ")
            ));
        }
    }
    Ok(out)
}

/// Whether `claude mcp remove` removed the registration; false when there was none. The user
/// configuration tells a missing entry from a failure, because the message can change.
fn claude_uninstall(program: &Path, dirs: &Dirs) -> Result<bool> {
    let (ok, text) = claude_cli(program, dirs, &["mcp", "remove", "--scope", "user", SERVER])?;
    if ok {
        return Ok(true);
    }
    let path = claude_user_config(dirs);
    let unknown = || {
        format!(
            "claude mcp remove failed: {text}\nCannot tell whether {SERVER} is still registered in {}",
            path.display()
        )
    };
    let Some(config) = read_optional(&path).with_context(unknown)? else {
        return Ok(false);
    };
    let root: Value = serde_json::from_str(split_bom(&config).0).with_context(unknown)?;
    if root.get("mcpServers").and_then(|s| s.get(SERVER)).is_some() {
        bail!("claude mcp remove failed: {text}");
    }
    Ok(false)
}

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
    use super::*;

    fn launch(home: Option<&str>) -> Launch {
        Launch {
            command: r"C:\Tools\sb.exe".into(),
            sb_home: home.map(String::from),
        }
    }

    #[test]
    fn json_keeps_other_servers_and_order() {
        let text = r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}}, "z": 1}"#;
        let new = json_install(text, "mcpServers", |_| Ok(entry(&launch(None), false)))
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"][SERVER]["command"], r"C:\Tools\sb.exe");
        assert_eq!(v["mcpServers"][SERVER]["args"], json!(["mcp"]));
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["theme", "mcpServers", "z"]);
        assert!(
            json_install(&new, "mcpServers", |_| Ok(entry(&launch(None), false)))
                .unwrap()
                .is_none()
        );
        let removed = json_uninstall(&new, "mcpServers").unwrap().unwrap();
        let v: Value = serde_json::from_str(&removed).unwrap();
        assert!(v["mcpServers"].get(SERVER).is_none() && v["mcpServers"].get("other").is_some());
        assert!(json_uninstall(&removed, "mcpServers").unwrap().is_none());
    }

    #[test]
    fn a_failed_claude_add_restores_or_explains_the_removed_registration() {
        let previous = json!({"type": "stdio", "command": "C:/old/sb.exe", "args": ["mcp"], "env": {"TOKEN": "x-value"}});
        let file = crate::temp::folder("mcp", "claude-saved").join("saved");
        let saved = || {
            fs::write(&file, previous.to_string()).unwrap();
            Some((&previous, file.as_path()))
        };
        let never = &mut |_: &str| -> Result<(bool, String)> { panic!("restored") };

        // Nothing was removed: only the failure.
        let e = claude_add_failure("boom", false, saved(), never).to_string();
        assert_eq!(e, "claude mcp add failed: boom");
        assert!(!file.exists());

        // Removed and put back with the same JSON.
        let mut sent = String::new();
        let e = claude_add_failure("boom", true, saved(), &mut |json| {
            sent = json.to_string();
            Ok((true, String::new()))
        })
        .to_string();
        assert!(e.contains("registration was restored"), "{e}");
        assert!(!file.exists());
        assert_eq!(serde_json::from_str::<Value>(&sent).unwrap(), previous);

        // Removed and the restore failed: the error says so and how to restore it by hand.
        let e = claude_add_failure("boom", true, saved(), &mut |_| {
            Ok((false, "no luck".into()))
        })
        .to_string();
        assert!(
            e.contains("was removed and restoring it failed: no luck")
                && e.contains("claude mcp add-json --scope user secondbrain -")
                && e.contains(&file.display().to_string())
                && !e.contains("x-value")
                && e.contains("sb mcp install --client claude-code"),
            "{e}"
        );
        assert!(file.is_file(), "the only copy stays");
        let e = claude_add_failure("boom", true, saved(), &mut |_| {
            Err(anyhow!("claude vanished"))
        })
        .to_string();
        assert!(e.contains("restoring it failed: claude vanished"), "{e}");

        // Removed with no copy to restore.
        let e = claude_add_failure("boom", true, None, never).to_string();
        assert!(
            e.contains("was removed and could not be restored")
                && e.contains("sb mcp install --client claude-code"),
            "{e}"
        );
    }

    #[test]
    fn claude_user_entry_reads_the_user_scope_server() {
        let dir = crate::temp::folder("mcp", "claude-entry");
        fs::write(
            dir.join(".claude.json"),
            "\u{feff}{\"mcpServers\": {\"secondbrain\": {\"command\": \"sb\", \"args\": [\"mcp\"]}}}",
        )
        .unwrap();
        let dirs = Dirs {
            home: dir.clone(),
            config: dir.clone(),
            local: None,
            overrides: Overrides::default(),
        };
        let found = claude_user_entry(&dirs).unwrap();
        assert_eq!(found, Some(json!({"command": "sb", "args": ["mcp"]})));
    }

    #[test]
    fn json_accepts_and_keeps_a_byte_order_mark() {
        let text = "\u{feff}{\"mcpServers\": {\"other\": {\"command\": \"x\"}}}\r\n";
        let new = json_install(text, "mcpServers", |_| Ok(entry(&launch(None), false)))
            .unwrap()
            .unwrap();
        assert!(new.starts_with('\u{feff}') && !new[3..].contains('\u{feff}'));
        let v: Value = serde_json::from_str(new.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(v["mcpServers"][SERVER]["command"], r"C:\Tools\sb.exe");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert!(
            json_install(&new, "mcpServers", |_| Ok(entry(&launch(None), false)))
                .unwrap()
                .is_none()
        );

        let path = crate::temp::folder("mcp", "bom").join("bom.json");
        fs::write(&path, &new).unwrap();
        let found = json_registration(&path, "mcpServers");
        assert_eq!(
            found.map(|f| (f.command, f.home)),
            Some((r"C:\Tools\sb.exe".to_string(), None))
        );

        let removed = json_uninstall(&new, "mcpServers").unwrap().unwrap();
        assert!(removed.starts_with('\u{feff}'));
        let v: Value = serde_json::from_str(removed.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert!(v["mcpServers"].get(SERVER).is_none() && v["mcpServers"].get("other").is_some());
        assert!(json_uninstall("\u{feff}", "mcpServers").unwrap().is_none());
        // Without a mark none is added.
        let plain = json_install("{}", "mcpServers", |_| Ok(entry(&launch(None), false)))
            .unwrap()
            .unwrap();
        assert!(plain.starts_with('{'));
    }

    #[test]
    fn json_new_file_typed_entry_and_errors() {
        let new = json_install("", "servers", |_| {
            Ok(entry(&launch(Some("D:/brain")), true))
        })
        .unwrap()
        .unwrap();
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["servers"][SERVER]["type"], "stdio");
        assert_eq!(v["servers"][SERVER]["env"]["SB_HOME"], "D:/brain");
        assert!(json_install("{ // comment\n}", "servers", |_| Ok(json!({}))).is_err());
        assert!(json_install("[]", "servers", |_| Ok(json!({}))).is_err());
    }

    #[test]
    fn codex_edits_a_commented_header_and_preserves_other_settings() {
        let text = concat!(
            "model = 'example'\n\n",
            "[mcp_servers.'secondbrain'] # keep this header\n",
            "command = 'sb' # keep this comment\nargs = ['old']\nenabled = false\n\n",
            "[mcp_servers.secondbrain.env]\nOTHER = 'keep'\n\n",
            "[mcp_servers.other]\ncommand = 'x'\n",
        );
        let launch = launch(Some("D:/brain"));
        let edited = codex_edit(text, Some((&launch, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(edited.contains("[mcp_servers.'secondbrain'] # keep this header"));
        assert!(edited.contains("# keep this comment"));
        let doc: DocumentMut = edited.parse().unwrap();
        let server = &doc[CODEX_SERVERS][SERVER];
        assert_eq!(server["command"].as_str(), Some(launch.command.as_str()));
        assert_eq!(server["enabled"].as_bool(), Some(false));
        assert_eq!(server["env"]["OTHER"].as_str(), Some("keep"));
        assert_eq!(server["env"]["SB_HOME"].as_str(), Some("D:/brain"));
        assert!(
            codex_edit(&edited, Some((&launch, Change::Install)))
                .unwrap()
                .is_none()
        );

        let removed = codex_edit(&edited, None).unwrap().unwrap();
        let doc: DocumentMut = removed.parse().unwrap();
        assert!(doc[CODEX_SERVERS].get(SERVER).is_none());
        assert_eq!(doc[CODEX_SERVERS]["other"]["command"].as_str(), Some("x"));
        assert!(codex_edit(&removed, None).unwrap().is_none());
    }

    #[test]
    fn codex_keeps_line_endings_and_a_byte_order_mark() {
        let lf = concat!(
            "model = 'x'\nnotes = \"\"\"one\ntwo\"\"\"\n\n",
            "[mcp_servers.secondbrain]\ncommand = 'old' # mine\nargs = ['mcp']\n\n",
            "[other]\ntext = \"\"\"three\nfour\"\"\"\nlast = 1",
        );
        let crlf = lf.replace('\n', "\r\n");
        // A file with both endings keeps each.
        let mixed = crlf.replacen("\r\n", "\n", 2);
        for text in [lf.to_string(), format!("\u{feff}{crlf}"), crlf, mixed] {
            let new = r"C:\Tools\sb.exe";
            let expected = text.replace("'old'", &format!("'{new}'"));
            let aligned = align_text(&text, Format::CodexToml, new).unwrap();
            assert_eq!(aligned, expected);
            assert_eq!(
                align_text(&text, Format::CodexToml, "old").unwrap(),
                text,
                "an aligned file is not changed"
            );
            let without = launch(None);
            let installed = codex_edit(&text, Some((&without, Change::Install))).unwrap();
            assert_eq!(installed.as_deref(), Some(expected.as_str()));
            assert!(
                codex_edit(&expected, Some((&without, Change::Install)))
                    .unwrap()
                    .is_none()
            );

            // A new line takes the ending of the others; the rest stays.
            let with = launch(Some("D:/brain"));
            let installed = codex_edit(&expected, Some((&with, Change::Install)))
                .unwrap()
                .unwrap();
            let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let env = format!("env = {{ SB_HOME = \"D:/brain\" }}{ending}");
            assert_eq!(installed.replacen(&env, "", 1), expected);

            let removed = codex_edit(&text, None).unwrap().unwrap();
            assert_eq!(
                removed.starts_with('\u{feff}'),
                text.starts_with('\u{feff}')
            );
            let ends = |text: &str| text.matches("\r\n").count();
            let gone = if text.contains("\r\n") { 4 } else { 0 };
            assert_eq!(ends(&removed), ends(&text) - gone, "{removed:?}");
        }
        // The place of an error is the one in the file.
        let error = codex_document("a = 1\r\nb = 2\r\nc = [").unwrap_err();
        let plain = parse_codex("a = 1\r\nb = 2\r\nc = [").unwrap_err();
        assert_eq!(error.to_string(), plain.to_string());
    }

    #[test]
    fn a_wildcard_stands_for_any_text() {
        for (pattern, text, expected) in [
            ("claim_task", "claim_task", true),
            ("claim", "claim_task", false),
            ("*", "claim_task", true),
            ("*", "", true),
            ("claim_*", "claim_task", true),
            ("*_task", "claim_task", true),
            ("*_task", "claim_tasks", false),
            ("c*m*s*k", "claim_task", true),
            ("c*s*m*k", "claim_task", false),
            ("claim_*_task", "claim_task", false),
            ("*a*a*a*", "claim_task", false),
            ("**claim**task**", "claim_task", true),
        ] {
            assert_eq!(matches_wildcard(pattern, text), expected, "{pattern}");
        }
        // Trying every split of the text would take years here.
        let many = format!("{}!", "*".repeat(200));
        assert!(!matches_wildcard(&many, "set_repo_rules"));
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
            let found = registration(&client, &dirs, false).unwrap();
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

    #[test]
    fn codex_creates_updates_and_validates_an_entry() {
        let with_home = launch(Some("D:/brain"));
        let without_home = launch(None);
        let created = codex_edit("", Some((&with_home, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(created.contains("[mcp_servers.secondbrain]\n"));
        assert!(created.contains("SB_HOME"));
        let updated = codex_edit(&created, Some((&without_home, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(!updated.contains("SB_HOME"));
        assert_eq!(codex_edit(&updated, None).unwrap().as_deref(), Some(""));
        let malformed = format!("{created}\n[mcp_servers.secondbrain]\n");
        assert!(codex_edit(&malformed, Some((&with_home, Change::Install))).is_err());
        assert!(codex_edit(&malformed, None).is_err());
        assert!(
            codex_edit("[mcp_servers] # keep\n", None)
                .unwrap()
                .is_none()
        );
        let inline = "mcp_servers = { other = { command = 'x' } }\n";
        let edited = codex_edit(inline, Some((&with_home, Change::Install)))
            .unwrap()
            .unwrap();
        let doc: DocumentMut = edited.parse().unwrap();
        assert_eq!(
            doc[CODEX_SERVERS][SERVER]["command"].as_str(),
            Some(with_home.command.as_str())
        );
        assert_eq!(doc[CODEX_SERVERS]["other"]["command"].as_str(), Some("x"));
    }

    #[test]
    fn vscode_edits_jsonc_and_preserves_comments() {
        let text = concat!(
            "\u{feff}{\r\n  // existing servers\r\n  \"servers\": {\r\n",
            "    \"other\": { \"command\": \"echo // literal\", }, // keep\r\n",
            "    \"secondbrain\": { \"command\": \"old\", \"env\": { \"OTHER\": \"keep\", }, },\r\n",
            "  },\r\n  \"inputs\": [], // keep inputs\r\n}\r\n",
        );
        let launch = launch(Some("D:/brain"));
        let edited = vscode_edit(text, Some((&launch, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(edited.starts_with('\u{feff}'));
        for preserved in [
            "// existing servers",
            "\"echo // literal\"",
            "// keep\r\n",
            "// keep inputs",
        ] {
            assert!(edited.contains(preserved), "{edited}");
        }
        let content = edited.strip_prefix('\u{feff}').unwrap();
        let value: Value = jsonc_parser::parse_to_serde_value(content, &JSONC).unwrap();
        let server = &value[VSCODE_SERVERS][SERVER];
        assert_eq!(server["command"], launch.command);
        assert_eq!(server["env"]["OTHER"], "keep");
        assert_eq!(server["env"]["SB_HOME"], "D:/brain");
        assert!(
            vscode_edit(&edited, Some((&launch, Change::Install)))
                .unwrap()
                .is_none()
        );
        let removed = vscode_edit(&edited, None).unwrap().unwrap();
        assert!(!removed.contains("\"secondbrain\""));
        assert!(removed.contains("// keep inputs") && removed.contains("echo // literal"));
        assert!(vscode_edit(&removed, None).unwrap().is_none());
        assert!(
            vscode_edit(
                r#"{"servers": {} "missingComma": 1}"#,
                Some((&launch, Change::Install))
            )
            .is_err()
        );
    }

    #[test]
    fn vscode_drops_only_an_env_that_sb_emptied() {
        let server = |env: &str| {
            let text = format!(
                "{{\n  \"servers\": {{\n    \"secondbrain\": {{ \"env\": {env}, \"command\": \"old\" }}\n  }}\n}}\n"
            );
            let edited = vscode_edit(&text, Some((&launch(None), Change::Install)))
                .unwrap()
                .unwrap();
            let value: Value = jsonc_parser::parse_to_serde_value(&edited, &JSONC).unwrap();
            (edited, value[VSCODE_SERVERS][SERVER].clone())
        };
        for emptied in [
            r#"{ "SB_HOME": "D:/brain" }"#,
            "{\n      \"SB_HOME\": \"D:/brain\",\n    }",
        ] {
            let (text, value) = server(emptied);
            assert!(value.get("env").is_none(), "{text}");
            assert!(
                vscode_edit(&text, Some((&launch(None), Change::Install)))
                    .unwrap()
                    .is_none()
            );
        }
        let (text, value) = server(r#"{ "SB_HOME": "D:/brain", "OTHER": "keep" }"#);
        assert_eq!(value["env"], json!({"OTHER": "keep"}), "{text}");
        let (text, value) = server("{\n      // mine\n      \"SB_HOME\": \"D:/brain\"\n    }");
        assert_eq!(value["env"], json!({}), "{text}");
        assert!(text.contains("// mine"), "{text}");
        // An object that was empty before is the user's.
        let (text, value) = server("{}");
        assert_eq!(value["env"], json!({}), "{text}");
    }

    #[test]
    fn claude_allow_rules_skip_the_tools_that_grant_authority() {
        let rules = claude_allow_rules();
        assert!(rules.contains(&"mcp__secondbrain__get_context".to_string()));
        assert!(rules.contains(&"mcp__secondbrain__add_task".to_string()));
        for name in CLAUDE_ASK_TOOLS {
            assert!(crate::mcp::tool_names().iter().any(|t| t == name), "{name}");
            assert!(!rules.iter().any(|r| r.ends_with(&format!("__{name}"))));
        }
        assert!(!rules.contains(&SERVER.to_string()));
    }

    #[test]
    fn claude_allow_missing_counts_absent_rules() {
        let rules = claude_allow_rules();
        assert_eq!(claude_allow_missing_in("", &rules).unwrap(), rules.len());
        assert_eq!(
            claude_allow_missing_in(r#"{"model": "x"}"#, &rules).unwrap(),
            rules.len()
        );
        let all = claude_allow_edit("", &rules, true).unwrap().unwrap();
        assert_eq!(claude_allow_missing_in(&all, &rules).unwrap(), 0);
        let some = json!({"permissions": {"allow": [rules[0], "Bash(ls)"]}}).to_string();
        assert_eq!(
            claude_allow_missing_in(&some, &rules).unwrap(),
            rules.len() - 1
        );
        assert!(claude_allow_missing_in("{ // c\n}", &rules).is_err());
    }

    #[test]
    fn claude_allow_rules_are_added_once_and_removed_alone() {
        let rules = vec![
            "mcp__secondbrain__a".to_string(),
            "mcp__secondbrain__b".to_string(),
        ];
        let added = claude_allow_edit("", &rules, true).unwrap().unwrap();
        let value: Value = serde_json::from_str(&added).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(rules));
        assert!(claude_allow_edit(&added, &rules, true).unwrap().is_none());

        let existing = concat!(
            "\u{feff}{\"model\": \"x\", \"permissions\": {\"allow\": [\"Bash(ls:*)\", ",
            "\"mcp__secondbrain__b\"], \"deny\": [\"Read(.env)\"]}, \"env\": {\"A\": \"1\"}}"
        );
        let added = claude_allow_edit(existing, &rules, true).unwrap().unwrap();
        let value: Value = serde_json::from_str(added.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(
            value["permissions"]["allow"],
            json!(["Bash(ls:*)", "mcp__secondbrain__b", "mcp__secondbrain__a"])
        );
        assert_eq!(value["permissions"]["deny"], json!(["Read(.env)"]));
        assert_eq!(value["model"], "x");
        assert_eq!(value["env"]["A"], "1");
        let keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["model", "permissions", "env"]);

        let removed = claude_allow_edit(&added, &rules, false).unwrap().unwrap();
        let value: Value = serde_json::from_str(removed.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(["Bash(ls:*)"]));
        assert!(
            claude_allow_edit(&removed, &rules, false)
                .unwrap()
                .is_none()
        );
        assert!(claude_allow_edit("", &rules, false).unwrap().is_none());
        assert!(
            claude_allow_edit(r#"{"model": "x"}"#, &rules, false)
                .unwrap()
                .is_none()
        );

        assert!(claude_allow_edit("{\"a\": 1, // c\n}", &rules, true).is_err());
        assert!(claude_allow_edit(r#"{"permissions": {"allow": "x"}}"#, &rules, true).is_err());
        assert!(claude_allow_edit("[]", &rules, true).is_err());
    }

    #[test]
    fn claude_allow_edit_keeps_a_byte_order_mark() {
        let rules = vec!["mcp__secondbrain__a".to_string()];
        let marked = "\u{feff}{\"model\": \"x\"}";
        let added = claude_allow_edit(marked, &rules, true).unwrap().unwrap();
        let removed = claude_allow_edit(&added, &rules, false).unwrap().unwrap();
        for (text, allow) in [(&added, json!(rules)), (&removed, json!([]))] {
            let rest = text.strip_prefix('\u{feff}').expect("the mark is kept");
            assert!(!rest.contains('\u{feff}'), "{text:?}");
            let value: Value = serde_json::from_str(rest).unwrap();
            assert_eq!(value["model"], "x");
            assert_eq!(value["permissions"]["allow"], allow);
        }

        let plain = claude_allow_edit("{\"model\": \"x\"}", &rules, true)
            .unwrap()
            .unwrap();
        assert!(!plain.contains('\u{feff}'));
        let plain = claude_allow_edit(&plain, &rules, false).unwrap().unwrap();
        assert!(!plain.contains('\u{feff}'));

        // A mark alone is an empty file.
        assert_eq!(claude_allow_missing_in("\u{feff}", &rules).unwrap(), 1);
        assert!(
            claude_allow_edit("\u{feff}", &rules, false)
                .unwrap()
                .is_none()
        );
        let added = claude_allow_edit("\u{feff}", &rules, true)
            .unwrap()
            .unwrap();
        let rest = added.strip_prefix('\u{feff}').expect("the mark is kept");
        let value: Value = serde_json::from_str(rest).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(rules));
    }

    #[test]
    fn claude_process_is_pinned_to_the_profile() {
        let dirs = Dirs {
            home: PathBuf::from("/tmp/iso"),
            config: PathBuf::from("/tmp/iso/cfg"),
            local: None,
            overrides: Overrides::default(),
        };
        let command = claude_command("claude", &dirs, &["mcp", "list"]);
        let envs: std::collections::HashMap<_, _> = command
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(PathBuf::from)))
            .collect();
        for key in ["HOME", "USERPROFILE"] {
            assert_eq!(envs[key], Some(PathBuf::from("/tmp/iso")));
        }
        assert_eq!(envs["CLAUDE_CONFIG_DIR"], Some(PathBuf::from("/tmp/iso")));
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
                "cd /d \"%CLAUDE_CONFIG_DIR%\" || exit /b 9\r\n",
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
                "cd \"$CLAUDE_CONFIG_DIR\" || exit 9\n",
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
                    "secondbrain:\n  Scope: {scope}\n  Command: D:/bin/sb.exe\n  Environment:\n    SB_HOME=D:/brain\n"
                ),
            );
            found.scope = other;
            assert_eq!(claude_registered(&program, &dirs).as_ref(), Some(&found));
        }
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

        // Devin follows XDG_CONFIG_HOME on macOS only; elsewhere `config` already does.
        let xdg = Overrides::read(|name| (name == "XDG_CONFIG_HOME").then(|| "/x".into()));
        assert_eq!(
            xdg.devin,
            cfg!(target_os = "macos").then(|| PathBuf::from("/x"))
        );
    }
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
