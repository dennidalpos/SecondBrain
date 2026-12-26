//! Sober colors for text printed to a terminal. Commands build plain text; only the binary's
//! output step colors it, so MCP answers, files, pipes and tests never contain escape codes.
//!
//! Colors are on when the stream is a terminal, `NO_COLOR` is not set and `TERM` is not
//! `dumb`. `SB_COLOR=always` or `SB_COLOR=never` overrides that, also for clap's help and
//! parse errors. JSON, exports, completion scripts and texts to save are never colored
//! ([`Cmd::machine_readable`](crate::cli::Cmd::machine_readable)).
//!
//! Stored text can come from an agent, so a stream that is a terminal gets its control
//! characters in a visible form ([`clean`]), whatever the color settings say. Text is always
//! cleaned before it is painted: afterwards the codes of sb itself would be shown too.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::io::{IsTerminal, Write};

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

/// `text` with the characters that can act on a terminal in a visible form: C0 and DEL as
/// `\x1b`, C1 as `\u{9b}`, and the bidirectional overrides and isolates, which reorder a line,
/// as `\u{202e}`. Newline, tab and the carriage return of a CRLF line end stay; a carriage
/// return elsewhere would overwrite its line, so it is shown as `\x0d`.
pub fn clean(text: &str) -> Cow<'_, str> {
    let acts = |c: char| {
        c.is_control() && c != '\n' && c != '\t'
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if !text.contains(acts) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !acts(c) || (c == '\r' && chars.peek() == Some(&'\n')) {
            out.push(c);
        } else if c.is_ascii() {
            out.push_str(&format!("\\x{:02x}", u32::from(c)));
        } else {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        }
    }
    Cow::Owned(out)
}

/// `text` as a stream gets it: cleaned for a terminal, unchanged for a pipe or a file.
pub fn shown(text: &str, terminal: bool) -> Cow<'_, str> {
    if terminal {
        clean(text)
    } else {
        Cow::Borrowed(text)
    }
}

/// [`shown`], then colored with `painter` when `color` is on.
pub fn finish(
    text: &str,
    terminal: bool,
    color: bool,
    painter: fn(&str) -> String,
) -> Cow<'_, str> {
    let text = shown(text, terminal);
    if color {
        Cow::Owned(painter(&text))
    } else {
        text
    }
}

/// Writes `text` to standard error as it is, cleaned when that is a terminal. For messages
/// that can quote stored text or file names. A closed standard error loses the message only.
pub fn eprint(text: &str) {
    let mut stderr = std::io::stderr();
    let text = shown(text, stderr.is_terminal());
    let _ = stderr.write_all(text.as_bytes());
}

/// A writer that cleans what it passes on when `terminal` is set. Each write must hold whole
/// characters, as those of `write!` do.
pub struct Shown<W> {
    pub inner: W,
    pub terminal: bool,
}

impl<W: Write> Write for Shown<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.terminal {
            let text = String::from_utf8_lossy(buf);
            self.inner.write_all(clean(&text).as_bytes())?;
        } else {
            self.inner.write_all(buf)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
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
    fn cleaning_shows_every_character_that_can_act_on_a_terminal() {
        for (raw, visible) in [
            ("\x1b[2J", "\\x1b[2J"),
            ("\x1b]52;c;eA==\x07", "\\x1b]52;c;eA==\\x07"),
            ("a\0b\x08\x0b\x0c", "a\\x00b\\x08\\x0b\\x0c"),
            ("\x7f", "\\x7f"),
            (
                "\u{80}\u{9b}31m\u{9d}\u{9f}",
                "\\u{80}\\u{9b}31m\\u{9d}\\u{9f}",
            ),
            ("a\u{202e}b\u{2066}", "a\\u{202e}b\\u{2066}"),
            ("safe\rfake", "safe\\x0dfake"),
            ("end\r", "end\\x0d"),
            ("a\r\r\nb\r\n", "a\\x0d\r\nb\r\n"),
        ] {
            assert_eq!(clean(raw), visible);
        }
        let acting = ('\0'..='\u{9f}')
            .filter(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            .chain('\u{202a}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}');
        for c in acting {
            let shown = clean(&c.to_string()).into_owned();
            assert!(shown.starts_with('\\') && shown.is_ascii(), "{c:?}");
            assert!(!shown.contains(char::is_control), "{c:?}");
        }
    }

    #[test]
    fn cleaning_leaves_ordinary_text_alone() {
        for text in [
            "",
            "one\n\ttwo\n",
            "C:\\x1b\\dir",
            "perché · 日本語 · עברית\u{200f} · می\u{200c}خواهم",
            "👩\u{200d}💻 ❤\u{fe0f} 🇮🇹",
            "\u{a0}\u{ad}",
        ] {
            assert!(matches!(clean(text), Cow::Borrowed(same) if same == text));
        }
        assert_eq!(clean("one\r\ntwo\r\n"), "one\r\ntwo\r\n");
    }

    #[test]
    fn text_is_cleaned_for_a_terminal_only_and_before_it_is_painted() {
        let raw = "T\x1b[2J\n#1 ready\r\n";
        assert_eq!(finish(raw, false, false, paint), raw);
        assert_eq!(finish(raw, false, true, paint), paint(raw));
        // The colors do not matter to the filter.
        assert_eq!(finish(raw, true, false, paint), "T\\x1b[2J\n#1 ready\r\n");
        assert_eq!(
            finish(raw, true, true, paint),
            format!("{BOLD}T\\x1b[2J{RESET}\n#1 {GREEN}ready{RESET}\r\n")
        );
        assert_eq!(
            finish("sb: \x07", true, true, error),
            format!("{RED}{BOLD}sb: \\x07{RESET}")
        );
    }

    #[test]
    fn a_writer_cleans_only_for_a_terminal() {
        for (terminal, expected) in [(true, "é \\x1b[2J\n"), (false, "é \x1b[2J\n")] {
            let mut out = Shown {
                inner: Vec::new(),
                terminal,
            };
            let stored = "\x1b[2J";
            writeln!(out, "é {stored}").unwrap();
            assert_eq!(String::from_utf8(out.inner).unwrap(), expected);
        }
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
