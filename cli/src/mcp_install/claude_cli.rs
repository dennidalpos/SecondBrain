//! The registration in Claude Code, through its own `claude mcp` commands.

use super::files::{split_bom, write_backup};
use super::{
    Change, Client, Dirs, Launch, RESTART, Registration, SERVER, Scope, claude_user_config, entry,
    merged_entry,
};
use crate::store::read_optional;
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The `claude` process, pinned to the profile in `dirs` so an isolated profile
/// (USERPROFILE, HOME or CLAUDE_CONFIG_DIR) never reaches the real user config.
///
/// CLAUDE_CONFIG_DIR is set only for a folder named in `dirs.overrides`. Without it Claude Code
/// uses `.claude.json` and `.claude` of the home; set to the home, it writes its backups there.
fn claude_command(program: impl AsRef<std::ffi::OsStr>, dirs: &Dirs, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .env("HOME", &dirs.home)
        .env("USERPROFILE", &dirs.home);
    match &dirs.overrides.claude {
        Some(folder) => command.env("CLAUDE_CONFIG_DIR", folder),
        None => command.env_remove("CLAUDE_CONFIG_DIR"),
    };
    command
}

pub(super) fn claude_program() -> Result<PathBuf> {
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

/// What `claude mcp get` reports for `secondbrain`: the command, `SB_HOME` and a line such as
/// `Scope: Project config (shared via .mcp.json)` (Claude Code 2.1.356, read 2026-12-24).
pub(super) fn claude_registered(program: &Path, dirs: &Dirs) -> Option<Registration> {
    let (ok, text) = claude_cli(program, dirs, &["mcp", "get", SERVER]).ok()?;
    if !ok {
        return None;
    }
    let mut command = None;
    let mut args = Vec::new();
    let mut home = None;
    let mut scope = None;
    for line in text.lines().map(str::trim) {
        if let Some(c) = line.strip_prefix("Command:") {
            command = Some(c.trim().to_string());
        } else if let Some(a) = line.strip_prefix("Args:") {
            // Printed without quotes, so a folder with spaces is what stands before `mcp`.
            let a = a.trim();
            args = match a
                .strip_prefix("--home ")
                .and_then(|rest| rest.strip_suffix(" mcp"))
            {
                Some(folder) => vec!["--home".into(), folder.into(), "mcp".into()],
                None => a.split_whitespace().map(String::from).collect(),
            };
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
        args,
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
pub(super) fn missing_settings(wanted: &Value, stored: &Value) -> Vec<String> {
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

pub(super) fn claude_install(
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
pub(super) fn claude_uninstall(program: &Path, dirs: &Dirs) -> Result<bool> {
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

#[cfg(test)]
mod tests {
    use super::super::{Dirs, Overrides};
    use super::*;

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
    fn claude_process_is_pinned_to_the_profile() {
        let mut dirs = Dirs {
            home: PathBuf::from("/tmp/iso"),
            config: PathBuf::from("/tmp/iso/cfg"),
            local: None,
            overrides: Overrides::default(),
        };
        // `None` is a variable that is removed, one that is not listed is inherited.
        let envs = |dirs: &Dirs| -> std::collections::HashMap<String, Option<PathBuf>> {
            claude_command("claude", dirs, &["mcp", "list"])
                .get_envs()
                .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(PathBuf::from)))
                .collect()
        };
        let profile = PathBuf::from("/tmp/iso/profile");
        for folder in [None, Some(profile)] {
            dirs.overrides.claude = folder.clone();
            let envs = envs(&dirs);
            for key in ["HOME", "USERPROFILE"] {
                assert_eq!(envs[key], Some(PathBuf::from("/tmp/iso")));
            }
            assert_eq!(envs.get("CLAUDE_CONFIG_DIR"), Some(&folder));
        }
    }
}
