//! `sb mcp profile`: the client profiles that `sb doctor` checks besides the one of the current
//! environment.
//!
//! The list holds folders of this machine, so it stays in `profiles/` of the data folder, which
//! `sb sync` never publishes. Only recorded folders are read, and nothing is written in them.

use crate::block;
use crate::mcp_install::{self, Alignment, Client, Dirs, Overrides};
use crate::ops::{native_path, sync_agent_rules};
use crate::store::{Home, read_optional, same_path, with_dossier_lock, write_atomic};
use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(crate) const FOLDER: &str = "profiles";
const FILE: &str = "profiles.json";

/// The clients whose profile is a folder named by a variable, and that sb can align.
pub const CLIENTS: &[&str] = &["claude-code", "claude-desktop", "codex"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Profile {
    pub client: String,
    pub folder: String,
}

impl Profile {
    fn same(&self, other: &Profile) -> bool {
        self.client == other.client && same_path(&self.folder, &other.folder)
    }

    fn variable(&self) -> &'static str {
        match self.client.as_str() {
            "claude-code" => "CLAUDE_CONFIG_DIR",
            "claude-desktop" => "CLAUDE_DESKTOP_CONFIG_DIR",
            _ => "CODEX_HOME",
        }
    }

    /// Without its variable Claude Code keeps `.claude.json` beside `~/.claude`, not in it. When
    /// the variable names `~/.claude` itself, the file is in the folder as in any other one.
    fn is_default_claude(&self, dirs: &Dirs) -> bool {
        let named = |folder: &Path| same_path(&self.folder, &folder.to_string_lossy());
        self.client == "claude-code"
            && named(&dirs.home.join(".claude"))
            && !dirs.overrides.claude.as_deref().is_some_and(named)
    }

    /// The folders of the environment, with this profile in place of the one in use.
    fn dirs(&self, dirs: &Dirs) -> Dirs {
        let folder = Some(PathBuf::from(&self.folder));
        let mut overrides = Overrides::default();
        match self.client.as_str() {
            "claude-code" if self.is_default_claude(dirs) => {}
            "claude-code" => overrides.claude = folder,
            "claude-desktop" => overrides.claude_desktop = folder,
            _ => overrides.codex = folder,
        }
        Dirs {
            home: dirs.home.clone(),
            config: dirs.config.clone(),
            local: dirs.local.clone(),
            overrides,
        }
    }

    /// The global instructions of the profile; Claude Desktop has no such file.
    fn instructions(&self) -> Option<PathBuf> {
        let name = match self.client.as_str() {
            "claude-code" => "CLAUDE.md",
            "codex" => "AGENTS.md",
            _ => return None,
        };
        Some(Path::new(&self.folder).join(name))
    }

    /// `sb mcp <action>` for this profile, as typed in the shell of the platform.
    fn command(&self, action: &str, dirs: &Dirs) -> String {
        let sb = format!("sb mcp {action} --client {}", self.client);
        let variable = self.variable();
        match (self.is_default_claude(dirs), cfg!(windows)) {
            (true, true) => format!("$env:{variable} = $null; {sb}"),
            (true, false) => format!("env -u {variable} {sb}"),
            (false, true) => format!("$env:{variable} = {}; {sb}", quoted(&self.folder)),
            (false, false) => format!("{variable}={} {sb}", quoted(&self.folder)),
        }
    }
}

/// `text` as one literal word of PowerShell on Windows and of `sh` elsewhere.
pub(crate) fn quoted(text: &str) -> String {
    if cfg!(windows) {
        powershell_quoted(text)
    } else {
        sh_quoted(text)
    }
}

/// PowerShell also ends a literal string at the typographic single quotes.
fn powershell_quoted(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

fn sh_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn file(home: &Home) -> PathBuf {
    home.root.join(FOLDER).join(FILE)
}

/// The recorded profiles; an error when the list is there and cannot be read.
pub(crate) fn load(home: &Home) -> Result<Vec<Profile>> {
    let path = file(home);
    let Some(text) = read_optional(&path)? else {
        return Ok(Vec::new());
    };
    let list: Vec<Profile> =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    for profile in &list {
        if !CLIENTS.contains(&profile.client.as_str()) {
            bail!(
                "{} names the client '{}'; this sb knows {}",
                path.display(),
                profile.client,
                CLIENTS.join(", ")
            );
        }
    }
    Ok(list)
}

fn save(home: &Home, list: &[Profile]) -> Result<()> {
    write_atomic(&file(home), &(serde_json::to_string_pretty(list)? + "\n"))
}

fn profile(client: &str, folder: &Path, cwd: &Path) -> Result<Profile> {
    let folder = std::path::absolute(cwd.join(folder))
        .with_context(|| format!("resolving {}", folder.display()))?;
    if folder.to_str().is_none() {
        bail!("{} is not valid Unicode", folder.display());
    }
    Ok(Profile {
        // clap accepts any case and hands on what was typed.
        client: client.to_ascii_lowercase(),
        folder: native_path(&folder),
    })
}

/// Records a profile and says at once what `sb doctor` would report about it.
pub fn add(
    home: &Home,
    client: &str,
    folder: &Path,
    cwd: &Path,
    dirs: &Dirs,
    command: &str,
) -> Result<String> {
    home.require()?;
    let new = profile(client, folder, cwd)?;
    let metadata =
        fs::metadata(&new.folder).with_context(|| format!("cannot read {}", new.folder))?;
    if !metadata.is_dir() {
        bail!(
            "{} is not a folder; give the folder of the profile",
            new.folder
        );
    }
    let added = with_dossier_lock(&home.root.join(FOLDER), || {
        let mut list = load(home)?;
        if list.iter().any(|known| known.same(&new)) {
            return Ok(false);
        }
        list.push(new.clone());
        list.sort_by(|a, b| (&a.client, &a.folder).cmp(&(&b.client, &b.folder)));
        save(home, &list)?;
        Ok(true)
    })?;
    let mut text = format!(
        "{} {}: {}\n",
        if added {
            "Recorded"
        } else {
            "Already recorded"
        },
        new.client,
        new.folder
    );
    let problems = problems(home, &new, dirs, command);
    if problems.is_empty() {
        text.push_str("No problems found.\n");
    }
    for problem in problems {
        text.push_str(&format!("- {problem}\n"));
    }
    Ok(text)
}

/// Takes a profile off the list. Its folder stays as it is and may be gone already.
pub fn remove(home: &Home, client: &str, folder: &Path, cwd: &Path) -> Result<String> {
    home.require()?;
    let old = profile(client, folder, cwd)?;
    with_dossier_lock(&home.root.join(FOLDER), || {
        let mut list = load(home)?;
        let before = list.len();
        list.retain(|known| !known.same(&old));
        if list.len() == before {
            bail!(
                "{} {} is not recorded; see `sb mcp profile list`",
                old.client,
                old.folder
            );
        }
        save(home, &list)
    })?;
    Ok(format!(
        "No longer checked: {} {}\nThe folder itself was not changed.\n",
        old.client, old.folder
    ))
}

pub fn list(home: &Home) -> Result<String> {
    home.require()?;
    let list = load(home)?;
    if list.is_empty() {
        return Ok(
            "No profiles recorded; add one with `sb mcp profile add --client codex <folder>`.\n"
                .into(),
        );
    }
    let mut text = String::new();
    for profile in list {
        text.push_str(&format!("{:<15} {}\n", profile.client, profile.folder));
    }
    Ok(text)
}

/// What is wrong with a recorded profile, each with the command that corrects it. Reads only.
pub(crate) fn problems(home: &Home, profile: &Profile, dirs: &Dirs, command: &str) -> Vec<String> {
    problems_for_doctor(home, profile, dirs, command, None)
}

/// Like [`problems`], skipping the Claude Code allow-rules check when `active_claude_settings`
/// already covered this profile's `settings.json` during the same `sb doctor` run.
pub(crate) fn problems_for_doctor(
    home: &Home,
    profile: &Profile,
    dirs: &Dirs,
    command: &str,
    active_claude_settings: Option<&Path>,
) -> Vec<String> {
    match fs::metadata(&profile.folder) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return vec![gone(profile, "is not a folder")],
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return vec![gone(profile, "is not there, or its drive is not available")];
        }
        Err(error) => return vec![format!("the folder cannot be read ({error})")],
    }
    let mut out = Vec::new();
    let mut needs_install = false;
    match registration(home, profile, dirs, command) {
        Ok((found, repair)) => {
            needs_install = repair;
            out.extend(found);
        }
        Err(error) => out.push(format!("the MCP registration cannot be checked: {error:#}")),
    }
    if profile.client == "claude-code" {
        let own = profile.dirs(dirs);
        let settings = mcp_install::claude_settings_path(&own);
        let already_checked = active_claude_settings.is_some_and(|active| {
            same_path(&active.to_string_lossy(), &settings.to_string_lossy())
        });
        if !already_checked {
            match claude_allow(profile, dirs, &own, needs_install) {
                Ok(found) => out.extend(found),
                Err(error) => out.push(format!(
                    "the allow rules in {} cannot be checked: {error:#}",
                    settings.display()
                )),
            }
        }
    }
    if let Some(path) = profile.instructions() {
        match instructions(home, &path) {
            Ok(found) => out.extend(found),
            Err(error) => out.push(format!(
                "the global instructions cannot be checked: {error:#}"
            )),
        }
    }
    out
}

fn claude_allow(
    profile: &Profile,
    dirs: &Dirs,
    own: &Dirs,
    needs_install: bool,
) -> Result<Option<String>> {
    let (path, missing, total) = mcp_install::claude_allow_missing(own)?;
    if missing == 0 || (missing == total && !needs_install) {
        return Ok(None);
    }
    let what = if missing == total {
        "the SecondBrain allow rules are missing".to_string()
    } else {
        format!("{missing} of {total} SecondBrain allow rules are missing")
    };
    Ok(Some(format!(
        "{what} in {}, so Claude Code asks before each tool call; run `{}` to add them, or leave them out on purpose",
        path.display(),
        profile.command("install", dirs)
    )))
}

fn gone(profile: &Profile, what: &str) -> String {
    format!(
        "the folder {what}; if the profile is no longer used, run `sb mcp profile remove --client {} {}`",
        profile.client,
        quoted(&profile.folder)
    )
}

fn registration(
    home: &Home,
    profile: &Profile,
    dirs: &Dirs,
    command: &str,
) -> Result<(Option<String>, bool)> {
    let client: Client = mcp_install::find(&profile.client)?;
    let own = profile.dirs(dirs);
    let path = mcp_install::align_file(&client, &own)
        .ok_or_else(|| anyhow!("{} has no configuration file", client.name))?;
    let path = path.display();
    Ok(match mcp_install::alignment(&client, &own, command)? {
        Alignment::Missing => (
            Some(format!(
                "SecondBrain is not registered in {path}; run `{}` and restart the client",
                profile.command("install", dirs)
            )),
            true,
        ),
        Alignment::Other(found) => (
            Some(format!(
                "{path} starts {found}, not this sb ({command}); run `{}` with the sb to use and restart the client",
                profile.command("align", dirs)
            )),
            true,
        ),
        Alignment::Aligned => {
            let entry = mcp_install::registration(&client, &own, false)?;
            match entry {
                Some(entry) if entry.disabled => {
                    (Some(format!("{} ({path})", crate::doctor::DISABLED)), false)
                }
                entry => {
                    match entry.and_then(|entry| crate::doctor::data_folder_problem(home, &entry)) {
                        Some(problem) => (
                            Some(format!(
                                "{} in {path}; run `{}` and restart the client",
                                problem.text,
                                profile.command("install", dirs)
                            )),
                            true,
                        ),
                        None => (None, false),
                    }
                }
            }
        }
    })
}

pub(crate) fn instructions(home: &Home, path: &Path) -> Result<Option<String>> {
    let sync = format!(
        "run `sb rules sync --agent-file {}`",
        quoted(&path.display().to_string())
    );
    let Some(text) = read_optional(path)? else {
        return Ok(Some(format!("{} is missing; {sync}", path.display())));
    };
    if block::markers_valid(&text) && !block::has_block(&text) {
        return Ok(Some(format!(
            "{} has no SecondBrain block; {sync}",
            path.display()
        )));
    }
    let (_, mismatch) = sync_agent_rules(home, &[path.to_path_buf()], true)?;
    Ok(mismatch.then(|| {
        format!(
            "the SecondBrain block of {} is not current; {sync}",
            path.display()
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_one_literal_word_in_both_shells() {
        assert_eq!(powershell_quoted(r"D:\a b"), r"'D:\a b'");
        assert_eq!(powershell_quoted("it's $x"), "'it''s $x'");
        assert_eq!(powershell_quoted("a\u{2019}; b"), "'a\u{2019}\u{2019}; b'");
        assert_eq!(sh_quoted("it's $x"), r"'it'\''s $x'");
    }

    #[test]
    fn recorded_profiles_do_not_keep_a_new_data_folder_from_adopting_a_remote() {
        let home = Home {
            root: crate::temp::folder("profiles", "adopt"),
        };
        home.init().unwrap();
        with_dossier_lock(&home.root.join(FOLDER), || save(&home, &[])).unwrap();
        assert!(home.can_adopt_remote().unwrap());
    }

    #[test]
    fn the_default_claude_folder_is_checked_without_its_variable() {
        let home = crate::temp::folder("profiles", "default");
        let dirs = Dirs {
            config: home.join("config"),
            local: None,
            overrides: Overrides {
                claude: Some(home.join("in-use")),
                codex: Some(home.join("codex-in-use")),
                ..Default::default()
            },
            home: home.clone(),
        };
        let of = |client: &str, folder: PathBuf| Profile {
            client: client.into(),
            folder: folder.display().to_string(),
        };
        let file = |profile: &Profile| {
            let client = mcp_install::find(&profile.client).unwrap();
            mcp_install::align_file(&client, &profile.dirs(&dirs)).unwrap()
        };
        let default = of("claude-code", home.join(".claude"));
        assert_eq!(file(&default), home.join(".claude.json"));
        let unset = if cfg!(windows) { "= $null;" } else { "env -u" };
        assert!(default.command("align", &dirs).contains(unset));

        // A variable that names the default folder keeps the file in it.
        let named = Dirs {
            config: dirs.config.clone(),
            local: None,
            overrides: Overrides {
                claude: Some(home.join(".claude")),
                ..Default::default()
            },
            home: home.clone(),
        };
        let client = mcp_install::find("claude-code").unwrap();
        assert_eq!(
            mcp_install::align_file(&client, &default.dirs(&named)).unwrap(),
            home.join(".claude").join(".claude.json")
        );
        assert!(!default.command("align", &named).contains(unset));

        let work = of("claude-code", home.join("work"));
        assert_eq!(file(&work), home.join("work").join(".claude.json"));
        let codex = of("codex", home.join("work"));
        assert_eq!(file(&codex), home.join("work").join("config.toml"));
        assert!(codex.command("align", &dirs).contains("CODEX_HOME"));
        let desktop = of("claude-desktop", home.join("work"));
        assert_eq!(
            file(&desktop),
            home.join("work").join("claude_desktop_config.json")
        );
    }

    #[test]
    fn recorded_claude_profiles_check_allow_rules_read_only() {
        let root = crate::temp::folder("profiles", "allow");
        let work = root.join("work");
        let default_dir = root.join(".claude");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&default_dir).unwrap();
        let dirs = Dirs {
            config: root.join("config"),
            local: None,
            overrides: Overrides {
                claude: Some(root.join("other-active")),
                ..Default::default()
            },
            home: root.clone(),
        };
        let rules = mcp_install::claude_allow_rules();
        let work_profile = Profile {
            client: "claude-code".into(),
            folder: work.display().to_string(),
        };
        let default_profile = Profile {
            client: "claude-code".into(),
            folder: default_dir.display().to_string(),
        };

        // Missing all rules on an aligned profile means `--no-allow` on purpose: no finding.
        let own = work_profile.dirs(&dirs);
        assert_eq!(
            claude_allow(&work_profile, &dirs, &own, false).unwrap(),
            None
        );
        // When registration also needs install, missing all rules is reported.
        let missing_all = claude_allow(&work_profile, &dirs, &own, true)
            .unwrap()
            .unwrap();
        assert!(
            missing_all.contains("allow rules are missing")
                && missing_all.contains("CLAUDE_CONFIG_DIR"),
            "{missing_all}"
        );

        // Partial allow rules are reported with the profile command.
        let partial = serde_json::json!({"permissions": {"allow": [rules[0]]}}).to_string();
        fs::write(work.join("settings.json"), &partial).unwrap();
        let found = claude_allow(&work_profile, &dirs, &own, false)
            .unwrap()
            .unwrap();
        let expected_missing = rules.len() - 1;
        assert!(
            found.contains(&format!(
                "{expected_missing} of {} SecondBrain allow rules",
                rules.len()
            )) && found.contains("sb mcp install --client claude-code")
                && found.contains("CLAUDE_CONFIG_DIR"),
            "{found}"
        );

        // Default `~/.claude` keeps CLAUDE_CONFIG_DIR unset in the suggested command.
        fs::write(default_dir.join("settings.json"), &partial).unwrap();
        let default_own = default_profile.dirs(&dirs);
        let default_found = claude_allow(&default_profile, &dirs, &default_own, false)
            .unwrap()
            .unwrap();
        let unset = if cfg!(windows) { "= $null;" } else { "env -u" };
        assert!(default_found.contains(unset), "{default_found}");

        // Complete allow rules produce no finding.
        let complete = serde_json::json!({"permissions": {"allow": rules}}).to_string();
        fs::write(work.join("settings.json"), &complete).unwrap();
        assert_eq!(
            claude_allow(&work_profile, &dirs, &own, false).unwrap(),
            None
        );
    }
}
