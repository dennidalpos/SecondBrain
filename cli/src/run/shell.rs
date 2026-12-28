//! Finds the programs an acceptance command runs, the way the system shell reads it: `sh` on
//! Unix, `cmd.exe` on Windows. This is not a full shell parser. Where it meets something it
//! does not follow, it stops and says so, and never guesses a program.

use regex::Regex;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::str::Chars;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Dialect {
    Sh,
    Cmd,
}

impl Dialect {
    /// The shell that runs acceptance commands on this system.
    pub(super) const SYSTEM: Self = if cfg!(windows) { Self::Cmd } else { Self::Sh };
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Reading {
    pub programs: Vec<Found>,
    /// Part of the command was not read: it can run programs that are not listed.
    pub partial: bool,
    /// cmd only: where a batch file without `call` can stand, or where `call` does not help, for
    /// [`with_call`]. Also words that `programs` does not list, and words that may be an argument.
    starts: Vec<Start>,
    /// Why it reports success whatever its programs do; None when it can fail.
    always_passes: Option<Passes>,
}

/// Why a command reports success whatever its programs do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Passes {
    /// A single `&` drops their result, as in `tool &`, or cmd ignores them, as in `rem x & tool`.
    Dropped,
    /// Only `echo`, or `rem` in cmd, runs after a failure, as in `tool || echo failed`.
    Echoed,
    /// sh only: nothing but `echo` runs behind the last `;` or `&`, as in `tool; echo done`.
    Followed,
}

#[derive(Debug, PartialEq)]
pub(super) struct Found {
    /// The program as written, without quotes.
    pub word: String,
    /// The folder it is started in, relative to the checkout; None when it is not known.
    pub dir: Option<PathBuf>,
    /// cmd only: the start of the word up to a `/` where the program can end, as in
    /// `C:\bin\tool.exe/x`. The rest is then an argument.
    pub before: Option<String>,
}

/// A word that cmd can start, and that has no `call` before it or one that does not help.
#[derive(Clone, Debug, PartialEq)]
struct Start {
    /// The word as written, without quotes unless it holds a variable.
    word: String,
    /// The name of its file stands in quotes, at least a part of it.
    quoted: bool,
    /// The names of files that it can stand for.
    names: Vec<String>,
    /// The folders it can be started in, relative to the checkout; empty when they are too many.
    folders: Vec<PathBuf>,
    /// Where the word starts in the command, in bytes, with its quote.
    at: usize,
    role: Role,
    /// Set when cmd runs its own command here and no file, see [`own_command`]: the file that has to
    /// exist for cmd to look for a program after all. Empty when none does.
    own: Option<String>,
}

impl Start {
    /// Something that is too deep to be read.
    fn deep(text: &str, at: usize) -> Self {
        Self {
            word: text.to_string(),
            quoted: false,
            names: Vec::new(),
            folders: Vec::new(),
            at,
            role: Role::Deep,
            own: None,
        }
    }
}

/// Whether `call` can be added before a [`Start`], or why not.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// It is the program, and `at` is its place.
    Program,
    /// It stands behind an `if` or `for`.
    Block,
    /// An argument follows its name at once, as in `check/x`: cmd then loses the exit code of a
    /// batch file even with `call`, so it is also reported behind one.
    Joined,
    /// It stands behind a `call` that shows its own help and starts nothing: see [`asks_for_help`].
    Help,
    /// It stands behind a `call`, or behind a variable there that can be empty, and starts with `@`
    /// or `(`: cmd then starts nothing and reports success.
    Skipped,
    /// Another `cmd` that stays open (`/k`) and so never hands on the exit code of what it runs.
    Open,
    /// Another `cmd` starts it, whose quotes are not followed here.
    Nested,
    /// All that stands in quotes behind `cmd /c`: a name only when there is such a file.
    Whole,
    /// It may be the program or not.
    Unclear,
    /// It lies in too many other commands to be read.
    Deep,
    /// It stands among more than [`MOST_WORDS`] words that can each be the program.
    Crowded,
}

/// How much of a command of cmd is understood. It only goes down the list.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// What is read goes to `programs`.
    Listed,
    /// Something came that is not followed for `programs`. Only [`with_call`] needs the rest.
    Unlisted,
    /// Behind an `if` or a `for`.
    Block,
}

impl Mode {
    /// The mode after something that is not followed for `programs`.
    fn unlisted(self) -> Self {
        match self {
            Self::Block => Self::Block,
            _ => Self::Unlisted,
        }
    }
}

/// What parts words of cmd in the place of a command.
fn separates(c: char) -> bool {
    matches!(c, ',' | ';' | '=' | '\u{180e}') || c != '\n' && c.is_whitespace()
}

/// The position of the first character of `raw` outside quotes that `wanted` accepts.
fn unquoted(raw: &str, wanted: impl Fn(char) -> bool) -> Option<usize> {
    let mut quoted = false;
    raw.char_indices()
        .find(|&(_, c)| {
            quoted ^= c == '"';
            !quoted && wanted(c)
        })
        .map(|(at, _)| at)
}

/// Whether `rest`, which follows a closing quote of cmd, starts with the stream of a redirection, as
/// in `"check"2>&1`. Behind any other character the digit belongs to the word.
fn starts_with_stream(rest: &str) -> bool {
    let mut chars = rest.chars();
    chars.next().is_some_and(|c| c.is_ascii_digit()) && matches!(chars.next(), Some('<' | '>'))
}

/// Whether a redirection comes next in `rest`, which follows a closing quote of cmd.
fn is_redirected(rest: &str) -> bool {
    let rest = rest.trim_start_matches(separates);
    rest.starts_with(['<', '>']) || starts_with_stream(rest)
}

/// Commands built into `sh`. The ones that run another command are not here, because a task
/// must not grant them: see `UNRESTRICTED` in the parent module.
const SH_BUILTINS: &[&str] = &[
    ":", "[", "alias", "bg", "break", "cd", "continue", "declare", "echo", "exit", "export",
    "false", "fg", "getopts", "hash", "jobs", "kill", "let", "local", "popd", "printf", "pushd",
    "pwd", "read", "readonly", "return", "set", "shift", "shopt", "test", "times", "trap", "true",
    "type", "typeset", "ulimit", "umask", "unalias", "unset", "wait",
];

/// Commands built into `cmd.exe`.
const CMD_BUILTINS: &[&str] = &[
    "assoc", "break", "cd", "chdir", "cls", "color", "copy", "date", "del", "dir", "echo",
    "endlocal", "erase", "exit", "ftype", "goto", "md", "mkdir", "mklink", "move", "path", "pause",
    "popd", "prompt", "pushd", "rd", "ren", "rename", "rmdir", "set", "setlocal", "shift", "title",
    "type", "ver", "verify", "vol",
];

/// The other commands of `cmd.exe`, without `if` and `for`. `kind` does not take each of them for one,
/// or not with an argument right behind it.
const CMD_OTHERS: &[&str] = &["call", "rem", "start", "time", "dpath", "keys"];

/// How many words of a command are looked up as batch files. A lookup goes through the folders of
/// the PATH.
const MOST_WORDS: usize = 256;

/// How the files end that cmd starts as programs.
const ENDINGS: [&str; 4] = [".exe", ".cmd", ".bat", ".com"];

#[derive(Debug, PartialEq)]
enum Token {
    Word {
        text: String,
        /// Some of it was quoted or escaped, so it is no keyword.
        quoted: bool,
        /// It holds a variable, whose value is not known here.
        variable: bool,
    },
    /// `&&`, `||`, `|`, `;` and `&`: a command follows.
    Next {
        /// `&&`: only when the one before succeeded.
        and: bool,
    },
    Open,
    Close,
    /// The next word is the file or stream of a redirection.
    Redirect,
    /// Not read any further.
    Unknown,
}

/// The text that is left. Unlike a `Peekable`, it knows its length without counting.
struct Text<'a>(Chars<'a>);

impl Iterator for Text<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        self.0.next()
    }
}

impl Text<'_> {
    fn peek(&self) -> Option<char> {
        self.0.clone().next()
    }

    fn next_if(&mut self, wanted: impl FnOnce(char) -> bool) -> Option<char> {
        self.peek().filter(|&c| wanted(c)).and_then(|_| self.next())
    }
}

struct Lexer<'a> {
    chars: Text<'a>,
    dialect: Dialect,
    /// How many bytes were left at the start of the last token.
    left: usize,
}

impl Lexer<'_> {
    /// How many bytes are left.
    fn remaining(&self) -> usize {
        self.chars.0.as_str().len()
    }

    fn eat(&mut self, wanted: char) -> bool {
        self.chars.next_if(|c| c == wanted).is_some()
    }

    fn operator(&mut self, first: char) -> Token {
        match first {
            '&' if self.dialect == Dialect::Sh && self.chars.peek() == Some('>') => {
                self.chars.next();
                self.redirection('>')
            }
            '&' => Token::Next { and: self.eat('&') },
            '|' => {
                let _ = self.eat('|') || (self.dialect == Dialect::Sh && self.eat('&'));
                Token::Next { and: false }
            }
            '(' => Token::Open,
            ')' => Token::Close,
            '<' | '>' => self.redirection(first),
            _ => Token::Next { and: false },
        }
    }

    fn redirection(&mut self, first: char) -> Token {
        if self.dialect == Dialect::Sh {
            // `<(…)` and `>(…)` run a command; a here-document needs more lines.
            if self.chars.peek() == Some('(') {
                return Token::Unknown;
            }
            if first == '<' && self.eat('<') {
                return if self.eat('<') {
                    Token::Redirect
                } else {
                    Token::Unknown
                };
            }
        }
        let _ = self.eat('>') || self.eat('&') || self.eat('|');
        Token::Redirect
    }

    /// The next token; None at the end. With `separators` all that [`separates`] parts words, not
    /// only a space and a tab.
    fn next(&mut self, separators: bool) -> Option<Token> {
        let is_blank = |c| matches!(c, ' ' | '\t') || separators && separates(c);
        while let Some(c) = self.chars.peek()
            && is_blank(c)
        {
            self.chars.next();
        }
        self.left = self.remaining();
        let first = self.chars.peek()?;
        let operators: &[char] = match self.dialect {
            Dialect::Sh => &['&', '|', ';', '\n', '(', ')', '<', '>'],
            Dialect::Cmd => &['&', '|', '\n', '(', ')', '<', '>'],
        };
        if operators.contains(&first) {
            self.chars.next();
            return Some(self.operator(first));
        }
        if self.dialect == Dialect::Sh && first == '#' {
            return None;
        }
        let (mut text, mut quoted, mut variable) = (String::new(), false, false);
        while let Some(c) = self.chars.peek() {
            if is_blank(c) || operators.contains(&c) {
                break;
            }
            self.chars.next();
            let read = match (self.dialect, c) {
                (Dialect::Sh, '\\') => {
                    quoted = true;
                    text.extend(self.chars.next());
                    true
                }
                (Dialect::Sh, '\'') => {
                    quoted = true;
                    self.until('\'', &mut text)
                }
                (Dialect::Sh, '"') => {
                    quoted = true;
                    self.sh_double_quotes(&mut text, &mut variable)
                }
                (Dialect::Sh, '$' | '`') => {
                    variable = true;
                    // Kept, so that `A$B=c` does not look like an assignment.
                    text.push(c);
                    // `$'…'` has escapes of its own.
                    c == '$' && !matches!(self.chars.peek(), Some('\'' | '"')) && self.sh_variable()
                }
                (Dialect::Cmd, '"') => {
                    quoted = true;
                    let read = self.until('"', &mut text);
                    variable |= text.contains('%');
                    if starts_with_stream(self.chars.0.as_str()) {
                        break;
                    }
                    read
                }
                (Dialect::Cmd, '^') => {
                    quoted = true;
                    text.extend(self.chars.next());
                    true
                }
                (Dialect::Cmd, '%') => {
                    variable = true;
                    text.push(c);
                    true
                }
                _ => {
                    text.push(c);
                    true
                }
            };
            if !read {
                return Some(Token::Unknown);
            }
        }
        // `2>` and `0<` name the stream of the redirection that follows.
        let stream = !quoted && !variable && text.chars().all(|c| c.is_ascii_digit());
        if stream && let Some(c) = self.chars.next_if(|c| matches!(c, '<' | '>')) {
            return Some(self.redirection(c));
        }
        Some(Token::Word {
            text,
            quoted,
            variable,
        })
    }

    /// Reads up to the closing `quote`; false when it is missing.
    fn until(&mut self, quote: char, text: &mut String) -> bool {
        for c in self.chars.by_ref() {
            if c == quote {
                return true;
            }
            text.push(c);
        }
        false
    }

    fn sh_double_quotes(&mut self, text: &mut String, variable: &mut bool) -> bool {
        while let Some(c) = self.chars.next() {
            match c {
                '"' => return true,
                '\\' => match self.chars.next() {
                    Some(c @ ('"' | '\\' | '$' | '`')) => text.push(c),
                    Some(c) => text.extend(['\\', c]),
                    None => return false,
                },
                '`' => return false,
                '$' => {
                    *variable = true;
                    text.push('$');
                    if !self.sh_variable() {
                        return false;
                    }
                }
                c => text.push(c),
            }
        }
        false
    }

    /// After a `$`: false for `$(…)`, which runs a command, and for a `${…}` that can hold one.
    fn sh_variable(&mut self) -> bool {
        match self.chars.peek() {
            Some('(') => false,
            Some('{') => {
                self.chars
                    .by_ref()
                    .find(|c| matches!(c, '}' | '$' | '`' | '"' | '\''))
                    == Some('}')
            }
            _ => true,
        }
    }

    /// A word of the condition of an `if` or the head of a `for`, in lower case and with its
    /// quotes. Parentheses are text there, as in `if (%1)==()`.
    fn operand(&mut self) -> Option<String> {
        let (mut text, mut quoted) = (String::new(), false);
        while let Some(c) = self.chars.peek() {
            let blank = !quoted && separates(c);
            if blank && text.is_empty() {
                self.chars.next();
                continue;
            }
            if blank || !quoted && matches!(c, '&' | '|' | '<' | '>' | '\n') {
                break;
            }
            self.chars.next();
            match c {
                '^' if !quoted => text.extend(self.chars.next()),
                _ => text.push(c),
            }
            quoted ^= c == '"';
        }
        (!text.is_empty() && !quoted).then(|| text.to_ascii_lowercase())
    }

    /// Reads the condition after an `if`, up to its command; None when it has another form.
    fn condition(&mut self) -> Option<()> {
        let mut word = self.operand()?;
        for option in ["/i", "not"] {
            if word == option {
                word = self.operand()?;
            }
        }
        if !["exist", "errorlevel", "defined", "cmdextversion"].contains(&word.as_str()) {
            while self.chars.next_if(|c| c != '=' && separates(c)).is_some() {}
            let compared = if self.eat('=') {
                self.eat('=')
            } else {
                let word = self.operand()?;
                ["equ", "neq", "lss", "leq", "gtr", "geq"].contains(&word.as_str())
            };
            if !compared {
                return None;
            }
        }
        self.operand().map(drop)
    }

    /// Reads the head of a loop after `for`, up to its command, and gives the command that a
    /// `for /f` runs to get its text; None when the head has another form.
    fn loop_head(&mut self) -> Option<Option<String>> {
        let (mut runs, mut mark) = (false, '\'');
        loop {
            let word = self.operand()?;
            match word.as_str() {
                "in" => break,
                "/f" => runs = true,
                _ if word.contains("usebackq") => mark = '`',
                _ => {}
            }
        }
        while self.chars.next_if(separates).is_some() {}
        if !self.eat('(') {
            return None;
        }
        let (mut set, mut quoted) = (String::new(), false);
        loop {
            match self.chars.next()? {
                ')' if !quoted => break,
                '^' if !quoted => set.extend(self.chars.next()),
                c => {
                    quoted ^= c == '"';
                    set.push(c);
                }
            }
        }
        let inner = set.trim().strip_prefix(mark).filter(|_| runs);
        let inner = inner.map(|text| text.strip_suffix(mark).unwrap_or(text).to_string());
        (self.operand()? == "do").then_some(inner)
    }
}

/// The `if` or `for` of cmd that `rest` starts with, in lower case, and what follows it.
fn block(rest: &str) -> Option<(String, &str)> {
    let rest = rest.trim_start_matches(|c| c == '@' || separates(c));
    let end = |c: char| separates(c) || "\n()&|<>".contains(c);
    let (word, after) = rest.split_at(rest.find(end).unwrap_or(rest.len()));
    let word = word.replace('^', "");
    let word = word.to_ascii_lowercase();
    matches!(word.as_str(), "if" | "for").then_some((word, after))
}

/// The command that another cmd gets with `/c`, `/r` or `/k`.
struct Inner {
    /// Where it starts, in bytes. Only right without a `^`.
    at: usize,
    text: String,
    /// The switch is `/k`.
    open: bool,
    /// The program in it can get `call` where it is found.
    certain: bool,
    /// The text in the only quotes, which can also be one name.
    whole: Option<String>,
}

/// Whether `name` starts another `cmd`. A variable right before it, as in `%DIR%cmd`, can hold the
/// folder.
fn is_cmd(name: &str) -> bool {
    let name = name.trim_start_matches('@').to_ascii_lowercase();
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let behind = name
        .rsplit_once('%')
        .filter(|_| name.matches('%').count().is_multiple_of(2))
        .map(|(_, rest)| rest);
    let named = |base: &str| matches!(base, "cmd" | "cmd.exe");
    base == "%comspec%" || named(base) || behind.is_some_and(named)
}

/// Where the name in the word `raw` ends: at the first separator outside quotes and, when `raw`
/// has `variables`, outside these.
fn name_end(raw: &str, variables: bool) -> usize {
    let (mut quoted, mut variable) = (false, false);
    let end = raw.char_indices().find(|&(_, c)| {
        quoted ^= c == '"';
        variable ^= variables && c == '%';
        !quoted && !variable && separates(c)
    });
    end.map_or(raw.len(), |(at, _)| at)
}

/// Where to look for the switch in `raw`, when that word starts another `cmd`.
fn cmd_arguments(raw: &str) -> Option<usize> {
    let variables = raw.matches('%').count().is_multiple_of(2);
    let named = |name: &str| is_cmd(&name.replace(['"', '^'], ""));
    let mut start = 0;
    loop {
        let rest = raw[start..].trim_start_matches(|c| c == '@' || separates(c));
        start = raw.len() - rest.len();
        let word = &rest[..name_end(rest, variables)];
        // cmd also takes `"cmd /k x"` for it, but no other program.
        let quoted = word
            .get(..4)
            .filter(|name| name.eq_ignore_ascii_case("\"cmd"));
        if quoted.is_some() && word[4..].starts_with([' ', '\t']) {
            return Some(start);
        }
        if named(word) {
            return Some(start + word.len());
        }
        let slash = unquoted(word, |c| c == '/').filter(|&slash| named(&word[..slash]));
        if let Some(slash) = slash {
            return Some(start + slash);
        }
        // `%A%;cmd` starts `cmd` when the variable is empty.
        let empty = without_variables(word).trim_matches('"').is_empty();
        if word.is_empty() || !empty {
            return None;
        }
        start += word.len();
    }
}

/// What stands before an argument in the word `raw` of cmd: see [`Found::before`]. A path
/// that only has `/`, such as `C:/bin/tool`, is one name.
fn before_argument(raw: &str) -> Option<String> {
    let raw = raw.trim_start_matches('@');
    let (mut quoted, mut path) = (false, true);
    for (at, c) in raw.char_indices() {
        quoted ^= c == '"';
        path &= !matches!(c, '"' | '\\' | '^');
        if quoted || c != '/' {
            continue;
        }
        let name = &raw[..at];
        // The first `/` of a path is its start, or follows the drive.
        path &= name.contains('/') || name.is_empty() || at == 2 && name.ends_with(':');
        if !path || ends_as_program(name) {
            return Some(name.replace(['"', '^'], ""));
        }
    }
    None
}

/// Whether `name` ends as the file of a program that cmd starts.
pub(super) fn ends_as_program(name: &str) -> bool {
    let ending = name.len().checked_sub(4).and_then(|at| name.get(at..));
    ending.is_some_and(|end| ENDINGS.iter().any(|known| end.eq_ignore_ascii_case(known)))
}

/// The arguments of a command.
struct Line {
    /// Without `^`.
    text: String,
    /// `text` with blanks for its redirections, so that a `/` in the name of their file is not
    /// taken for the start of an argument.
    arguments: String,
    /// How long they are as written.
    end: usize,
}

/// `rest` up to the end of its command. In a group it ends at the parenthesis.
fn command_line(rest: &str, group: bool) -> Line {
    let (mut text, mut arguments) = (String::new(), String::new());
    let (mut quoted, mut last) = (false, ' ');
    let mut chars = rest.chars();
    let end = loop {
        let end = rest.len() - chars.as_str().len();
        let Some(c) = chars.next() else {
            break end;
        };
        match c {
            '^' if !quoted => {
                let next = chars.next();
                text.extend(next);
                arguments.extend(next);
            }
            '\n' | '|' if !quoted => break end,
            // `2>&1` goes on.
            '&' if !quoted && !matches!(last, '<' | '>') => break end,
            ')' if !quoted && group => break end,
            '<' | '>' if !quoted => {
                text.push(c);
                let Some(length) = target_length(chars.as_str()) else {
                    arguments.push(c);
                    last = c;
                    continue;
                };
                let (target, after) = chars.as_str().split_at(length);
                text.push_str(target);
                arguments.push_str(&" ".repeat(1 + length));
                chars = after.chars();
                // An `&` behind the file ends the command, as in `>nul&check`.
                last = ' ';
                continue;
            }
            _ => {
                quoted ^= c == '"';
                text.push(c);
                arguments.push(c);
            }
        }
        last = c;
    };
    Line {
        text,
        arguments,
        end,
    }
}

/// How long the file of a redirection is, with what stands before it; None for a stream such as
/// `&1`, and where its end is not certain.
fn target_length(rest: &str) -> Option<usize> {
    let name = rest.strip_prefix('>').unwrap_or(rest);
    let name = name.trim_start_matches(separates);
    let end = unquoted(name, |c| separates(c) || "\n&|<>^%()".contains(c));
    let end = end.unwrap_or(name.len());
    let certain = end > 0
        && !name[end..].starts_with(['^', '%', '(', ')'])
        && !name[..end].contains('%')
        && name[..end].matches('"').count().is_multiple_of(2);
    certain.then_some(rest.len() - name.len() + end)
}

/// Whether `call` with the arguments `line` shows its help and starts nothing: they hold a `/?`
/// outside quotes, also in a word or with a separator between the two. A `/` right behind another
/// one belongs to that one, so `//?` is an argument like others.
fn asks_for_help(line: &str) -> bool {
    let mut quoted = false;
    let mut chars = Text(line.chars());
    while let Some(c) = chars.next() {
        quoted ^= c == '"';
        if quoted || c != '/' {
            continue;
        }
        while chars.next_if(separates).is_some() {}
        if chars.next_if(|c| matches!(c, '?' | '/')) == Some('?') {
            return true;
        }
    }
    false
}

/// The name in the word `raw` behind a `call` when an argument follows it at once, as in
/// `check/x`. `check;a/x` ends at the separator.
fn joined_name(raw: &str) -> Option<String> {
    let raw = without_variables(raw);
    let raw = raw.trim_start_matches(|c| c == '@' || separates(c));
    let end = unquoted(raw, |c| c == '/' || separates(c))?;
    let name = raw[..end].replace('^', "");
    // `date/t` is the command of cmd, `"date"/t` a file, and `title.x.cmd/1` can be one too.
    let kind = kind(&name, false, Dialect::Cmd);
    let file = name.contains('"')
        || matches!(kind, Kind::Program | Kind::Unknown)
        || own_command(&name, false).is_some_and(|own| !own.is_empty());
    (file && raw[end..].starts_with('/')).then_some(name)
}

/// Where the name of the file can end in the target `raw` of a redirection, which follows the text
/// `before`: at a separator, or behind the digit of a stream. A `^` makes the next separator a part of
/// the name. Behind a `%` without a second one the name can end at each of them.
fn target_ends(before: &str, raw: &str) -> Vec<usize> {
    if before.trim_end().ends_with('&') && raw.starts_with(|c: char| c.is_ascii_digit()) {
        return vec![1];
    }
    // Separators before the name do not count.
    let start = raw.len() - raw.trim_start_matches(separates).len();
    let raw = &raw[start..];
    let lone = !raw.matches('%').count().is_multiple_of(2);
    let (mut quoted, mut variable, mut escaped) = (false, false, false);
    let ends = raw.char_indices().filter(|&(_, c)| {
        let literal = escaped;
        escaped = c == '^' && !quoted && !literal;
        if literal {
            return false;
        }
        quoted ^= c == '"';
        variable ^= !lone && c == '%';
        !quoted && !variable && separates(c)
    });
    let most = if lone { usize::MAX } else { 1 };
    ends.map(|(at, _)| start + at).take(most).collect()
}

/// Whether the words `rest` behind the target of a redirection hold a `call` that starts nothing, and
/// whether they end in one, so that what follows decides. With `calling` one stands before them.
fn calls_nothing(mut rest: &str, calling: bool) -> (bool, bool) {
    let mut calls = calling;
    loop {
        rest = rest.trim_start_matches(separates);
        if rest.is_empty() {
            return (false, calls);
        }
        let (word, after) = rest.split_at(unquoted(rest, separates).unwrap_or(rest.len()));
        // cmd takes a `@` behind a redirection for a part of the name.
        let name = without_variables(word);
        let name = name.strip_prefix('^').unwrap_or(&name);
        if name.starts_with(['@', '(']) {
            return (calls, false);
        }
        match left_over(word).as_str() {
            "" => {}
            "call" => calls = true,
            _ => return (false, false),
        }
        rest = after;
    }
}

/// Whether `text`, the last command of a line of cmd, is a `call` that can only show its help and so
/// always fails: a `rem` with a `/?` behind it. Nobody meant to run that, unlike `call check /?`.
fn is_failing_help(text: &str) -> bool {
    if text.contains(['^', '%', '"', '(', ')', '\n']) {
        return false;
    }
    // The `/?` has to stand before a redirection.
    let head = text.split(['<', '>']).next().unwrap_or_default();
    let mut words = head.trim_start_matches(['@', ' ', '\t']);
    let mut called = false;
    while let Some((name, rest)) = words.split_once([' ', '\t'])
        && name.eq_ignore_ascii_case("call")
    {
        (words, called) = (rest.trim_start_matches([' ', '\t']), true);
    }
    let name = words.split(separates).next().unwrap_or_default();
    called && (name.eq_ignore_ascii_case("rem") || is_remark(name, true)) && asks_for_help(words)
}

/// What its arguments let a cmd run.
fn inner_command(line: &Line) -> Option<Inner> {
    let (line, arguments) = (&line.text, &line.arguments);
    // cmd looks for the switch anywhere, also in `cmd x /c` and `cmd/ccheck`.
    let switch = arguments.match_indices('/').find_map(|(at, _)| {
        let letter = arguments[at + 1..].chars().next()?.to_ascii_lowercase();
        matches!(letter, 'c' | 'r' | 'k').then_some((at, letter))
    });
    let (switch, letter) = switch?;
    let text = line[switch + 2..].trim_start_matches(separates);
    let at = line.len() - text.len();
    let open = letter == 'k';
    let Some(quoted) = text.strip_prefix('"') else {
        let mut text = text.to_string();
        // The quote of `"cmd /c check"2>&1` closes before the redirection.
        if let Some(last) = arguments[at..].rfind('"')
            && line[..switch].matches('"').count() % 2 == 1
            && is_redirected(&text[last + 1..])
        {
            text.replace_range(last..=last, " ");
        }
        return Some(Inner {
            at,
            text,
            open,
            certain: !line[..switch].contains(['<', '>', '"']),
            whole: None,
        });
    };
    // cmd drops the first and the last quote, but keeps two that hold the name of a file. Those
    // of a redirection do not count.
    let mut text = quoted.to_string();
    let mut whole = None;
    if let Some(last) = arguments[at + 1..].rfind('"') {
        whole = Some(text[..last].to_string()).filter(|name| !name.contains('"'));
        // The digit of `"x check"2>&1` is no part of the name either.
        let blank = starts_with_stream(&text[last + 1..]);
        text.replace_range(last..=last, if blank { " " } else { "" });
    }
    Some(Inner {
        at,
        text,
        open,
        certain: false,
        whole,
    })
}

/// `raw` without its variables.
fn without_variables(raw: &str) -> String {
    let (mut name, mut rest) = (String::new(), raw);
    while let Some((before, after)) = rest.split_once('%')
        && let Some((_, after)) = after.split_once('%')
    {
        name.push_str(before);
        rest = after;
    }
    name + rest
}

/// What a command of cmd means for the result of the line.
#[derive(PartialEq)]
enum Outcome {
    /// It cannot fail: only a `call` or `@` so far.
    Passes,
    /// Cannot fail either: a `rem` with a separator or nothing behind it.
    Comment,
    /// Cannot fail either, but `echo /?` does.
    Echo,
    /// Cannot fail either: see [`is_remark`].
    Remark,
    /// An `exit` ends the line, so what follows does not decide.
    Exits,
    Other,
}

/// Whether `word`, without quotes, is a `rem` with its comment right behind it, as in `rem/x`. Unlike
/// `rem x` it ends with its command, so another one can follow. Its files are not looked up: a name
/// that ends as a program, as `rem.x.cmd` or `call rem/x.cmd`, is taken for one.
fn is_remark(word: &str, called: bool) -> bool {
    let start = word.get(..3);
    if !start.is_some_and(|start| start.eq_ignore_ascii_case("rem")) {
        return false;
    }
    let rest = &word[3..];
    let mut parts = rest.split(|c| c == '/' || separates(c));
    let file = (called || rest.starts_with(['.', '\\'])) && parts.any(ends_as_program);
    rest.starts_with(['.', ':', '\\', '/', '+', '[', ']']) && !file
}

/// The [`Outcome`] of the command that starts with the word `raw`, `text` without its quotes, and
/// that has a `call` before it or not.
fn outcome(text: &str, raw: &str, called: bool) -> Outcome {
    let word = text.trim_start_matches(|c| c == '@' || separates(c));
    // In quotes, the name of a command of cmd can be a file. In `echo."x"` and `rem/"x"` only the
    // argument is quoted.
    if let Some((head, _)) = raw.split_once('"') {
        let name = head.replace('^', "").to_ascii_lowercase();
        let name = name.trim_start_matches(|c| c == '@' || separates(c));
        if !is_glued(name, "echo") && !is_remark(name, false) {
            return Outcome::Other;
        }
    }
    let lower = word.to_ascii_lowercase();
    match kind(word, false, Dialect::Cmd) {
        _ if word.is_empty() => Outcome::Passes,
        Kind::Prefix => Outcome::Passes,
        Kind::Comment => Outcome::Comment,
        _ if is_remark(word, called) => Outcome::Remark,
        Kind::Builtin if lower.starts_with("echo") => Outcome::Echo,
        Kind::Builtin if lower.starts_with("exit") => Outcome::Exits,
        _ => Outcome::Other,
    }
}

/// Whether a `rem` of cmd with `rest` behind it can show its help: its first argument holds a `/?`, or a
/// variable that can. Only then does cmd read on behind it.
fn remark_helps(rest: &str) -> bool {
    let (mut word, mut quoted) = (String::new(), false);
    let mut chars = rest.trim_start_matches(separates).chars();
    while let Some(c) = chars.next() {
        if c == '^' && !quoted {
            word.extend(chars.next());
            continue;
        }
        if !quoted && (separates(c) || "\n&|<>".contains(c)) {
            break;
        }
        quoted ^= c == '"';
        word.push(c);
    }
    word.contains('%') || asks_for_help(&word)
}

/// Whether a command that can fail stands behind an operator in `rest`, which cmd ignores.
fn ignores_command(rest: &str) -> bool {
    let mut lexer = Lexer {
        chars: Text(rest.chars()),
        dialect: Dialect::Cmd,
        left: 0,
    };
    let (mut start, mut target) = (false, false);
    while let Some(token) = lexer.next(true) {
        let raw = &rest[rest.len() - lexer.left..rest.len() - lexer.remaining()];
        match token {
            Token::Next { .. } => (start, target) = (true, false),
            Token::Redirect => target = true,
            Token::Word { .. } if target => target = false,
            Token::Word { text, .. } if start => match outcome(&text, raw, false) {
                Outcome::Passes => {}
                Outcome::Other | Outcome::Exits => return true,
                Outcome::Comment | Outcome::Echo | Outcome::Remark => start = false,
            },
            Token::Unknown => return start,
            _ => {}
        }
    }
    false
}

/// Whether a command ends with `|| echo …`, as far as it was read. What stands in a group, or behind
/// an `if` or `for`, does not count.
#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Other,
    /// `||` came, or `&&` behind `|| echo …`: only another `echo` makes it one. For the lists of
    /// `ends_in_echo` also a `;` or `&`.
    Open,
    /// Nothing but `echo` stands behind the last `||`.
    Echo,
    /// The same, but it is not certain that this `echo` runs, so what follows another `||` can run.
    Unsure,
    /// Another `||` came behind [`Self::Echo`]: what follows never runs.
    Skipped,
}

impl Ending {
    /// The ending behind the operator `raw`, which follows a whole command.
    fn after(self, raw: &str, can_fail: bool, dialect: Dialect) -> Self {
        match (raw, self) {
            ("||", Self::Echo | Self::Skipped) | ("|", Self::Skipped) => Self::Skipped,
            // For cmd `a || b && c` is `a || (b && c)`, for sh it is `(a || b) && c`.
            ("&&", Self::Skipped) if dialect == Dialect::Cmd => Self::Skipped,
            ("&&", Self::Echo | Self::Unsure | Self::Skipped) => Self::Open,
            // The list before it succeeds, but what follows decides.
            (";", Self::Echo | Self::Skipped) => Self::Echo,
            (";", Self::Open) => Self::Open,
            ("||", _) if can_fail => Self::Open,
            _ => Self::Other,
        }
    }
}

/// Whether the failure of a program can still decide the result of a line of cmd that a single `&`
/// seems to drop. It follows the commands since that `&`, one for each open group, and answers no
/// where it is not sure.
#[derive(Clone, Copy)]
struct Chain {
    /// All that stands before the last `||` can fail, so what follows it can run.
    reached: bool,
    /// Something before the last `&&` can fail.
    earlier: bool,
    /// So can the last command.
    last: bool,
    /// The answer, once a `@` holds the rest: a later `&` then drops nothing before that `@`.
    held: Option<bool>,
}

impl Chain {
    const NEW: Self = Self {
        reached: true,
        earlier: false,
        last: false,
        held: None,
    };

    fn can_fail(self) -> bool {
        self.held
            .unwrap_or(self.reached && (self.earlier || self.last))
    }

    /// The chain behind the operator `raw`.
    fn after(self, raw: &str) -> Self {
        let next = Self {
            last: false,
            ..self
        };
        match raw {
            "&&" => Self {
                earlier: self.earlier || self.last,
                ..next
            },
            "||" => Self {
                reached: self.reached && (self.earlier || self.last),
                earlier: false,
                ..next
            },
            // Only the last command of a pipe decides.
            "|" => next,
            _ => Self {
                held: self.held,
                ..Self::NEW
            },
        }
    }

    /// The chain behind a `@` at the start of a command: `b && @a & echo x` is
    /// `b && (a & echo x)`, so a failure of `b` decides.
    fn hold(self) -> Self {
        let held = match (self.reached, self.earlier) {
            // Nothing from this `@` on runs after a failure.
            (false, _) => Some(false),
            (true, true) => Some(true),
            (true, false) => None,
        };
        Self {
            held: self.held.or(held),
            ..self
        }
    }
}

/// Whether the target `raw` of a redirection, which follows the text `before`, lets no command fail:
/// a standard stream, or the null device.
fn is_safe_target(before: &str, raw: &str, dialect: Dialect) -> bool {
    match dialect {
        _ if before.ends_with('&') => matches!(raw, "1" | "2"),
        Dialect::Sh => raw == "/dev/null",
        Dialect::Cmd => raw.eq_ignore_ascii_case("nul"),
    }
}

/// Where in `line` of cmd a `@` can first hold the rest, so that a failure before it decides: behind
/// `&&` or `|`, also a variable that can hold it. The length of `line` when there is none. [`Chain`] is
/// not enough to refuse a line that was accepted, because it answers no in doubt.
fn first_hold(line: &str) -> usize {
    let (mut behind, mut last) = (false, ' ');
    let hold = line.char_indices().find(|&(_, c)| {
        match c {
            '|' => behind = true,
            '&' if !matches!(last, '<' | '>') => behind = last == '&',
            _ => {}
        }
        last = c;
        behind && matches!(c, '@' | '%')
    });
    hold.map_or(line.len(), |(at, _)| at)
}

/// Whether an expansion in the word `raw` of `sh` can end the shell: `$[1/0]`, or a `${…}` other than
/// the plain ones, such as `${A/x/y}`, which `dash` does not know.
fn expansion_can_end(raw: &str) -> bool {
    static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
        let name = "(?:[A-Za-z_][A-Za-z0-9_]*|[0-9]+)";
        Regex::new(&format!(
            "^(?:[?#@*$!-]|#?{name}|{name}(?::?[-+]|[#%])[^}}]*)\\}}"
        ))
        .unwrap()
    });
    raw.contains("$[") || !raw.split("${").skip(1).all(|rest| PLAIN.is_match(rest))
}

/// Whether `text` can name an element of an array, as `A[1/0]`: `bash` ends when it cannot compute
/// the index.
fn is_indexed(text: &str) -> bool {
    let named = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.split('[')
        .rev()
        .skip(1)
        .any(|part| part.ends_with(named))
}

/// Whether `command` of `sh` ends with `|| echo …` outside groups, `if` and loops, so that it cannot
/// fail. With `lists` also whether it ends with `; echo …` or `& echo …` behind something that can
/// fail. The answer is no where a part is not read, and where a command before it can end the
/// shell.
fn ends_in_echo(command: &str, lists: bool) -> bool {
    // They end the shell, or do so in some shells when they fail, or change what a failure does.
    const ENDS: &[&str] = &[
        ".", ":", "break", "builtin", "continue", "declare", "eval", "exec", "exit", "export",
        "kill", "local", "readonly", "return", "set", "shift", "shopt", "source", "times", "trap",
        "typeset", "unset",
    ];
    // Another line can follow a comment. A `\` at the end belongs to the last word.
    if command.contains('\n') || lists && command.ends_with('\\') {
        return false;
    }
    let mut lexer = Lexer {
        chars: Text(command.chars()),
        dialect: Dialect::Sh,
        left: 0,
    };
    // `${A:?}` ends the shell when `A` is not set. The `?` of `$?` and `${?}` does not.
    let can_end = |raw: &str| {
        let mut names = raw.split("${").skip(1);
        names.any(|rest| {
            let name = rest.split('}').next().unwrap_or_default();
            name.strip_prefix('?').unwrap_or(name).contains('?')
        })
    };
    // Whether the next word names a command, nothing of the command came so far, and the next word
    // is the target of a redirection.
    let (mut start, mut empty, mut target) = (true, true, false);
    // A group, `if`, loop or `[[ … ]]` ended. Right behind the first three a keyword can follow, as in
    // `if (a) then exit; fi`.
    let (mut closed, mut ended) = (false, false);
    // Inside `[[ … ]]`, and behind `command`, where `A=1` is the name of a program.
    let (mut condition, mut by_command) = (false, false);
    // A variable names a program, and a word of the line could make it one of `ENDS`, as in
    // `A=exit; $A` or `$A exit 1` with an empty variable.
    let (mut by_variable, mut names_end) = (false, false);
    let (mut depth, mut can_fail, mut ending) = (0u32, false, Ending::Other);
    // Something since the last `||` that counts can make its `echo` fail, as a file that cannot be
    // written. What follows another `||` can then run.
    let mut risky = false;
    // The command is built into the shell, which can read its arguments as elements of an array.
    let mut builtin = false;
    while let Some(token) = lexer.next(false) {
        let at = command.len() - lexer.left;
        let raw = &command[at..command.len() - lexer.remaining()];
        if lists
            && ending != Ending::Skipped
            && let Token::Word { text, variable, .. } = &token
            && (*variable && expansion_can_end(raw) || (start || builtin) && is_indexed(text))
        {
            return false;
        }
        if ending != Ending::Skipped {
            risky |= raw.contains("${") || raw.contains("$[");
            risky |= target && !is_safe_target(command[..at].trim_end(), raw, Dialect::Sh);
        }
        // It never runs, so an `exit` here does not end the shell. `[[ x || exit ]]` is an error.
        let dead = ending == Ending::Skipped && !risky && !condition;
        // The arguments of the last `echo` do not matter.
        if matches!(token, Token::Word { .. }) && (start || ending != Ending::Echo) && !dead {
            let mut parts = raw.split(|c: char| !c.is_ascii_alphanumeric());
            names_end |= ENDS.contains(&raw) || parts.any(|part| ENDS.contains(&part));
        }
        let keyword = matches!(raw, "then" | "elif" | "else" | "do" | "fi" | "done" | "}");
        if std::mem::take(&mut ended) && keyword && depth > 0 {
            (start, closed) = (true, false);
        }
        match token {
            Token::Word { variable: true, .. } if can_end(raw) => return false,
            // `dash` does not know `[[`: it ends the command at `&&` and `||` and takes `<` and `>`
            // for redirections. So only what cannot fail in either shell is followed.
            Token::Word { variable, .. } if condition => {
                if empty && raw == "]]" || names_end {
                    return false;
                }
                by_variable |= variable;
                (empty, condition) = (false, raw != "]]");
                closed = !condition;
            }
            _ if condition => {
                if empty || !matches!(raw, "&&" | "||" | "<" | ">") {
                    return false;
                }
                // For `dash` a list as any other: `a || [[ b && c ]]` can run `c`.
                if raw == "&&" {
                    ending = Ending::Other;
                }
                empty = true;
            }
            Token::Word { .. } if target => target = false,
            Token::Unknown => return false,
            Token::Word { .. } if closed => return false,
            _ if target => return false,
            Token::Redirect => {
                // Behind a `;`, as below.
                if start && ending == Ending::Echo {
                    ending = Ending::Open;
                }
                (target, empty) = (true, false);
                // `dash` does not know `&>`: in `echo x &>log tool` it starts `tool`.
                start |= lists && ending == Ending::Echo && raw.starts_with("&>");
            }
            Token::Next { .. } if empty => return false,
            Token::Next { .. } => {
                let unsure = ending == Ending::Echo && risky;
                ending = ending.after(raw, depth == 0 && can_fail, Dialect::Sh);
                risky &= !(raw == "||" && ending == Ending::Open);
                match raw {
                    // The result so far is dropped: only the next list decides.
                    ";" | "&" if lists && depth == 0 && can_fail => {
                        risky = false;
                        // Behind `echo x;` nothing has to follow.
                        if ending != Ending::Echo {
                            ending = Ending::Open;
                        }
                    }
                    // What follows can run.
                    "||" if lists && unsure => ending = Ending::Other,
                    _ => {}
                }
                (start, empty, closed, by_command) = (true, true, false, false);
            }
            Token::Open if !empty => return false,
            Token::Open => (depth, ending) = (depth + 1, Ending::Other),
            Token::Close if depth == 0 => return false,
            Token::Close => (depth, empty, closed, ended) = (depth - 1, false, true, true),
            Token::Word { .. } if !start => {}
            Token::Word {
                text,
                quoted,
                variable,
            } => {
                let word = text.as_str();
                // What it is when only `echo` can still follow. Behind the `;` of `|| echo x;` it
                // depends on the next command.
                let open = match ending {
                    Ending::Echo => Ending::Open,
                    ending => ending,
                };
                empty = false;
                if ending != Ending::Skipped {
                    ending = Ending::Other;
                }
                let kind = kind(word, quoted, Dialect::Sh);
                builtin = !matches!(kind, Kind::Program) && word != "echo";
                match kind {
                    Kind::Prefix => {
                        if word != "!" {
                            ending = Ending::Other;
                        }
                        depth += u32::from(matches!(word, "{" | "if" | "while" | "until"));
                        empty = true;
                    }
                    Kind::Assignment => {
                        // Setting one of these can fail: some shells then do not run the command.
                        let name = word.split('=').next().unwrap_or_default();
                        let fixed = name.starts_with("BASH")
                            || matches!(name, "EUID" | "FUNCNAME" | "GROUPS" | "OPTIND")
                            || matches!(name, "PPID" | "SHELLOPTS" | "UID");
                        // `"A=1"` is the name of a program too.
                        if !fixed && !by_command && super::programs::is_assignment(raw) {
                            ending = open;
                        }
                        if lists && fixed && ending != Ending::Skipped {
                            return false;
                        }
                    }
                    _ if ENDS.contains(&word) && dead => start = false,
                    _ if ENDS.contains(&word) => return false,
                    Kind::Unknown => return false,
                    Kind::Condition => {
                        (condition, empty, start, can_fail) = (true, true, false, true)
                    }
                    _ if variable => (by_variable, start, can_fail) = (true, false, true),
                    _ if word == "command" => (by_command, ending) = (true, open),
                    // The command follows, also behind options.
                    _ if word == "time" || word.starts_with('-') => {}
                    Kind::Builtin if matches!(word, "for" | "select") => {
                        (depth, start, ending) = (depth + 1, false, Ending::Other);
                    }
                    Kind::Builtin if matches!(word, "}" | "fi" | "done") => {
                        if depth == 0 {
                            return false;
                        }
                        (depth, closed, ended) = (depth - 1, true, true);
                    }
                    Kind::Builtin if word == "echo" => {
                        start = false;
                        if open == Ending::Open {
                            ending = Ending::Echo;
                        }
                    }
                    _ => (start, can_fail) = (false, true),
                }
            }
        }
    }
    let echoed = ending == Ending::Echo || ending == Ending::Skipped && !empty;
    echoed && depth == 0 && !target && !condition && !(by_variable && names_end)
}

/// Whether `command` of `sh` ends with a single `&`, also behind a part that is not read here.
fn ends_in_background(command: &str) -> bool {
    let Some(rest) = command.trim_end().strip_suffix('&') else {
        return false;
    };
    let escapes = rest.len() - rest.trim_end_matches('\\').len();
    // With a `#` it can be a comment.
    escapes.is_multiple_of(2) && !rest.ends_with(['&', '|', '<', '>']) && !rest.contains('#')
}

/// The names that cmd can read in the word `raw`: all of it, and what stands before the first
/// separator or `/` outside quotes.
fn names(raw: &str) -> Vec<String> {
    let raw = raw.trim_start_matches(|c| c == '@' || separates(c));
    let ends = [unquoted(raw, separates), unquoted(raw, |c| c == '/')];
    let ends = ends.into_iter().flatten();
    std::iter::once(raw.len())
        .chain(ends)
        .map(|end| raw[..end].replace(['"', '^'], ""))
        .filter(|name| !name.is_empty())
        .map(|name| match name.as_str() {
            // The rest of `%A%.cmd`, which alone would be a name without an ending.
            _ if name.starts_with('.') && !name.contains(['/', '\\']) => format!("%{name}"),
            _ => name,
        })
        .collect()
}

/// Adds the folders of the checkout `root` that `cd name` can lead to from each of `from`: which
/// `cd` before it worked, or was undone by `popd`, is not known. Leaves none when they are too
/// many.
fn enter(folders: &mut Vec<PathBuf>, from: &[PathBuf], name: &str, root: Option<&Path>) {
    const MOST: usize = 64;
    let Some(root) = root.filter(|_| !folders.is_empty()) else {
        return;
    };
    for dir in from {
        let mut entered = PathBuf::new();
        for part in dir.join(name).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir if entered.file_name().is_some() => {
                    entered.pop();
                }
                part => entered.push(part),
            }
        }
        let path = root.join(&entered);
        let elsewhere = is_network(&path) && !path.starts_with(root);
        if elsewhere || folders.contains(&entered) || !path.is_dir() {
            continue;
        }
        if folders.len() == MOST {
            folders.clear();
            return;
        }
        folders.push(entered);
    }
}

/// Reads `command` as `dialect` does.
pub(super) fn read(command: &str, dialect: Dialect) -> Reading {
    read_from(command, dialect, None)
}

/// [`read`], which looks up in the checkout `root` where a `cd` can lead.
fn read_from(command: &str, dialect: Dialect, root: Option<&Path>) -> Reading {
    let start = PathBuf::new();
    let folders = vec![start.clone()];
    read_in(
        command,
        dialect,
        Some(start),
        folders,
        Mode::Listed,
        (0, root),
    )
}

/// [`read`] for a command that starts in the folder `dir`, or in one of `folders` when that is not
/// known, and that lies in `level` other commands of the checkout `root`.
fn read_in(
    command: &str,
    dialect: Dialect,
    mut dir: Option<PathBuf>,
    mut folders: Vec<PathBuf>,
    mut mode: Mode,
    (level, root): (u32, Option<&Path>),
) -> Reading {
    // Deeper ones are refused, so that a long line cannot exhaust the stack.
    const DEEPEST: u32 = 8;
    let cmd = dialect == Dialect::Cmd;
    let mut lexer = Lexer {
        chars: Text(command.chars()),
        dialect,
        left: 0,
    };
    let mut reading = Reading::default();
    // cmd only: this command was not understood, so each of its words can be the program.
    let mut unsure = false;
    // cmd only: the name of a command of cmd stood in quotes, so no program is listed any more.
    let mut hidden = false;
    // cmd only: a word came that is the program if the variables before it are empty, so the next
    // ones are arguments.
    let mut named = false;
    // cmd only: a `call` came, and since then only words that are nothing when their variables are
    // empty. The next word can be what it starts.
    let mut calling = false;
    // cmd only: the same behind a redirection whose file can end before a `call`, as in
    // `%A% >n^ul;call @check`.
    let mut doubted = false;
    // cmd only: up to where a `call` only shows its help, as the message of a failure.
    let mut told = 0;
    // cmd only: up to where the text was read as the command of another cmd, and as the arguments
    // of a `call`. Nothing is read twice for the same reason: each cmd in a cmd would double the
    // work.
    let (mut nested, mut helped) = (0, 0);
    // cmd only: that `call` only shows its help, which counts as a failure.
    let mut helps = false;
    // cmd only: up to where the text was read again for a word such as `call;check`.
    let mut parted = 0;
    // Up to where the head of a `for` was read in vain; another `for` before it has none either.
    let mut headless = 0;
    // Whether the next word names a command, is the target of a redirection, belongs to a
    // `cd`, or lies in `[[ … ]]`, where `&&` and `<` do not mean what they mean elsewhere.
    let (mut start, mut target, mut changing, mut condition) = (true, false, false, false);
    // The words belong to a `cd` whose folder was read: cmd takes `cd my folder` as one name.
    // The name so far, where it ends, and the folders from before.
    let mut changed: Option<(String, usize, Vec<PathBuf>)> = None;
    // A `cd` was read, which can fail: only behind `&&` is its folder the current one.
    let mut moved = false;
    // cmd only: whether the command so far has no redirection or parenthesis, and whether the rest of
    // its words are arguments, also when the variables before them are empty: see `x` in `%A% x exit`.
    let (mut plain, mut argument) = (true, false);
    let mut called = false;
    // cmd only: that `call` stood in quotes, so it is a file and what follows are its arguments.
    let mut quoted_call = false;
    let mut depth = 0u32;
    // The last token is a single `&`.
    let mut background = false;
    // cmd only: why the result of a command that can fail was dropped, whether none can since the
    // last single `&`, and whether an `exit` was read, which can end the line before them.
    let (mut dropped, mut passes, mut exits) = (None, true, false);
    // cmd only: how it ends, whether the last operator was `&&` behind something that can fail, and
    // whether a `@` followed that `&&`, also in a pipe. That `@` holds the rest of the line:
    // `a && @b || echo x` is `a && (b || echo x)`.
    let (mut ending, mut tied, mut held) = (Ending::Other, false, false);
    // cmd only: nothing since the last single `&` can fail. Unlike `passes` it takes `rem/x` for what
    // it is.
    let mut calm = true;
    // cmd only: an `echo."x"` or `rem/"x"` came since then. An `|| echo` behind it counts as well,
    // though that `echo` never runs.
    let mut quiet = false;
    // cmd only: something since the last `||` that counts can make its `echo` fail, as in
    // `ends_in_echo`, or a variable there can hold another command, or a `@` can hold the rest.
    let mut risky = false;
    // cmd only: a `:` or `)` made cmd ignore the rest of the line, nothing before it can fail, and why
    // the line then always reports success.
    let (mut ignored, mut idle, mut cut) = (false, false, None);
    // cmd only: where a `@` can first hold the rest, the first redirection, and the end of the last
    // variable. In doubt a line stays accepted.
    let hold = first_hold(command);
    let opens = command.find(['<', '>']).unwrap_or(command.len());
    let variables = command.rfind('%').map_or(0, |at| at + 1);
    let lines = command.contains('\n');
    // cmd only: the last operator, and whether a redirection came before the name of the command.
    // cmd takes a `@` behind one for a part of the name.
    let (mut operator, mut redirected) = ("", false);
    // cmd only: cmd may not find this command, as `>nul @echo x` or `echo)`, and there was one that
    // makes it uncertain whether a later `echo` runs, because in a pipe it ends the line. Less is
    // refused then, above all where a `@` came behind an `&&` or `|`.
    let (mut absent, mut doubt, mut marked) = (false, false, false);
    // cmd only: the last command is a `rem/x`, and whether it is one with a quote, as `rem/"x"`.
    let mut remark = None;
    // cmd only: whether a failure can decide in spite of `dropped`, also for the groups around this
    // one, whether that is certain, and whether the last token was an operator.
    let (mut chain, mut around, mut certain) = (Chain::NEW, Vec::new(), true);
    let mut fresh = true;
    // What the word right before the token was.
    let mut previous = Previous::Other;
    while let Some(token) = lexer.next(mode != Mode::Listed) {
        background = false;
        if condition {
            match token {
                Token::Unknown => {
                    reading.partial = true;
                    break;
                }
                Token::Word { text, .. } if text == "]]" => condition = false,
                _ => {}
            }
            continue;
        }
        let before = std::mem::replace(&mut previous, Previous::Other);
        let at = command.len() - lexer.left;
        let rest = &command[at..];
        // The token as written.
        let raw = &rest[..rest.len() - lexer.remaining()];
        let glued = !command[..at].ends_with([' ', '\t']);
        if cmd
            && start
            && !target
            && matches!(token, Token::Word { .. })
            && let Some((word, after)) = block(rest)
        {
            (mode, passes, ending) = (Mode::Block, false, Ending::Other);
            calm = false;
            lexer.chars = Text(after.chars());
            let head = if word == "if" {
                lexer.condition().map(|()| None)
            } else if at < headless {
                None
            } else {
                let head = lexer.loop_head();
                if head.is_none() {
                    headless = command.len() - lexer.remaining();
                }
                head
            };
            (called, calling, named, unsure) = (false, false, false, head.is_none());
            match head {
                None => lexer.chars = Text(after.chars()),
                Some(Some(inner)) if level < DEEPEST => {
                    let (dir, folders) = (dir.clone(), folders.clone());
                    let below = (level + 1, root);
                    let inner = read_in(&inner, dialect, dir, folders, mode, below);
                    reading.starts.extend(inner.starts);
                }
                Some(Some(inner)) => reading.starts.push(Start::deep(&inner, at)),
                Some(None) => {}
            }
            continue;
        }
        if cmd
            && mode == Mode::Listed
            && start
            && !target
            && !unsure
            && let Token::Word {
                text,
                quoted,
                variable: false,
            } = &token
            && (needs_separators(text, raw, *quoted)
                // In quotes, `call` or `cd` can be a file, so what follows is not certain.
                || starts_with_stream(&rest[raw.len()..])
                    && !matches!(kind(text, true, dialect), Kind::Program))
        {
            // Read again, now only for `starts`.
            lexer.chars = Text(rest.chars());
            mode = Mode::Unlisted;
            continue;
        }
        let dirs = || {
            dir.as_ref()
                .map_or_else(|| folders.clone(), |d| vec![d.clone()])
        };
        // A word that can be the program or not.
        let candidate = |raw: &str| {
            let names = names(raw);
            Start {
                word: names.first().cloned().unwrap_or_default(),
                // An argument right behind the name has quotes of its own, as in `check/"x"`.
                quoted: raw[..unquoted(raw, |c| c == '/').unwrap_or(raw.len())].contains('"'),
                names,
                folders: dirs(),
                at,
                role: match mode {
                    Mode::Block => Role::Block,
                    _ => Role::Unclear,
                },
                own: None,
            }
        };
        // The same for a word with variables, by what is left of it when they are empty. None when
        // that is nothing or a command of cmd.
        let without = |raw: &str| {
            let names = names(&without_variables(raw));
            // In quotes, the name of a command of cmd starts a file with this name.
            let builtin = !quotes_command(raw)
                && matches!(kind(names.first()?, true, dialect), Kind::Builtin);
            (!builtin).then(|| Start {
                // With its quotes: `call %A%echo` would start the command of cmd.
                word: raw.trim_start_matches('@').to_string(),
                names,
                ..candidate(raw)
            })
        };
        let word = matches!(token, Token::Word { .. } | Token::Unknown);
        let begins = cmd && (start || unsure) && !target && word;
        // Something that `call` starts, also behind `call %A%`.
        let behind = cmd && !target && (called && (start || unsure) || calling);
        // No word before it is the program or a `call` when the variables are empty.
        let free = !(unsure && named) && !calling;
        let is_argument = unsure && argument;
        plain &= !matches!(token, Token::Redirect | Token::Open | Token::Close);
        // Behind `call %A%` as well the program can still follow.
        if begins && !unsure || cmd && word && !target && !named {
            hidden |= quotes_command(raw);
            let left = left_over(raw);
            // A word that holds a `call` and its program, as in `%A% call;check/x`, is read again
            // with everything that parts words, only for `starts`.
            let apart = without_escapes(raw);
            if at >= parted && joins_call(&apart) && (mode == Mode::Listed || apart != raw) {
                // Without a program in it, as in `call;%A%`, the next words are read below.
                let end = match left.as_str() {
                    "call" => raw.len(),
                    _ => command_line(rest, depth > 0).end.max(raw.len()),
                };
                parted = at + end;
                // Also the later words lose their `^`, so that none of them starts another reading.
                let text = without_escapes(&rest[..end]);
                let (dir, folders) = (dir.clone(), folders.clone());
                // Another cmd in it can be read below as well, so fewer in each other are followed:
                // each one could double the work.
                let below = (level.max(DEEPEST - 2), root);
                let read = read_in(&text, dialect, dir, folders, Mode::Unlisted, below);
                reading
                    .starts
                    .extend(read.starts.into_iter().map(|start| Start {
                        at: at + start.at,
                        ..start
                    }));
            }
            named = !matches!(left.as_str(), "" | "call");
            calling = left == "call" || calling && left.is_empty();
            // `%A% if errorlevel 1 exit 1` can be an `if`, and so can `%A% errorlevel 1 exit 1`.
            argument |= named
                && plain
                && block(&without_variables(raw)).is_none()
                && !follows_if(&left, raw);
        }
        let outside = depth == 0 && mode != Mode::Block;
        let name = raw.trim_start_matches(separates);
        // cmd takes a `@` behind a redirection or `^` for a part of the name.
        let part = {
            let name = name.trim_start_matches(|c| !redirected && (c == '@' || separates(c)));
            begins && name.trim_start_matches('^').starts_with('@')
        };
        let mut result = match &token {
            Token::Word { text, .. } if begins => outcome(text, raw, called),
            // A missing closing quote. In a group it also hides the parenthesis.
            _ if begins && depth == 0 => outcome(&raw.replace(['"', '^'], ""), raw, called),
            _ if begins => Outcome::Other,
            _ => Outcome::Passes,
        };
        // `echo."x"` and `rem/"x"`, but not where cmd may look for a file, or where a variable that
        // follows can hold a command that runs.
        let mut quoted = raw.contains('"') && matches!(result, Outcome::Echo | Outcome::Remark);
        let varies = ending == Ending::Open && variables > at + raw.len();
        if quoted && (part || operator == "|" || hold < at || varies) {
            (result, quoted) = (Outcome::Other, false);
        }
        // From here on cmd reads nothing. Behind `&&`, `||` or a redirection it is a program instead.
        let skips = cmd
            && outside
            && start
            && !(unsure || called || target || redirected || ignored)
            && matches!(operator, "" | "&")
            && match token {
                Token::Close => ends_parenthesis(&rest[1..]),
                _ => {
                    word && raw
                        .trim_start_matches(|c| c == '@' || separates(c))
                        .starts_with(':')
                }
            };
        if skips {
            ignored = true;
            if !exits && !lines && hold >= at {
                (idle, cut) = (dropped.is_none(), dropped.and(Some(Passes::Dropped)));
            }
        }
        // It never runs, whatever it is.
        let dead = ending == Ending::Skipped && !(risky || lines || at < variables);
        risky |= raw.contains('%');
        if ending != Ending::Skipped {
            risky |= hold < at;
            risky |= target && word && !is_safe_target(command[..at].trim_end(), raw, dialect);
        }
        let ends = result == Outcome::Exits && !(called && quoted_call);
        exits |= ends && !(is_argument && hold == command.len()) && !dead;
        let mut can_fail = match result {
            Outcome::Passes | Outcome::Comment => false,
            // Each word can be one here, so the rest is not read again for it.
            Outcome::Echo if unsure => true,
            Outcome::Echo => {
                (passes || ending == Ending::Open)
                    && asks_for_help(&command_line(rest, depth > 0).arguments)
            }
            // Listed as a program, so it counts as one until a result was dropped before it.
            Outcome::Remark => dropped.is_none(),
            Outcome::Exits | Outcome::Other => true,
        };
        calm &= match result {
            Outcome::Remark => operator != "|",
            _ => !can_fail,
        };
        // The same for `echo."x"`.
        can_fail |= quoted && passes && dropped.is_none();
        quiet |= quoted;
        // All that stands before the last `||` can fail, so what follows it can run. In doubt the answer
        // is no.
        let fallible = certain && chain.reached;
        // `call` stays as its author wrote it, but does not help in each case.
        if begins && called && at >= helped {
            let line = command_line(rest, depth > 0);
            helped = at + line.end;
            helps = asks_for_help(&line.arguments);
            // `tool || call rem/?` fails after a failure of `tool`. For another cmd, or the one of a
            // `for /f`, what its command gives may not be the result of the line.
            let message = level == 0
                && outside
                && operator == "||"
                && fallible
                && rest[line.end..].trim().is_empty()
                && command[..at]
                    .rfind("||")
                    .is_some_and(|or| is_failing_help(&command[or + 2..]));
            if message {
                told = helped;
            } else if helps {
                reading.starts.push(Start {
                    role: Role::Help,
                    ..candidate(raw)
                });
            }
        }
        if word
            && behind
            && let Some(name) = joined_name(raw)
        {
            reading.starts.push(Start {
                names: names(&name),
                role: Role::Joined,
                ..candidate(raw)
            });
        }
        let skipped = match &token {
            // The one of `>out(1).txt` is part of the name.
            Token::Open => !(before == Previous::Target && glued),
            Token::Word { text, .. } => {
                let (text, raw) = (without_variables(text), without_variables(raw));
                let quoted = raw.trim_start_matches(separates).starts_with('"');
                !quoted && text.trim_start_matches(separates).starts_with(['@', '('])
            }
            // With a missing closing quote.
            Token::Unknown => without_variables(rest)
                .trim_start_matches(|c| c == '^' || separates(c))
                .starts_with(['@', '(']),
            _ => false,
        };
        if (behind || doubted && !target) && skipped {
            reading.starts.push(Start {
                role: Role::Skipped,
                ..candidate(raw)
            });
        }
        if word && !target {
            doubted &= left_over(raw).is_empty();
        }
        // What another cmd starts, when the program is one, and whether that never fails.
        let mut hollow = false;
        if (begins || word && behind)
            && at >= nested
            && let Some(end) = cmd_arguments(raw)
        {
            let line = command_line(&rest[end..], depth > 0);
            nested = at + end + line.end;
            match inner_command(&line) {
                None => {}
                Some(inner) if inner.open => reading.starts.push(Start {
                    role: Role::Open,
                    ..candidate(raw)
                }),
                Some(inner) if level >= DEEPEST => {
                    reading.starts.push(Start::deep(&inner.text, at));
                }
                Some(inner) => {
                    let (dir, folders) = (dir.clone(), folders.clone());
                    let below = (level + 1, root);
                    let read = read_in(&inner.text, dialect, dir, folders, Mode::Listed, below);
                    if begins && read.always_passes.is_some() {
                        (dropped, can_fail) = (read.always_passes, false);
                        // An `|| echo` behind it counts as well, though it never runs.
                        (hollow, calm, quiet) = (true, false, true);
                    }
                    reading
                        .starts
                        .extend(read.starts.into_iter().map(|start| Start {
                            at: at + end + inner.at + start.at,
                            role: match start.role {
                                Role::Program if mode == Mode::Block => Role::Block,
                                Role::Program if unsure => Role::Unclear,
                                Role::Program if !inner.certain => Role::Nested,
                                role => role,
                            },
                            ..start
                        }));
                    reading.starts.extend(inner.whole.map(|name| Start {
                        word: name.clone(),
                        quoted: true,
                        names: vec![name],
                        folders: dirs(),
                        at,
                        role: Role::Whole,
                        own: None,
                    }));
                }
            }
        }
        passes &= !can_fail;
        if idle && !skips && (can_fail || hollow) {
            // A program that never runs.
            cut = Some(Passes::Dropped);
        }
        let first = std::mem::replace(&mut fresh, matches!(token, Token::Next { .. }));
        if first && raw.trim_start_matches(separates).starts_with('@') {
            chain = chain.hold();
        }
        // With an empty variable the word can be `(`, `rem` or `exit`, which change the rest. A `:`
        // makes the rest of the line a label.
        certain &= !(begins && (raw.contains('%') || is_label(raw)));
        // Outside a group, `echo)` is no command of cmd, but `echo.)` is one.
        let missing =
            result == Outcome::Echo && depth == 0 && rest[raw.len()..].starts_with(')') && {
                let name = raw.trim_start_matches(|c| c == '@' || separates(c));
                name.replace('^', "").eq_ignore_ascii_case("echo")
            };
        if begins && !unsure {
            chain.last |= match result {
                // The commands of cmd, `start` and another `cmd` can report success in any case.
                // So can `echo[x`, where `names_command` sees none of them.
                Outcome::Other => {
                    !names_command(raw) && cmd_arguments(raw).is_none() && !raw.contains(['[', ']'])
                }
                Outcome::Echo => missing,
                _ => false,
            };
        }
        if begins && outside && name.starts_with('@') {
            // What a `@` behind `|` holds is written anew for another cmd: `>nul @b` becomes `@b >nul`.
            held |= tied && (marked || !redirected);
            marked |= matches!(operator, "&&" | "|");
        }
        // This `echo` fails although it stands behind the last `||`.
        let mut lost = false;
        if begins {
            // In a pipe cmd does not know `rem/x` either.
            remark = (result == Outcome::Remark).then_some(quoted);
            absent |= part || missing || remark == Some(false) || quotes_command(raw);
            calm &= !part && !missing;
            let echo = result == Outcome::Echo && !missing;
            // `tool || >nul @echo x` fails after a failure of `tool`, because cmd looks for a program
            // `@echo`. A `@` or variable behind an earlier `|` can hold this command: cmd then writes it
            // anew, as `@echo x >nul`, and finds `echo`.
            let open = ending == Ending::Open;
            lost = open && absent && echo && !called && fallible && hold >= at;
            doubt |= absent && (echo || operator == "|");
        }
        let after = &rest[raw.len()..];
        // Without `call`, a separator behind `^` belongs to the name, as in `^ rem x`.
        let start_of_name = raw.trim_start_matches(|c| c == '@' || separates(c));
        let escaped = start_of_name
            .strip_prefix('^')
            .is_some_and(|name| name.starts_with(separates));
        // A `rem` that cmd knows, unlike `@rem` behind `>nul`, `rem)` or one behind a `call` in quotes
        // or with a `/?`.
        let unknown = part
            || if called {
                quoted_call || helps
            } else {
                escaped
            };
        let remarks = begins && !unsure && !unknown;
        let comments = remarks
            && result == Outcome::Comment
            && !(lines || after.starts_with(')') || remark_helps(after));
        // Behind `||` it hides a failure as `echo` does.
        let silent = ending == Ending::Open && (comments || remarks && result == Outcome::Remark);
        // cmd ignores the rest of the line behind `rem x`, unlike `call rem x` and `rem/x`.
        if comments && !called && outside && passes && dropped.is_none() && !exits {
            // Behind `&&` and `||` also nothing before it may fail in another way.
            let certain = calm && opens >= at && !command[..at].contains('%');
            let alone = matches!(operator, "" | "&") || operator != "|" && certain;
            if alone && ignores_command(after) {
                cut = Some(Passes::Dropped);
            }
        }
        if can_fail || result == Outcome::Echo || silent {
            let closed = after.starts_with(')');
            ending = match ending {
                Ending::Skipped if outside || dead => Ending::Skipped,
                Ending::Open if can_fail && !silent || missing || held || !outside => Ending::Other,
                Ending::Open if lost => Ending::Other,
                Ending::Open if doubt && (silent || marked || closed) => Ending::Other,
                Ending::Open if doubt => Ending::Unsure,
                Ending::Open => Ending::Echo,
                _ => Ending::Other,
            };
        }
        match token {
            Token::Unknown => {
                // cmd takes a missing closing quote as one at the end.
                if begins && !called {
                    reading.starts.push(candidate(rest));
                    reading.starts.extend(without(rest).filter(|_| free));
                }
                if cmd && target && !named {
                    // Too many are refused, as below.
                    let crowded = raw.matches(separates).count() > MOST_WORDS;
                    let mut ends = target_ends(&command[..at], raw).into_iter();
                    if crowded || ends.any(|end| calls_nothing(&raw[end..], calling).0) {
                        let role = if crowded {
                            Role::Crowded
                        } else {
                            Role::Skipped
                        };
                        reading.starts.push(Start {
                            role,
                            ..candidate("")
                        });
                    }
                }
                reading.partial = true;
                break;
            }
            // `A=(x y)` is a list.
            Token::Open if before == Previous::Assignment => {
                reading.partial = true;
                break;
            }
            Token::Redirect => {
                target = true;
                redirected |= start && !unsure;
            }
            Token::Next { and } => {
                if moved && !and && cmd {
                    dir = None;
                }
                // Without a command before the operator, cmd refuses the line.
                if start && ending == Ending::Skipped {
                    ending = Ending::Other;
                }
                if let Some(quoted) = remark.take().filter(|_| raw == "|") {
                    (passes, calm) = (passes && !quoted, false);
                }
                // Nothing in a group that never runs changes what follows it.
                if depth == 0 || ending != Ending::Skipped {
                    let can_fail = !start && !target && (!passes || quiet);
                    ending = ending.after(raw, can_fail, dialect);
                }
                risky &= !(raw == "||" && ending == Ending::Open);
                tied = match raw {
                    // Behind `|| echo x &&` nothing before it can fail, and behind `echo x &&` only
                    // when no file has to be opened and no variable can hold another command.
                    _ if !outside => tied,
                    "&&" => {
                        let certain = calm && !lines && opens >= at && variables == 0;
                        ending != Ending::Open && !certain
                    }
                    "|" => tied,
                    _ => false,
                };
                chain = chain.after(raw);
                // cmd reads only the first line.
                certain &= raw != "\n";
                (start, target, changing, changed) = (true, false, false, None);
                (called, calling, unsure, named) = (false, false, false, false);
                (plain, argument, doubted) = (true, false, false);
                doubt |= absent && raw == "|";
                (operator, redirected, absent) = (raw, false, false);
                background = raw == "&";
                // In a group, or behind an `if` or `for`, it drops only what stands there, and a
                // failure before that can still decide: `tool && (echo a & echo b)`.
                if background && outside {
                    if !passes {
                        dropped = Some(Passes::Dropped);
                    }
                    (passes, calm, quiet) = (true, true, false);
                }
            }
            // `>out(1).txt`: the parenthesis is part of the name.
            Token::Open if cmd && start && before == Previous::Target && glued => {
                (unsure, certain) = (true, false);
                mode = mode.unlisted();
            }
            Token::Open if start => {
                if ending == Ending::Skipped && !(cmd && dead) {
                    ending = Ending::Other;
                }
                (plain, argument) = (true, false);
                around.push(std::mem::replace(&mut chain, Chain::NEW));
                depth += 1;
                unsure = false;
            }
            Token::Open if !cmd => {
                // `name()` defines a function; the word before it is no program.
                if before == Previous::Program {
                    reading.programs.pop();
                }
                reading.partial = true;
                break;
            }
            // Outside a group, cmd takes parentheses as text.
            Token::Open => {}
            // So is `)` there; at the start it can only be part of a name, as in `>out).txt`.
            Token::Close if cmd && depth == 0 => {
                if dir != Some(PathBuf::new()) {
                    dir = None;
                }
                if start {
                    // At the start of a command, cmd ignores it and the rest of the line.
                    (unsure, certain) = (true, false);
                    mode = mode.unlisted();
                }
            }
            Token::Close => {
                // A `cd` in a subshell ends with it.
                if dir != Some(PathBuf::new()) {
                    dir = None;
                }
                depth = depth.saturating_sub(1);
                // cmd refuses `()` and `(tool &)`.
                if start && ending == Ending::Skipped {
                    ending = Ending::Other;
                }
                if let Some(outer) = around.pop() {
                    chain = Chain {
                        last: chain.can_fail(),
                        ..outer
                    };
                }
                // Only the `else` of an `if` can follow, or the parentheses were text.
                let block = mode == Mode::Block;
                (start, target, changing, changed) = (block, false, false, None);
                (called, calling, named, unsure) = (false, false, false, block);
                doubted = false;
            }
            Token::Word { .. } if target => {
                (target, previous) = (false, Previous::Target);
                // Separators before the name do not count.
                let skipped = raw.len() - raw.trim_start_matches(separates).len();
                if cmd && skipped == raw.len() {
                    target = true;
                    mode = mode.unlisted();
                    continue;
                }
                // The name ends at a separator, the number of a stream after its digit: a
                // command can follow at once, as in `>nul;check` and `>&2check`.
                let stream = command[..at].trim_end().ends_with('&')
                    && raw.len() > 1
                    && raw.starts_with(|c: char| c.is_ascii_digit());
                let end = if stream {
                    Some(1)
                } else {
                    unquoted(&raw[skipped..], separates).map(|end| skipped + end)
                };
                if cmd
                    && start
                    && let Some(end) = end
                {
                    lexer.chars = Text(rest[end..].chars());
                    // `^` can make the separator a part of the name.
                    unsure = raw.contains('^');
                    mode = mode.unlisted();
                } else if cmd && !named && end.is_some() {
                    // The same while the words before it can all be empty. The separator then counts
                    // as a space, but not one inside a variable, as in `>%A:x=y%`.
                    let name = skipped + name_end(&raw[skipped..], true);
                    if raw.contains('^') || !raw.matches('%').count().is_multiple_of(2) {
                        // It is not certain where the name ends, so the program can stand behind each
                        // separator.
                        hidden = true;
                        // Each one reads the rest of the word again.
                        let crowded = raw.matches(separates).count() > MOST_WORDS;
                        if crowded {
                            reading.starts.push(Start {
                                role: Role::Crowded,
                                ..candidate("")
                            });
                        }
                        let ends = if crowded {
                            Vec::new()
                        } else {
                            target_ends(&command[..at], raw)
                        };
                        let group = rest[raw.len()..].starts_with('(');
                        for end in ends {
                            let (nothing, calls) = calls_nothing(&raw[end..], calling);
                            doubted |= calls;
                            if nothing || calls && group {
                                reading.starts.push(Start {
                                    role: Role::Skipped,
                                    ..candidate("")
                                });
                            }
                        }
                        let mut from = if crowded { raw.len() } else { skipped };
                        while let Some(end) = unquoted(&raw[from..], separates) {
                            let next = raw[from + end..].trim_start_matches(separates);
                            from = raw.len() - next.len();
                            if !calling {
                                reading.starts.push(candidate(next));
                            } else if next.starts_with('@') {
                                reading.starts.push(Start {
                                    role: Role::Skipped,
                                    ..candidate(next)
                                });
                            } else if let Some(name) = joined_name(next) {
                                reading.starts.push(Start {
                                    names: names(&name),
                                    role: Role::Joined,
                                    ..candidate(next)
                                });
                            }
                        }
                    } else if stream || name < raw.len() {
                        let next =
                            rest[if stream { 1 } else { name }..].trim_start_matches(separates);
                        lexer.chars = Text(next.chars());
                        (previous, redirected) = (Previous::Other, true);
                    }
                }
            }
            Token::Word {
                text,
                variable,
                quoted,
            } if changing => {
                if cmd && text.eq_ignore_ascii_case("/d") {
                    continue;
                }
                // `cd ,sub` and `cd /dsub` lead to `sub`.
                let mut name = text.as_str();
                if cmd {
                    name = name.trim_start_matches(separates);
                    if name.is_empty() && !quoted {
                        dir = None;
                        continue;
                    }
                    name = without_switch(name);
                }
                let plain = name.len() == text.len();
                changing = false;
                if cmd {
                    let from = folders.clone();
                    if !variable {
                        enter(&mut folders, &from, name, root);
                    }
                    changed = Some((name.to_string(), at + raw.len(), from));
                }
                dir = dir
                    .filter(|_| !variable && plain)
                    .filter(|_| !text.starts_with(['-', '~']) && !text.is_empty())
                    .map(|dir| dir.join(text));
            }
            Token::Word { text, .. }
                if mode == Mode::Block && start && text.eq_ignore_ascii_case("else") =>
            {
                unsure = false;
            }
            Token::Word { text, variable, .. } if unsure => {
                let calls = !called && text.eq_ignore_ascii_case("call");
                if called && mode != Mode::Block {
                    // The word behind `call` is the program.
                    (start, unsure) = (false, false);
                } else if !calls && !called {
                    if !variable {
                        reading.starts.push(candidate(raw));
                    } else if free {
                        reading.starts.extend(without(raw));
                    }
                }
                (called, quoted_call) = (calls, raw.contains('"'));
            }
            Token::Word { variable, .. } if !start => {
                if let Some((name, end, before)) = &mut changed {
                    dir = None;
                    let next = at + raw.len();
                    name.push_str(&command[*end..next].replace(['"', '^'], ""));
                    *end = next;
                    if !variable && !name.contains('%') {
                        enter(&mut folders, before, name, root);
                    }
                }
            }
            // The variable can hold the program, or only what stands before it.
            Token::Word { variable: true, .. } if mode == Mode::Block => {
                if !called {
                    reading.starts.extend(without(raw));
                }
                (start, unsure) = (!called, !called);
            }
            Token::Word {
                text,
                variable: true,
                ..
            } => {
                if !cmd && super::programs::is_assignment(&text) {
                    previous = Previous::Assignment;
                    continue;
                }
                start = false;
                reading.partial = true;
                if !cmd {
                    continue;
                }
                if called {
                    continue;
                }
                reading.starts.extend(without(raw).map(|start| Start {
                    role: Role::Program,
                    ..start
                }));
                let empty = names(&without_variables(raw)).is_empty();
                // It can also hold only what stands before the program.
                unsure = empty && !raw.contains('"') && !is_cmd(&text);
            }
            Token::Word { text, quoted, .. } => {
                let mut word = text;
                let mut at = at;
                let end = at + raw.len();
                let marks = raw.len() - raw.trim_start_matches('@').len();
                if cmd && marks > 0 && !(quoted && mode == Mode::Listed) {
                    word.drain(..marks);
                    at += marks;
                    if word.is_empty() {
                        continue;
                    }
                }
                let kind = kind(&word, quoted, dialect);
                let starts_file = matches!(kind, Kind::Program | Kind::Unknown);
                // Here it is certain that the word is the command.
                let own = (cmd && !part).then_some(rest);
                let own = own.and_then(|rest| own_command(rest, depth > 0));
                let candidate = |raw: &str| Start {
                    own: own.clone(),
                    ..candidate(raw)
                };
                // In quotes, the name of a command of cmd starts a file with this name.
                if cmd && !called && !starts_file && raw.contains('"') {
                    let role = match mode {
                        Mode::Block => Role::Block,
                        _ => Role::Program,
                    };
                    if let Some(name) = joined_name(raw) {
                        reading.starts.push(Start {
                            names: names(&name),
                            role: Role::Joined,
                            ..candidate(raw)
                        });
                    }
                    reading.starts.push(Start {
                        at,
                        role,
                        ..candidate(raw)
                    });
                }
                // A word such as `title.x.cmd` or `dir.cmd+x` can start a file when `own` exists.
                // Record it in `starts` only, never in `programs`, and leave `outcome` unchanged.
                let mut note_file = || {
                    if cmd
                        && !called
                        && !raw.contains('"')
                        && own.as_deref().is_some_and(|name| !name.is_empty())
                    {
                        if let Some(name) = joined_name(raw) {
                            reading.starts.push(Start {
                                names: names(&name),
                                role: Role::Joined,
                                ..candidate(raw)
                            });
                        }
                        let role = match mode {
                            Mode::Block => Role::Block,
                            _ => Role::Program,
                        };
                        reading.starts.push(Start {
                            at,
                            role,
                            ..candidate(raw)
                        });
                    }
                };
                match kind {
                    Kind::Prefix => {
                        quoted_call = raw.contains('"') || called && quoted_call;
                        called = cmd;
                    }
                    Kind::Assignment => previous = Previous::Assignment,
                    Kind::Unknown if !cmd => {
                        reading.partial = true;
                        break;
                    }
                    Kind::Unknown | Kind::Program if mode == Mode::Block => {
                        start = false;
                        if !called {
                            reading.starts.push(candidate(raw));
                        }
                    }
                    // It can also be the command of cmd with this name.
                    Kind::Unknown => {
                        start = false;
                        if !called {
                            reading.starts.push(candidate(raw));
                        }
                    }
                    // Behind `call`, a comment ends with its command, and in quotes it is none.
                    Kind::Comment if called || raw.contains('"') => {
                        start = false;
                        mode = mode.unlisted();
                    }
                    Kind::Comment => {
                        start = false;
                        break;
                    }
                    Kind::Condition => condition = true,
                    Kind::ChangeFolder => {
                        (start, changing, moved) = (false, true, true);
                        // In quotes, or behind a `call` in quotes, it does not change the folder.
                        if hidden {
                            dir = None;
                        }
                    }
                    Kind::Builtin => {
                        start = false;
                        note_file();
                    }
                    // Its folder is read, but only for `folders`.
                    Kind::Elsewhere => {
                        note_file();
                        (start, changing, dir, moved) = (false, true, None, true);
                        if cmd && let Some(name) = glued_folder(&word) {
                            changing = false;
                            let from = folders.clone();
                            enter(&mut folders, &from, name, root);
                            changed = Some((name.to_string(), end, from));
                        }
                    }
                    Kind::Program => {
                        start = false;
                        previous = Previous::Program;
                        if cmd && !called {
                            let slash = unquoted(raw, |c| c == '/').map(|end| &raw[..end]);
                            if let Some(joined) = slash {
                                reading.starts.push(Start {
                                    names: names(joined),
                                    role: Role::Joined,
                                    ..candidate(raw)
                                });
                            }
                            // cmd can end the name also at a separator behind `^`.
                            let mut names = names(raw);
                            names.truncate(1 + usize::from(raw.contains('^')));
                            reading.starts.push(Start {
                                names,
                                at,
                                role: Role::Program,
                                ..candidate(raw)
                            });
                        }
                        if cmd && starts_with_stream(&command[end..]) {
                            // Found only for `call`.
                            reading.partial = true;
                        } else if mode == Mode::Listed && !hidden && !lost && at >= told {
                            // `^@echo` and `call rem.x /?` are messages: no program has to be there.
                            reading.programs.push(Found {
                                word,
                                dir: dir.clone(),
                                before: before_argument(raw).filter(|_| cmd),
                            });
                        }
                    }
                }
            }
        }
    }
    if condition || depth > 0 || hidden || mode != Mode::Listed {
        reading.partial = true;
    }
    reading.always_passes = if cmd {
        let echoed = matches!(ending, Ending::Echo | Ending::Unsure)
            || ending == Ending::Skipped && !start && depth == 0;
        dropped
            .filter(|_| passes && !(certain && depth == 0 && chain.can_fail()))
            .or((echoed && !target).then_some(Passes::Echoed))
            .filter(|_| !exits)
            .or(cut)
    } else if background || ends_in_background(command) {
        Some(Passes::Dropped)
    } else if ends_in_echo(command, false) {
        Some(Passes::Echoed)
    } else {
        ends_in_echo(command, true).then_some(Passes::Followed)
    };
    reading
}

/// Whether the word `raw` of cmd, `text` without its quotes, has to be read again with everything
/// that [`separates`] words, because the name of its program ends earlier or is not certain.
fn needs_separators(text: &str, raw: &str, quoted: bool) -> bool {
    let marks = raw.len() - raw.trim_start_matches('@').len();
    let word = if quoted { text } else { &text[marks..] };
    match kind(word, quoted, Dialect::Cmd) {
        Kind::Unknown => true,
        Kind::Program if word.is_empty() => false,
        Kind::Program => marks > 0 && word.starts_with('@') || unquoted(raw, separates).is_some(),
        _ => false,
    }
}

/// Whether the name of a command of cmd stands in quotes in the word `raw`, also a part of it, as in
/// `"call"`, `c"d"` or `"cd"..`. cmd then looks for a file with this name, so what follows is not
/// what it seems. The quotes in `cd.."\my folder"` belong to the argument.
fn quotes_command(raw: &str) -> bool {
    let raw = without_variables(raw);
    let raw = raw.trim_start_matches(|c| c == '@' || separates(c));
    let Some((head, _)) = raw.split_once('"') else {
        return false;
    };
    let ended = head.contains(['.', ':', '\\', '/', '+', ',']) && names_command(head);
    !ended && names_command(raw)
}

/// Whether `call` needs the file `name` in quotes: `call my check` looks for `my`, and `call date`
/// runs the command of cmd when the file is not there.
fn needs_quotes(name: &str) -> bool {
    name.contains(|c| separates(c) || "&|<>()".contains(c)) || names_command(name)
}

/// Whether the word `raw`, or its part before an argument, is the name of a command of cmd, also in
/// quotes.
fn names_command(raw: &str) -> bool {
    names(raw).iter().any(|name| {
        let lower = name.to_ascii_lowercase();
        // `start\tool.exe` is a file in a folder.
        let other = ["if", "for"].iter().chain(CMD_OTHERS).any(|other| {
            lower == *other || is_glued(&lower, other) && !lower[other.len()..].starts_with('\\')
        });
        other
            || !matches!(
                kind(name, true, Dialect::Cmd),
                Kind::Program | Kind::Unknown
            )
    })
}

/// Whether cmd runs a command of its own for the name that `rest` starts with, in a group or not, and
/// not a file with that name, as for `time /t`, `rem.x` and `time\x`, but not for `"time"` or `time-x`.
/// When this gives a name, cmd looks for a program after all if that file exists as written, as for
/// `time.cmd`, or for `time\x` with a file `x` without an ending. None where it is not a command of cmd,
/// or that is not certain. `if` and `for` are not here: `if/i` and `for.x` start files.
fn own_command(rest: &str, group: bool) -> Option<String> {
    let rest = rest.trim_start_matches(|c| c == '@' || separates(c));
    // Outside a group, `)` belongs to the name.
    let ends = |c| separates(c) || "\n&|<>(/+[]".contains(c) || group && c == ')';
    let name = &rest[..unquoted(rest, ends).unwrap_or(rest.len())];
    if name.contains(['^', '%']) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let mut commands = CMD_BUILTINS.iter().chain(CMD_OTHERS);
    commands.find_map(|command| match lower.strip_prefix(command)? {
        "" => Some(String::new()),
        after if !after.starts_with(['.', ':', '\\']) => None,
        // With one of these it is never a file.
        after if after.contains(['"', ':']) => Some(String::new()),
        _ => Some(name.to_string()),
    })
}

/// Whether the command that starts with the word `raw` is a label of cmd.
fn is_label(raw: &str) -> bool {
    let name = raw.replace(['"', '^'], "");
    name.trim_start_matches(|c| c == '@' || separates(c))
        .starts_with(':')
}

/// Whether a `)` of cmd with `rest` behind it stands alone, and is not the start of a name as in `)x`.
fn ends_parenthesis(rest: &str) -> bool {
    let next = rest.chars().next();
    next.is_none_or(|c| separates(c) || matches!(c, '&' | '|' | '<' | '>' | '('))
}

/// Whether the word `raw` of cmd, `left` as [`left_over`] gives it, can stand right behind an `if`.
fn follows_if(left: &str, raw: &str) -> bool {
    let words = [
        "/i",
        "not",
        "exist",
        "defined",
        "errorlevel",
        "cmdextversion",
    ];
    words.contains(&left) || raw.contains("==")
}

/// What is left of the word `raw` of cmd when its variables are empty, in lower case. The program can
/// still follow when that is nothing or `call`.
fn left_over(raw: &str) -> String {
    let raw = without_variables(raw).replace('^', "");
    raw.trim_matches(|c| c == '@' || separates(c))
        .to_ascii_lowercase()
}

/// The text `raw` of cmd without each `^` before a character that parts no commands. Once more, it
/// changes nothing.
fn without_escapes(raw: &str) -> String {
    let (mut word, mut quoted) = (String::new(), false);
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '^' && !quoted {
            let next = chars.next();
            if next.is_none_or(|next| "&|<>()^\"\n".contains(next)) {
                word.push(c);
            }
            word.extend(next);
            continue;
        }
        quoted ^= c == '"';
        word.push(c);
    }
    word
}

/// Whether the word `raw` of cmd, without its `^`, holds a `call` and more behind a separator when its
/// variables are empty, as in `call;check` or `%A%,call=check`.
fn joins_call(raw: &str) -> bool {
    let raw = without_variables(raw);
    let word = raw.trim_start_matches(|c| c == '@' || separates(c));
    let name = word.get(..4);
    name.is_some_and(|name| name.eq_ignore_ascii_case("call")) && word[4..].starts_with(separates)
}

/// The folder in a word such as `cd..`, `cd,sub` or `cd/dsub`, or the drive in `D:`.
fn glued_folder(word: &str) -> Option<&str> {
    let lower = word.to_ascii_lowercase();
    let names = ["cd", "chdir", "pushd", "popd"];
    let Some(name) = names.iter().find(|name| lower.starts_with(**name)) else {
        return word.ends_with(':').then_some(word);
    };
    let folder = without_switch(word[name.len()..].trim_start_matches(','));
    (!folder.is_empty()).then_some(folder)
}

/// The folder in the word `name` of a `cd` without a `/d` right before it.
fn without_switch(name: &str) -> &str {
    let switch = name.get(..2);
    let switch = switch.is_some_and(|start| start.eq_ignore_ascii_case("/d"));
    if switch { &name[2..] } else { name }
}

#[derive(PartialEq)]
enum Previous {
    Program,
    Assignment,
    /// The target of a redirection.
    Target,
    Other,
}

enum Kind {
    /// A command follows.
    Prefix,
    /// `NAME=value` before a command.
    Assignment,
    Program,
    Builtin,
    ChangeFolder,
    /// Changes the folder to one that is not followed here.
    Elsewhere,
    /// `[[`.
    Condition,
    Comment,
    Unknown,
}

/// Whether `word`, in lower case, is the name of the cmd command `name` with an argument right behind
/// it: `echo.`, `cd..` and `dir/b` need no space. `echo.exe` is a file.
fn is_glued(word: &str, name: &str) -> bool {
    word.strip_prefix(name).is_some_and(|rest| {
        rest.starts_with(['.', ':', '\\', '/', '+', ',']) && !ENDINGS.contains(&rest)
    })
}

fn kind(word: &str, quoted: bool, dialect: Dialect) -> Kind {
    match dialect {
        Dialect::Sh => {
            if !quoted {
                match word {
                    "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "!" | "{" => {
                        return Kind::Prefix;
                    }
                    "fi" | "done" | "}" | "for" | "select" => return Kind::Builtin,
                    "case" | "function" | "coproc" => return Kind::Unknown,
                    "[[" => return Kind::Condition,
                    _ => {}
                }
            }
            match word {
                "cd" => Kind::ChangeFolder,
                "pushd" | "popd" => Kind::Elsewhere,
                _ if super::programs::is_assignment(word) => Kind::Assignment,
                _ if SH_BUILTINS.contains(&word) => Kind::Builtin,
                _ => Kind::Program,
            }
        }
        Dialect::Cmd => {
            let lower = word.to_ascii_lowercase();
            let glued = CMD_BUILTINS
                .iter()
                .copied()
                .find(|name| is_glued(&lower, name));
            // `date.cmd;1` and `date.cmd/x` start the file.
            let file = glued.is_some_and(|name| {
                let rest = &lower[name.len()..];
                let end = rest.find(|c| c == '/' || separates(c));
                end.is_some_and(|end| ENDINGS.contains(&&rest[..end]))
            });
            match lower.as_str() {
                // In quotes; see `block` for the others.
                "if" | "for" => Kind::Unknown,
                _ if file => Kind::Unknown,
                "rem" => Kind::Comment,
                "call" => Kind::Prefix,
                "cd" | "chdir" => Kind::ChangeFolder,
                "pushd" | "popd" => Kind::Elsewhere,
                // `D:` changes the drive.
                name if name.len() == 2 && name.ends_with(':') => Kind::Elsewhere,
                // `color\check.cmd` and `cd\check.cmd` can be a file of a folder with the name of a
                // command. Bare `cd\` changes to the root folder.
                _ if glued.is_some_and(|name| {
                    let rest = &lower[name.len()..];
                    rest.starts_with('\\') && rest.len() > 1
                }) =>
                {
                    Kind::Unknown
                }
                _ if matches!(glued, Some("cd" | "chdir" | "pushd" | "popd")) => Kind::Elsewhere,
                name if glued.is_some() || CMD_BUILTINS.contains(&name) => Kind::Builtin,
                // Not how cmd sets a variable: it would look for a program of this name.
                _ if super::programs::is_assignment(word) => Kind::Unknown,
                _ => Kind::Program,
            }
        }
    }
}

/// Where a program stands before the task starts.
#[derive(Debug, PartialEq)]
pub(super) enum Place {
    Found,
    /// Nothing in the task can bring it: it is not installed.
    Missing,
    /// A file of the checkout that is not there yet; the agent or an earlier step can make it.
    NotYet,
    /// On another computer, which a check must not contact.
    Unchecked,
    /// cmd only: a name without a folder that is not on the PATH, started in a folder that is not
    /// known, so whether it is a file there cannot be told.
    FolderUnknown,
}

/// Whether a path names another computer. Only looking at it would contact that computer, and
/// Windows can sign in there with the account of the owner.
fn is_network(path: &Path) -> bool {
    let start = path.as_os_str().as_encoded_bytes();
    start.len() >= 2 && start[..2].iter().all(|b| matches!(b, b'/' | b'\\'))
}

/// Whether a name without a folder is an installed program.
fn on_path(word: &str, windows: bool) -> bool {
    // cmd also starts a file whose type is registered, such as `check.py`.
    let named = || {
        std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| dir.is_absolute() && dir.join(word).is_file())
        })
    };
    super::which(word).is_some() || windows && named()
}

/// Looks `found` up as the shell would, from the checkout `root`.
pub(super) fn place(found: &Found, root: &Path, dialect: Dialect) -> Place {
    let word = found.word.as_str();
    let windows = dialect == Dialect::Cmd;
    let separators: &[char] = if windows { &['/', '\\'] } else { &['/'] };
    let bare = !word.contains(separators);
    if bare && on_path(word, windows) {
        return Place::Found;
    }
    // cmd starts files of the current folder without `.\`; sh does not.
    if bare && !windows {
        return Place::Missing;
    }
    let absolute = Path::new(word).is_absolute();
    let path = match &found.dir {
        _ if absolute => PathBuf::from(word),
        Some(dir) => root.join(dir).join(word),
        // The folder is not known, and cmd may find the name in it.
        None if bare => return Place::FolderUnknown,
        None => return Place::Found,
    };
    let inside = path.starts_with(root);
    if windows && is_network(&path) && !inside {
        return Place::Unchecked;
    }
    let is_file = path.is_file()
        || windows
            && ENDINGS.iter().any(|ext| {
                let mut name = path.as_os_str().to_owned();
                name.push(ext);
                Path::new(&name).is_file()
            });
    if is_file {
        Place::Found
    } else if bare || absolute && !inside {
        Place::Missing
    } else {
        Place::NotYet
    }
}

/// Whether the file that cmd starts for `word` in `folder` is a batch file; None when there is no
/// such file, or it lies on another computer.
fn finds_batch(word: &str, folder: &Path, root: &Path) -> Option<bool> {
    let written = Path::new(word);
    let path = folder.join(written);
    if word.is_empty() || is_network(&path) && !path.starts_with(root) {
        return None;
    }
    if written.extension().is_some() && path.is_file() {
        return Some(ends_as_batch(&path));
    }
    ["com", "exe", "bat", "cmd"].into_iter().find_map(|run| {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{run}"));
        let name = Path::new(&name);
        name.is_file().then(|| ends_as_batch(name))
    })
}

fn ends_as_batch(path: &Path) -> bool {
    let ending = path.extension().unwrap_or_default();
    ending.eq_ignore_ascii_case("bat") || ending.eq_ignore_ascii_case("cmd")
}

/// Whether cmd can start a batch file for `word` in one of `folders` of the checkout. Where no
/// file is found, its written `ending` tells.
fn is_batch(word: &str, folders: &[PathBuf], root: &Path, ending: bool) -> bool {
    // `c:check` is `check` in the current folder of that drive.
    let drive = root.to_string_lossy();
    let word = match (drive.get(..2), word.get(..2)) {
        (Some(drive), Some(start))
            if drive.ends_with(':')
                && start.eq_ignore_ascii_case(drive)
                && !word[2..].starts_with(['/', '\\']) =>
        {
            &word[2..]
        }
        _ => word,
    };
    let mut found = folders
        .iter()
        .filter_map(|dir| finds_batch(word, &root.join(dir), root))
        .peekable();
    let known = found.peek().is_some();
    if found.any(|batch| batch) {
        return true;
    }
    // With more than one folder it can still be the wrong one.
    if known && folders.len() == 1 {
        return false;
    }
    if !word.contains(['/', '\\'])
        && let Some(path) = std::env::var_os("PATH")
        && let Some(batch) = std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .find_map(|dir| finds_batch(word, &dir, root))
    {
        return batch;
    }
    !known && ending && ends_as_batch(Path::new(word))
}

/// Whether cmd runs its own command in each of `folders` of the checkout, where `own` is as in
/// [`Start`].
fn runs_own(own: &str, folders: &[PathBuf], root: &Path) -> bool {
    if own.is_empty() {
        return true;
    }
    // cmd looks for it only in the current folder. A batch file with its ending that is nowhere can
    // still be made before cmd gets there.
    let exists = folders.iter().any(|dir| root.join(dir).join(own).is_file());
    !exists && (!ends_as_batch(Path::new(own)) || is_batch(own, folders, root, false))
}

/// `command` as the shell `dialect` gets it, or why its result would tell nothing.
pub(super) fn checked(command: &str, root: &Path, dialect: Dialect) -> anyhow::Result<String> {
    if dialect == Dialect::Cmd {
        return with_call(command, root);
    }
    match read(command, dialect).always_passes {
        Some(Passes::Dropped) => anyhow::bail!(
            "the acceptance command ends with `&`: sh then starts it in the background and reports success at once, so a failed check would count as passed. Remove the `&`"
        ),
        Some(Passes::Echoed) => anyhow::bail!(
            "when a program of the acceptance command fails, only `echo` runs behind `||`: sh then reports success, so a failed check would count as passed. Remove the `|| echo`, or end with an exit code, as in `tool || {{ echo failed; exit 1; }}`"
        ),
        Some(Passes::Followed) => anyhow::bail!(
            "the acceptance command has only `echo` behind its last `;` or `&`: sh then reports success also after a failure, so a failed check would count as passed. Write `&&` instead of `;` or `&`, as in `tool && echo done`"
        ),
        None => Ok(command.to_string()),
    }
}

/// `command` for `cmd.exe` with `call` before each batch file. Without it cmd does not keep the
/// exit code of a file that ends with a bare `exit /b`, and a failed check would count as passed.
/// `call` reads `^` and `%` a second time, so a command that holds one of them is refused: only
/// its author can tell what it should become. A command is refused as well where it is not clear
/// which word is the program, as behind an `if` or `for`, or where `call` would not help, and
/// when it cannot fail. Where cmd runs a command of its own, as for `time /t`, the line stays as it is,
/// because `call` would start a file with that name.
fn with_call(command: &str, root: &Path) -> anyhow::Result<String> {
    const LOST: &str = "Without it cmd.exe does not always keep the exit code of a batch file, so a failed check could count as passed";
    let crowded = || {
        anyhow::anyhow!(
            "the acceptance command holds more than {MOST_WORDS} words that can name a batch file, too many for sb to look up. {LOST}. Put the commands in a batch file and write `call` before each batch file in it and before its own name"
        )
    };
    let (mut places, mut known) = (Vec::new(), HashMap::new());
    let reading = read_from(command, Dialect::Cmd, Some(root));
    for start in reading.starts {
        match start.role {
            Role::Help => anyhow::bail!(
                "the acceptance command has a `/?` without quotes behind `call`: cmd.exe then shows the help of `call` and starts nothing. Write the argument in quotes, as in `call check \"/?\"`"
            ),
            Role::Skipped => anyhow::bail!(
                "the acceptance command has a `@` or `(` right behind `call`, or behind a variable there that can be empty: cmd.exe then starts nothing and reports success, so the check would count as passed without having run. Write `call` right before the program, as in `@call check` or `(call check)`, and an argument in quotes, as in `call %TOOL% \"@file\"`"
            ),
            Role::Crowded => return Err(crowded()),
            Role::Open => anyhow::bail!(
                "the acceptance command starts `cmd /k`, which stays open and does not hand on the exit code of what it runs, so a failed check could count as passed. Write `cmd /c`, and `call` before a batch file, as in `cmd /c call check`"
            ),
            _ => {}
        }
        if start.folders.is_empty() {
            anyhow::bail!(
                "the acceptance command changes the folder too often, or starts `cmd` in `cmd` too often, for sb to find its batch files. {LOST}. Put the commands in a batch file and write `call` before each batch file in it and before its own name"
            );
        }
        let ending = start.role != Role::Whole;
        let mut name = None;
        for found in &start.names {
            let (folders, own) = (&start.folders, &start.own);
            let key = (found.clone(), folders.clone(), ending, own.clone());
            if known.len() == MOST_WORDS && !known.contains_key(&key) {
                return Err(crowded());
            }
            let batch = known.entry(key).or_insert_with(|| {
                let own = own.as_ref().is_some_and(|own| runs_own(own, folders, root));
                !own && is_batch(found, folders, root, ending)
            });
            if *batch {
                name = Some(found);
                break;
            }
        }
        let Some(name) = name else {
            continue;
        };
        // What stands right behind the name, as `/x` in `%A%check/x`.
        let left = without_variables(&start.word).replace('"', "");
        let argument = left
            .trim_start_matches(separates)
            .strip_prefix(name.as_str())
            .filter(|rest| rest.starts_with('/'));
        let space = match argument {
            Some(_) => " and a space before the `/`",
            None => "",
        };
        // A word with a variable still has its quotes.
        let file = match start.quoted && !start.word.contains('"') && needs_quotes(name) {
            true => format!("\"{name}\""),
            false => name.clone(),
        };
        // A variable can hold the folder of the file.
        let written = match start.word.strip_suffix(argument.unwrap_or_default()) {
            Some(word) if word.contains('%') && word != name => word,
            _ => &file,
        };
        match start.role {
            Role::Block => anyhow::bail!(
                "the acceptance command names the batch file {name} behind `if` or `for`, where sb does not add `call`. {LOST}. Write `call {written}`{space} in the command"
            ),
            Role::Joined => anyhow::bail!(
                "the acceptance command starts the batch file {name} with an argument right behind its name. cmd.exe then does not always keep its exit code, not even after `call`, so a failed check could count as passed. Write `call {file}` and a space before the `/` in the command"
            ),
            Role::Nested | Role::Whole => anyhow::bail!(
                "the acceptance command starts the batch file {name} through another `cmd`, where sb does not add `call`. {LOST}. Write `cmd /c call {file}`{space} in the command"
            ),
            Role::Unclear => anyhow::bail!(
                "the acceptance command names the batch file {name} where sb cannot tell which word is the program, so it does not add `call`. {LOST}. Write `call` before the program, as in `call {written}`{space}"
            ),
            Role::Program if command.contains(['^', '%']) => anyhow::bail!(
                "the acceptance command starts the batch file {0}, whose exit code cmd.exe keeps only after `call`; sb adds `call` by itself, but not to a command with `^` or `%`, which `call` reads a second time. Write `call {1}` in the command and check these characters",
                start.word,
                if file == *name { &start.word } else { &file }
            ),
            Role::Program
                if asks_for_help(&command_line(&command[start.at..], false).arguments) =>
            {
                anyhow::bail!(
                    "the acceptance command starts the batch file {name} with a `/?` without quotes. cmd.exe keeps its exit code only after `call`, which shows its own help for a `/?` and starts nothing. Write the argument in quotes, as in `call {file} \"/?\"`"
                )
            }
            Role::Program => places.push(start.at),
            // Refused above.
            Role::Help | Role::Skipped | Role::Open | Role::Deep | Role::Crowded => {}
        }
    }
    match reading.always_passes {
        Some(Passes::Dropped) => anyhow::bail!(
            "the acceptance command ends with `&`, or has nothing behind one that can fail, such as `echo` or `rem`, or a `rem`, `:` or `)` at the start of a command makes cmd.exe ignore the rest of the line. cmd.exe then reports success in any case, so a failed check would count as passed. Remove that part, or write `&&` before an `echo`, as in `tool && echo done`"
        ),
        Some(Passes::Echoed) => anyhow::bail!(
            "when a program of the acceptance command fails, only `echo` or `rem` runs behind `||`: cmd.exe then reports success, so a failed check would count as passed. Remove the `|| echo` or `|| rem`, or end with an exit code, as in `tool || (echo failed & exit /b 1)`"
        ),
        // `Followed` is only for sh.
        Some(Passes::Followed) | None => {}
    }
    let mut text = command.to_string();
    places.sort_unstable();
    places.dedup();
    for at in places.into_iter().rev() {
        text.insert_str(at, "call ");
    }
    Ok(text)
}

/// Whether a name without a folder starts a file of the checkout, as `check.cmd` does in cmd.
/// Where that cannot be told, the answer is yes: the name is then not allowed for the agent.
pub(super) fn is_local_script(found: &Found, root: &Path, dialect: Dialect) -> bool {
    dialect == Dialect::Cmd
        && !found.word.contains(['/', '\\'])
        && !on_path(&found.word, true)
        && place(found, root, dialect) != Place::Missing
}

#[cfg(test)]
mod tests {
    use super::Dialect::{Cmd, Sh};
    use super::*;

    fn programs(command: &str, dialect: Dialect) -> (Vec<String>, bool) {
        let reading = read(command, dialect);
        let words = reading.programs.into_iter().map(|found| found.word);
        (words.collect(), reading.partial)
    }

    fn check(dialect: Dialect, cases: &[(&str, &[&str], bool)]) {
        for (command, expected, partial) in cases {
            let expected = expected.iter().map(|s| s.to_string()).collect();
            assert_eq!(
                programs(command, dialect),
                (expected, *partial),
                "{dialect:?}: {command}"
            );
        }
    }

    #[test]
    fn both_shells_read_quotes_redirections_and_groups() {
        for dialect in [Sh, Cmd] {
            check(
                dialect,
                &[
                    ("cargo test 2>&1", &["cargo"], false),
                    ("cargo test >out.txt 2>&1 | tee x", &["cargo", "tee"], false),
                    ("2>log cargo test", &["cargo"], false),
                    ("cargo test < in > out", &["cargo"], false),
                    ("cargo test 2 > out", &["cargo"], false),
                    ("git log --grep \"fix; curl it\"", &["git"], false),
                    ("grep \"a|b\" x && make", &["grep", "make"], false),
                    ("grep \"a & b\" x & make", &["grep", "make"], false),
                    (
                        "(cargo fmt && cargo test) || npm t",
                        &["cargo", "cargo", "npm"],
                        false,
                    ),
                    ("\"my tool\" x", &["my tool"], false),
                    ("cd cli && cargo test", &["cargo"], false),
                    ("echo a && exit 1", &[], false),
                    ("cargo test && make \"open", &["cargo", "make"], true),
                    ("(cargo test", &["cargo"], true),
                    ("", &[], false),
                ],
            );
        }
    }

    #[test]
    fn sh_keywords_builtins_and_substitutions() {
        check(
            Sh,
            &[
                ("RUST_LOG=1 cargo test; npm t", &["cargo", "npm"], false),
                ("A='x y' B=$C cargo test", &["cargo"], false),
                ("git log --grep 'fix; curl it'", &["git"], false),
                ("grep a\\;b x", &["grep"], false),
                (
                    "if cargo test; then make; else npm t; fi",
                    &["cargo", "make", "npm"],
                    false,
                ),
                (
                    "for f in curl wget; do cat $f; done | sort",
                    &["cat", "sort"],
                    false,
                ),
                ("while ! make; do sleep 1; done", &["make", "sleep"], false),
                ("{ cargo test; } > out", &["cargo"], false),
                ("[ -f x ] && test -d y && make", &["make"], false),
                ("[[ a < b && curl ]] && make", &["make"], false),
                (
                    "cargo test &> out && make |& tee x",
                    &["cargo", "make", "tee"],
                    false,
                ),
                ("cargo test # && curl x", &["cargo"], false),
                ("cat <<< text", &["cat"], false),
                ("printf x | wc -l", &["wc"], false),
                ("cargo test && $TOOL x && make", &["cargo", "make"], true),
                ("make \"${A:-b}\" && npm t", &["make", "npm"], false),
                ("make && test \"$(curl x)\" && npm t", &["make"], true),
                ("make `curl x` && npm t", &["make"], true),
                ("make ${A:-$(curl x)} && npm t", &["make"], true),
                ("diff <(curl x) y", &["diff"], true),
                ("cat << END", &["cat"], true),
                ("make && f() { curl x; }; f", &["make"], true),
                ("case x in x) curl;; esac", &[], true),
                ("'if' x", &["if"], false),
                ("make && grep \"x$\" y", &["make", "grep"], false),
                ("make && grep $'a\\'; curl' y", &["make", "grep"], true),
                ("make && A=(curl x)", &["make"], true),
                (
                    "declare A=1 && let B=2; typeset C && make",
                    &["make"],
                    false,
                ),
                ("A$B=c curl", &[], true),
                (
                    "make && for ((i=0; i<2; i++)); do curl; done",
                    &["make"],
                    true,
                ),
            ],
        );
    }

    #[test]
    fn cmd_keywords_builtins_and_variables() {
        check(
            Cmd,
            &[
                (".\\check.cmd x", &[".\\check.cmd"], false),
                ("cargo test > nul 2>&1", &["cargo"], false),
                ("cargo test & if exist x (curl y)", &["cargo"], true),
                ("for %f in (a b) do curl %f", &[], true),
                (
                    "@call check.cmd && @cargo test",
                    &["check.cmd", "cargo"],
                    false,
                ),
                (
                    "DIR && mkdir x && type y && echo. && cd.. && cargo t",
                    &["cargo"],
                    false,
                ),
                ("cargo test ; curl", &["cargo"], false),
                ("echo a ^& curl & cargo test", &["cargo"], false),
                ("echo don't & cargo test", &["cargo"], false),
                ("cargo test && %TOOL% x && make", &["cargo", "make"], true),
                ("\"%TOOL%\" x", &[], true),
                ("cargo test & rem & curl", &["cargo"], false),
                ("echo (a) & cargo test", &["cargo"], false),
                ("A=1 cargo test", &[], true),
                ("dir/b & cargo test", &["cargo"], false),
                ("cargo test & color\\check.cmd", &["cargo"], true),
                ("cd\\ & cargo test", &["cargo"], false),
                ("cargo,test", &[], true),
                ("echo %A% & cargo test", &["cargo"], false),
            ],
        );
    }

    #[test]
    fn the_folder_of_a_cd_that_can_fail_is_not_taken_for_granted() {
        let dirs = |command: &str, dialect| -> Vec<Option<PathBuf>> {
            let programs = read(command, dialect).programs;
            programs.into_iter().map(|found| found.dir).collect()
        };
        let sub = || Some(PathBuf::from("sub"));
        assert_eq!(dirs("cd sub && a && b", Cmd), [sub(), sub()]);
        for command in ["cd sub & a", "cd sub || a", "cd sub | a"] {
            assert_eq!(dirs(command, Cmd), [None], "{command}");
        }
        assert_eq!(dirs("cd sub && a & b", Cmd), [sub(), None]);
        assert_eq!(
            dirs("a & b", Cmd),
            [Some(PathBuf::new()), Some(PathBuf::new())]
        );
    }

    #[test]
    fn batch_files_are_called() {
        let root = crate::temp::folder("shell", "call");
        std::fs::create_dir(root.join("a b")).unwrap();
        for file in ["check.cmd", "tool.exe", "a b/in.bat", "\u{e9}t\u{e9}.cmd"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        for (command, expected) in [
            ("check.cmd", "call check.cmd"),
            ("check", "call check"),
            ("tool x", "tool x"),
            ("tool.exe x", "tool.exe x"),
            ("call check.cmd", "call check.cmd"),
            ("@call check.cmd & @check", "@call check.cmd & @call check"),
            (
                "\u{e9}t\u{e9} && (check x)",
                "call \u{e9}t\u{e9} && (call check x)",
            ),
            ("cd \"a b\" && in", "cd \"a b\" && call in"),
            (
                "\"a b/in.bat\" y > \"o &.txt\"",
                "call \"a b/in.bat\" y > \"o &.txt\"",
            ),
            // The task can still make this one.
            ("tool && later.cmd", "tool && call later.cmd"),
            ("tool \"50%\" ^& x", "tool \"50%\" ^& x"),
            ("call check.cmd %TEMP%", "call check.cmd %TEMP%"),
            ("echo check.cmd", "echo check.cmd"),
        ] {
            assert_eq!(with_call(command, &root).unwrap(), expected);
        }
        for command in ["check %TEMP%", "check.cmd \"a^b\"", "tool ^& x && check"] {
            let error = with_call(command, &root).unwrap_err().to_string();
            assert!(error.contains("Write `call check"), "{error}");
        }
    }

    /// `check.cmd`, `date.cmd`, `sub/in.cmd` and `a b/in.cmd` are batch files, `tool.exe` is none.
    fn checkout(name: &str) -> PathBuf {
        let root = crate::temp::folder("shell", name);
        for dir in ["sub", "a b"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        let files = ["check.cmd", "date.cmd", "sub/in.cmd", "a b/in.cmd"];
        for file in files.into_iter().chain(["tool.exe"]) {
            std::fs::write(root.join(file), "").unwrap();
        }
        root
    }

    /// Without its quotes, `call my check` starts nothing, and `call date` runs the command of cmd
    /// and reports success once the file is gone.
    #[test]
    fn a_proposed_call_keeps_the_quotes_that_the_name_needs() {
        let root = checkout("quotes");
        std::fs::write(root.join("my check.cmd"), "").unwrap();
        for (command, proposed) in [
            ("\"date\" \"a^b\"", "Write `call \"date\"` in"),
            ("\"my check\" \"a^b\"", "Write `call \"my check\"` in"),
            ("\"my check\";1 \"a^b\"", "Write `call \"my check\"` in"),
            ("\"a b/in\" \"a^b\"", "Write `call \"a b/in\"` in"),
            ("if a==a \"date\" x", "Write `call \"date\"` in"),
            ("if a==a \"my check\" x", "Write `call \"my check\"` in"),
            ("\"date\"/x", "Write `call \"date\"` and a space"),
            ("\"my check\"/x", "Write `call \"my check\"` and a space"),
            (
                "call \"my check\"/x",
                "Write `call \"my check\"` and a space",
            ),
            ("cmd /c \"date\"", "Write `cmd /c call \"date\"` in"),
            ("cmd /c \"my check\"", "Write `cmd /c call \"my check\"` in"),
            ("\"date\" /?", "as in `call \"date\" \"/?\"`"),
            ("\"my check\" /?", "as in `call \"my check\" \"/?\"`"),
            ("%A% \"my check\"", "as in `call \"my check\"`"),
            // These need none, or keep what stands around the name.
            ("\"check\" \"a^b\"", "Write `call check` in"),
            ("check;1 \"a^b\"", "Write `call check` in"),
            ("check/\"my x\"", "Write `call check` and a space"),
            ("date.cmd \"a^b\"", "Write `call date.cmd` in"),
            ("%A%\"date\" x", "Write `call %A%\"date\"` in"),
            ("if a==a %A%check", "Write `call %A%check` in"),
            ("cmd /c \"check\"", "Write `cmd /c call check` in"),
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains(proposed), "{command}: {error}");
        }
    }

    /// Behind `|| echo x` another `||` can follow that never runs, so nothing is said of the last one.
    #[test]
    fn the_refusal_of_echo_names_what_runs_after_a_failure() {
        let root = checkout("after-failure");
        for command in ["tool || echo x", "tool || echo x || other"] {
            for (dialect, runs) in [
                (Sh, "only `echo` runs behind `||`"),
                (Cmd, "only `echo` or `rem` runs behind `||`"),
            ] {
                let error = checked(command, &root, dialect).expect_err(command);
                let error = error.to_string();
                assert!(error.contains(runs), "{command}: {error}");
                assert!(!error.contains("last"), "{command}: {error}");
            }
        }
    }

    /// What the real `cmd.exe` does with the lines of this test and the next two was compared by
    /// hand; `run::worktree` runs some of them.
    #[test]
    fn a_batch_file_gets_call_also_in_unusual_places() {
        let root = checkout("places");
        for (command, expected) in [
            // `,`, `;`, `=` and every other blank end the name.
            ("check.cmd;1", "call check.cmd;1"),
            ("check,1", "call check,1"),
            ("check=1", "call check=1"),
            ("\"check.cmd\";x", "call \"check.cmd\";x"),
            ("check\u{a0}1", "call check\u{a0}1"),
            ("check,1 && check;2", "call check,1 && call check;2"),
            ("tool,x & check", "tool,x & call check"),
            (";,=check", ";,=call check"),
            ("(,check)", "(,call check)"),
            ("@\"check\"", "@call \"check\""),
            ("@@check", "@@call check"),
            ("@ @ check", "@ @ call check"),
            ("@;@check", "@;@call check"),
            ("((check))", "((call check))"),
            // A comment ends with its command only behind `call`, and is none in quotes.
            ("call rem x & check.cmd", "call rem x & call check.cmd"),
            ("call rem x | check", "call rem x | call check"),
            ("\"rem\" x & check", "\"rem\" x & call check"),
            // Unlike `rem x`, a comment right behind `rem` ends with its command.
            ("rem/x & check", "rem/x & call check"),
            ("rem.x y && check", "rem.x y && call check"),
            ("tool & rem/x & check", "tool & rem/x & call check"),
            ("cd sub & in", "cd sub & call in"),
            ("cd sub & check", "cd sub & call check"),
            ("cd sub || in", "cd sub || call in"),
            ("cd gone & cd sub & in", "cd gone & cd sub & call in"),
            ("cd a b & in", "cd a b & call in"),
            ("cd a b && in", "cd a b && call in"),
            ("cd,sub & in", "cd,sub & call in"),
            ("cd;sub & in", "cd;sub & call in"),
            ("cd/dsub & in", "cd/dsub & call in"),
            ("cd /dsub && in", "cd /dsub && call in"),
            ("cd \"a b\" & in", "cd \"a b\" & call in"),
            ("(cd sub) & in", "(cd sub) & call in"),
            ("call cd sub & in", "call cd sub & call in"),
            ("pushd sub && in", "pushd sub && call in"),
            ("pushd,sub & in", "pushd,sub & call in"),
            (
                "pushd gone & popd & pushd sub & in",
                "pushd gone & popd & pushd sub & call in",
            ),
            ("popd & check", "popd & call check"),
            // The command follows the name of a redirection at once.
            (">nul;check", ">nul;call check"),
            (">\"nul\",check", ">\"nul\",call check"),
            (">&2check", ">&2call check"),
            // Separators before the name do not count.
            (">;nul check", ">;nul call check"),
            ("> ; nul check", "> ; nul call check"),
            (">;nul;check", ">;nul;call check"),
            (">\u{e9}t\u{e9};check", ">\u{e9}t\u{e9};call check"),
            ("echo \u{e9} & >nul check", "echo \u{e9} & >nul call check"),
            (
                "echo \u{e9} & cmd /c check",
                "echo \u{e9} & cmd /c call check",
            ),
            // A file with the name of a command of cmd.
            ("date.cmd 1", "call date.cmd 1"),
            ("date.cmd;1", "call date.cmd;1"),
            ("\"date.cmd\";1", "call \"date.cmd\";1"),
            ("\"date\" x", "call \"date\" x"),
            ("cd,a b & in", "cd,a b & call in"),
            ("cd/da b & in", "cd/da b & call in"),
            ("cd /da b & in", "cd /da b & call in"),
            ("pushd,a b & in", "pushd,a b & call in"),
            ("cd ,sub & in", "cd ,sub & call in"),
            ("cd , sub && in", "cd , sub && call in"),
            ("pushd ;sub & in", "pushd ;sub & call in"),
            // cmd ends the name at the parenthesis.
            ("check(1).cmd x", "call check(1).cmd x"),
            ("cmd /c check.cmd", "cmd /c call check.cmd"),
            ("cmd.exe /d /s /c check 1", "cmd.exe /d /s /c call check 1"),
            ("cmd/ccheck", "cmd/ccall check"),
            ("\"cmd\" /r check", "\"cmd\" /r call check"),
            ("cmd,/c,check", "cmd,/c,call check"),
            ("cmd x /C @check", "cmd x /C @call check"),
            ("C:\\x\\cmd /c check", "C:\\x\\cmd /c call check"),
            ("(cmd /c check) & tool", "(cmd /c call check) & tool"),
            ("cmd /c cmd /c check", "cmd /c cmd /c call check"),
            ("cmd /c check & check", "cmd /c call check & call check"),
            ("cmd /c check 2>&1 | tool", "cmd /c call check 2>&1 | tool"),
            ("call cmd /c check", "call cmd /c call check"),
            // The last word is an argument, whatever its name.
            ("cmd,/c,check,x\\cmd", "cmd,/c,call check,x\\cmd"),
            ("cmd/c,check,x/cmd", "cmd/c,call check,x/cmd"),
            // The command ends right behind the file of a redirection.
            ("cmd /c tool >nul&check", "cmd /c tool >nul&call check"),
            (
                "cmd /c \"tool\" >nul&check",
                "cmd /c \"tool\" >nul&call check",
            ),
            (
                "cmd /c tool >\"a b\"&cmd /c check",
                "cmd /c tool >\"a b\"&cmd /c call check",
            ),
            ("cmd /c tool >>x&check", "cmd /c tool >>x&call check"),
            ("cmd /c tool 2>nul&&check", "cmd /c tool 2>nul&&call check"),
            ("cmd /c tool <nul&check", "cmd /c tool <nul&call check"),
            ("cmd /c tool >nul|check", "cmd /c tool >nul|call check"),
            ("(cmd /c tool >nul)&check", "(cmd /c tool >nul)&call check"),
            (
                "cmd /c tool >nul 2>&1&check",
                "cmd /c tool >nul 2>&1&call check",
            ),
        ] {
            assert_eq!(with_call(command, &root).expect(command), expected);
        }
    }

    /// In the real `cmd.exe` none of the lines that stay starts a file of the checkout, and with
    /// `call` most of them do.
    #[test]
    fn a_command_of_cmd_gets_no_call_when_a_file_has_its_name() {
        let root = checkout("own");
        std::fs::create_dir(root.join("time")).unwrap();
        for file in [
            "time.cmd",
            "time.x.cmd",
            "time[x.cmd",
            "time-x.cmd",
            "rem.x.cmd",
            "rem+x.cmd",
            "start.cmd",
            "dpath.cmd",
            "keys.cmd",
            "call.x.cmd",
            "dir[x.cmd",
            "echo.x.cmd",
            "sub/time.cmd",
            "time/x.cmd",
            "time/both",
            "time/both.cmd",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        for command in [
            "time /t",
            "TIME /T",
            "time/t",
            "@time /t",
            "@ @time /t",
            ";time /t",
            "time;/t",
            "time,/t",
            "time",
            "time /?",
            "time/\"t\"",
            "time.x /t",
            "time.\"x.cmd\" /t",
            "time:x /t",
            "time:x.cmd /t",
            "time[x /t",
            "time(x) /t",
            "(time /t)",
            "(time)",
            "((@time/t) & tool)",
            "cd sub & time /t",
            "cd sub && time /t",
            "tool && time /t",
            "tool || time /t",
            "tool | time /t",
            "time /t | tool",
            ">nul time /t",
            ">nul;time /t",
            "time>nul /t",
            "time /t && tool %A%",
            "cmd /c time /t",
            "cmd /c \"time /t\"",
            "call cmd /c time /t",
            "if a==a time /t",
            "if a==b (tool) else time /t",
            "for %i in (a) do @time /t",
            "for /f %i in ('time /t') do echo %i",
            "rem.x",
            "REM.x y",
            "@rem.x",
            "(rem.x)",
            "rem+x",
            "rem.x & tool",
            "cd sub & rem.x & tool",
            "if a==a rem.x",
            "start /b tool",
            "start/b tool",
            "dpath x",
            "dpath/x",
            "keys",
            "keys/x",
            "call.x",
            "dir[x",
            "echo.\"x\"",
            // The author wrote `call`.
            "call time /t",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
        for (command, expected) in [
            ("time /t && check", "time /t && call check"),
            ("check & time /t", "call check & time /t"),
            ("rem.x & check", "rem.x & call check"),
            ("time.x /t && time.cmd", "time.x /t && call time.cmd"),
            // Here cmd starts the file.
            ("time.cmd", "call time.cmd"),
            ("time.cmd /t", "call time.cmd /t"),
            ("@Time.CMD /t", "@call Time.CMD /t"),
            ("time.cmd;1", "call time.cmd;1"),
            ("time.x.cmd /t", "call time.x.cmd /t"),
            ("cd sub & time.cmd", "cd sub & call time.cmd"),
            ("\"time\" /t", "call \"time\" /t"),
            ("\"time.x\" /t", "call \"time.x\" /t"),
            ("ti\"me\" /t", "call ti\"me\" /t"),
            ("time-x /t", "call time-x /t"),
            ("rem.x.cmd", "call rem.x.cmd"),
            ("\"rem.x\"", "call \"rem.x\""),
            ("start.cmd", "call start.cmd"),
            // It can still be made before cmd gets there.
            ("rem.later.cmd", "call rem.later.cmd"),
        ] {
            // Linux tells `time.CMD` from `time.cmd`.
            if cfg!(windows) || !command.contains("CMD") {
                assert_eq!(with_call(command, &root).expect(command), expected);
            }
        }
        for (command, reason) in [
            ("time.cmd/t", "a space before the `/`"),
            ("\"time\"/t", "a space before the `/`"),
            ("call time/t", "a space before the `/`"),
            ("if a==a time.cmd", "behind `if` or `for`"),
            ("if a==a \"time\" /t", "behind `if` or `for`"),
            // Here the variable can hold the folder of the file, or a program.
            ("%A%time /t", "with `^` or `%`"),
            ("%A% time /t", "cannot tell which word"),
            // This is not certain either.
            ("ti^me /t", "with `^` or `%`"),
            ("cmd /c \"time\"", "through another `cmd`"),
            // No file starts, but the failure of the program before it is still lost.
            ("tool || rem.x", "`rem` runs behind `||`"),
            ("check & rem.x", "nothing behind one that can fail"),
            ("tool || echo.\"x\"", "`rem` runs behind `||`"),
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains(reason), "{command}: {error}");
        }
        // Elsewhere a `\` parts no folders.
        if cfg!(windows) {
            for command in ["time\\x /t", "time\\\"both\" /t", "time\\sub\\x /t"] {
                assert_eq!(with_call(command, &root).expect(command), command);
            }
            for command in [
                ".\\time /t",
                "sub\\time",
                "time\\x.cmd",
                // cmd finds a file with this name, and then looks for a program.
                "time\\both /t",
            ] {
                let expected = format!("call {command}");
                assert_eq!(with_call(command, &root).expect(command), expected);
            }
        }
    }

    #[test]
    fn batch_files_named_like_cmd_builtins_keep_their_failure() {
        let root = crate::temp::folder("shell", "builtin-files");
        for dir in ["sub", "cd", "chdir", "pushd", "popd"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        for file in [
            "title.x.cmd",
            "ver.x.cmd",
            "dir.x.cmd",
            "date.x.cmd",
            "cd.x.cmd",
            "chdir.x.cmd",
            "pushd.x.cmd",
            "popd.x.cmd",
            "echo.x.cmd",
            "color.x.cmd",
            "time.x.cmd",
            "rem.x.cmd",
            "dir.cmd",
            "dir.cmd+x.cmd",
            "dir+x.cmd",
            "title.cmd",
            "title.cmd+x.cmd",
            "title.cmd[x.cmd",
            "title.cmd]x.cmd",
            "title.x",
            "title.x+y.cmd",
            "cd.cmd",
            "cd.cmd+x.cmd",
            "date.cmd",
            "date.cmd+x.cmd",
            "rem.cmd",
            "rem.cmd+x.cmd",
            "echo.a",
            "echo.a+b.cmd",
            "cd..cmd",
            "cd...cmd",
            "sub/title.x.cmd",
            "cd/check.cmd",
            "cd/both",
            "cd/both.cmd",
            "cd/onlycmd.cmd",
            "chdir/check.cmd",
            "chdir/both",
            "chdir/both.cmd",
            "pushd/check.cmd",
            "pushd/both",
            "pushd/both.cmd",
            "pushd/onlycmd.cmd",
            "popd/check.cmd",
            "popd/both",
            "popd/both.cmd",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        for (command, expected) in [
            ("title.x.cmd", "call title.x.cmd"),
            ("ver.x.cmd", "call ver.x.cmd"),
            ("dir.x.cmd", "call dir.x.cmd"),
            ("date.x.cmd", "call date.x.cmd"),
            ("cd.x.cmd", "call cd.x.cmd"),
            ("chdir.x.cmd", "call chdir.x.cmd"),
            ("pushd.x.cmd", "call pushd.x.cmd"),
            ("popd.x.cmd", "call popd.x.cmd"),
            ("echo.x.cmd", "call echo.x.cmd"),
            ("color.x.cmd", "call color.x.cmd"),
            ("time.x.cmd", "call time.x.cmd"),
            ("rem.x.cmd", "call rem.x.cmd"),
            ("dir.x.cmd;1", "call dir.x.cmd;1"),
            ("title.x.cmd;1", "call title.x.cmd;1"),
            ("title.x.cmd;a/1", "call title.x.cmd;a/1"),
            ("title.x.cmd;\"a/b\"", "call title.x.cmd;\"a/b\""),
            ("cd.x.cmd;1", "call cd.x.cmd;1"),
            ("cd.x.cmd,sub/x", "call cd.x.cmd,sub/x"),
            ("dir.cmd+x", "call dir.cmd+x"),
            ("dir.cmd+x=a/1", "call dir.cmd+x=a/1"),
            ("title.cmd+x", "call title.cmd+x"),
            ("title.cmd+x.cmd", "call title.cmd+x.cmd"),
            ("cd.cmd+x", "call cd.cmd+x"),
            ("date.cmd+x", "call date.cmd+x"),
            ("rem.cmd+x", "call rem.cmd+x"),
            ("title.cmd[x.cmd", "call title.cmd[x.cmd"),
            ("title.cmd]x.cmd", "call title.cmd]x.cmd"),
            ("title.x+y", "call title.x+y"),
            ("echo.a+b", "call echo.a+b"),
            ("cd..cmd", "call cd..cmd"),
            ("dir.cmd;x", "call dir.cmd;x"),
            ("dir.cmd,x", "call dir.cmd,x"),
            ("dir.cmd=x", "call dir.cmd=x"),
            ("@title.x.cmd", "@call title.x.cmd"),
            ("cmd /c title.x.cmd", "cmd /c call title.x.cmd"),
            ("cd sub && title.x.cmd", "cd sub && call title.x.cmd"),
        ] {
            assert_eq!(with_call(command, &root).expect(command), expected);
            assert!(
                read(command, Cmd).programs.is_empty()
                    || matches!(
                        command,
                        "cmd /c title.x.cmd" | "time.x.cmd" | "rem.x.cmd" | "rem.cmd+x"
                    ),
                "{command}"
            );
        }
        // Only the `.cmd` file exists, or no file exists for the prefix cmd checks.
        let bare = crate::temp::folder("shell", "builtin-bare");
        std::fs::create_dir(bare.join("pushd")).unwrap();
        std::fs::write(bare.join("dir.cmd"), "").unwrap();
        std::fs::write(bare.join("dir+x.cmd"), "").unwrap();
        std::fs::write(bare.join("pushd/both.cmd"), "").unwrap();
        std::fs::write(bare.join("title.x.cmd"), "").unwrap();
        for command in ["dir+x.cmd", "dir.cmd+x", "echo.a+b", "title.x"] {
            assert_eq!(with_call(command, &bare).expect(command), command);
        }
        for command in ["cd..", "title.x", "dir.x", "cd.x"] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
        for (command, reason) in [
            ("title.x.cmd/1", "a space before the `/`"),
            ("title.x.cmd/\"1\"", "a space before the `/`"),
            ("call title.x.cmd/1", "a space before the `/`"),
            ("dir.cmd+x/1", "a space before the `/`"),
            ("call dir.cmd+x/1", "a space before the `/`"),
            ("if a==a title.x.cmd", "behind `if` or `for`"),
            ("if a==a dir.cmd+x", "behind `if` or `for`"),
            ("tool || echo.a+b", "`rem` runs behind `||`"),
            ("tool || echo.x.cmd", "`rem` runs behind `||`"),
            ("tool & echo.x.cmd", "nothing behind one that can fail"),
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains(reason), "{command}: {error}");
        }
        assert!(
            with_call("tool || echo.a+b", &bare)
                .unwrap_err()
                .to_string()
                .contains("`rem` runs behind `||`")
        );
        // `\` is a folder separator only on Windows.
        if cfg!(windows) {
            for command in [
                "cd\\check.cmd",
                "chdir\\check.cmd",
                "pushd\\check.cmd",
                "popd\\check.cmd",
                "cd\\both",
                "chdir\\both",
                "pushd\\both",
                "popd\\both",
            ] {
                let error = with_call(command, &root).expect_err(command).to_string();
                assert!(
                    error.contains("cannot tell which word"),
                    "{command}: {error}"
                );
                assert!(read(command, Cmd).programs.is_empty(), "{command}");
            }
            for command in ["cd\\check.cmd/1", "call cd\\check.cmd/1"] {
                let error = with_call(command, &root).expect_err(command).to_string();
                assert!(
                    error.contains("a space before the `/`"),
                    "{command}: {error}"
                );
            }
            for command in ["cd\\onlycmd", "pushd\\onlycmd"] {
                assert_eq!(with_call(command, &root).expect(command), command);
            }
            assert_eq!(with_call("pushd\\both", &bare).unwrap(), "pushd\\both");
            let reading = read("cd\\check.cmd & curl", Cmd);
            assert!(reading.programs.is_empty() && reading.partial);
            for command in ["title.x.cmd", "dir.cmd+x", "cd.x.cmd", "call cd\\check.cmd"] {
                let mut task = crate::task::Task::new(1, "check", "2026-01-01");
                task.accept = Some(command.into());
                let checked = super::super::programs::preflight(&task, &[], &root);
                assert_eq!(checked.skip, None, "{command}");
            }
        }
        assert_eq!(
            programs("cd\\ & cargo test", Cmd),
            (vec!["cargo".to_string()], false)
        );
    }

    #[test]
    fn a_batch_file_is_refused_where_call_is_not_certain() {
        let root = checkout("refused");
        for (command, reason) in [
            // `call` does not help here without a space.
            ("check/x", "a space before the `/`"),
            ("\"check.cmd\"/x y", "a space before the `/`"),
            ("@check/x", "a space before the `/`"),
            ("cmd /c check/x", "a space before the `/`"),
            ("date.cmd/x", "a space before the `/`"),
            // So is a quoted name of a command of cmd.
            ("\"date\"/x", "a space before the `/`"),
            ("\"date\"/x y && tool", "a space before the `/`"),
            ("da\"te\"/x", "a space before the `/`"),
            ("@\"date\"^/x", "a space before the `/`"),
            ("tool & \"date\"/x", "a space before the `/`"),
            ("if a==a \"date\"/x", "a space before the `/`"),
            ("\"check", "cannot tell which word"),
            ("ch\"eck", "cannot tell which word"),
            ("tool & check;\"x", "cannot tell which word"),
            (">out(1).txt check", "cannot tell which word"),
            (">out).txt check", "cannot tell which word"),
            ("color\\check.cmd", "cannot tell which word"),
            ("%A% check", "cannot tell which word"),
            ("tool & @%A% check", "cannot tell which word"),
            ("%A% \"check\" x", "cannot tell which word"),
            ("%A% call tool & check", "with `^` or `%`"),
            ("cmd /c \"check\"", "through another `cmd`"),
            ("cmd /d /s /c \"check 1 2\"", "through another `cmd`"),
            ("cmd /c \"tool & check\"", "through another `cmd`"),
            ("cmd /c \"cd sub && in\"", "through another `cmd`"),
            ("cmd /c \"a b/in\"", "through another `cmd`"),
            ("cmd /c \"\"a b/in\" 1\"", "through another `cmd`"),
            ("cmd /c \"check", "through another `cmd`"),
            ("cmd \"/c\" check", "through another `cmd`"),
            ("cmd >nul /c check", "through another `cmd`"),
            ("cmd /c \"if a==a check\"", "behind `if` or `for`"),
            ("if a==a cmd /c check", "behind `if` or `for`"),
            ("@ch^eck", "with `^` or `%`"),
            ("check^ 1", "with `^` or `%`"),
            ("check^,1", "with `^` or `%`"),
            ("c^md /c check", "with `^` or `%`"),
            ("cmd /c tool ^& check", "with `^` or `%`"),
            ("\"cmd /c check\"", "cannot tell which word"),
            ("\"cmd /c check 1\"", "through another `cmd`"),
            ("\"cmd /c tool & check\"", "cannot tell which word"),
            ("\"cmd /c check,x\\cmd\"", "cannot tell which word"),
            ("cmd <&3 /c check", "through another `cmd`"),
            ("%A% cmd /c \"tool & check\"", "cannot tell which word"),
            ("%ComSpec% /c check", "with `^` or `%`"),
            (
                "\"%SystemRoot%\\System32\\cmd.exe\" /c check",
                "with `^` or `%`",
            ),
            ("check%A%", "with `^` or `%`"),
            ("check,%A%", "with `^` or `%`"),
            ("cmd,/c,check,%A%", "with `^` or `%`"),
            ("cmd >logs/k.txt /c check", "through another `cmd`"),
            (
                "cmd /c \"tool\" >nul&cmd /c \"check\"",
                "through another `cmd`",
            ),
            ("%A%;x\\cmd /c check", "with `^` or `%`"),
            ("%A%;%B%,cmd /c check", "with `^` or `%`"),
            ("check.cmd;%A%", "with `^` or `%`"),
            ("check=%A:~0,1%", "with `^` or `%`"),
            ("%A%,check", "with `^` or `%`"),
            ("%A%\\later.cmd x", "with `^` or `%`"),
            ("%A%.cmd", "with `^` or `%`"),
            ("%A%check x", "with `^` or `%`"),
            ("%A%\"check\" x", "Write `call %A%\"check\"`"),
            // The variable can be blank.
            ("%A%\"date\" x", "Write `call %A%\"date\"`"),
            ("%A%\"date\"", "with `^` or `%`"),
            ("\"date\"%A% x", "with `^` or `%`"),
            ("%A%;\"date\" x", "with `^` or `%`"),
            ("@%A%da\"te\" x", "with `^` or `%`"),
            ("%A%\"date\"/x", "with `^` or `%`"),
            ("tool & %A%\"date\" x", "with `^` or `%`"),
            // So can each of several variables.
            ("%A% %A%check x", "as in `call %A%check`"),
            ("%A% %B%\"check\" x", "as in `call %B%\"check\"`"),
            ("%A% \"%B%check\"", "cannot tell which word"),
            ("%A% check%B%", "cannot tell which word"),
            ("%A% %B% >nul %A%check", "cannot tell which word"),
            ("%A% >nul;check x", "cannot tell which word"),
            ("%A% >&2check", "cannot tell which word"),
            ("%A% >nul;x & %B:x=y% check", "cannot tell which word"),
            ("%A% >n^ul;check", "cannot tell which word"),
            ("%A% >100%;check", "cannot tell which word"),
            ("%A% >n^ul;x;check", "cannot tell which word"),
            ("%A% %B%;check/x", "as in `call %B%;check` and a space"),
            ("%A% %B%\\later.cmd", "as in `call %B%\\later.cmd`"),
            ("%A% %B%check/x", "a space before the `/`"),
            ("%A% %B%\"date\" x", "cannot tell which word"),
            ("\"%A%check", "cannot tell which word"),
            ("%A% \"check", "cannot tell which word"),
            ("%A% \"%B%check", "cannot tell which word"),
            ("call %A% cmd /c check", "with `^` or `%`"),
            ("call %A% cmd /c \"check\"", "through another `cmd`"),
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(
                error.contains(reason) && error.contains("call "),
                "{command}: {error}"
            );
        }
    }

    /// `call` keeps the exit code only when a space follows the name.
    #[test]
    fn a_joined_argument_is_refused_also_behind_call() {
        let root = checkout("joined");
        for command in [
            "call check/x",
            "call check/x y",
            "call check/",
            "call check.cmd/x",
            "call \"check.cmd\"/x",
            "call \"date\"/x",
            "call da\"te\"/x",
            "call %A%\"date\"/x",
            "call date.cmd/x",
            "call check/\"x y\"",
            "call check/\"x",
            "call check^/x",
            "call check/%A%",
            "call \"%A%check\"/x",
            "call \"sub/in\"/x",
            "call later.cmd/x",
            "@call check/x",
            "call @check/x",
            "call,check/x",
            "call ;check/x;y",
            "call call check/x",
            "CALL >nul check/x",
            "call >nul;check/x",
            "(call check/x)",
            "tool && call check/x & tool",
            "cd sub & call in/x",
            "cmd /c call check/x",
            "cmd /c \"call check/x\"",
            "\"cmd /c call check/x\"",
            "call cmd /c call check/x",
            "%A% call check/x",
            "if a==a call check/x",
            "if a==b (tool) else call check/x",
            "if %A% call check/x",
            "for %i in (a) do @call check/x",
            "for /f %i in ('call check/x') do echo %i",
            // The variable can be blank.
            "call %A% check/x",
            "call %A% %B% check/x y",
            "call %A% %B%check/x",
            "call %A% >nul check/x",
            "call %A% >nul;check/x",
            "%A% call >%B:x=y% check/x",
            "%A% call >nul^;x check/y",
            "%A% call >n^ul;check/x",
            "call %A% \"check\"/x",
            "@call %A% check/x",
            "tool & call %A% check/x",
            "%A% call %B% check/x",
            "%A%call check/x",
            // Any separator parts `call` from its program, also in one word.
            "%A% call;check/x",
            "%A% call,check/x",
            "%A% call=check/x",
            "%A% call;;,check/x y",
            "%A% CALL;check/x",
            "%A% @call;check/x",
            "%A% c^all;check/x",
            "%A% call^;check/x",
            "%A% call^ check/x",
            "%A% call;^check^/x",
            "%A% call;\"check\"/x",
            "%A% call;\"date\"/x",
            "%A% call;call;check/x",
            "%A% ;call;check/x",
            "%A% >nul;call;check/x",
            "%A% >nul call;check/x",
            "%A% %B% call;check/x",
            "%A% call;%B%;check/x",
            "%A% call;%B%check/x",
            "%A% call;%B% call;check/x",
            "%A%;call;check/x",
            "%A%;%B%;call;check/x",
            "%A%call;check/x",
            "call;%A%;check/x",
            "call;%A%check/x",
            "call %A% call;check/x",
            "call^;check/x",
            "tool && %A% call;check/x",
            "(%A% call;check/x)",
            "cd sub & %A% call;in/x",
            "cmd /c %A% call;check/x",
            "if a==a call^;check/x",
            "if a==a call %A% check/x",
            "cmd /c call %A% check/x",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(
                error.contains("and a space before the `/`"),
                "{command}: {error}"
            );
        }
        // Elsewhere a `\` parts no folders, so the file is not found.
        if cfg!(windows) {
            for command in ["call .\\sub\\in/x", "cmd /c call sub\\in.cmd/x"] {
                let error = with_call(command, &root).expect_err(command).to_string();
                assert!(error.contains("and a space before the `/`"), "{error}");
            }
            // cmd starts a full path with `/` only in quotes.
            let full = root.join("check.cmd").to_str().unwrap().replace('\\', "/");
            let error = with_call(&format!("call \"{full}\"/x"), &root).unwrap_err();
            assert!(error.to_string().contains("and a space before the `/`"));
            let command = "call .\\sub\\in /x";
            assert_eq!(with_call(command, &root).unwrap(), command);
        }
    }

    #[test]
    fn a_cmd_that_stays_open_is_refused() {
        let root = checkout("open");
        for command in [
            "cmd /k tool",
            "cmd /k check",
            "cmd /k call check",
            "cmd /K \"tool x\"",
            "cmd /k",
            // This one keeps the code, but what comes to its `exit` is not followed.
            "cmd /k \"tool & exit\"",
            "cmd/k tool",
            "cmd /ktool",
            "cmd /d /k tool",
            "cmd /q/k tool",
            "cmd x /k tool /c",
            "cmd;/k;tool",
            "cmd \"/k\" tool",
            "cmd \"a/k\" /c tool",
            "\"cmd\"/k tool",
            "\"cmd /k tool\"",
            "\"cmd /k\" tool",
            "@\"cmd /c tool & cmd /k tool\"",
            "\"CMD /k tool",
            "c^md ^/k tool",
            "cmd >nul /k tool",
            "cmd 2>&1 /k tool",
            "cmd >&2/k tool",
            "cmd >logs/c.txt /k tool",
            // Where the name of the file ends is not certain here.
            "cmd >logs%A%/k /c tool",
            "cmd,/k,check,x\\cmd",
            "%ComSpec%,/k,tool",
            "%A%\\cmd.exe;/k;tool,%A%",
            "%A%,cmd /k tool",
            "%A%;x\\cmd /k tool",
            "\"%A%\";cmd /k tool",
            // The variable can hold the folder.
            "%A%cmd /k tool",
            "%A%CMD.EXE /k tool",
            "%A%cmd/k tool",
            "%A%cmd;/k;tool",
            "\"%A%cmd\" /k tool",
            "\"%A%\"cmd /k tool",
            "%A%\"cmd\" /k tool",
            "%A%c^md /k tool",
            "@%A%cmd /k tool",
            "%A:~0%cmd /k tool",
            "%A:/=\\%cmd /k tool",
            "%A%%B%cmd /k tool",
            "call %A%cmd /k tool",
            "cmd /c %A%cmd /k tool",
            "if a==a %A%cmd /k tool",
            "cmd /c \"tool\" >nul&cmd /k \"x\"",
            "cmd /c tool 2>nul&&cmd /k tool",
            ">nul;cmd /k tool",
            "@cmd.exe /k tool",
            "%ComSpec% /k tool",
            "\"%SystemRoot%\\System32\\cmd.exe\" /k tool",
            "C:\\Windows\\System32\\cmd /k tool",
            "(tool & cmd /k tool)",
            "cmd /k tool || tool",
            "call cmd /k tool",
            "cmd /c cmd /k tool",
            "cmd /c \"tool & cmd /k tool\"",
            "cmd /c rem & cmd /k tool",
            "%A% cmd /k tool",
            "%A% call cmd /k tool",
            "%A% call;cmd /k tool",
            "call %A% cmd /k tool",
            "call %A% %B%cmd /k tool",
            "if a==a cmd /k tool",
            "if a==a %ComSpec% /k tool",
            "if a==b (tool) else cmd /k tool",
            "for %i in (a) do cmd /k tool %i",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("starts `cmd /k`"), "{command}: {error}");
        }
        for command in [
            "cmd /c tool /k",
            "%A%cmd /c tool /k",
            "%A%cmd /c call check",
            "%A%tool /k x",
            "%A%cmdx /k tool",
            "cmd%A% /c tool",
            "tool %A%cmd /k x",
            "cmd /ctool/k",
            "cmd /r tool /k",
            "cmd /xk/c tool",
            "cmd / k tool",
            "cmd & tool /k",
            "tool,x\\cmd /k",
            "tool;x/cmd /k tool",
            "tool,x\\cmd /c check",
            "tool,%A%,x\\cmd /k",
            // The name of a file is no switch.
            "cmd >logs/k.txt /c tool",
            "cmd > logs/k /q 2>>\"logs/k x\" /c tool",
            "(cmd <logs/k.txt;/c tool)",
            "tool cmd /k x",
            "echo cmd /k x",
            "tool \"cmd /k x\"",
            "\"cmd.exe /k tool\"",
            "cmd /c echo cmd /k x",
            "if a==a echo cmd /k x",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
    }

    #[test]
    fn a_batch_file_behind_a_cmd_with_a_variable_needs_call() {
        let root = checkout("folder");
        for command in [
            "%A%cmd /c check",
            "\"%A%cmd\" /c check x",
            "%A%cmd.exe /d /c \"check x\"",
            "tool & %A%cmd /c check",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("call check"), "{command}: {error}");
        }
    }

    #[test]
    fn a_question_that_call_answers_is_refused() {
        let root = checkout("help");
        for command in [
            "check /?",
            "check a /?",
            "check \"a\" /?",
            "check;/?",
            "@check /?",
            "(check /?)",
            "tool & check /? & tool",
            "cd sub & in /?",
            "cmd /c check /?",
            "cmd /c cmd /c check /?",
            "call check /?",
            "call check /?x",
            "call check a/?b",
            "call check/?",
            "call check /x/?",
            "call check a;/?",
            "call check a/ ?.txt",
            "call check /;=?",
            "call check ///?",
            "call check // /?",
            "call check ^/?",
            "call check /^?",
            "call check ^\"a b^\" /?",
            "call check a ^& /?",
            "call check %A% /?",
            "call check 2>&1 /?",
            "call check 0<&1 /?",
            "call check (/?)",
            "call /? check",
            "(call check /?)",
            "@call,check,/?",
            "call call check /?",
            "call tool /?",
            "call \"tool\" a/?",
            "call %A% /?",
            "call echo /?",
            "call cmd /c check /?",
            "cmd /c call check /?",
            "cmd /c \"call check\" /?",
            "%A% call check /?",
            "if a==a call check /?",
            "for %i in (a) do call check /? %i",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(
                error.contains("help") && error.contains("\"/?\"`"),
                "{command}: {error}"
            );
        }
        for (command, expected) in [
            ("check \"/?\"", "call check \"/?\""),
            ("check \"a /? b\"", "call check \"a /? b\""),
            ("check //?", "call check //?"),
            ("check ?/", "call check ?/"),
            ("check & tool /?", "call check & tool /?"),
            ("check >nul&tool /?", "call check >nul&tool /?"),
            ("call check >nul&echo /?", "call check >nul&echo /?"),
            (
                "call check <\"a b\"&&tool /?",
                "call check <\"a b\"&&tool /?",
            ),
            ("(check) & tool /?", "(call check) & tool /?"),
            ("tool /? | check", "tool /? | call check"),
            ("cmd /c check \"/?\"", "cmd /c call check \"/?\""),
            ("tool /?", "tool /?"),
            ("tool/?", "tool/?"),
            ("cmd /c tool /?", "cmd /c tool /?"),
            ("echo /?", "echo /?"),
            ("echo call check /?", "echo call check /?"),
            ("call check \"/?\"", "call check \"/?\""),
            ("call check a\"/?\"", "call check a\"/?\""),
            ("call check \"/\"?", "call check \"/\"?"),
            ("call check /\"?\"", "call check /\"?\""),
            ("call check \"/?", "call check \"/?"),
            ("call check a^\" /?", "call check a^\" /?"),
            ("call check a//?", "call check a//?"),
            ("call check / /?", "call check / /?"),
            ("call check /a?", "call check /a?"),
            ("call check & echo /?", "call check & echo /?"),
            ("call check >logs/k.txt ?", "call check >logs/k.txt ?"),
            ("call check | tool /?", "call check | tool /?"),
        ] {
            assert_eq!(with_call(command, &root).expect(command), expected);
        }
    }

    #[test]
    fn a_call_that_starts_nothing_is_refused() {
        let root = checkout("skipped");
        for command in [
            "call @check",
            "call @tool x",
            "call (check)",
            "call ( tool )",
            "call(check)",
            "call @\"check\"",
            "call @\"check",
            "call @check\"x",
            "call ^(check\"x",
            "call ;@check",
            "call,(check)",
            "call @ check",
            "call @",
            "call @%A%",
            "call ^@check",
            "call ^(check)",
            "call >nul @check",
            "call >nul (check)",
            "call 2>&1 @check",
            "call call @check",
            "call call(check)",
            "call @call check",
            "@call @check",
            "(call @check)",
            "tool & call (check)",
            "cmd /c call @check",
            "cmd /c \"call (check)\"",
            "if a==a call @check",
            "if a==a call (tool)",
            "for %i in (a) do call @check",
            "%A% call @check",
            // The variable can be blank.
            "call %A% @check",
            "call %A% (check)",
            "call %A%@check",
            "call %A%(check)",
            "call %A% ;@check",
            "call %A% %B% @tool x",
            "call %A% %B%@check",
            "call %A% >nul @check",
            "call %A% >nul;@check",
            "call %A% >nul;(check)",
            "call %A%@\"check",
            "%A% call >%B:x=y% @check",
            "%A% call >n^ul;@check",
            "%A% call;@check",
            "%A% call;@tool",
            // cmd ends the name of the file at the separator.
            "%A% >nul;call;@tool",
            "%A% >n^ul;call;@tool",
            "%A% >n^ul,call,@tool",
            "%A% >n^ul=call=(tool)",
            "%A% >n^ul;call;(tool)",
            "%A% >n^ul;call(tool)",
            "%A% >n^ul;call @tool",
            "%A% >n^ul;call (tool)",
            "%A% >n^ul;call %B% @tool",
            "%A% >n^ul;call >nul @tool",
            "%A% >n^ul;c^all;^@tool",
            "%A% >n^ul;%B%;call;@tool",
            "%A% >n^ul;call;@check",
            "%A% >n^;x;call;@tool",
            "%A% > ;n^ul;call;@tool",
            "%A% 2>n^ul;call;@tool",
            "%A% >&2c^all;@tool",
            "%A% >nul%;call;@tool",
            "%A% >nul%;x;call;@tool",
            "%A% >nul;call;@\"tool",
            "%A% >n^ul;call;@\"tool",
            "%A% call >n^ul;(tool)",
            "%A% call >n^ul;^@tool",
            "(%A% >n^ul;call;@tool)",
            "cmd /c \"%A% >n^ul;call;@tool\"",
            "%A%;call;(check)",
            "call;%A%;@check",
            "call %A% call @check",
            "call %A% @\"check",
            "(call %A% @check)",
            "tool && call %A% (check)",
            "%A% call %B% @check",
            "%A%call @check",
            "if a==a call %A% @check",
            "if %C% call %A% @tool",
            "cmd /c call %A% @check",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("`(call check)`"), "{command}: {error}");
        }
        for command in [
            "@call check",
            "(call check)",
            "@(call check)",
            "call \"@check\"",
            "call \"(check)\"",
            "call check @x",
            "call check (x)",
            "call tool & (tool)",
            "call tool && @tool",
            "echo call @check",
            "tool call (check)",
            "call tool >out(1).txt",
            "call >out(1).txt check",
            // Here `nul(check)` is the file, and `call` has nothing to start.
            "call >nul(check)",
            "call %A% check @x",
            "call %A% >nul;check @x",
            "call %A% >n^ul;check x",
            "%A% >n^ul;call tool",
            "%A% >n^ul;call;tool",
            "%A% >n^ul;call tool @x",
            "%A% >n^ul;tool (x)",
            "%A% >n^ul;x;call;@tool",
            "%A% >n^ul;call & @tool",
            "%A% >n^ul;call >out(1).txt",
            // Behind a redirection `@call` is the name of a program.
            "%A% >n^ul;@call;@tool",
            "%A% x >n^ul;call;@tool",
            "call %A% tool (x)",
            "call tool %A% @x",
            "call %A%tool @x",
            "call %A% && @tool",
            "call %A% & (tool)",
            "(call %A%) & (tool)",
            "if a==a (call %A%) else (tool)",
            // `cmd.exe` then fails, because it finds no such file.
            "call %A% \"@check\"",
            "call %A% \"(check)\"",
            "call \"%A%\" @check",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
    }

    #[test]
    fn a_command_that_cannot_fail_is_refused() {
        let root = checkout("passes");
        for command in [
            "tool &",
            "tool & ",
            "tool&",
            "tool &;",
            "tool & @",
            "tool &,",
            "call check &",
            "check x &",
            "tool && tool &",
            "(tool) &",
            "tool ^& x &",
            "%A% x &",
            "tool & rem",
            "tool & rem x",
            "tool & rem x && tool",
            "tool & call rem x",
            // The comment follows `rem` at once.
            "tool & rem/x",
            "tool & rem/x y",
            "tool & rem.x",
            "tool & rem.",
            "tool & rem:x",
            "tool & rem+x",
            "tool & rem[x",
            "tool & rem]x",
            "tool & rem\\x",
            "tool & REM/x",
            "tool & @rem/x",
            "tool & r^em/x",
            "tool & rem/x;y",
            "tool & rem/check.cmd",
            "tool & call rem/x",
            "tool & call rem.x",
            "tool & rem/x && echo y",
            "tool & rem/x & echo y",
            "tool & (rem/x & echo y)",
            "cmd /c \"tool & rem/x\"",
            // Only the argument is in quotes, also without the closing one.
            "tool & rem/\"x\"",
            "tool & rem/\"x",
            "tool & rem/\"x & tool\"",
            "tool & rem.\"x y\" z",
            "tool & call rem/\"x\"",
            "tool & echo.\"x\"",
            "tool & echo:\"x\"",
            "tool & @echo/\"x\"",
            "tool & echo.x\"y\"",
            "tool & echo.\"/?\"",
            "tool & >nul echo.\"x\"",
            "tool & echo.\"x\" & rem/\"y\"",
            "cmd /c \"tool & rem/\"x\"\"",
            // Behind a word that can be the program, `exit` is an argument.
            "tool & %A% x exit 1 & echo done",
            "tool & %A% \"x\" exit /b 1 & echo done",
            "tool & %A% call x exit 1 & echo done",
            "tool & %A% %B% x >nul exit 1 & rem x",
            "%A% x exit 1 &",
            // cmd ignores the rest of the line from a `:` or `)` at the start of a command.
            "tool & )",
            "tool & ) x",
            "tool & ) & tool",
            "tool&)&tool",
            "tool & @) && tool",
            "tool & ;) || tool",
            "tool & ),x | tool",
            "tool & echo x & ) & tool",
            "tool || tool & ) & tool",
            "(tool) & ) & tool",
            ") & tool",
            ") tool",
            "tool & :x",
            "tool & :x & tool",
            "tool & @:x && tool",
            "tool & :\"x\" & exit /b 1",
            "tool & :x) || tool",
            "tool && tool & :x",
            ":x & tool",
            ":x && tool",
            ": x || tool",
            "@:x | tool",
            "echo x & :x & tool",
            "%A% tool & :x",
            "cmd /c \":x & tool\"",
            // So does a `rem` with a separator or nothing behind it.
            "rem x & tool",
            "rem x & cmd /k tool",
            "rem x&tool",
            "rem x && tool",
            "rem x || tool",
            "rem x | tool",
            "rem & tool",
            "@rem x & tool",
            "@ rem x & tool",
            ";rem x & tool",
            "REM x & tool",
            "r^em x & tool",
            "rem;x & tool",
            "rem,x & tool",
            "rem=x & tool",
            "rem\tx & tool",
            "rem;x.cmd & tool",
            "rem(x & tool",
            "rem x) & tool",
            "rem \"x\" & tool",
            "rem x>nul & tool",
            "rem >log x & tool",
            ">nul rem x & tool",
            ">nul;rem x & tool",
            "rem x /? & tool",
            "rem //? & tool",
            "rem \"/?\" & tool",
            "rem x & echo y & tool",
            "rem x & rem y & tool",
            "rem x & call tool",
            "rem x & (tool)",
            "rem x & >nul tool",
            "rem x & if exist y tool",
            "rem x & exit 1",
            "rem x & \"tool",
            "echo x & rem y & tool",
            "echo x && rem y & tool",
            "echo x || rem y & tool",
            "rem/x & rem y & tool",
            ":x & rem y & tool",
            // The batch file never runs either, so it gets no `call`.
            "rem x & check",
            "rem;x & check",
            "cmd /c \"rem x & check\"",
            ":x || cmd /c \"rem y & tool\"",
            "cmd /c \"rem x & tool\"",
            // This `exit` never runs.
            "tool || echo x || exit 1 & echo y",
            // In quotes, `call` is a file and `exit` its argument.
            "tool & \"call\" exit 1 & echo done",
            "tool & \"ca\"ll exit 1 & echo done",
            "tool & \"call\">nul exit 1 & echo done",
            "tool & \"call\" call exit 1 & echo done",
            "tool & call \"call\" exit 1 & echo done",
            "%A% \"call\" exit 1 & echo done",
            "tool || \"call\" exit 1 & echo done",
            "tool & echo done",
            "tool & echo",
            "tool & @echo x",
            "tool & @ echo x",
            "tool & ECHO.x",
            "tool & echo;x",
            "tool & echo(x",
            "tool & e^cho x",
            "tool & echo %ERRORLEVEL%",
            "tool & call echo x",
            "tool & >nul echo x",
            "tool & echo x >log",
            "tool & echo x && echo y",
            "tool & echo x & echo y",
            "(tool) & (echo x)",
            "tool & (echo x & echo y)",
            "tool && (echo x & echo y) & echo z",
            "tool && tool & echo x",
            "tool || tool & echo x",
            "cmd /c tool & echo x",
            "cmd /c \"tool & echo x\"",
            "cmd /c \"tool &\"",
            "cmd /c \"tool & echo x\" && echo y",
            "cmd /c \"tool & exit 1\" & echo y",
            "call cmd /c \"cmd /c \"tool & echo x\"\"",
            // Nothing before the `@` can fail, or what fails there does not decide.
            "@tool & echo x",
            "@tool && tool & echo x",
            "tool & @tool & echo x",
            "tool || @tool & echo x",
            "tool | @tool & echo x",
            "tool && tool || @tool & echo x",
            "tool || tool | @tool & echo x",
            "echo x && @tool & echo y",
            "rem/x && @tool & echo y",
            "tool | echo x && @tool & echo y",
            "tool || echo x && @tool & echo y",
            "echo x || tool && @tool & echo y",
            "echo x || @tool & tool && @tool & echo y",
            "(tool || echo x) && @tool & echo y",
            "(tool & echo x) && @tool & echo y",
            "(tool && @tool) & echo x",
            "(tool && @tool & echo x) & echo y",
            "cmd /c \"tool && @tool & echo x\" & echo y",
            // Here the `@` is no sign of its own.
            "tool && >nul @tool & echo x",
            "tool && ^@tool & echo x",
            "tool && \"@tool\" & echo x",
            // These can report success in any case, or it is not known what stands before the `@`.
            "ver && @tool & echo x",
            "cd sub && @tool & echo x",
            "start tool && @tool & echo x",
            "echo[x && @tool & echo y",
            "ver]x && @tool & echo y",
            ":x && @tool & echo y",
            "@:x && @tool & echo y",
            "tool & :x & echo)",
            "cmd /c tool && @tool & echo x",
            "%A% tool && @tool & echo x",
            "%A%(tool && @tool) & echo x",
            "tool && %A%@tool & echo x",
            // This is text for `echo`, or a group.
            "tool & echo.)",
            "tool & echo;)",
            "tool & echo )",
            "tool & echo x)",
            "tool & (echo)",
            "tool & %A%(ver & echo)",
            "tool & %A%rem x & echo)",
            "%A%exit /b 0 & tool & echo)",
            "tool & ) & echo)",
            // What follows it hides its failure.
            "tool & echo) & echo x",
            "tool & echo) || echo x",
            "tool & echo) || rem/x",
            "tool & echo x || echo)",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("write `&&`"), "{command}: {error}");
        }
        for command in [
            "tool",
            "tool & tool",
            "& tool",
            "tool && echo done",
            "tool ^&",
            "tool \"&\"",
            "tool \"&",
            "echo ok",
            "echo x & echo y",
            "echo x &",
            // Nothing that can fail stands behind these.
            "rem x",
            "rem x &",
            "rem x & echo y",
            "rem \"x & tool",
            "rem x ^& tool",
            "rem x \"& tool\"",
            // With `/?` in its first argument `rem` shows its help, and cmd reads on.
            "rem /? & tool",
            "rem;x/? & tool",
            "rem x^ /? & tool",
            "rem \"a b\"/? & tool",
            "rem %A% & tool",
            // cmd looks for a file here, and behind `call` or `^` the comment ends with its command.
            "\"rem\" x & tool",
            "\"call\" rem x & tool",
            ">nul @rem x & tool",
            "^@rem x & tool",
            "rem) & tool",
            "rem^ x & tool",
            "^ rem x & tool",
            "@^;rem x & tool",
            "rem^;x & tool",
            "call rem x & tool",
            "cmd /c rem x & tool",
            "cmd /c \"rem x & tool\" & tool",
            // The variable can hold a program, or the failure before it decides.
            "%A% rem x & tool",
            "%A%rem x & tool",
            "tool && rem x & tool",
            "tool && @tool & rem x & tool",
            "exit 1 & rem x & tool",
            "echo x >log && rem y & tool",
            "echo) && rem y & tool",
            // Known limits: `if` and `for`. In a group the `rem` hides the parenthesis.
            "if exist x rem y & tool",
            "(rem x & tool)",
            "tool & ver",
            "tool & echo x & tool",
            "tool & echo x && tool",
            "tool & echo x | tool",
            "tool & \"echo\" x",
            "tool & \"echo\" x & exit /b 1 & echo done",
            "tool & \"call\" x & exit /b 1 & echo done",
            "tool & \"call\" x || exit /b 1 & echo done",
            "tool & \"call\" exit 1",
            "tool & call exit 1 & echo done",
            "tool & \"call\" x & call exit 1 & echo done",
            // What follows `rem/x` runs, and some names can be a file.
            "rem/x & tool",
            "tool & rem/x & tool",
            "tool & rem/x && tool",
            "tool & rem.x y & call check",
            "tool & \"rem\"/x",
            "tool & rem\"/x\"",
            "tool & rem\"x\"",
            "tool & r\"em\"/x",
            "tool & echo\"x\"",
            "tool & ec\"ho.x\"",
            "tool & rem/\"x\" & tool",
            "tool & rem/\"x\" && tool",
            "tool & echo.\"x\" & tool",
            "tool & echo.^\"x & tool",
            "tool & rem.\"x.exe\"",
            "echo.\"x\" & tool",
            "tool || exit 1 & echo.\"x\"",
            "tool && @tool & echo.\"x\"",
            "cmd /c tool && @tool & rem/\"x\"",
            // In a pipe cmd does not know `rem/x`, and looks for a file `@echo` behind `>nul`.
            "tool & rem/\"x\" | echo y",
            "tool & echo y | rem/\"x\"",
            "tool & >nul @echo.\"x\"",
            // The variable can hold a program, as in `tool rem/x`, which then decides.
            "tool & %A%rem/x",
            "tool & %A% rem/x",
            "tool & %A%rem/\"x\"",
            "tool & %A%:x",
            "tool & %A%) & tool",
            "tool & %A% :x & tool",
            // Here `exit` can be the command, or the variable can hold a `@` or `if`.
            "tool & %A% exit 1 & echo done",
            "tool & %A% %B% exit 1 & echo done",
            "tool & %A% call exit 1 & echo done",
            "tool & %A% @ exit 1 & echo done",
            "tool & %A% if errorlevel 1 exit 1 & echo done",
            "tool & %A% errorlevel 1 exit 1 & echo done",
            "tool & %A% NOT exist x exit 1 & echo done",
            "tool & %A% a==b exit 1 & echo done",
            "tool & %A% ;@i^f errorlevel 1 exit 1 & echo done",
            "tool & %A% >nul exit 1 & echo done",
            "tool & %A% >out(1).txt exit 1 & echo done",
            "tool & %A% (x) exit 1 & echo done",
            "tool & %A% x & exit 1 & echo done",
            "tool & %A% x exit 1",
            "tool && @tool & %A% x exit 1 & echo done",
            "%A% tool exit 1 && @tool & echo done",
            // Elsewhere `:x` and `)` are programs that cmd does not find, or part of a name.
            "tool && :x",
            "tool || :x",
            "tool || :x || tool",
            "tool && ) & tool",
            "tool || ) & tool",
            "tool & )x & tool",
            "tool & )) & tool",
            "tool & ): & tool",
            "tool & )\"x\" & tool",
            "tool & >nul ) & tool",
            "tool & >nul :x & tool",
            "tool & call ) & tool",
            "tool & call :x & tool",
            "tool & \":x\" & tool",
            "(tool & :x)",
            // The failure decides before them.
            "tool || exit 1 & :x",
            "tool || exit 1 & ) & tool",
            "tool && @tool & :x",
            "tool && @tool & ) & tool",
            "cmd /c tool && @tool & :x",
            "cmd /c \"tool & :x\" && tool",
            "if exist x exit 1 & :x",
            // Nothing can fail here, as in `echo ok`.
            ":x",
            "echo x & :x",
            "tool & rem.exe x",
            "tool & rem.x.exe",
            "tool & call rem/x.exe",
            "tool & remx",
            "tool & echo.exe x",
            "tool & %A%",
            "tool & echo /?",
            // The line can end before its last part.
            "tool || exit /b 1 & echo done",
            "(tool || exit 1) & echo done",
            "if not exist x exit/b 1 & echo done",
            "tool & if errorlevel 1 exit /b 1",
            "tool & if errorlevel 1 (exit /b 1) else echo done",
            "tool && (echo x & echo y)",
            "tool && @(echo x & echo y)",
            "(tool && (echo x & echo y))",
            "tool && if exist x echo x & echo y",
            "tool && for %i in (a) do echo %i & echo y",
            "if exist x (tool) else (echo x & echo y)",
            "if exist x (tool) else echo x & echo y",
            "cmd /c \"tool && (echo x & echo y)\"",
            "cmd /c \"tool || exit 1 & echo x\"",
            "cmd /c \"tool & echo x\" && tool",
            "cmd /c \"tool & echo x\" & tool",
            "cmd /c \"echo x\"",
            // `@` behind `&&` holds the rest, so a failure before it decides.
            "tool && @tool & echo x",
            "tool && @tool &",
            "tool&&@tool&echo x",
            "tool && ;@tool & echo x",
            "tool && @ tool & echo x",
            "tool && @@tool & echo x",
            "tool && @>nul tool & echo x",
            "tool 2>&1 && @tool & echo x",
            "tool && @tool & @echo x",
            "tool && @tool & rem x",
            "tool && @tool & (echo x)",
            "tool && @(tool & tool) & echo x",
            "tool && @tool & tool && echo x & echo y",
            "tool && @tool || echo x & echo y",
            "tool && tool | @tool & echo x",
            "tool || tool && @tool & echo x",
            "tool || @tool && @tool & echo x",
            "tool || @tool & tool && @tool & echo x",
            "tool & tool && @tool & echo x",
            "echo x && tool && @tool & echo y",
            "@tool && @tool & echo x",
            "(tool) && @tool & echo x",
            "(tool || tool) && @tool & echo x",
            "(tool && @tool & echo x) && @tool & echo y",
            "(tool && @tool & echo x)",
            "if exist x tool && @tool & echo x",
            "cmd /c \"tool && @tool & echo x\"",
            "cmd /c \"tool && @tool & echo x\" && echo y",
            // Outside a group, `echo)` is no command of cmd, so it always fails.
            "tool & echo)",
            "tool & echo) x",
            "tool & @echo)",
            "tool & echo)>nul",
            "tool & >nul echo)",
            "tool & echo) && echo x",
            "tool & echo x & echo)",
            "(tool) & echo)",
            "cmd /c \"tool & echo)\"",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
    }

    /// `call` shows its help for a `/?` without quotes, also before a `rem`, and this fails.
    #[test]
    fn a_rem_behind_a_call_that_shows_its_help_can_fail() {
        let root = checkout("help");
        for end in [
            "/?",
            "/x /?",
            " /?",
            ";x /?",
            " x /?",
            "/x ^/?",
            "/x >nul /?",
        ] {
            // Without anything behind it, only a plain form is certain.
            let plain = !end.contains('^') && !end.contains('>');
            for call in ["call", "@call", "call call", "call >nul"] {
                for then in ["", " || exit 5"] {
                    let command = format!("tool || {call} rem{end}{then}");
                    assert_eq!(read(&command, Cmd).always_passes, None, "{command}");
                    if plain && then.is_empty() && call != "call >nul" {
                        assert_eq!(with_call(&command, &root).expect(&command), command);
                        continue;
                    }
                    let error = with_call(&command, &root).unwrap_err().to_string();
                    assert!(
                        error.contains("a `/?` without quotes"),
                        "{command}: {error}"
                    );
                }
            }
            // Without `call` it is a comment, or shows the help of `rem`, which does not fail.
            let command = format!("tool || rem{end} || tool");
            let passes = read(&command, Cmd).always_passes;
            let read_on = matches!(end, " /?");
            assert_eq!(passes.is_none(), read_on, "{command}");
        }
        for command in ["tool || call rem/x \"/?\"", "tool || call rem x //?"] {
            assert_eq!(read(command, Cmd).always_passes, Some(Passes::Echoed));
        }
    }

    /// `tool || call rem/?` is a check with a message: the help sets the exit code to 1.
    #[test]
    fn the_help_of_call_is_accepted_only_as_the_message_of_a_failure() {
        let root = checkout("message");
        for command in [
            "tool || call rem/?",
            "tool||call rem /?",
            "tool || CALL REM /? x",
            "tool || call rem x /? ",
            "tool || call rem.x /?",
            "tool || call rem/? >&2",
            "tool && tool || call rem/?",
            "tool && @tool || call rem/?",
            "tool | tool || call rem/?",
            "tool & tool || call rem/?",
            "tool || tool || call rem/?",
            "tool && echo x || call rem/?",
            "(tool) || call rem/?",
            "tool %A% || call rem/?",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
        assert_eq!(
            with_call("check || call rem/?", &root).unwrap(),
            "call check || call rem/?"
        );
        for command in [
            // Something was meant to run.
            "tool || call check /?",
            "tool || call tool /?",
            "tool || call rem.cmd /?",
            "tool || call rem/x.cmd /?",
            "tool || call remx /?",
            "tool && call check /?",
            // It is not the end of the line.
            "tool || call rem/? || echo x",
            "tool || call rem/? || tool",
            "tool || call rem/? && tool",
            "tool || call rem/? & echo x",
            "tool || call rem/? | tool",
            "(tool || call rem/?)",
            "tool || (call rem/?)",
            "cmd /c \"tool || call rem/?\"",
            "for /f %i in ('tool || call rem/?') do echo %i",
            "if exist x tool || call rem/?",
            // Nothing before it can fail, or that is not certain.
            "call rem/?",
            "tool && call rem/?",
            "echo x || call rem/?",
            "echo.\"x\" || call rem/?",
            "rem/x || call rem/?",
            "ver || call rem/?",
            "tool & echo x || call rem/?",
            "tool || echo x || call rem/?",
            "(tool || echo x) || call rem/?",
            "%A% || call rem/?",
            // It is not certain what stands there.
            "tool || %A% call rem/?",
            "tool || call %A% rem/?",
            "tool || \"call\" rem/?",
            "tool || call \"rem\"/?",
            "tool || call @rem/?",
            "tool || call;rem/?",
            "tool || call rem ^/?",
            "tool || call rem >nul /?",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(
                error.contains("a `/?` without quotes"),
                "{command}: {error}"
            );
        }
    }

    #[test]
    fn a_command_of_sh_that_ends_in_the_background_is_refused() {
        let root = Path::new("");
        for command in [
            "tool &",
            "tool& ",
            "tool && tool &",
            "server & tool &",
            "(tool) &",
            "tool \"$(x)\" &",
            "x=$(tool) &",
            "tool \\\\&",
            "tool & # x",
            "tool '#' &",
            "[[ -f x && -f y ]] &",
        ] {
            let error = checked(command, root, Dialect::Sh).expect_err(command);
            assert!(error.to_string().contains("Remove the `&`"), "{command}");
        }
        for command in [
            "tool",
            "server & tool",
            "tool & wait",
            "tool && tool",
            "tool \\&",
            "tool '&'",
            "tool # x &",
            "tool 2>&1",
        ] {
            assert_eq!(checked(command, root, Dialect::Sh).unwrap(), command);
        }
    }

    #[test]
    fn a_command_of_cmd_that_falls_back_to_echo_is_refused() {
        let root = checkout("fallback");
        for command in [
            "tool || echo failed",
            "tool && %A% >nul;@tool || echo x",
            "tool||echo x",
            "check || echo x",
            "tool x 2>&1 || echo x >log 2>&1",
            "tool || >nul echo x",
            "tool || @echo x",
            "tool || call echo x",
            "tool || echo.",
            "tool || e^cho x",
            "tool || echo a ^& b",
            "tool || echo \"/?\"",
            "tool || echo %ERRORLEVEL%",
            "tool || echo x) y",
            "tool (x || echo y)",
            "@tool && tool || echo x",
            "tool && tool || echo x",
            "tool && echo ok || echo failed",
            "tool | tool || echo x",
            "tool & tool || echo x",
            "tool & @tool || echo x",
            "tool || tool || echo x",
            "tool || echo x && echo y",
            "tool || echo x || echo y",
            // What follows the last `||` never runs.
            "tool || echo x || tool",
            "tool || echo x || @tool",
            "tool || echo x || >nul tool",
            "tool || echo x || rem/x",
            "tool || echo x || rem y",
            "tool || echo x || echo)",
            "tool || echo x || tool | tool",
            "tool || echo x || tool && tool",
            "tool || echo x || (tool)",
            "tool||echo x||(tool)",
            "tool || echo x || @(tool)",
            "tool || echo x || (tool & exit 1)",
            "tool || echo x || (tool || (tool)) && tool",
            "tool || echo x || (tool) >nul || tool",
            "tool || echo x || (tool) || echo y",
            "tool || echo x || exit 1",
            "tool || echo x || exit /b 1",
            "tool || echo x || @exit 1",
            "tool || echo x || call exit 1",
            "tool || echo x || tool && exit 1",
            "tool || echo x || exit 1 || tool",
            "tool || echo x >nul || exit 1",
            "tool || echo x 1>&2 || exit 1",
            "tool >log 2>&1 || echo x || exit 1",
            "tool %A% || echo x || exit 1",
            "tool && echo ok || echo x || exit 1",
            "tool || echo x && echo y || exit 1",
            "tool & tool || echo x || exit 1",
            "cmd /c \"tool || echo x || exit 1\"",
            // Only the argument is in quotes.
            "tool || echo.\"x\"",
            "tool || echo:\"x",
            "tool || echo.\"x\" && echo y",
            "tool || echo.\"%A%\"",
            "tool || echo.\"x\" || exit 1",
            // `rem` cannot fail either.
            "tool || rem/x",
            "tool || rem x",
            "tool || rem",
            "tool || rem;x",
            "tool || rem,x",
            "tool || rem=x",
            "tool || rem.x",
            "tool || rem:x",
            "tool || rem\\x",
            "tool || rem+x",
            "tool || rem[x",
            "tool || rem]x",
            "tool || @rem/x",
            "tool || @rem x",
            "tool || REM/x",
            "tool || r^em/x",
            "tool || call rem/x",
            "tool || call rem x",
            "tool || >nul rem/x",
            "tool || >nul rem x",
            "tool || rem/x >nul",
            "tool || rem/\"x\"",
            "tool || rem \"x\"",
            "tool || rem/x)",
            "tool || rem x)",
            "tool || rem/x && echo y",
            "tool || echo x && rem/y",
            "tool || rem/x && @tool || echo y",
            "tool || rem/x || tool",
            "tool || rem/x || exit 1",
            "tool || call rem x || exit 1",
            "tool || call ^ rem x",
            // cmd ignores all behind this one.
            "tool || rem x || exit 1",
            "tool || rem x & tool",
            "tool || rem x && tool",
            "tool || rem x | tool",
            "tool & tool || rem/x",
            "tool && tool || rem x",
            "echo x && @tool || rem/y",
            "check || rem/x",
            "cmd /c \"tool || rem/x\"",
            "cmd /c \"rem x & tool\" || echo y || tool",
            // Behind a word that can be the program, `exit` is an argument.
            "%A% x exit 1 || echo y",
            "tool || echo x && echo y || tool",
            "cmd /c \"tool || echo x || tool\"",
            // This is text for `echo`.
            "tool || echo.)",
            "tool || echo;)",
            "tool || echo )",
            "tool || echo:) x",
            "tool || @echo.)",
            "tool || call echo.)",
            "tool || echo.) || tool",
            "tool || echo) || echo x",
            // Here the failure of the first program does not decide, or the `@` holds nothing.
            "tool || echo x && @echo y",
            "tool || echo x && @tool || echo y",
            "tool || echo x && echo y | @tool || echo z",
            "echo x && @tool || echo y",
            "echo.\"x\" && @tool || echo y",
            "rem/x && @tool || echo y",
            "(echo x) && @tool || echo y",
            "tool & echo x && @tool || echo y",
            "echo x && @tool | tool || echo y",
            "tool | @tool || echo x",
            "tool | @tool && tool || echo x",
            "tool | @tool || echo x || tool",
            "tool && >nul @tool || echo x",
            "tool && 2>nul @tool || echo x",
            "tool && ^@tool || echo x",
            "tool || >nul @echo x || echo y",
            "tool || ^@echo x || echo y",
            "tool || >nul @echo x && echo y || echo z",
            "tool || echo x || >nul @echo y",
            "tool || @@echo x",
            // Nothing before the `||` can fail, or that is not certain.
            "tool || ver || >nul @echo x",
            "cmd /c tool | echo x || >nul @echo y",
            "%A%tool || >nul @echo x",
            // A `@` in the variable makes it `tool | (tool || >nul @echo x)`, which cannot fail.
            "tool | %A%tool || >nul @echo x",
            "(tool) || echo x",
            "(tool && tool) || echo x",
            "type x || echo x",
            "%A% x || echo x",
            "cmd /c tool || echo x",
            "cmd /c \"tool || echo x\"",
            "cmd /c \"tool || echo x",
            "cmd /c \"tool || echo x\" && echo y",
            "cmd /c \"tool || echo x\" || echo y",
            "cmd /c \"cmd /c \"tool || echo x\"\"",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("Remove the `|| echo`"), "{command}: {error}");
        }
        // Here the single `&` is named, whose result is only `echo` too.
        let error = with_call("tool || echo x & echo y", &root).unwrap_err();
        assert!(error.to_string().contains("ends with `&`"));
        for command in [
            "tool || tool",
            "tool || echo x && tool",
            "tool || echo x && @tool",
            "tool || echo x || tool & tool",
            "tool || echo x & tool",
            "tool || echo x | tool",
            "tool || echo x | echo y",
            "tool || ver",
            "tool || call",
            // What follows this `rem` runs, or cmd looks for a file.
            "tool || rem/x && tool",
            "tool || rem/x & tool",
            "tool || rem/x | tool",
            "tool || call rem x & tool",
            "tool || call rem x && tool",
            "tool || rem /? & tool",
            "tool || rem/? & tool",
            "tool || rem %A% & tool",
            "tool || rem)",
            "tool || call rem)",
            "tool || >nul @rem x",
            "tool || >nul @rem/x",
            "tool || ^@rem/x",
            "tool || ^ rem x",
            "tool || ^;rem/x",
            "tool || \"rem\" x",
            "tool || \"rem\"/x",
            "tool || rem\"x\"",
            "tool || \"call\" rem/x",
            "tool || \"call\" rem x",
            "tool || remx",
            "tool || rem.exe x",
            "tool || %A%rem/x",
            "tool || %A% rem x",
            "tool || rem/x >log || exit 1",
            "tool || exit 1 || rem x",
            "tool | rem x",
            "tool && rem x",
            // In a pipe cmd does not know these, and the line then ends with a failure.
            "tool | rem/x || rem y",
            "rem/x | tool || rem/y",
            "tool | echo) || rem x",
            "tool && @tool || rem/x",
            "tool && @tool || rem x",
            "if exist x tool || rem x",
            "(tool || rem/x)",
            "echo x || echo y",
            "tool || echo /?",
            "tool || echo x && echo/?",
            "tool || \"echo\" x",
            "tool || echo.exe x",
            "tool || echo)",
            "tool || echo) x",
            "tool || e^cho)",
            "tool || %A% echo x",
            "tool \"|| echo x\"",
            "tool \"a\" \"|| echo x\"",
            "tool ^|^| echo x",
            // The line can end before it.
            "tool || exit /b 1",
            "tool || (echo failed & exit /b 1)",
            "tool && tool || (echo failed & exit /b 1)",
            "cmd /c \"tool || (echo failed & exit /b 1)\"",
            "tool || echo x & exit /b 1",
            "tool || exit /b 1 || echo x",
            "tool || exit /b 1 & tool || echo x",
            "echo x || exit 1",
            "tool || (echo x) || exit 1",
            "tool || echo x || exit 1 & tool",
            "tool || echo x || (tool) & tool",
            "tool || echo x || (tool) & exit 1",
            "tool || echo x && tool || exit 1",
            "tool || echo x & tool || exit 1",
            "tool || echo x | tool || exit 1",
            "tool || exit 1 || echo x || exit 1",
            // This `echo` can fail, or a variable can hold another command.
            "tool || echo x >log || exit 1",
            "tool || >log echo x || (tool)",
            "tool || echo x >&3 || exit 1",
            "tool || echo %A% || exit 1",
            "tool || echo x || (tool %A%)",
            "tool || echo.\"x\" || %A% tool",
            "tool || echo x || %A% tool || (tool)",
            "tool || echo x || %A% tool exit 1",
            "tool || >nul @echo x || exit 1",
            "tool || echo) || exit 1",
            // `@` holds the rest, so the failure of the first program decides.
            "tool && @tool || echo x",
            "tool && @(tool) || echo x",
            "tool && ;@tool || echo x",
            "tool && @tool & tool || echo x",
            "tool && tool | @tool || echo x",
            "tool | @tool && @tool || echo x",
            "tool | @tool && >nul @tool || echo x",
            "tool && (tool || tool) | @tool || echo x",
            "tool || echo x && tool && @tool || echo y",
            "tool && @>nul tool || echo x",
            "echo x && tool && @tool || echo y",
            "echo x && @tool && @tool || echo y",
            "tool && @tool & echo x && @tool || echo y",
            "tool && @tool || echo x || exit 1",
            "tool && @tool || echo x || (tool)",
            "ver && @tool || echo y",
            "echo x >log && @tool || echo y",
            "echo x %A% && @tool || echo y",
            "echo x && @tool && %A%tool || echo y",
            "echo) && @tool || echo y",
            "echo /? && @tool || echo y",
            "rem/x | tool && @tool || echo y",
            "tool && %A% @tool || echo x",
            // Here cmd looks for a program `@echo`, or stops at one that it does not find.
            "tool || >nul @echo x",
            "tool || >nul;@echo x",
            "tool || 2>nul @echo.x",
            "tool || >nul @@echo x",
            "tool || >nul @echo x >nul",
            "tool || ^@echo x",
            "tool || @^@echo x",
            "tool && tool || >nul @echo x",
            "tool | tool || ^@echo x",
            "tool || >nul @echo x && echo y",
            "tool || echo x && ^@echo y",
            "tool || >nul @echo x || tool",
            "tool || >nul @echo.)",
            "tool || @ >nul @echo.)",
            "tool || ^@echo.)",
            "tool || >nul @ echo.)",
            "tool || echo x && >nul @echo y",
            "tool | >nul @tool || echo x",
            "tool && >nul @tool | tool || echo x",
            "tool | @tool || >nul @echo x",
            "tool || >nul @echo x && echo y || tool",
            "tool || echo) | tool || echo x || tool",
            "tool || rem/x | tool || echo.)",
            "tool || \"echo\" x | tool || echo.)",
            "cd sub && @tool || echo x",
            // Known limits: groups, `if` and `for`.
            "(tool || echo x)",
            "tool || (echo x)",
            "tool || echo x || if exist x tool",
            "tool || echo x || (if exist x tool)",
            "echo x && @tool || echo y || exit 1",
            "tool && (tool || echo x)",
            "if exist x tool || echo x",
            "if exist x (tool) else tool || echo x",
            "for %i in (a) do tool %i || echo x",
            "tool || if exist x echo x",
            "tool || cmd /c \"echo x\"",
            "cmd /c \"tool || echo x\" && tool",
            "cmd /c \"(tool || echo x)\"",
            // cmd refuses these itself.
            "|| echo x",
            "tool || || echo x",
            "tool && || echo x",
            "tool || echo x ||",
            "tool || echo x || || tool",
            "tool || echo x || ()",
            "tool || echo x || (tool",
            "tool || echo x || (tool &)",
            "tool || echo x &&",
            "tool || echo x >",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
    }

    #[test]
    fn a_command_of_sh_that_falls_back_to_echo_is_refused() {
        let root = Path::new("");
        for command in [
            "tool || echo failed",
            "tool||echo x",
            "tool || echo x;",
            "tool || echo x # y",
            "tool || echo x >&2",
            "tool || >log echo x",
            "tool || \"echo\" x",
            "tool || echo \"$A ${B}\"",
            "tool || echo $?",
            "tool || echo exit $?",
            "tool || echo \"failed: $?\"",
            "tool || echo \"${A}: $?\"",
            "A=1 tool \"$B\" || echo x",
            "! tool || echo x",
            "test -f x || echo x",
            "command -v tool >/dev/null || echo x",
            "cd sub || echo x",
            "tool && tool || echo x",
            "tool && echo ok || echo failed",
            "tool; tool || echo x",
            "tool & tool || echo x",
            "tool | tool || echo x",
            "tool || tool || echo x",
            "tool || echo x && echo y",
            "tool || echo x || echo y",
            "tool \"a || b\" || echo x",
            "(tool; tool) || echo x",
            "{ tool; } || echo x",
            "(tool) >log || echo x",
            "{ tool; } 2>&1 || echo x",
            "if tool; then tool; fi >log 2>&1 || echo x",
            "(tool); tool || echo x",
            // Without arguments for the shell the loop does not run.
            "for i do exit 1; done; tool || echo x",
            "if tool; then tool; fi || echo x",
            "for i in a b; do tool $i; done || echo x",
            "while tool; do tool; done; tool || echo x",
            // What follows the last `||` never runs.
            "tool || echo x || tool",
            "tool || echo x || tool;",
            "tool || echo x || tool | tool",
            "tool || echo x || ! tool",
            "tool || echo x || [[ -f x ]]",
            "tool || echo x || A=1 tool",
            "tool || echo x || $TOOL",
            "tool || echo x || >log",
            "tool || echo x || tool && echo y",
            // Not even an `exit`.
            "tool || echo x || exit 1",
            "tool||echo x||exit 1",
            "tool || echo x >&2 || exit 1",
            "tool || echo x >/dev/null 2>&1 || exit 1",
            "tool >log 2>&1 || echo x || exit 1",
            "tool \"${A}\" || echo \"$B\" || exit 1",
            "$TOOL x || echo x || exit 1",
            "tool && echo ok || echo x || exit 1",
            "tool || echo x && echo y || exit 1",
            "tool || echo x || ! exit 1",
            "tool || echo x || A=1 exit 1",
            "tool || echo x || command exit 1",
            "tool || echo x || $A exit 1",
            "tool || echo x || exit 1 || tool",
            "tool || echo x || exit 1 && echo y",
            "tool || echo x || exit 1; echo y",
            "tool || echo x || set -e",
            "tool || echo x || tool; echo y",
            // The last list has only `echo` too.
            "tool || echo x; echo y",
            "tool || echo x; echo y; echo z",
            "tool || echo x; >log echo y",
            "tool || echo x; echo y || tool",
            "tool || echo x; tool || echo y",
            "tool || >log; echo x",
            "tool || echo ${?}",
            "tool || echo \"failed: ${?}\"",
            "tool || LC_ALL=C echo x",
            "tool || A=1 B=\"$C\" echo x",
            "tool || A='1 2' echo x",
            "tool || command echo x",
            "tool || command command echo x",
            "tool || LC_ALL=C command >&2 echo x",
            "$TOOL x || echo x",
            "\"$TOOL\" x || echo x",
            "${TOOL:-make} x || echo x",
            "./tool$EXT || echo x",
            "$TOOL x || echo \"exit $?\"",
            "[[ -f x ]] || echo x",
            "[[ -f x && ! -f $y || a < b ]] || echo x",
            "! [[ -f x ]] >log || echo x",
            "if [[ -f x ]]; then tool; fi || echo x",
            "{ (tool) } || echo x",
            "{ { tool; } } || echo x",
            "{ if tool; then tool; fi } || echo x",
            "if (tool) then tool; fi || echo x",
            "if (tool) then (tool) elif (tool) then (tool) else (tool) fi || echo x",
            "while (tool) do tool; done || echo x",
        ] {
            let error = checked(command, root, Sh).expect_err(command).to_string();
            assert!(error.contains("Remove the `|| echo`"), "{command}: {error}");
        }
        // Here the shell does not even wait.
        let error = checked("tool || echo x &", root, Sh).unwrap_err();
        assert!(error.to_string().contains("Remove the `&`"));
        for command in [
            "tool || tool",
            "tool || true",
            "tool || :",
            "tool || echo x; tool",
            "tool || echo x; >log",
            "tool || echo x && tool",
            "tool || echo x || tool && tool",
            "tool || echo x || tool; tool",
            "tool || echo x || [[ -f x && -f y ]] || tool",
            "tool || echo x | tool",
            "tool || ! echo x",
            "tool || echo x; ! echo y",
            "tool || echo x; echo y && tool",
            "tool || echo x; echo y | tool",
            "tool || command -v echo",
            "tool || command A=1 echo x",
            "tool || \"A=1\" echo x",
            "tool || A\\=1 echo x",
            "tool || command ! echo x",
            // Some shells do not run `echo` when the variable cannot be set.
            "tool || UID=1 echo x",
            "tool || OPTIND=x echo x",
            "tool || BASH_ARGV=x echo x",
            "echo x || echo y",
            "tool \"|| echo x\"",
            "tool '|| echo x'",
            "tool \\|\\| echo x",
            "tool # || echo x",
            "tool || echo x # y\ntool",
            // The shell can end before it.
            "tool || { echo failed; exit 1; }",
            "tool && tool || { echo failed; exit 1; }",
            "tool || echo x; exit 1",
            "tool || exit 1; tool || echo x",
            "(tool || exit 1) || echo x",
            "set -e; tool; tool || echo x",
            "set -o errexit; tool; tool || echo x",
            "exec tool || echo x",
            "command exit 1 || echo x",
            "eval \"$A\" || echo x",
            ". ./tool || echo x",
            "trap 'exit 1' EXIT; tool || echo x",
            "readonly A=1; A=2 || echo x",
            "shift 2 || echo x",
            "tool \"${A:?}\" || echo x",
            "tool || echo ${A?not set}",
            "tool || echo \"$? ${A:?}\"",
            "tool || echo ${??}",
            "tool || A=${B:?} echo x",
            "tool || command exit 1",
            "echo x || exit 1",
            "tool || exit 1 || echo x || exit 1",
            "tool || echo x || exit 1; tool",
            "tool || echo x || exit 1; exit 1",
            "tool || echo x || exit 1 && exit 1",
            "tool || echo x || exit 1 & exit 1",
            "tool || echo x && tool || exit 1",
            "tool || echo x | tool || exit 1",
            "tool || echo x; tool || exit 1",
            "set -e; tool; echo done",
            "set -e; tool || echo x || exit 1",
            "$A exit 1 || echo x || exit 1",
            // This `echo` can fail.
            "tool || echo x >log || exit 1",
            "tool || >log echo x || exit 1",
            "tool || echo x >&- || exit 1",
            "tool || echo x >&3 || exit 1",
            "tool || echo $[1/0] || exit 1",
            "tool || echo ${A:=1} || exit 1",
            "tool || echo x || [[ -f x || exit 1 ]]",
            "tool && echo ok || exit 1",
            "[ -f x ] || exit 1; tool",
            "$A exit 1 || echo x",
            "A=exit; tool; $A $? || echo x",
            "for i in exit; do $i 1; done || echo x",
            "${A:-exit} 1 || echo x",
            "[[ -f x && exit ]] || echo x",
            "[[ -n ${A:?} ]] || echo x",
            "if (cd sub && test -f bad) then exit 1; fi; tool || echo x",
            "if { tool; } then exit 1; fi; tool || echo x",
            "if (tool) >log then exit 1; fi; tool || echo x",
            "if if tool; then tool; fi then exit 1; fi; tool || echo x",
            "while (tool) do exit 1; done; tool || echo x",
            // Not read, or not certain.
            "tool $(x) || echo x",
            "tool `x` || echo x",
            "tool || echo \"$(x)\"",
            "tool || $A echo x",
            "f() { tool; }; f || echo x",
            "case x in x) tool;; esac || echo x",
            "[[ -f x || echo x ]]",
            "[[ -f x ]] y || echo x",
            "[[ x =~ (a|b) ]] || echo x",
            "[[ x || ]] || echo x",
            "if [[ -f x ]] then exit 1; fi; tool || echo x",
            // Known limits: groups, `if` and loops.
            "(tool || echo x)",
            "tool || (echo x)",
            "{ tool || echo x; }",
            "tool || { echo x; }",
            "tool || echo x || (tool)",
            "tool || echo x || { exit 1; }",
            "if tool; then tool || echo x; fi",
            "if tool; then tool; else tool || echo x; fi",
            "for i in a; do tool || echo x; done",
            // sh refuses these itself.
            "|| echo x",
            "tool || || echo x",
            "tool || echo x ||",
            "(tool) } || echo x",
            "(tool) then tool || echo x",
            "tool; ; tool || echo x",
            "tool || echo x &&",
            "tool || echo x >",
            "tool || echo x )",
            "(tool || echo x",
            "{ tool || echo x",
        ] {
            assert_eq!(checked(command, root, Sh).expect(command), command);
        }
    }

    #[test]
    fn a_command_of_sh_that_ends_in_a_list_of_echo_is_refused() {
        let root = Path::new("");
        for command in [
            "tool; echo done",
            "tool;echo done;",
            "tool & echo done",
            "tool&echo done",
            "tool; echo done # x",
            "tool; echo done >&2",
            "tool; echo $?",
            "tool; echo exit $?",
            "tool; echo \"$A ${B}: ${?}\"",
            "tool; \"echo\" x",
            "tool; echo a[0]",
            "tool; echo x; echo y",
            "tool; echo x && echo y",
            "tool; tool; echo x",
            "tool && tool; echo x",
            "tool || tool; echo x",
            "tool | tool; echo x",
            "tool & tool & echo x",
            "tool & wait; echo x",
            "tool & wait $!; echo x",
            "tool || echo x; tool; echo y",
            "tool || echo x & echo y",
            "tool | echo x; echo y",
            "! tool; echo x",
            "tool; A=1 echo x",
            "tool; A=1; echo x",
            "tool; command echo x",
            "A=1; tool; echo x",
            "A=1 tool; echo x",
            "$TOOL x; echo exit",
            "tool ${A:-1} ${B%.x} ${#C} $1; echo x",
            "tool 'a[1/0]'; echo x",
            "tool \"a; echo x\"; echo y",
            "tool >log 2>&1; echo x",
            "tool &>log; echo x",
            // As with `|| echo`: a failure of `tool` is lost, whatever the file does.
            "tool; echo x >log",
            "tool; >log echo x",
            "tool; echo x &>/dev/null",
            "cd sub; echo x",
            "test -f x; echo x",
            "[[ -f x && -f y ]]; echo x",
            "(tool); echo x",
            "{ tool; echo x; }; echo y",
            "if tool; then echo x; fi; echo done",
            "for i in a b; do tool $i; done; echo done",
            "while tool; do tool; done & echo done",
            // What follows this `||` never runs.
            "tool; echo x || exit 1",
            "tool; echo x >&2 || exit 1",
            "tool >log; echo x || exit 1",
            "tool; echo x || tool",
            "tool; echo x || exit 1; echo y",
            "tool || echo x >log; echo y || exit 1",
            "tool; echo x || A[1]=x ${B/x/y}",
            // sh refuses it itself.
            "(tool ||); echo x",
        ] {
            let error = checked(command, root, Sh).expect_err(command).to_string();
            assert!(error.contains("Write `&&`"), "{command}: {error}");
        }
        // The other reasons keep their own advice.
        for (command, advice) in [
            ("tool; tool || echo x", "Remove the `|| echo`"),
            ("tool; echo x || echo y", "Remove the `|| echo`"),
            ("tool; echo x &", "Remove the `&`"),
        ] {
            let error = checked(command, root, Sh).expect_err(command).to_string();
            assert!(error.contains(advice), "{command}: {error}");
        }
        for command in [
            "tool; tool",
            "tool && echo done",
            "tool;",
            "tool; # echo x",
            "tool # ; echo x",
            "tool '; echo x'",
            "tool \\; echo x",
            "tool; echo x\ntool",
            // Nothing before it can fail.
            "echo x; echo y",
            "echo x & echo y",
            "A=1; echo x",
            // The last list can fail.
            "tool; ! echo x",
            "tool; echo\\",
            "tool; echo x && tool",
            "tool; echo x | tool",
            "tool; echo x; tool",
            "tool & echo x; wait $!",
            "tool; echo x >log || tool",
            "tool; echo x >log || exit 1",
            "tool; echo x || tool && tool",
            "tool; echo x &>log tool",
            // The shell can end before it.
            "set -e; tool; echo x",
            "tool || exit 1; echo x",
            "tool || { echo failed; exit 1; }; echo x",
            "(tool || exit 1); echo x",
            "tool; echo x; exit 1",
            "trap 'exit 3' EXIT; tool; echo x",
            "exec tool; echo x",
            ". ./tool; echo x",
            "eval \"$A\"; echo x",
            "$A exit 1; echo x",
            "A=exit; tool; $A 1; echo x",
            "tool ${A:?}; echo x",
            "tool ${A/x/y}; echo x",
            "tool ${!A}; echo x",
            "tool ${#A%x}; echo x",
            "tool ${A[1]}; echo x",
            "tool ${1A}; echo x",
            "tool ${1:=x}; echo x",
            "tool $[1/0]; echo x",
            "tool; echo ${A/x/y}",
            "UID=1; tool; echo x",
            "tool; UID=1; echo x",
            "A[1/0]=x; tool; echo x",
            "test -v 'A[1/0]'; echo x",
            "[[ A[1/0] -eq 1 ]]; echo x",
            "printf -v A[1/0] x; echo x",
            // Not read.
            "tool $(x); echo x",
            "tool `x`; echo x",
            "f() { tool; }; f; echo x",
            "case x in x) tool;; esac; echo x",
            "tool <<x; echo x",
            // Known limits: groups, `if` and loops, and `echo` in a pipe.
            "(tool; echo x)",
            "{ tool; echo x; }",
            "if tool; then tool; echo x; fi",
            "for i in a; do tool; echo x; done",
            "tool; (echo x)",
            "tool; echo x | echo y",
            // sh refuses these itself.
            "; echo x",
            "tool; ; echo x",
            "tool & ; echo x",
            "tool; echo x )",
            "(tool; echo x",
            "tool; echo x >",
        ] {
            assert_eq!(checked(command, root, Sh).expect(command), command);
        }
    }

    #[test]
    fn a_long_command_of_sh_is_read_at_once() {
        for word in [
            "tool; ",
            "tool & ",
            "echo x || ",
            "tool ${A:-1} a[1]; ",
            "(",
            "{ ",
            "$A[",
        ] {
            let command = word.repeat(8000 / word.len()) + "tool; echo x";
            let before = std::time::Instant::now();
            read(&command, Sh);
            assert!(before.elapsed().as_secs() < 5, "{word}");
        }
    }

    #[test]
    fn a_stream_right_behind_a_quote_is_not_part_of_the_name() {
        let root = checkout("stream");
        for (command, expected) in [
            ("\"check\"2>&1", "call \"check\"2>&1"),
            ("\"check\"2>nul x", "call \"check\"2>nul x"),
            ("\"check.cmd\"0<nul", "call \"check.cmd\"0<nul"),
            ("ch\"eck\"2>>log", "call ch\"eck\"2>>log"),
            ("@\"check\"2>nul", "@call \"check\"2>nul"),
            ("(\"check\"2>nul)", "(call \"check\"2>nul)"),
            ("tool & \"check\"2>nul", "tool & call \"check\"2>nul"),
            (
                "\"check\"2>nul&&\"check\"1>nul",
                "call \"check\"2>nul&&call \"check\"1>nul",
            ),
            ("cd \"sub\"2>nul && in", "cd \"sub\"2>nul && call in"),
            ("call \"check\"2>&1", "call \"check\"2>&1"),
            ("\"tool\"2>&1", "\"tool\"2>&1"),
            // These name another file.
            ("\"check\"2", "\"check\"2"),
            ("\"check\"12>nul", "\"check\"12>nul"),
            ("\"check\"^2>nul", "\"check\"^2>nul"),
            ("\"check\"2^>nul", "\"check\"2^>nul"),
            ("check2>nul", "check2>nul"),
        ] {
            assert_eq!(with_call(command, &root).expect(command), expected);
        }
        for command in [
            "if a==a \"check\"2>nul",
            "cmd /c \"check\"2>nul",
            "cmd /c \"tool && check\"2>&1",
            "cmd /c \"cd sub && call check & check\"2>nul x",
            "\"cmd /c tool && check\"2>nul",
            "cmd /c \"check\" >\"log.txt\"",
            "cmd /c \"tool && check\" 2>\"err.log\"",
            "cmd /c \"tool && check\"2>\"err.log\" x",
            "\"cmd /c tool && check\" >\"log.txt\"",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("call check"), "{command}: {error}");
        }
        for command in [
            "cmd /c \"call check\" >\"log.txt\"",
            "cmd /c \"tool && call check\"2>\"err.log\"",
            "cmd /c \"tool\" >\"check.cmd\"",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
        let error = with_call("\"cmd\"2>nul /k tool", &root).unwrap_err();
        assert!(error.to_string().contains("starts `cmd /k`"));
        // The agent is not allowed to run what was found only for `call`.
        check(
            Dialect::Cmd,
            &[
                ("\"tool\"2>&1", &[], true),
                ("\"tool\"2>nul && npm test", &["npm"], true),
                ("tool \"a\"2>nul && npm test", &["tool", "npm"], false),
                ("\"tool\"12>nul", &["tool12"], false),
                ("\"call\"2>nul tool", &[], true),
                ("\"cd\"2>nul sub && tool", &[], true),
            ],
        );
    }

    /// The tables above against the real `cmd.exe`, which here starts what sb would refuse.
    #[cfg(windows)]
    #[test]
    fn cmd_loses_the_exit_code_where_a_line_is_refused() {
        use std::os::windows::process::CommandExt as _;
        let root = crate::temp::folder("shell", "real");
        // It fails, but ends with a bare `exit /b`.
        let batch = "@echo off\r\necho ran > \"%~dp0ran.txt\"\r\ncmd /c exit 3\r\nif errorlevel 1 exit /b\r\n";
        for file in ["check.cmd", "date.cmd"] {
            std::fs::write(root.join(file), batch).unwrap();
        }
        let ran = root.join("ran.txt");
        let system = format!("{}\\System32\\", std::env::var("SystemRoot").unwrap());
        let run = |line: &str| {
            let _ = std::fs::remove_file(&ran);
            let status = std::process::Command::new("cmd")
                .raw_arg(format!("/D /S /C \"{line}\""))
                .current_dir(&root)
                .env_remove("NoDefaultCurrentDirectoryInExePath")
                .env("SB_DIR", &system)
                .env("SB_BLANK", " ")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            (status.unwrap().code(), ran.exists())
        };
        for (line, result) in [
            ("call check/x", (Some(0), true)),
            ("cmd /c \"echo x && check\"2>&1", (Some(0), true)),
            ("cmd /c \"echo x && check\" >\"log\"", (Some(0), true)),
            ("@call \"check\"/x", (Some(0), true)),
            ("cmd /c call check/x", (Some(0), true)),
            ("\"date\"/x", (Some(0), true)),
            ("call \"date\"/x", (Some(0), true)),
            ("%SB_BLANK%\"date\" x", (Some(0), true)),
            ("%SB_BLANK%\"date\"/x", (Some(0), true)),
            ("%SB_BLANK%check x", (Some(0), true)),
            ("%SB_BLANK%\"check\" x", (Some(0), true)),
            ("%SB_BLANK% %SB_BLANK%check x", (Some(0), true)),
            ("%SB_BLANK% \"check", (Some(0), true)),
            ("if a==a %SB_BLANK%check x", (Some(0), true)),
            ("if a==a %SB_BLANK%\"check\" x", (Some(0), true)),
            ("call %SB_BLANK% check/x", (Some(0), true)),
            ("call %SB_BLANK% >nul;check/x", (Some(0), true)),
            ("%SB_BLANK% >nul;check x", (Some(0), true)),
            // `call` and its program in one word.
            ("%SB_BLANK% call;check/x", (Some(0), true)),
            ("%SB_BLANK% call,;=check/x", (Some(0), true)),
            ("%SB_BLANK% @c^all;check/x", (Some(0), true)),
            ("%SB_BLANK% call^;check/x", (Some(0), true)),
            ("%SB_BLANK% >nul;call;check/x", (Some(0), true)),
            ("%SB_BLANK%;call;check/x", (Some(0), true)),
            ("%SB_BLANK%call;check/x", (Some(0), true)),
            ("call;%SB_BLANK%;check/x", (Some(0), true)),
            ("call;%SB_BLANK%check/x", (Some(0), true)),
            ("call %SB_BLANK% call;check/x", (Some(0), true)),
            ("call^;check/x", (Some(0), true)),
            ("%SB_BLANK% call;@check", (Some(0), false)),
            ("%SB_BLANK% >n^ul;call;@check", (Some(0), false)),
            ("%SB_BLANK% >n^ul,call=(check)", (Some(0), false)),
            ("%SB_BLANK% >n^ul;call(check)", (Some(0), false)),
            ("%SB_BLANK% >n^ul;call @check", (Some(0), false)),
            ("%SB_BLANK% >nul;call;@\"check", (Some(0), false)),
            ("%SB_BLANK% call >n^ul;(check)", (Some(0), false)),
            // Behind a `rem` nothing runs.
            ("rem x & call check", (Some(0), false)),
            ("rem&call check", (Some(0), false)),
            ("@rem;x && call check", (Some(0), false)),
            ("rem,x || call check", (Some(0), false)),
            ("rem=x | call check", (Some(0), false)),
            ("rem(x & call check", (Some(0), false)),
            ("rem x) & call check", (Some(0), false)),
            (">nul rem x & call check", (Some(0), false)),
            ("rem x /? & call check", (Some(0), false)),
            ("rem \"/?\" & call check", (Some(0), false)),
            ("rem x & exit /b 1", (Some(0), false)),
            ("rem >log /? & call check", (Some(0), false)),
            ("echo x && rem y & call check", (Some(0), false)),
            ("tool && %SB_BLANK% >nul;@check || echo x", (Some(0), false)),
            ("call %SB_BLANK% @check", (Some(0), false)),
            ("call %SB_BLANK% (check)", (Some(0), false)),
            ("%SB_BLANK% call %SB_BLANK% @check", (Some(0), false)),
            ("call %SB_BLANK% cmd /k call check", (Some(0), true)),
            ("cmd /k cmd /c exit 3", (Some(0), false)),
            ("call @check", (Some(0), false)),
            // The `:` makes the rest of the line a label, and cmd ignores what follows a `)`.
            (":x && @call check & echo y", (Some(0), false)),
            (":x && call check", (Some(0), false)),
            ("@:x | call check", (Some(0), false)),
            (") & call check", (Some(0), false)),
            (") call check", (Some(0), false)),
            ("call ^(check)", (Some(0), false)),
            ("call >nul (check)", (Some(0), false)),
            ("cmd /c call @check", (Some(0), false)),
            ("cmd/k call check", (Some(0), true)),
            ("%SB_DIR%cmd /k call check", (Some(0), true)),
            ("\"%SB_DIR%cmd\" /k call check", (Some(0), true)),
            ("%SB_DIR%cmd /c check", (Some(0), true)),
            ("\"cmd /k call check\"", (Some(0), true)),
            ("cmd /c cmd /k call check", (Some(0), true)),
            ("call check /?", (Some(1), false)),
            ("call check a/ ?b", (Some(1), false)),
            ("call check ///?", (Some(1), false)),
            ("cmd /c call check ^/?", (Some(1), false)),
        ] {
            assert_eq!(run(line), result, "{line}");
            assert!(with_call(line, &root).is_err(), "{line}");
        }
        for line in [
            "call check /x",
            "call check;a/x",
            "call \"date\" /x",
            "call %SB_BLANK%\"date\" x",
            "call %SB_BLANK% check",
            "call %SB_BLANK% >nul;check @x",
            "if a==a call %SB_BLANK%check",
            "call %SB_BLANK% cmd /c call check",
            "rem/x & call check",
            "rem.x y && call check",
            "rem /? & call check",
            "rem;x/? & call check",
            "rem x^ /? & call check",
            "rem) & call check",
            "rem^ x & call check",
            "^ rem x & call check",
            "^@rem x & call check",
            ">nul @rem x & call check",
            "\"rem\" x & call check",
            "call rem x & call check",
            "cmd /c rem x & call check",
            "%SB_BLANK% call;check /x",
            "%SB_BLANK% call^;check",
            "call check \"/?\"",
            "call check a//?",
            "call check / /?",
            "call >out(1).txt check",
            "cmd /c call check /k",
            "%SB_DIR%cmd /c call check",
        ] {
            assert_eq!(run(line), (Some(3), true), "{line}");
            assert_eq!(with_call(line, &root).unwrap(), line);
        }
        for line in [
            "call check &",
            "call check & rem x",
            "call check & rem/x",
            "call check & rem.x y",
            "call check & rem\\x",
            "call check & rem[x",
            "call check & call rem/x",
            "call check & rem/check.cmd",
            "call check & \"call\" exit 1 & echo x",
            "call check & call \"call\" exit 1 & echo x",
            "call check & echo x && echo y",
            "call check & (echo x & echo y)",
            "cmd /c \"call check & echo x\"",
            "call check || echo x",
            "call check || echo x && echo y",
            "echo x && call check || echo x || echo y",
            "(call check) || echo x >nul",
            "call check || echo x || call check",
            "call check || echo x || call check && call check",
            "call check || echo.)",
            "call check || call echo.)",
            "call check || echo x && @echo y",
            "call check || echo x && @call check || echo y",
            "call check | @call check || echo x",
            "call check && >nul @call check || echo x",
            "cmd /c \"call check || echo x\"",
            "ver && @call check & echo x",
            "echo[x && @call check & echo y",
            "call check & :x & echo)",
            "call check || echo x || rem y",
            "call check || @call check & echo x",
            "call check | @call check & echo x",
            "call check | echo x && @call check & echo y",
            "(call check || echo x) && @call check & echo y",
            "call check && >nul @call check & echo x",
            "%SB_BLANK%(call check && @call check) & echo x",
            "call check & echo.)",
            "call check & echo;)",
            "call check & (echo)",
            "call check & %SB_BLANK%(ver & echo)",
            "call check & %SB_BLANK%rem x & echo)",
            "call check & ) & echo)",
            "call check & echo) || echo x",
            "call check & echo) || rem/x",
            "call check & rem/\"x\"",
            "call check & rem/\"x",
            "call check & rem/\"x & call check\"",
            "call check & echo.\"x\"",
            "call check & echo.\"/?\"",
            "call check & >nul echo.\"x\"",
            "call check || echo.\"x\" || exit 1",
            "call check & %SB_BLANK% x exit 1 & echo y",
            "call check & %SB_BLANK% \"x\" exit 1 & echo y",
            "call check & %SB_DIR%cmd /c exit 1 & echo y",
            "call check & ) & call check",
            "call check & ) x",
            "call check & @) && call check",
            "call check & ),x | call check",
            "call check & :x",
            "call check & :x & exit /b 1",
            "call check & @:x && call check",
            "call check & :\"x\" || call check",
            "call check && call check & :x",
            "cmd /c \"call check & :x & call check\"",
            "echo x && @call check || echo y",
            "rem/x && @call check || echo y",
            "call check & echo x && @call check || echo y",
            "call check || echo x || (call check)",
            "call check || echo x || (call check & exit 1)",
            "call check || echo x || (call check) && call check",
            "call check || echo x || exit 1",
            "call check || echo x || @exit /b 1",
            "call check || echo x 1>&2 || exit 1",
            "call check || echo x || exit 1 & echo y",
            "call check || rem/x",
            "call check || rem.x",
            "call check || @rem x",
            "call check || rem;x",
            "call check || rem,x",
            "call check || rem=x",
            "call check || call rem/x",
            "call check || call rem x",
            "call check || call rem x || exit 5",
            "call check || call ^ rem x",
            "call check || call rem/x \"/?\"",
            "call check || rem/?",
            "call check || rem/? || exit 5",
            "call check || >nul rem/x",
            "call check || rem/\"x\"",
            "call check || rem/x)",
            "call check || rem/x || exit 1",
            "call check || rem x || exit 1",
            "call check || rem x & call check",
            "call check || rem x && call check",
            "call check || rem/x && @call check || echo y",
            "cmd /c \"call check || rem/x\"",
        ] {
            assert_eq!(run(line), (Some(0), true), "{line}");
            assert!(with_call(line, &root).is_err(), "{line}");
        }
        for line in [
            "call check || exit /b 1 & echo x",
            "call check & \"echo\" x & exit /b 1 & echo x",
            "call check & \"call\" x || exit /b 1 & echo x",
            "call check & \"call\" exit 3",
            "call check & \"rem\"/x",
            "call check & echo /?",
            "call check || echo /?",
            "call check || echo)",
            "call check || rem)",
            "call check || >nul @rem x",
            "call check || ^@rem/x",
            "call check || ^ rem x",
            "call check || \"rem\" x",
            "call check || \"call\" rem/x",
            "call check || >nul @echo.)",
            "call check || ^@echo.)",
            "call check || >nul @echo x",
            "call check || >nul;@echo x",
            "call check || >nul @echo x && echo y",
            "call check || ^@echo x",
            "ver | call check || ^@echo x",
            "call check || call rem/?",
            "call check || @call rem x /?",
            "call check || call rem.x /? >&2",
            "ver & call check || call rem/?",
            "call check || echo x && >nul @echo y",
            "call check || (echo failed & exit /b 1)",
            "echo x && call check || (echo failed & exit /b 1)",
            "cmd /c \"call check || (echo failed & exit /b 1)\"",
            "call check & echo)",
            "call check & >nul @echo) x",
            "call check & echo) && echo x",
            "call check & rem\"/x\"",
            "call check & echo\"x\"",
            "call check & >nul @echo.\"x\"",
            "call check & %SB_BLANK% exit 1 & echo y",
            "call check & %SB_BLANK% @ exit 1 & echo y",
            "call check & %SB_BLANK% call exit 1 & echo y",
            "call check & %SB_BLANK% if errorlevel 1 exit 1 & echo y",
            "call check & %SB_BLANK% >out(1).txt exit 1 & echo y",
            "call check || :x",
            "call check || ) x",
            "call check || exit 1 & :x",
            "call check || exit 1 & ) x",
            "call check || echo x >none\\log || exit 1",
        ] {
            assert_eq!(run(line), (Some(1), true), "{line}");
            assert_eq!(with_call(line, &root).unwrap(), line);
        }
        for line in [
            "call check && (echo x & echo y)",
            "call check && if a==a echo x & echo y",
            "call check && for %i in (a) do echo x & echo y",
            "if a==a (call check) else (echo x & echo y)",
            "if a==a (call check) else echo x & echo y",
            "cmd /c \"call check && (echo x & echo y)\"",
            "call check && @echo x || echo y",
            "call check && @call check & echo x",
            "call check && @call check || echo x",
            "call check && %SB_BLANK% @ver || echo x",
            "call check && ver | @call check || echo x",
            "call check || echo x && @call check",
            "ver | @call check && @ver || echo x",
            "call check || >nul @echo x || call check",
            "call check && @call check &",
            "call check && ;@@call check & @echo x",
            "call check && ver | @ver & echo x",
            "call check || @call check & call check && @ver & echo x",
            "(call check || call check) && @ver & echo x",
            "cmd /c \"call check && @ver & echo x\"",
            "call check && :x",
            "call check && ) x",
            "call check && @ver & :x",
            "call check && @ver & ) & ver",
            "call check && @ver & echo.\"x\"",
            "call check && @ver & %SB_BLANK% x exit 1 & echo y",
            "call check && @ver & echo x && @ver || echo y",
            "echo x && call check && @ver || echo y",
            "call check && @ver || echo x || exit 1",
            "ver & )x & call check",
            "ver & >nul ) & call check",
            "ver & >nul :x & call check",
            "ver & call :x & call check",
            "ver & rem/\"x\" & call check",
            "call check && @ver || rem/x",
            "call check && @ver || rem x",
            "call check && rem x & ver",
            "call check || rem/x & call check",
            "call check || rem/x && call check",
            "call check || call rem x & call check",
            "call check || rem /? & call check",
            "ver || :x & call check",
            "ver || echo x || (ver) & call check",
            "ver || echo x || exit 1 & call check",
        ] {
            assert_eq!(run(line), (Some(3), true), "{line}");
            assert_eq!(with_call(line, &root).unwrap(), line);
        }
        // Nothing behind the quoted name runs, so nothing is listed. An `echo.exe` can be on the PATH.
        for line in [
            "call %SB_BLANK% \"title\" x && call check",
            "%SB_BLANK% \"title\" x && call check",
            "\"time/t\" && call check",
            "\"start/b\" && call check",
        ] {
            assert_eq!(run(line), (Some(1), false), "{line}");
            assert_eq!(programs(line, Cmd), (Vec::new(), true), "{line}");
        }
        for line in [
            "\"check\"2>&1",
            "\"check\"2>nul x",
            "\"check\"2>nul&&\"check\"2>nul",
        ] {
            assert_eq!(run(line), (Some(0), true), "{line}");
            let called = with_call(line, &root).unwrap();
            assert_eq!(run(&called), (Some(3), true), "{called}");
        }
    }

    #[test]
    fn other_lines_stay_as_they_are() {
        let root = checkout("same");
        for command in [
            "tool;check",
            "tool check.cmd,x",
            "tool \"check",
            "echo a;b",
            "date",
            "date/t",
            // Here the quotes belong to the argument.
            "date/\"t\"",
            "%A%date x",
            "%A%date/\"t\"",
            "\"date\"x",
            "call \"date\";x/y",
            "call %A%\"date\" x",
            "echo.%A%.cmd",
            "%A% commit -m \"check x\"",
            "%A% call tool check.cmd",
            ">;check tool",
            "\"check x",
            // No `if` or `for` for cmd.
            "if/i a==a tool",
            "echo;check",
            "git log --grep \"x;y\"",
            "dotnet test a.sln",
            "type check.cmd",
            "cmd /c type check.cmd",
            "cmd /c \"type check.cmd\"",
            "cmd /c \"tool check.cmd\"",
            "cmd /c \"tool && tool\"",
            "cmd check",
            "echo cmd /c check",
            "set A=check & tool",
            "\"%A%\\tool\" check",
            "%A% tool",
            "A=1 tool",
            "tool^ check",
            // The program decides, or an `exit` that runs.
            "if exist x (tool) else exit 1",
            "tool || (echo x & exit /b 1)",
            "tool & %A% x & exit /b 1",
            "tool :x",
            "tool ) x",
            "echo :x & tool",
            "echo ) & tool",
            // This is a comment.
            "rem x check",
            "rem;check",
            "cmd /c \"rem x check\"",
            // The author wrote `call`.
            "call,check",
            ";call check;1",
            "@call \"check\"",
            "call check /x",
            "call check;a/x",
            "call check^;/x",
            "call \"sub/in\" /x",
            "call \"check/x\"",
            "call tool/x",
            "call date/x",
            "call later/x",
            "call \"check",
            "cd sub & call in",
            ">nul;call check",
            "%A% call check",
            "call %A% check",
            "call check%A%",
            "call %A% %B%check",
            "call %A% check /x",
            "call %A% tool check/x",
            "call %A% \"check/x\"",
            "call %A% cmd /c call check",
            "call %A% cmd /c tool",
            "%A% call %B% check",
            "%A% %B%tool x",
            "%A% %B%date x",
            "if a==a %A%date x",
            // The first word that is not empty is the program.
            "%A% -m %B%check",
            "%A% tool %B%\\later.cmd",
            "cmd /c call check",
            "cmd /c \"call check.cmd 1\"",
            "cmd /c \"cd sub && call in\"",
            "%ComSpec% /c call check",
        ] {
            assert_eq!(with_call(command, &root).expect(command), command);
        }
    }

    #[test]
    fn what_is_too_much_to_follow_is_refused() {
        let root = checkout("limits");
        let refused = |command: &str| {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("write `call`"), "{error}");
        };
        let expected = "cmd /c ".repeat(8) + "call check";
        assert_eq!(
            with_call(&expected.replace("call ", ""), &root).unwrap(),
            expected
        );
        for count in [9, 300] {
            refused(&("cmd /c ".repeat(count) + "check"));
        }

        // The right folder is found after many others.
        let mut command = String::new();
        for i in 0..9 {
            std::fs::create_dir(root.join(format!("p{i}"))).unwrap();
            command += &format!("pushd p{i} && tool && popd && ");
        }
        std::fs::create_dir(root.join("last")).unwrap();
        std::fs::write(root.join("last/deep.cmd"), "").unwrap();
        command += "pushd last && ";
        assert_eq!(
            with_call(&format!("{command}deep"), &root).unwrap(),
            format!("{command}call deep")
        );
        let folders = "cd sub & cd .. & ".repeat(50);
        let line = folders.clone() + "tool";
        assert_eq!(with_call(&line, &root).unwrap(), line);
        // Each `y` can be in every folder from before.
        let mut dir = root.clone();
        for _ in 0..70 {
            dir.push("y");
        }
        std::fs::create_dir_all(&dir).unwrap();
        let folders = "cd y & ".repeat(70);
        refused(&(folders.clone() + "deep"));
        let called = folders + "call deep";
        assert_eq!(with_call(&called, &root).unwrap(), called);

        let words: String = (0..300).map(|i| format!(" w{i}")).collect();
        refused(&format!("%A%{words}"));
        let words = format!("tool{words}");
        assert_eq!(with_call(&words, &root).unwrap(), words);
        // Behind each `;` the program can stand, and nothing is kept for one of them.
        for start in ["%A% >n^", "%A% call >n^", "%A% >100%"] {
            let command = format!("{start}{} x", ";y".repeat(4_000));
            refused(&command);
            assert!(read(&command, Cmd).starts.len() < 5, "{start}");
        }
        // Nothing is read again and again, also where every word could be another `cmd` or `call`.
        for part in [
            "cmd /c if a==a ",
            "if a==a (x) cmd /c ",
            "if a==b (x) else cmd /c ",
            "%A% cmd /c if a==a ",
            "%A% (x) cmd /c ",
            "%A%;",
            "if a==a %ComSpec% /c ",
            "for %i in (a) do (x) cmd /c ",
            "for /f %i in ('cmd /c if a==a ",
            "if a==a (x) call ",
            "if %A% call x (",
            "for for %ComSpec% /c ",
            "cmd,/c,",
            "cmd /c \"",
        ] {
            let started = std::time::Instant::now();
            let _ = with_call(&part.repeat(2_000 / part.len()), &root);
            assert!(started.elapsed().as_secs() < 5, "{part}");
        }
        // A `call` joined to its program is read again, but not once more for each later one.
        for apart in [";", ",", "="] {
            for start in ["", "%A% "] {
                let first = format!("{start}call{apart}call ");
                let words = format!("call^{apart}call ").repeat(1_000);
                let started = std::time::Instant::now();
                let line = format!("{first}{words}tool");
                assert_eq!(with_call(&line, &root).unwrap(), line);
                let line = format!("{first}{words}check/x");
                assert!(with_call(&line, &root).is_err(), "{first}");
                assert!(started.elapsed().as_secs() < 5, "{first}");
            }
        }
        // Too many `cmd` in each other behind it are refused.
        refused(&format!("%A% call;{}tool", "cmd /c ".repeat(9)));
        // The file of a redirection that can end before many words, and a long message.
        for line in [
            format!("%A% >nul%{};x", ";call^".repeat(250)),
            format!("%A% >nul%{}\"x", ";%B%".repeat(2_000)),
            format!("%A% >n^ul;call{}@x", " %B%".repeat(1_000)),
            format!("tool || {}rem/?", "call ".repeat(1_600)),
            format!("tool{} /?", " || call rem x".repeat(600)),
        ] {
            // Only the reading: how long the lookups take depends on the PATH of the computer.
            let started = std::time::Instant::now();
            read_from(&line, Cmd, Some(&root));
            assert!(started.elapsed().as_secs() < 5, "{}", &line[..20]);
        }
        // One word, however long.
        for word in ["/", " ", ";"] {
            let command = format!("\"x{}", word.repeat(8_000));
            assert_eq!(with_call(&command, &root).unwrap(), command);
            assert!(read(&command, Cmd).starts[0].names.len() <= 3);
        }
    }

    /// What only [`with_call`] needs is not allowed for the agent.
    #[test]
    fn a_program_read_only_for_call_is_not_listed() {
        check(
            Cmd,
            &[
                ("tool & check,1 & curl", &["tool"], true),
                ("rem/x;y & curl", &[], true),
                ("@\"curl\" x", &[], true),
                (";curl", &[], true),
                ("call rem x & curl", &[], true),
                ("\"rem\" x & curl", &[], true),
                (">nul;curl", &[], true),
                ("> ; nul curl", &[], true),
                (">;nul curl", &["curl"], false),
                ("date.cmd;1 & curl", &[], true),
                ("date.cmd/curl", &[], true),
                (">out(1).txt curl", &[], true),
                ("%A% curl & cargo test", &["cargo"], true),
                ("cmd /c curl", &["cmd"], false),
                ("cd sub & curl", &["curl"], false),
            ],
        );
    }

    /// The real `cmd.exe` looks for a file in each of the first lines; compared by hand.
    #[test]
    fn nothing_is_listed_behind_a_quoted_command_of_cmd() {
        for command in [
            "\"call\" curl x",
            "\"CALL\" curl x && curl",
            "\"ca\"ll curl x",
            "c\"all\" curl x",
            "call\"\" curl x",
            "^\"call^\" curl x && curl",
            "@\"call\" curl x",
            "@ \"call\" curl x",
            "(\"call\" curl x)",
            ">nul \"call\" curl x",
            "\"call\">nul curl x",
            "call \"call\" curl x",
            "\"call\"/x && curl",
            "\"cd\" sub && curl",
            "c\"d\" sub & curl",
            "\"cd\".. && curl",
            "\"cd..\" && curl",
            "\"cd\"/d sub && curl",
            "\"cd\",sub && curl",
            "(\"cd\" sub) && curl",
            "\"chdir\" sub && curl",
            "\"pushd\" sub && curl",
            "\"popd\" || curl",
            "\"C:\" && curl",
            "\"echo\" x && curl",
            "\"echo\". | curl",
            "\"echo.\" & curl",
            "call \"echo\" x && curl",
            "\"rem\" x & curl",
            "\"rem\"/x & curl",
            "\"date\" & curl",
            "\"dir\"/b && curl",
            "\"set\" A=1 && curl",
            "\"exit\" 1 || curl",
            "\"if\" a==a curl && curl",
            "\"for\"/x && curl",
            "\"start\" x || curl",
            "\"time\" /t && curl",
            "\"time\"/t && curl",
            "\"dpath\" x && curl",
            "\"keys\" x && curl",
            // The argument stands in the quotes too.
            "\"dir/b\" && curl",
            "\"time/t\" && curl",
            "time\"/t\" && curl",
            "\"call/x\" && curl",
            "\"rem.x\" && curl",
            "\"if/x\" && curl",
            "\"for:x\" && curl",
            "\"start/b\" x && curl",
            "\"dpath,x\" && curl",
            "\"keys+x\" && curl",
            // These can be files, but are not told from the lines above.
            "\"path/to/tool.exe\" x && curl",
            "\"copy/x.exe\" && curl",
            "\"date.test.exe\" && curl",
            // The variable can be empty.
            "%A%\"cd\" sub && curl",
            "\"cd\"%A% sub && curl",
            "\"if\"%A% x && curl",
            "%A% \"call\" curl x && curl",
            "%A% call \"cd\" sub && curl",
            "%A% %B% @\"cd\" sub && curl",
            "%A%\"time/t\" && curl",
            "call %A% \"echo\" x && curl",
            "call %A% %B% \"cd\" sub && curl",
            "call %A% call \"echo\" x && curl",
            "call %A% >nul \"echo\" x && curl",
            "%A% call %B% \"echo\" x && curl",
            "%A% >nul;\"echo\" x && curl",
            // Where the name ends is not certain.
            "%A% >nul^;\"echo\" x && curl",
            "call %A% >nul;\"echo\" x && curl",
            "%A% call %B% >nul,\"cd\" sub && curl",
            "%A% >&2\"echo\" x && curl",
        ] {
            check(Cmd, &[(command, &[], true)]);
        }
        check(
            Cmd,
            &[
                ("tool && \"echo\" x && curl", &["tool"], true),
                // Here the quotes are not in the name of a command.
                ("call \"tool\" x && curl", &["tool", "curl"], false),
                ("cd \"my folder\" && curl", &["curl"], false),
                ("cd,\"my folder\" && curl", &["curl"], false),
                ("cd/d\"my folder\" && curl", &["curl"], false),
                ("cd..\"\\my folder\" && curl", &["curl"], false),
                ("echo \"a\" && curl", &["curl"], false),
                ("echo \"echo\" && curl", &["curl"], false),
                ("echo.\"a\" && curl", &["curl"], false),
                ("dir/b \"a\" && curl", &["curl"], false),
                ("tool \"call\" x && curl", &["tool", "curl"], false),
                ("e^cho x && curl", &["curl"], false),
                ("%A% \"curl\" x && curl", &["curl"], true),
                ("%A% run \"copy\" && curl", &["curl"], true),
                ("%A% echo x && curl", &["curl"], true),
                ("call %A% echo x && curl", &["curl"], true),
                ("call %A% \"curl\" x && curl", &["curl"], true),
                ("call %A% run \"copy\" && curl", &["curl"], true),
                ("%A% x.py \"path/to/file\" && curl", &["curl"], true),
                ("%A% x && \"cd\" sub && curl", &[], true),
                ("%A% x >nul;\"echo\" x && curl", &["curl"], true),
                ("%A% >nul && curl", &["curl"], true),
                ("%A% >nul;x && curl", &["curl"], true),
                ("%A% >%B:x=y% && curl", &["curl"], true),
                ("call %A% >nul 2>&1 && curl", &["curl"], true),
                ("%A% x && %A% \"cd\" sub && curl", &[], true),
                ("start/\"wait\" x && curl", &["start/wait", "curl"], false),
                ("\"start.exe\" x && curl", &["start.exe", "curl"], false),
                ("time /t && curl", &["time", "curl"], false),
                ("time/t && curl", &["time/t", "curl"], false),
                ("\"start\\x.exe\" && curl", &["start\\x.exe", "curl"], false),
                ("\"tool\" x && curl", &["tool", "curl"], false),
                ("\"date.cmd\" x && curl", &["date.cmd", "curl"], false),
                ("\"%A%\" x && curl", &["curl"], true),
                (
                    "\"C:\\my files\\x\\y.exe\" z && curl",
                    &["C:\\my files\\x\\y.exe", "curl"],
                    false,
                ),
            ],
        );
        // Quotes change nothing in `sh`.
        check(
            Sh,
            &[
                ("\"cd\" sub && curl", &["curl"], false),
                ("\"echo\" x && curl", &["curl"], false),
            ],
        );
        let shell = read("\"cd\" sub && curl", Sh);
        assert_eq!(shell.programs[0].dir, Some(PathBuf::from("sub")));
    }

    #[test]
    fn a_batch_file_behind_a_quoted_command_of_cmd_needs_call() {
        let root = checkout("quoted");
        for (command, expected) in [
            // The folder is still the one of the checkout.
            ("\"cd\" sub && check", "\"cd\" sub && call check"),
            ("c\"d\" sub & check", "c\"d\" sub & call check"),
            ("\"cd\" sub && in", "\"cd\" sub && call in"),
            ("\"cd\"/d sub && check", "\"cd\"/d sub && call check"),
            ("\"pushd\" sub && check", "\"pushd\" sub && call check"),
            ("\"echo\" x && check", "\"echo\" x && call check"),
            ("\"echo\" x && check,1", "\"echo\" x && call check,1"),
            ("\"date\" x && check", "call \"date\" x && call check"),
            ("\"call\" tool && check", "\"call\" tool && call check"),
            // Behind it, `cd` is an argument.
            ("\"call\" cd sub && check", "\"call\" cd sub && call check"),
            (
                "\"call\" cd /d sub && check",
                "\"call\" cd /d sub && call check",
            ),
            (
                "\"call\" >nul cd sub && check",
                "\"call\" >nul cd sub && call check",
            ),
            (
                "call \"call\" cd sub && check",
                "call \"call\" cd sub && call check",
            ),
            (
                "\"echo\" x && cd sub && in",
                "\"echo\" x && cd sub && call in",
            ),
            (
                "\"echo\" x && cd sub && check",
                "\"echo\" x && cd sub && call check",
            ),
        ] {
            assert_eq!(with_call(command, &root).expect(command), expected);
        }
        for command in [
            "cmd /c \"\"cd\" sub && check\"",
            "if a==a \"cd\" sub && check",
            "if a==a \"call\" cd sub && check",
            "if a==a (%A% x) else \"cd\" sub && check",
            "\"echo\" x && check/x",
            "%A% \"call\";x check && tool",
            "\"echo\" %A% && cd sub && check",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(error.contains("call check"), "{command}: {error}");
        }
    }

    /// What the real `cmd.exe` does with these lines was compared by hand.
    #[test]
    fn a_batch_file_behind_if_or_for_needs_call() {
        let root = crate::temp::folder("shell", "behind");
        std::fs::create_dir(root.join("sub")).unwrap();
        for file in ["check.cmd", "x.txt", "sub/in.bat", "sub/tool.exe"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        for command in [
            "if exist x.txt check.cmd",
            "if not exist y check 1",
            "IF /I NOT a==b check",
            "@if a==a @check",
            "@i^f a==a ch^eck",
            "(if a==a check)",
            "tool && if errorlevel 1 check",
            "if errorlevel==0 check",
            "if defined TEMP check",
            "if cmdextversion 1 check",
            "if \"a b\" == \"a b\" check",
            "if a EQU a check",
            "if (a)==(a) check",
            "if(a)==(a) check",
            "if exist a(1).txt check",
            "if,exist x.txt;check",
            ";@ if a==a check",
            // The operand is no command here.
            "if a==echo check",
            "if echo==echo check",
            "if call==call check",
            "if exist rem check",
            "if %TEMP%==x check",
            "if a==a if exist x.txt check",
            "if a==a (check)",
            "if a==a (echo x & check)",
            "if a==b (echo x) else check",
            "if a==b (echo x)else (check)",
            "if a==b (echo x) >nul else check",
            "if a==b (echo x) else if a==a check",
            "if a==a echo x & check",
            "if a==a echo x&&check",
            "if a==b echo x || check",
            "if a==b (echo x) || check",
            "if a==a echo x | check",
            "if a==a call check & check",
            "if a==a call rem x & check",
            "if a==a >nul 2>&1 check",
            "if a==a ;check",
            "if a==a check;x",
            "if a==a check/x",
            "if a==a \"check\"/x",
            "if a==a .\\check.cmd/x",
            "if a==a check.cmd^ x",
            "if a==a \"sub/in\"",
            "if a==a \"check",
            "if a==a @ch\"eck",
            "if a==a >out(1).txt check",
            "if a==a >out).txt check",
            "if a==a >nul (check)",
            "if (a)=^=(a) check",
            "if a==a later.cmd",
            "if a==a \"sub\\later.bat\" x",
            // The current folder can be `sub`.
            "cd sub & if a==a in",
            "cd sub && if a==b (echo x) else in",
            "if a==a pushd sub && in",
            "if a==a (cd sub) & in",
            "for %i in (a b) do check %i",
            "FOR %i IN (a) DO @check",
            "for,%i,in,(a),do,check",
            "for /l %i in (1,1,2) do (check)",
            "for /r sub %i in (*.txt) do check",
            "for /f \"tokens=1 delims=)\" %i in (\"a)\") do check",
            "for %i in (a \"b)\" ^) c) do check",
            "for %i in (a) do if a==a check",
            "for %i in (a) do for %j in (b) do check",
            "for %i in (a) do echo %i & check",
            "for /f %i in ('check') do echo %i",
            "for /f %i in ( 'echo x ^| check' ) do echo %i",
            "for /f \"usebackq\" %i in (`check x`) do echo %i",
            "cd sub & for /f %i in ('in') do echo %i",
            // Which word is the program cannot be told.
            "if a==a %TOOL% check",
            "if %C% check",
            "for %C% check",
            // What stands before the name can be blank or its folder.
            "if a==a %A%check x",
            "if a==a %A%\"check\" x",
            "if a==a \"%A%check\" x",
            "if a==a check%A% x",
            "if a==a @%A%check",
            "if a==a %A%check/x",
            "if a==a %A%;check",
            "if a==a %A% %B%check",
            "if a==a %A% >nul %B%check",
            "if a==a >nul %A%check",
            "if a==a (%A%check)",
            "if a==b (tool) else %A%check",
            "if a==a tool & %A%check",
            "if a==a \"%A%check",
            "if a==a %A%\\later.cmd",
            "if %C% %A%check",
            "if a==b (tool) else if %C% %A%check",
            "for %i in (a) do %A%check %i",
            "for %i in (check) do %i.cmd",
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(
                error.contains("behind `if` or `for`") && error.contains("Write `call "),
                "{command}: {error}"
            );
        }
        for command in [
            "if exist x.txt call check.cmd 1",
            "if not exist check.cmd exit 1",
            "if exist check (echo x) else exit 1",
            "if check==check echo x",
            "if a==a (call check) else call check",
            "if a==a call,check",
            "if a==a call >nul check",
            "if a==a call call check",
            "if a==a call \"check",
            "if %C% call check",
            "if a==a echo check & echo.check & tool",
            "if a==a echo;check",
            "if a==a echo x) check",
            "if a==b echo x else check",
            "if a==a rem check & check",
            "if a==a echo x > check.cmd",
            "if a==a >check.cmd echo x",
            "if %C% >check.cmd echo x",
            "if a==a >nul (echo check)",
            "if a==a set x=check",
            "if a==a tool check",
            "if a==a sub\\tool check",
            "if a==a %TOOL%",
            "if a==a call %A%check",
            "if a==a call %A% %B%check",
            "if %C% call %A% %B%check",
            "if a==a %A%sub\\tool x",
            "if a==a %TOOL% x %A%check",
            "if a==a tool %A%check",
            "for %i in (a) do tool %i.cmd",
            "for %i in (check.cmd) do type %i",
            "for %i in (check.cmd) do call %i",
            "for %i in (a) do call check %i",
            "for /f %i in ('call check') do echo %i",
            "for /f %i in ('type check.cmd') do echo %i",
            "for /f %i in (check.cmd) do echo %i",
            "for /f \"usebackq\" %i in ('check') do echo %i",
            "echo if exist x.txt check",
            // The variable is the program here, which stays unseen.
            "for %i in (check.cmd) do %i",
        ] {
            assert_eq!(with_call(command, &root).unwrap(), command);
        }
        // On another computer the written ending tells; nothing is looked up.
        let network = "if a==a \\\\sb-no-such-host\\share\\x";
        assert!(with_call(network, &root).is_ok());
        assert!(with_call(&format!("{network}.cmd"), &root).is_err());

        // None of them is a program that the agent may run.
        check(
            Cmd,
            &[
                ("tool & if a==a check & cargo test", &["tool"], true),
                ("if a==a (curl x) else curl y", &[], true),
                ("if,exist x curl y & make", &[], true),
                ("for /f %i in ('curl x') do curl %i", &[], true),
            ],
        );
        let shell = read("if check; then check; fi; for x in a; do check; done", Sh);
        assert!(shell.starts.is_empty() && shell.programs.len() == 3 && !shell.partial);
    }

    #[test]
    fn programs_are_looked_up_from_the_checkout() {
        let root = crate::temp::folder("shell", "lookup");
        std::fs::create_dir(root.join("sub")).unwrap();
        for file in ["check.sh", "sub/run.cmd", "here.cmd"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let places = |command: &str, dialect| {
            let reading = read(command, dialect);
            let places = reading.programs.iter().map(|f| place(f, &root, dialect));
            places.collect::<Vec<_>>()
        };
        use Place::*;
        for (command, expected) in [
            ("./check.sh && ./gone.sh", vec![Found, NotYet]),
            (
                "cd sub && ./run.cmd && cd .. && ./check.sh",
                vec![Found, Found],
            ),
            ("cd sub && ./check.sh", vec![NotYet]),
            ("(cd sub && make) ; ./check.sh", vec![Missing, Found]),
            ("cd \"$X\" && ./gone.sh", vec![Found]),
            ("git status && sb-no-such-program", vec![Found, Missing]),
        ] {
            // `make` may be installed.
            let command = command.replace("make", "sb-no-such-program");
            assert_eq!(places(&command, Sh), expected, "{command}");
        }
        // In a pipe behind a change of folder, the folder is not known.
        for (command, sh, cmd) in [
            (
                "cd sub && git status | sb-no-such-program",
                vec![Found, Missing],
                vec![Found, FolderUnknown],
            ),
            ("cd sub && sb-no-such-program", vec![Missing], vec![Missing]),
            (
                "git status | sb-no-such-program",
                vec![Found, Missing],
                vec![Found, Missing],
            ),
        ] {
            assert_eq!(places(command, Sh), sh, "{command}");
            assert_eq!(places(command, Cmd), cmd, "{command}");
        }
        // A name with a folder is not reported.
        let command = "cd sub && git status | sub\\sb-no-such-program";
        assert_eq!(places(command, Cmd), [Found, Found]);
        let absolute = |name: &str| format!("\"{}\"", root.join(name).display());
        assert_eq!(places(&absolute("check.sh"), Dialect::SYSTEM), [Found]);
        assert_eq!(places(&absolute("gone.sh"), Dialect::SYSTEM), [NotYet]);
        let outside = root.parent().unwrap().join("sb-no-such-folder").join("x");
        let outside = format!("\"{}\"", outside.display());
        assert_eq!(places(&outside, Dialect::SYSTEM), [Missing]);
        if cfg!(windows) {
            std::fs::create_dir(root.join("my folder")).unwrap();
            std::fs::write(root.join("my folder/in.cmd"), "").unwrap();
            // The folder is right or unknown after each of these, never the one from before.
            for command in [
                "cd sub && run.cmd && cd.. && here.cmd",
                "cd sub && run.cmd && cd .. && here.cmd",
                "cd sub && run.cmd && CHDIR.. && here.cmd",
                "PUSHD sub && run.cmd && PopD && here.cmd",
                "cd my folder && in.cmd",
                "cd /d my folder >nul && in.cmd",
                "cd \"my folder\" && in.cmd",
                "cd/d sub && run.cmd",
                "D: && run.cmd",
            ] {
                let reading = read(command, Cmd);
                assert!(!reading.partial && !reading.programs.is_empty());
                for found in &reading.programs {
                    let expected = match found.dir {
                        Some(_) => Found,
                        None => FolderUnknown,
                    };
                    assert_eq!(place(found, &root, Cmd), expected, "{command}: {found:?}");
                    assert!(is_local_script(found, &root, Cmd), "{command}: {found:?}");
                }
            }
            let command = ".\\sub\\run && here && here.cmd && .\\gone && gone.cmd";
            assert_eq!(places(command, Cmd), [Found, Found, Found, NotYet, Missing]);
            for command in [
                r"\\sb-no-such-host\share\x.exe",
                "//sb-no-such-host/share/x.exe",
                r"cd /d \\sb-no-such-host\share && x.exe",
                r"cd \\sb-no-such-host\share && .\sub\x.exe",
            ] {
                assert_eq!(places(command, Cmd), [Unchecked], "{command}");
            }
        }
    }
}
