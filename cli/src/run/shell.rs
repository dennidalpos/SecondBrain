//! Finds the programs an acceptance command runs, the way the system shell reads it: `sh` on
//! Unix, `cmd.exe` on Windows. This is not a full shell parser. Where it meets something it
//! does not follow, it stops and says so, and never guesses a program.

use std::collections::HashMap;
use std::iter::Peekable;
use std::path::{Component, Path, PathBuf};
use std::str::Chars;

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
    /// cmd only: where a batch file without `call` can stand, for [`with_call`]. Also words that
    /// `programs` does not list, and words that may be an argument.
    starts: Vec<Start>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Found {
    /// The program as written, without quotes.
    pub word: String,
    /// The folder it is started in, relative to the checkout; None when it is not known.
    pub dir: Option<PathBuf>,
}

/// A word that cmd can start and that has no `call` before it.
#[derive(Clone, Debug, PartialEq)]
struct Start {
    /// The word as written, without quotes.
    word: String,
    /// The names of files that it can stand for.
    names: Vec<String>,
    /// The folders it can be started in, relative to the checkout; empty when they are too many.
    folders: Vec<PathBuf>,
    /// Where the word starts in the command, in bytes, with its quote.
    at: usize,
    role: Role,
}

impl Start {
    /// Something that is too deep to be read.
    fn deep(text: &str, at: usize) -> Self {
        Self {
            word: text.to_string(),
            names: Vec::new(),
            folders: Vec::new(),
            at,
            role: Role::Deep,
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
    /// batch file even with `call`.
    Joined,
    /// Another `cmd` starts it, whose quotes are not followed here, or which never hands on the
    /// exit code (`/k`).
    Nested,
    /// All that stands in quotes behind `cmd /c`: a name only when there is such a file.
    Whole,
    /// It may be the program or not.
    Unclear,
    /// It lies in too many other commands to be read.
    Deep,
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

struct Lexer<'a> {
    chars: Peekable<Chars<'a>>,
    dialect: Dialect,
    /// How many bytes were left at the start of the last token.
    left: usize,
}

impl Lexer<'_> {
    /// How many bytes are left.
    fn remaining(&self) -> usize {
        self.chars.clone().map(char::len_utf8).sum()
    }

    fn eat(&mut self, wanted: char) -> bool {
        self.chars.next_if_eq(&wanted).is_some()
    }

    fn operator(&mut self, first: char) -> Token {
        match first {
            '&' if self.dialect == Dialect::Sh && self.chars.peek() == Some(&'>') => {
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
            if self.chars.peek() == Some(&'(') {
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
        while let Some(&c) = self.chars.peek()
            && is_blank(c)
        {
            self.chars.next();
        }
        self.left = self.remaining();
        let first = *self.chars.peek()?;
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
        while let Some(&c) = self.chars.peek() {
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
        while let Some(&c) = self.chars.peek() {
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
            while self.chars.next_if(|&c| c != '=' && separates(c)).is_some() {}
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
        while self.chars.next_if(|&c| separates(c)).is_some() {}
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
    /// The program in it can get `call` where it is found.
    certain: bool,
    /// The text in the only quotes, which can also be one name.
    whole: Option<String>,
}

/// Whether `name` starts another `cmd`.
fn is_cmd(name: &str) -> bool {
    let name = name.trim_start_matches('@').to_ascii_lowercase();
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    matches!(base, "cmd" | "cmd.exe" | "%comspec%")
}

/// What the arguments `rest` of a cmd let it run. In a group they end at its parenthesis.
fn inner_command(rest: &str, group: bool) -> Option<Inner> {
    let (mut line, mut quoted, mut last) = (String::new(), false, ' ');
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '^' if !quoted => line.extend(chars.next()),
            '\n' | '|' if !quoted => break,
            // `2>&1` goes on.
            '&' if !quoted && last != '>' => break,
            ')' if !quoted && group => break,
            _ => {
                quoted ^= c == '"';
                line.push(c);
            }
        }
        last = c;
    }
    // cmd looks for the switch anywhere, also in `cmd x /c` and `cmd/ccheck`.
    let switch = line.match_indices('/').find_map(|(at, _)| {
        let letter = line[at + 1..].chars().next()?.to_ascii_lowercase();
        matches!(letter, 'c' | 'r' | 'k').then_some((at, letter))
    });
    let (switch, letter) = switch?;
    let text = line[switch + 2..].trim_start_matches(separates);
    let at = line.len() - text.len();
    let Some(quoted) = text.strip_prefix('"') else {
        return Some(Inner {
            at,
            text: text.to_string(),
            certain: letter != 'k' && !line[..switch].contains(['<', '>', '"']),
            whole: None,
        });
    };
    // cmd drops the first and the last quote, but keeps two that hold the name of a file.
    let mut text = quoted.to_string();
    let mut whole = None;
    if let Some(last) = text.rfind('"') {
        whole = Some(text[..last].to_string()).filter(|name| !name.contains('"'));
        text.remove(last);
    }
    Some(Inner {
        at,
        text,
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
        chars: command.chars().peekable(),
        dialect,
        left: 0,
    };
    let mut reading = Reading::default();
    // cmd only: this command was not understood, so each of its words can be the program.
    let mut unsure = false;
    // Whether the next word names a command, is the target of a redirection, belongs to a
    // `cd`, or lies in `[[ … ]]`, where `&&` and `<` do not mean what they mean elsewhere.
    let (mut start, mut target, mut changing, mut condition) = (true, false, false, false);
    // The words belong to a `cd` whose folder was read: cmd takes `cd my folder` as one name.
    // The name so far, where it ends, and the folders from before.
    let mut changed: Option<(String, usize, Vec<PathBuf>)> = None;
    // A `cd` was read, which can fail: only behind `&&` is its folder the current one.
    let mut moved = false;
    let mut called = false;
    let mut depth = 0u32;
    // What the word right before the token was.
    let mut previous = Previous::Other;
    while let Some(token) = lexer.next(mode != Mode::Listed) {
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
            mode = Mode::Block;
            lexer.chars = after.chars().peekable();
            let head = if word == "if" {
                lexer.condition().map(|()| None)
            } else {
                lexer.loop_head()
            };
            (called, unsure) = (false, head.is_none());
            match head {
                None => lexer.chars = after.chars().peekable(),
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
        let dirs = || {
            dir.as_ref()
                .map_or_else(|| folders.clone(), |d| vec![d.clone()])
        };
        // A word that can be the program or not.
        let candidate = |raw: &str| {
            let names = names(raw);
            Start {
                word: names.first().cloned().unwrap_or_default(),
                names,
                folders: dirs(),
                at,
                role: match mode {
                    Mode::Block => Role::Block,
                    _ => Role::Unclear,
                },
            }
        };
        // What another cmd starts, when the program is one.
        let nested = |text: &str| {
            let slash = unquoted(raw, |c| c == '/');
            let end = match slash {
                _ if is_cmd(text) => raw.len(),
                Some(slash) if is_cmd(&raw[..slash].replace(['"', '^'], "")) => slash,
                _ => return Vec::new(),
            };
            let Some(inner) = inner_command(&rest[end..], depth > 0) else {
                return Vec::new();
            };
            if level >= DEEPEST {
                return vec![Start::deep(&inner.text, at)];
            }
            let (dir, folders) = (dir.clone(), folders.clone());
            let below = (level + 1, root);
            let reading = read_in(&inner.text, dialect, dir, folders, Mode::Listed, below);
            let starts = reading.starts.into_iter().map(|start| Start {
                at: at + end + inner.at + start.at,
                role: match start.role {
                    Role::Program if mode == Mode::Block => Role::Block,
                    Role::Program if !inner.certain => Role::Nested,
                    role => role,
                },
                ..start
            });
            let whole = inner.whole.map(|name| Start {
                word: name.clone(),
                names: vec![name],
                folders: dirs(),
                at,
                role: Role::Whole,
            });
            starts.chain(whole).collect()
        };
        match token {
            Token::Unknown => {
                // cmd takes a missing closing quote as one at the end.
                if cmd && start && !target && !called {
                    reading.starts.push(candidate(rest));
                }
                reading.partial = true;
                break;
            }
            // `A=(x y)` is a list.
            Token::Open if before == Previous::Assignment => {
                reading.partial = true;
                break;
            }
            Token::Redirect => target = true,
            Token::Next { and } => {
                if moved && !and && cmd {
                    dir = None;
                }
                (start, target, changing, changed) = (true, false, false, None);
                (called, unsure) = (false, false);
            }
            // `>out(1).txt`: the parenthesis is part of the name.
            Token::Open if cmd && start && before == Previous::Target && glued => {
                unsure = true;
                mode = mode.unlisted();
            }
            Token::Open if start => {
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
                    unsure = true;
                    mode = mode.unlisted();
                }
            }
            Token::Close => {
                // A `cd` in a subshell ends with it.
                if dir != Some(PathBuf::new()) {
                    dir = None;
                }
                depth = depth.saturating_sub(1);
                // Only the `else` of an `if` can follow, or the parentheses were text.
                let block = mode == Mode::Block;
                (start, target, changing, changed) = (block, false, false, None);
                (called, unsure) = (false, block);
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
                    lexer.chars = rest[end..].chars().peekable();
                    // `^` can make the separator a part of the name.
                    unsure = raw.contains('^');
                    mode = mode.unlisted();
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
                } else if !calls && !called && !variable {
                    reading.starts.push(candidate(raw));
                }
                called = calls;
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
                let inner = nested(&text);
                let names = names(&without_variables(raw));
                let builtin = names
                    .first()
                    .is_some_and(|name| matches!(kind(name, true, dialect), Kind::Builtin));
                if !called && !names.is_empty() && !builtin {
                    reading.starts.push(Start {
                        word: text.trim_start_matches('@').to_string(),
                        names,
                        folders: dirs(),
                        at,
                        role: Role::Program,
                    });
                } else if !called && names.is_empty() && !raw.contains('"') && !is_cmd(&text) {
                    // It can also hold only what stands before the program.
                    unsure = true;
                }
                reading.starts.extend(inner);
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
                let split = cmd
                    && matches!(kind, Kind::Program)
                    && (word.starts_with('@') && marks > 0 || unquoted(raw, separates).is_some());
                if cmd && mode == Mode::Listed && (split || matches!(kind, Kind::Unknown)) {
                    // Read again, now only for `starts`.
                    lexer.chars = rest.chars().peekable();
                    mode = Mode::Unlisted;
                    continue;
                }
                let starts_file = matches!(kind, Kind::Program | Kind::Unknown);
                // In quotes, the name of a command of cmd starts a file with this name.
                if cmd && !called && !starts_file && raw.contains('"') {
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
                match kind {
                    Kind::Prefix => called = cmd,
                    Kind::Assignment => previous = Previous::Assignment,
                    Kind::Unknown if !cmd => {
                        reading.partial = true;
                        break;
                    }
                    Kind::Unknown | Kind::Program if mode == Mode::Block => {
                        start = false;
                        let inner = nested(&word);
                        if !called {
                            reading.starts.push(candidate(raw));
                        }
                        reading.starts.extend(inner);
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
                    Kind::Comment => break,
                    Kind::Condition => condition = true,
                    Kind::ChangeFolder => (start, changing, moved) = (false, true, true),
                    Kind::Builtin => start = false,
                    // Its folder is read, but only for `folders`.
                    Kind::Elsewhere => {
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
                        if cmd {
                            let inner = nested(&word);
                            if !called {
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
                            reading.starts.extend(inner);
                        }
                        if mode == Mode::Listed {
                            reading.programs.push(Found {
                                word,
                                dir: dir.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    if condition || depth > 0 || mode != Mode::Listed {
        reading.partial = true;
    }
    reading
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
            const ENDINGS: [&str; 4] = [".exe", ".cmd", ".bat", ".com"];
            let lower = word.to_ascii_lowercase();
            // `echo.`, `cd..` and `dir/b` need no space; `echo.exe` is a file.
            let glued = CMD_BUILTINS.iter().copied().find(|name| {
                lower.strip_prefix(name).is_some_and(|rest| {
                    rest.starts_with(['.', ':', '\\', '/', '+', ',']) && !ENDINGS.contains(&rest)
                })
            });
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
                _ if matches!(glued, Some("cd" | "chdir" | "pushd" | "popd")) => Kind::Elsewhere,
                // `color\check.cmd` can be a file of a folder with the name of a command.
                _ if glued.is_some_and(|name| lower[name.len()..].starts_with('\\')) => {
                    Kind::Unknown
                }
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
        // The folder is not known.
        None => return Place::Found,
    };
    let inside = path.starts_with(root);
    if windows && is_network(&path) && !inside {
        return Place::Unchecked;
    }
    let is_file = path.is_file()
        || windows
            && [".exe", ".cmd", ".bat", ".com"].iter().any(|ext| {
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

/// `command` for `cmd.exe` with `call` before each batch file. Without it cmd does not keep the
/// exit code of a file that ends with a bare `exit /b`, and a failed check would count as passed.
/// `call` reads `^` and `%` a second time, so a command that holds one of them is refused: only
/// its author can tell what it should become. A command is refused as well where it is not clear
/// which word is the program, as behind an `if` or `for`, or where `call` would not help.
pub(super) fn with_call(command: &str, root: &Path) -> anyhow::Result<String> {
    const LOST: &str = "Without it cmd.exe does not always keep the exit code of a batch file, so a failed check could count as passed";
    // A lookup goes through the folders of the PATH.
    const MOST: usize = 256;
    let (mut places, mut known) = (Vec::new(), HashMap::new());
    for start in read_from(command, Dialect::Cmd, Some(root)).starts {
        if start.folders.is_empty() {
            anyhow::bail!(
                "the acceptance command changes the folder too often, or starts `cmd` in `cmd` too often, for sb to find its batch files. {LOST}. Put the commands in a batch file and write `call` before each batch file in it and before its own name"
            );
        }
        let ending = start.role != Role::Whole;
        let mut name = None;
        for found in &start.names {
            let key = (found.clone(), start.folders.clone(), ending);
            if known.len() == MOST && !known.contains_key(&key) {
                anyhow::bail!(
                    "the acceptance command holds more than {MOST} words that can name a batch file, too many for sb to look up. {LOST}. Put the commands in a batch file and write `call` before each batch file in it and before its own name"
                );
            }
            let batch = known
                .entry(key)
                .or_insert_with(|| is_batch(found, &start.folders, root, ending));
            if *batch {
                name = Some(found);
                break;
            }
        }
        let Some(name) = name else {
            continue;
        };
        let space = if start
            .word
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('/'))
        {
            " and a space before the `/`"
        } else {
            ""
        };
        match start.role {
            Role::Block => anyhow::bail!(
                "the acceptance command names the batch file {name} behind `if` or `for`, where sb does not add `call`. {LOST}. Write `call {name}`{space} in the command"
            ),
            Role::Joined => anyhow::bail!(
                "the acceptance command starts the batch file {name} with an argument right behind its name. cmd.exe then does not always keep its exit code, not even after `call`, so a failed check could count as passed. Write `call {name}`{space} in the command"
            ),
            Role::Nested | Role::Whole => anyhow::bail!(
                "the acceptance command starts the batch file {name} through another `cmd`, where sb does not add `call`. {LOST}. Write `cmd /c call {name}`{space} in the command; `cmd /k` does not hand on the exit code"
            ),
            Role::Unclear => anyhow::bail!(
                "the acceptance command names the batch file {name} where sb cannot tell which word is the program, so it does not add `call`. {LOST}. Write `call` before the program, as in `call {name}`{space}"
            ),
            Role::Program if command.contains(['^', '%']) => anyhow::bail!(
                "the acceptance command starts the batch file {0}, whose exit code cmd.exe keeps only after `call`; sb adds `call` by itself, but not to a command with `^` or `%`, which `call` reads a second time. Write `call {0}` in the command and check these characters",
                start.word
            ),
            Role::Program => places.push(start.at),
            // Without folders, so refused above.
            Role::Deep => {}
        }
    }
    let mut text = command.to_string();
    places.sort_unstable();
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
        ] {
            assert_eq!(with_call(command, &root).expect(command), expected);
        }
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
            ("cmd /k check", "through another `cmd`"),
            ("cmd /c \"if a==a check\"", "behind `if` or `for`"),
            ("if a==a cmd /c check", "behind `if` or `for`"),
            ("@ch^eck", "with `^` or `%`"),
            ("check^ 1", "with `^` or `%`"),
            ("check^,1", "with `^` or `%`"),
            ("c^md /c check", "with `^` or `%`"),
            ("cmd /c tool ^& check", "with `^` or `%`"),
            ("%ComSpec% /c check", "with `^` or `%`"),
            (
                "\"%SystemRoot%\\System32\\cmd.exe\" /c check",
                "with `^` or `%`",
            ),
            ("check%A%", "with `^` or `%`"),
            ("check,%A%", "with `^` or `%`"),
            ("check.cmd;%A%", "with `^` or `%`"),
            ("check=%A:~0,1%", "with `^` or `%`"),
            ("%A%,check", "with `^` or `%`"),
            ("%A%\\later.cmd x", "with `^` or `%`"),
            ("%A%.cmd", "with `^` or `%`"),
        ] {
            let error = with_call(command, &root).expect_err(command).to_string();
            assert!(
                error.contains(reason) && error.contains("call "),
                "{command}: {error}"
            );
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
            // Nothing runs behind these.
            "rem x & check",
            "rem;x & check",
            "cmd /c \"rem x & check\"",
            // The author wrote `call`.
            "call,check",
            ";call check;1",
            "@call \"check\"",
            "call check /x",
            "call \"check",
            "cd sub & call in",
            ">nul;call check",
            "%A% call check",
            "call %A% check",
            "call check%A%",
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
                ("@\"curl\" x", &[], true),
                (";curl", &[], true),
                ("call rem x & curl", &[], true),
                ("\"rem\" x & curl", &[], true),
                (">nul;curl", &[], true),
                ("> ; nul curl", &[], true),
                (">;nul curl", &["curl"], false),
                ("date.cmd;1 & curl", &[], true),
                ("date.cmd/curl", &[], true),
                ("\"date\" & curl", &["curl"], false),
                (">out(1).txt curl", &[], true),
                ("%A% curl & cargo test", &["cargo"], true),
                ("cmd /c curl", &["cmd"], false),
                ("cd sub & curl", &["curl"], false),
            ],
        );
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
            "if a==a echo check & echo.check",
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
                    assert_eq!(place(found, &root, Cmd), Found, "{command}: {found:?}");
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
