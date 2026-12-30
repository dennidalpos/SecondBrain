use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// An `sb` program with the home and every client variable of `Dirs::from_env` in `profile`, so
/// that it cannot read or repair a client registration of the person running the tests.
///
/// Nor can it start their `claude`, which writes their account into whatever profile it is
/// given: it finds the stand-in of `search_path` first, and it does not get the variables of a
/// Claude session that runs the tests, some of which name the account.
pub fn isolated(program: impl AsRef<OsStr>, profile: &Path) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("CLAUDE") || upper.starts_with("ANTHROPIC_") {
            command.env_remove(name);
        }
    }
    for name in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_DESKTOP_CONFIG_DIR",
        "CODEX_HOME",
        "COPILOT_HOME",
        "DEVIN_CONFIG_HOME",
        "GEMINI_CLI_HOME",
        "ANTIGRAVITY_CONFIG_DIR",
    ] {
        command.env(name, profile);
    }
    command.env("SB_COLOR", "never");
    command.env("PATH", search_path([]));
    command
}

/// The PATH of an `isolated` program: the folders `first`, then `no_claude`, then the PATH of the
/// tests. A test that sets PATH itself builds it here.
///
/// `no_claude` holds a `claude` that fails. The files are part of the repository, because a
/// program that a test writes and runs can be busy on Unix. Where `claude` there is not
/// executable, starting it fails, which `sb` takes the same way.
pub fn search_path(first: impl IntoIterator<Item = PathBuf>) -> OsString {
    let stand_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profile/no_claude");
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(
        first
            .into_iter()
            .chain([stand_in])
            .chain(std::env::split_paths(&path)),
    )
    .unwrap()
}
