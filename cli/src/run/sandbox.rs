//! The sandbox of each agent, and the credentials that a sandboxed step does not get.

use super::agent::Agent;
use anyhow::{Result, bail};
use std::path::Path;
use std::process::Command;

/// Starts a known agent inside its own OS sandbox. Refuses an agent that has none on this
/// platform (Claude Code on native Windows) and a custom command, whose isolation sb cannot
/// tell. Sources checked 2026-12-06: https://code.claude.com/docs/en/sandboxing,
/// https://learn.chatgpt.com/codex/sandboxing, https://geminicli.com/docs/cli/sandbox/
pub fn with_sandbox(mut agent: Agent, domains: &[String], custom: bool) -> Result<Agent> {
    if custom {
        bail!(
            "--sandbox works with --agent claude, codex or gemini; a custom --agent-cmd provides its own isolation"
        );
    }
    match agent.name.as_str() {
        "claude" => {
            if cfg!(windows) {
                bail!(
                    "Claude Code has no sandbox on native Windows; run sb inside WSL2, use --agent codex or gemini, or leave out --sandbox"
                );
            }
            let settings = serde_json::json!({
                "sandbox": {
                    "enabled": true,
                    "failIfUnavailable": true,
                    "allowUnsandboxedCommands": false,
                    "network": { "allowedDomains": domains },
                }
            });
            agent.args.push("--settings".into());
            agent.args.push(settings.to_string());
        }
        "codex" => {
            let at = agent
                .args
                .iter()
                .position(|a| a == "exec")
                .map_or(0, |i| i + 1);
            agent.args.insert(at, "-c".into());
            agent.args.insert(
                at + 1,
                "sandbox_workspace_write.network_access=false".into(),
            );
        }
        // Gemini CLI picks sandbox-exec on macOS, otherwise Docker or Podman, and stops when
        // none is available.
        "gemini" => {
            if let Some(why) = gemini_sandbox_overridden(|name| std::env::var(name).ok()) {
                bail!(
                    "--sandbox: {why}, so Gemini CLI would run without its sandbox; unset it or leave out --sandbox"
                );
            }
            agent.args.insert(0, "--sandbox".into());
        }
        other => bail!("--sandbox does not know how to isolate {other}"),
    }
    Ok(agent)
}

thread_local! {
    pub(super) static SANDBOXED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While alive (`--sandbox`), agents on this thread are checked before each start, and the
/// acceptance command and sb's own Git steps run without credentials.
pub(super) struct SandboxScope;

impl SandboxScope {
    pub(super) fn enter(on: bool) -> Self {
        SANDBOXED.set(on);
        SandboxScope
    }
}

impl Drop for SandboxScope {
    fn drop(&mut self) {
        SANDBOXED.set(false);
    }
}

/// Why Gemini CLI would ignore `--sandbox`: its environment wins over the flag, so a false
/// `GEMINI_SANDBOX` or a set `SANDBOX` (which claims it already runs inside one) turns it off.
fn gemini_sandbox_overridden(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    if var("SANDBOX").is_some_and(|v| !v.is_empty()) {
        return Some("SANDBOX is set".into());
    }
    match var("GEMINI_SANDBOX").map(|v| v.trim().to_lowercase()) {
        Some(v) if matches!(v.as_str(), "0" | "false") => Some(format!("GEMINI_SANDBOX={v}")),
        _ => None,
    }
}

/// Why the Claude Code sandbox would not cover every command: project settings in the checkout
/// (which an agent can edit) may list `sandbox.excludedCommands`, which run outside it. A file
/// that cannot be read as JSON is refused as well.
fn claude_sandbox_exclusions(root: &Path) -> Option<String> {
    for name in ["settings.json", "settings.local.json"] {
        let path = root.join(".claude").join(name);
        let text = match crate::store::read_optional(&path) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(error) => return Some(format!("{error:#}")),
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return Some(format!("{} is not valid JSON", path.display()));
        };
        if value["sandbox"]["excludedCommands"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
        {
            return Some(format!("{} lists sandbox.excludedCommands", path.display()));
        }
    }
    None
}

/// Refuses `--sandbox` for Claude Code when [`claude_sandbox_exclusions`] finds a reason.
pub(super) fn refuse_sandbox_exclusions(agent: &str, root: &Path) -> Result<()> {
    if agent == "claude"
        && let Some(why) = claude_sandbox_exclusions(root)
    {
        bail!(
            "--sandbox: {why}, so some commands would run outside the Claude Code sandbox; remove them or run without --sandbox"
        );
    }
    Ok(())
}

/// Variables that hand out credentials or reach an agent holding them, as the documentation of each
/// tool names them. Sources for the registries and clouds, checked 2027-01-02:
/// - npm: https://docs.npmjs.com/using-private-packages-in-a-ci-cd-workflow/ and
///   https://docs.github.com/en/actions/tutorials/build-and-test-code/nodejs
/// - Cargo: https://doc.rust-lang.org/cargo/reference/config.html
/// - PyPI: https://twine.readthedocs.io/ and https://docs.astral.sh/uv/reference/environment/
/// - NuGet: https://learn.microsoft.com/en-us/nuget/consume-packages/consuming-packages-authenticated-feeds,
///   https://learn.microsoft.com/en-us/nuget/reference/cli-reference/cli-ref-environment-variables
///   and https://github.com/microsoft/artifacts-credprovider
/// - AWS: https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-envvars.html,
///   https://docs.aws.amazon.com/sdkref/latest/guide/environment-variables.html and
///   https://docs.aws.amazon.com/bedrock/latest/userguide/api-keys.html
/// - Azure: https://learn.microsoft.com/en-us/python/api/azure-identity/azure.identity.environmentcredential,
///   https://learn.microsoft.com/en-us/azure/storage/blobs/authorize-data-operations-cli and
///   https://learn.microsoft.com/en-us/azure/devops/cli/log-in-via-pat
/// - Google: https://docs.cloud.google.com/sdk/docs/authenticate and
///   https://docs.cloud.google.com/docs/authentication/application-default-credentials
const CREDENTIAL_VARS: &[&str] = &[
    "SSH_AUTH_SOCK",
    "SSH_ASKPASS",
    "GIT_ASKPASS",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "NPM_TOKEN",
    "NODE_AUTH_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "TWINE_PASSWORD",
    "UV_PUBLISH_TOKEN",
    "UV_PUBLISH_PASSWORD",
    "NUGET_API_KEY",
    "VSS_NUGET_EXTERNAL_FEED_ENDPOINTS",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AZURE_CLIENT_SECRET",
    "AZURE_CLIENT_CERTIFICATE_PATH",
    "AZURE_CLIENT_CERTIFICATE_PASSWORD",
    "AZURE_STORAGE_KEY",
    "AZURE_STORAGE_CONNECTION_STRING",
    "AZURE_STORAGE_SAS_TOKEN",
    "AZURE_DEVOPS_EXT_PAT",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "CLOUDSDK_AUTH_ACCESS_TOKEN",
    "CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE",
];

/// Whether a variable belongs to a documented family whose name holds the name of a registry or
/// package source: `CARGO_REGISTRIES_<NAME>_TOKEN` and `NuGetPackageSourceCredentials_<name>`.
/// Case is ignored, as Windows does.
fn names_a_registry(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.strip_prefix("CARGO_REGISTRIES_")
        .and_then(|rest| rest.strip_suffix("_TOKEN"))
        .or_else(|| name.strip_prefix("NUGETPACKAGESOURCECREDENTIALS_"))
        .is_some_and(|registry| !registry.is_empty())
}

/// Takes the credentials out of the environment of `command`; `inherited` holds the names of the
/// variables it would get.
fn remove_credentials(command: &mut Command, inherited: impl Iterator<Item = std::ffi::OsString>) {
    for name in CREDENTIAL_VARS {
        command.env_remove(name);
    }
    for name in inherited.filter(|name| name.to_str().is_some_and(names_a_registry)) {
        command.env_remove(name);
    }
}

/// Under `--sandbox`: removes credential variables, empties the credential helper list, stops
/// prompts and limits Git to local (`file`) transports, so neither a hook nor the acceptance
/// command can push or fetch with the owner's identity.
pub(super) fn without_credentials(command: &mut Command) {
    if !SANDBOXED.get() {
        return;
    }
    remove_credentials(command, std::env::vars_os().map(|(name, _)| name));
    let count = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|n| n.trim().parse::<u32>().ok())
        .unwrap_or(0);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_COUNT", (count + 1).to_string())
        .env(format!("GIT_CONFIG_KEY_{count}"), "credential.helper")
        .env(format!("GIT_CONFIG_VALUE_{count}"), "")
        .env(
            "GIT_CONFIG_PARAMETERS",
            without_helpers(std::env::var_os("GIT_CONFIG_PARAMETERS")),
        );
}

/// Git reads GIT_CONFIG_PARAMETERS (what `git -c` sets) after the GIT_CONFIG_COUNT entries, so
/// a credential helper in it would survive a reset made only there: the reset goes last here too.
fn without_helpers(parameters: Option<std::ffi::OsString>) -> std::ffi::OsString {
    let mut parameters = parameters.unwrap_or_default();
    if !parameters.is_empty() {
        parameters.push(" ");
    }
    parameters.push("'credential.helper='");
    parameters
}

#[cfg(test)]
mod tests {
    use super::super::agent::{Agent, execute};
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn bare(name: &str, args: &[&str]) -> Agent {
        Agent {
            name: name.into(),
            program: PathBuf::from(name),
            args: args.iter().map(|a| a.to_string()).collect(),
            model: None,
            effort: None,
        }
    }

    #[test]
    fn sandbox_flags_follow_each_agent() {
        let codex = with_sandbox(bare("codex", &["exec", "-m", "x", "-"]), &[], false).unwrap();
        assert_eq!(
            codex.args,
            [
                "exec",
                "-c",
                "sandbox_workspace_write.network_access=false",
                "-m",
                "x",
                "-"
            ]
        );
        let gemini = with_sandbox(bare("gemini", &["-p", "go"]), &[], false).unwrap();
        assert_eq!(gemini.args, ["--sandbox", "-p", "go"]);
        assert!(with_sandbox(bare("tool", &[]), &[], true).is_err());
        let claude = with_sandbox(bare("claude", &["-p"]), &["crates.io".into()], false);
        if cfg!(windows) {
            assert!(claude.unwrap_err().to_string().contains("native Windows"));
        } else {
            let args = claude.unwrap().args;
            assert_eq!(args[1], "--settings");
            let settings: serde_json::Value = serde_json::from_str(&args[2]).unwrap();
            assert_eq!(settings["sandbox"]["enabled"], true);
            assert_eq!(settings["sandbox"]["failIfUnavailable"], true);
            assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
            assert_eq!(
                settings["sandbox"]["network"]["allowedDomains"],
                serde_json::json!(["crates.io"])
            );
        }
    }

    #[test]
    fn sandbox_overrides_are_refused() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(gemini_sandbox_overridden(env(&[])).is_none());
        assert!(gemini_sandbox_overridden(env(&[("GEMINI_SANDBOX", "docker")])).is_none());
        assert!(gemini_sandbox_overridden(env(&[("GEMINI_SANDBOX", " False ")])).is_some());
        assert!(gemini_sandbox_overridden(env(&[("GEMINI_SANDBOX", "0")])).is_some());
        assert!(gemini_sandbox_overridden(env(&[("SANDBOX", "x")])).is_some());

        let root = crate::temp::folder("run", "sandbox");
        let settings = root.join(".claude");
        std::fs::create_dir_all(&settings).unwrap();
        assert!(claude_sandbox_exclusions(&root).is_none());
        std::fs::write(
            settings.join("settings.json"),
            r#"{"sandbox":{"excludedCommands":[]}}"#,
        )
        .unwrap();
        assert!(claude_sandbox_exclusions(&root).is_none());
        std::fs::write(
            settings.join("settings.local.json"),
            r#"{"sandbox":{"excludedCommands":["cargo"]}}"#,
        )
        .unwrap();
        assert!(
            claude_sandbox_exclusions(&root)
                .unwrap()
                .contains("excludedCommands")
        );
        std::fs::write(settings.join("settings.local.json"), "{").unwrap();
        assert!(
            claude_sandbox_exclusions(&root)
                .unwrap()
                .contains("not valid JSON")
        );
        {
            let _scope = SandboxScope::enter(true);
            let agent = bare("claude", &[]);
            let error = execute(&agent, &root, "", Duration::from_secs(5))
                .err()
                .unwrap();
            assert!(
                error
                    .to_string()
                    .contains("outside the Claude Code sandbox"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_helper_from_git_parameters_does_not_survive_the_sandbox() {
        let helpers = |parameters: std::ffi::OsString| {
            let out = Command::new("git")
                .args(["config", "--get-all", "credential.helper"])
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "")
                .env("GIT_CONFIG_PARAMETERS", parameters)
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        let given = std::ffi::OsString::from("'credential.helper=from-parameters'");
        assert!(helpers(given.clone()).contains("from-parameters"));
        // An empty value clears every helper read before it, so it must be the last one.
        let reset = helpers(without_helpers(Some(given)));
        assert_eq!(reset.lines().last(), Some(""), "{reset:?}");
        assert_eq!(helpers(without_helpers(None)).lines().last(), Some(""));
    }

    #[test]
    fn sandboxed_steps_run_without_credentials() {
        let envs = |command: &Command| -> Vec<(String, Option<String>)> {
            command
                .get_envs()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.map(|v| v.to_string_lossy().into_owned()),
                    )
                })
                .collect()
        };
        let mut plain = Command::new("git");
        without_credentials(&mut plain);
        assert!(envs(&plain).is_empty(), "nothing changes without --sandbox");
        {
            let _scope = SandboxScope::enter(true);
            let mut command = Command::new("git");
            without_credentials(&mut command);
            let set = envs(&command);
            for name in CREDENTIAL_VARS {
                assert!(set.contains(&(name.to_string(), None)), "{name} removed");
            }
            assert!(set.contains(&("GIT_ALLOW_PROTOCOL".into(), Some("file".into()))));
            assert!(set.contains(&("GIT_TERMINAL_PROMPT".into(), Some("0".into()))));
            assert!(set.iter().any(|(k, v)| k.starts_with("GIT_CONFIG_KEY_")
                && v.as_deref() == Some("credential.helper")));
        }
        let mut after = Command::new("git");
        without_credentials(&mut after);
        assert!(envs(&after).is_empty(), "the scope ends with the run");
    }

    #[test]
    fn registry_and_cloud_credentials_are_removed_and_other_variables_stay() {
        let removed = [
            "NPM_TOKEN",
            "CARGO_REGISTRY_TOKEN",
            "TWINE_PASSWORD",
            "NUGET_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "AZURE_CLIENT_SECRET",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "CARGO_REGISTRIES_MY_CORP_TOKEN",
            "NuGetPackageSourceCredentials_Corp",
        ];
        let kept = [
            "PATH",
            "CARGO_HOME",
            "CARGO_REGISTRIES_MY_CORP_INDEX",
            "CARGO_REGISTRIES_TOKEN",
            "NuGetPackageSourceCredentials_",
            "AWS_REGION",
            "MY_TOKEN",
        ];
        let mut command = Command::new("git");
        for name in removed.iter().chain(&kept) {
            command.env(name, "value");
        }
        remove_credentials(
            &mut command,
            removed.iter().chain(&kept).map(std::ffi::OsString::from),
        );
        let value = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value)
        };
        for name in removed {
            assert_eq!(value(name), None, "{name} removed");
        }
        for name in kept {
            assert!(value(name).is_some(), "{name} kept");
        }
    }
}
