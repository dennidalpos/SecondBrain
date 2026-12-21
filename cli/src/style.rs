//! Sober colors for text printed to a terminal. Commands build plain text; only the binary's
//! output step colors it, so MCP answers, files, pipes and tests never contain escape codes.
//!
//! Colors are on when the stream is a terminal, `NO_COLOR` is not set and `TERM` is not
//! `dumb`. `SB_COLOR=always` or `SB_COLOR=never` overrides that, also for clap's help and
//! parse errors.

use std::ffi::OsStr;
use std::io::IsTerminal;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const CYAN: &str = "\x1b[36m";

/// Section titles the start screen, menus, `sb commands` and `sb doctor` print on a line of
/// their own.
const HEADINGS: &[&str] = &[
    "Areas",
    "Commands",
    "Common options",
    "Parameters",
    "Subcommands",
    "Status",
    "Alignment (local)",
    "Set up",
    "Work",
    "Rules and skills",
    "Publish and connect",
    "Help",
];

/// Whether text written to standard output (or standard error) should be colored.
pub fn enabled(stderr: bool) -> bool {
    let terminal = if stderr {
        std::io::stderr().is_terminal()
    } else {
        std::io::stdout().is_terminal()
    };
    wanted(
        std::env::var("SB_COLOR").ok().as_deref(),
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var("TERM").ok().as_deref(),
        terminal,
    ) && enable_virtual_terminal(stderr)
}

/// The rule behind [`enabled`], from the values of `SB_COLOR`, `NO_COLOR` and `TERM` and
/// whether the stream is a terminal.
fn wanted(
    sb_color: Option<&str>,
    no_color: Option<&OsStr>,
    term: Option<&str>,
    terminal: bool,
) -> bool {
    match sb_color {
        Some("always") => true,
        Some("never") => false,
        _ => terminal && no_color.is_none_or(OsStr::is_empty) && term != Some("dumb"),
    }
}

/// The color choice for clap's own help and parse errors: `SB_COLOR` when it is `always` or
/// `never`, otherwise `None`, so clap keeps its own detection (terminal, `NO_COLOR`).
pub fn clap_color() -> Option<clap::ColorChoice> {
    clap_choice(std::env::var("SB_COLOR").ok().as_deref())
}

fn clap_choice(sb_color: Option<&str>) -> Option<clap::ColorChoice> {
    match sb_color {
        Some("always") => Some(clap::ColorChoice::Always),
        Some("never") => Some(clap::ColorChoice::Never),
        _ => None,
    }
}

/// Colors plain command output line by line.
pub fn paint(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let (body, end) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        out.push_str(&paint_line(body, index == 0));
        out.push_str(end);
    }
    out
}

/// An error line for standard error.
pub fn error(text: &str) -> String {
    format!("{RED}{BOLD}{text}{RESET}")
}

fn paint_line(line: &str, first: bool) -> String {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return line.to_string();
    }
    if HEADINGS.contains(&line)
        || line.starts_with("Tasks: ")
        || (first && !line.starts_with(' ') && !line.starts_with('#'))
    {
        return format!("{BOLD}{line}{RESET}");
    }
    if let Some(rest) = line.strip_prefix("Next: ") {
        return format!("{BOLD}Next:{RESET} {rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("Example: ") {
        let indent = &line[..line.len() - trimmed.len()];
        return format!("{indent}{CYAN}Example:{RESET} {rest}");
    }
    let mut line = line.to_string();
    for (word, color) in [
        ("Action needed", YELLOW),
        ("Repaired", GREEN),
        ("No problems found", GREEN),
        ("needs input", YELLOW),
        ("waits for", RED),
        ("blocked", RED),
        ("in progress", CYAN),
        ("ready", GREEN),
    ] {
        line = color_word(&line, word, color);
    }
    line
}

/// Colors whole-word occurrences of `word` (not inside a longer word).
fn color_word(line: &str, word: &str, color: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(word) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + word.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '-');
        out.push_str(&rest[..at]);
        if boundary(before) && boundary(after) {
            out.push_str(&format!("{color}{word}{RESET}"));
        } else {
            out.push_str(word);
        }
        rest = &rest[at + word.len()..];
    }
    out.push_str(rest);
    out
}

/// Windows consoles show escape codes only with virtual terminal processing on.
#[cfg(windows)]
fn enable_virtual_terminal(stderr: bool) -> bool {
    use std::os::windows::io::AsRawHandle;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
    }
    let handle = if stderr {
        std::io::stderr().as_raw_handle()
    } else {
        std::io::stdout().as_raw_handle()
    };
    let mut mode = 0;
    // SAFETY: the handle belongs to this process's standard stream and `mode` is a valid
    // pointer for the duration of the call.
    unsafe {
        if GetConsoleMode(handle, &mut mode) == 0 {
            // Not a console (a pipe or a terminal emulator that passes codes through).
            return std::env::var("SB_COLOR").is_ok_and(|v| v == "always");
        }
        mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn enable_virtual_terminal(_stderr: bool) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paints_headings_states_and_examples_only_as_whole_words() {
        let text = "SecondBrain 1.0.0\n\nCommands\n#1  todo  Ship · needs input\nalready done\n  Example: sb init\nNext: sb init\n";
        let painted = paint(text);
        assert!(painted.starts_with(&format!("{BOLD}SecondBrain 1.0.0{RESET}\n")));
        assert!(painted.contains(&format!("{BOLD}Commands{RESET}")));
        assert!(painted.contains(&format!("{YELLOW}needs input{RESET}")));
        assert!(painted.contains("already done"));
        assert!(!painted.contains(&format!("al{GREEN}ready")));
        assert!(painted.contains(&format!("  {CYAN}Example:{RESET} sb init")));
        assert!(painted.contains(&format!("{BOLD}Next:{RESET} sb init")));
        let plain: String = painted
            .replace(RESET, "")
            .replace(BOLD, "")
            .replace(YELLOW, "")
            .replace(CYAN, "")
            .replace(GREEN, "")
            .replace(RED, "");
        assert_eq!(plain, text);
    }

    #[test]
    fn keeps_line_ends_and_colors_only_the_first_line_as_a_title() {
        assert_eq!(paint(""), "");
        assert_eq!(paint("\n  \n"), "\n  \n");
        assert_eq!(paint("one\ntwo"), format!("{BOLD}one{RESET}\ntwo"));
        // A Markdown heading or an indented line is no title, even when it comes first.
        assert_eq!(paint("# Notes\n"), "# Notes\n");
        assert_eq!(paint("  one\n"), "  one\n");
        assert_eq!(
            paint("x\nTasks: 2 open\n"),
            format!("{BOLD}x{RESET}\n{BOLD}Tasks: 2 open{RESET}\n")
        );
    }

    #[test]
    fn colors_every_occurrence_but_not_inside_longer_words() {
        assert_eq!(
            color_word("ready, ready", "ready", GREEN),
            format!("{GREEN}ready{RESET}, {GREEN}ready{RESET}")
        );
        for line in ["already", "readying", "ready-made", "not-ready", "none"] {
            assert_eq!(color_word(line, "ready", GREEN), line);
        }
        assert_eq!(
            paint_line("#7 blocked, waits for #3", false),
            format!("#7 {RED}blocked{RESET}, {RED}waits for{RESET} #3")
        );
    }

    #[test]
    fn an_error_line_is_bold_red_and_reset() {
        assert_eq!(error("sb: no"), format!("{RED}{BOLD}sb: no{RESET}"));
    }

    #[test]
    fn colors_need_a_terminal_that_allows_them_unless_sb_color_decides() {
        let no_color = Some(OsStr::new("1"));
        assert!(wanted(None, None, None, true));
        assert!(wanted(None, None, Some("xterm-256color"), true));
        assert!(!wanted(None, None, None, false));
        assert!(!wanted(None, no_color, None, true));
        // An empty NO_COLOR counts as not set.
        assert!(wanted(None, Some(OsStr::new("")), None, true));
        assert!(!wanted(None, None, Some("dumb"), true));

        assert!(wanted(Some("always"), no_color, Some("dumb"), false));
        assert!(!wanted(Some("never"), None, None, true));
        // Any other value leaves the decision to the terminal.
        for other in ["", "auto", "ALWAYS"] {
            assert!(wanted(Some(other), None, None, true));
            assert!(!wanted(Some(other), None, None, false));
        }
    }

    #[test]
    fn clap_follows_only_always_and_never() {
        assert_eq!(clap_choice(Some("always")), Some(clap::ColorChoice::Always));
        assert_eq!(clap_choice(Some("never")), Some(clap::ColorChoice::Never));
        for other in [None, Some(""), Some("auto")] {
            assert_eq!(clap_choice(other), None);
        }
    }
}
