use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// An `sb` program with the home and every client variable of `Dirs::from_env` in `profile`, so
/// that it cannot read or repair a client registration of the person running the tests.
pub fn isolated(program: impl AsRef<OsStr>, profile: &Path) -> Command {
    let mut command = Command::new(program);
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
    ] {
        command.env(name, profile);
    }
    command.env("SB_COLOR", "never");
    command
}
