//! Finds the programs an acceptance command runs, the way the system shell reads it: `sh` on
//! Unix, `cmd.exe` on Windows. This is not a full shell parser. Where it meets something it
//! does not follow, it stops and says so, and never guesses a program.

use std::iter::Peekable;
use std::path::{Path, PathBuf};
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
    /// cmd only: what an `if` or a `for` can start, and what follows it. `programs` never lists
    /// these. A word that may also be an argument is here too.
    pub behind: Vec<Found>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Found {
    /// The program as written, without quotes.
    pub word: String,
    /// The folder it is started in, relative to the checkout; None when it is not known.
    pub dir: Option<PathBuf>,
    /// Where the word starts in the command, in bytes, with its quote.
    pub at: usize,
    /// `call` stands before it.
    pub called: bool,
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
    /// Behind an `if` or a `for` of cmd, where `,`, `;` and `=` part words as a space does.
    behind: bool,
}

impl Lexer<'_> {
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

    fn is_blank(&self, c: char) -> bool {
        matches!(c, ' ' | '\t') || self.behind && matches!(c, ',' | ';' | '=')
    }

    /// The next token; None at the end.
    fn next(&mut self) -> Option<Token> {
        while let Some(&c) = self.chars.peek()
            && self.is_blank(c)
        {
            self.chars.next();
        }
        self.left = self.chars.clone().map(char::len_utf8).sum();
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
            if self.is_blank(c) || operators.contains(&c) {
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
            let blank = !quoted && matches!(c, ' ' | '\t' | ',' | ';' | '=');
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
            while self
                .chars
                .next_if(|c| matches!(c, ' ' | '\t' | ',' | ';'))
                .is_some()
            {}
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
        while self
            .chars
            .next_if(|c| matches!(c, ' ' | '\t' | ',' | ';' | '='))
            .is_some()
        {}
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
    let rest = rest.trim_start_matches(['@', ' ', '\t', ',', ';', '=']);
    let end = |c: char| " \t\n,;=()&|<>".contains(c);
    let (word, after) = rest.split_at(rest.find(end).unwrap_or(rest.len()));
    let word = word.replace('^', "");
    let word = word.to_ascii_lowercase();
    matches!(word.as_str(), "if" | "for").then_some((word, after))
}

/// Reads `command` as `dialect` does.
pub(super) fn read(command: &str, dialect: Dialect) -> Reading {
    let start = PathBuf::new();
    read_in(command, dialect, Some(start.clone()), vec![start], false)
}

/// [`read`] for a command that starts in the folder `dir`, or in one of `folders` when that is not
/// known, and that can itself be `behind` a `for`.
fn read_in(
    command: &str,
    dialect: Dialect,
    mut dir: Option<PathBuf>,
    mut folders: Vec<PathBuf>,
    behind: bool,
) -> Reading {
    let mut lexer = Lexer {
        chars: command.chars().peekable(),
        dialect,
        left: 0,
        behind,
    };
    let mut reading = Reading::default();
    // Behind an `if` or `for`: this command was not understood, so each of its words can be the
    // program.
    let mut unsure = false;
    // Whether the next word names a command, is the target of a redirection, belongs to a
    // `cd`, or lies in `[[ … ]]`, where `&&` and `<` do not mean what they mean elsewhere.
    let (mut start, mut target, mut changing, mut condition) = (true, false, false, false);
    // The words belong to a `cd` whose folder was read: cmd takes `cd my folder` as one name.
    let mut changed = false;
    // A `cd` was read, which can fail: only behind `&&` is its folder the current one.
    let mut moved = false;
    let mut called = false;
    let mut depth = 0u32;
    // What the word right before the token was.
    let mut previous = Previous::Other;
    while let Some(token) = lexer.next() {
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
        let lexer_left = lexer.left;
        let rest = &command[command.len() - lexer_left..];
        let glued = !command[..command.len() - lexer_left].ends_with([' ', '\t']);
        if dialect == Dialect::Cmd
            && start
            && !target
            && matches!(token, Token::Word { .. })
            && let Some((word, after)) = block(rest)
        {
            reading.partial = true;
            lexer.behind = true;
            lexer.chars = after.chars().peekable();
            let head = if word == "if" {
                lexer.condition().map(|()| None)
            } else {
                lexer.loop_head()
            };
            (called, unsure) = (false, head.is_none());
            match head {
                None => lexer.chars = after.chars().peekable(),
                Some(None) => {}
                Some(Some(inner)) => {
                    let inner = read_in(&inner, dialect, dir.clone(), folders.clone(), true);
                    reading.behind.extend(inner.behind);
                }
            }
            continue;
        }
        // A word behind an `if` or `for` that can be the program.
        let candidate = |word: &str, called| {
            // cmd can end the name of a program at one of these.
            let ends = word.match_indices(['/', ' ', ',', ';', '=']);
            let ends = ends.map(|(at, _)| at).chain([word.len()]);
            let dirs = dir
                .as_ref()
                .map_or(folders.as_slice(), std::slice::from_ref);
            let mut found = Vec::new();
            for end in ends.filter(|end| *end > 0) {
                found.extend(dirs.iter().map(|dir| Found {
                    word: word[..end].to_string(),
                    dir: Some(dir.clone()),
                    at: command.len() - lexer_left,
                    called,
                }));
            }
            found
        };
        match token {
            Token::Unknown => {
                // cmd takes a missing closing quote as one at the end.
                if lexer.behind && start && !target {
                    reading.behind.extend(candidate(
                        rest.replace(['"', '^'], "").trim_start_matches('@'),
                        called,
                    ));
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
                if moved && !and && dialect == Dialect::Cmd {
                    dir = None;
                }
                (start, target, changing, changed) = (true, false, false, false);
                (called, unsure) = (false, false);
            }
            // `>out(1).txt`: the parenthesis is part of the name.
            Token::Open if lexer.behind && start && before == Previous::Target && glued => {
                unsure = true;
            }
            Token::Open if start => {
                depth += 1;
                unsure = false;
            }
            Token::Open if dialect == Dialect::Sh => {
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
            Token::Close if lexer.behind && depth == 0 => unsure |= start,
            Token::Close => {
                // A `cd` in a subshell ends with it.
                if dir != Some(PathBuf::new()) {
                    dir = None;
                }
                depth = depth.saturating_sub(1);
                // Only the `else` of an `if` can follow, or the parentheses were text.
                (start, target, changing, changed) = (lexer.behind, false, false, false);
                (called, unsure) = (false, lexer.behind);
            }
            Token::Word { .. } if target => (target, previous) = (false, Previous::Target),
            Token::Word { text, variable, .. } if changing => {
                if dialect == Dialect::Cmd && text.eq_ignore_ascii_case("/d") {
                    continue;
                }
                (changing, changed) = (false, true);
                if !variable && let Some(last) = folders.last() {
                    folders.push(last.join(&text));
                }
                dir = dir
                    .filter(|_| !variable && !text.starts_with(['-', '~']) && !text.is_empty())
                    .map(|dir| dir.join(text));
            }
            Token::Word { .. } if !start => {
                if changed && dialect == Dialect::Cmd {
                    dir = None;
                }
            }
            Token::Word { text, .. }
                if lexer.behind && start && text.eq_ignore_ascii_case("else") =>
            {
                unsure = false;
            }
            Token::Word { text, variable, .. } if unsure => {
                let calls = !called && text.eq_ignore_ascii_case("call");
                if !calls && !variable {
                    let word = text.trim_start_matches('@');
                    reading.behind.extend(candidate(word, called));
                }
                called = calls;
            }
            // The variable can hold the program, or only what stands before it.
            Token::Word { variable: true, .. } if lexer.behind => {
                (start, unsure) = (!called, !called);
            }
            Token::Word {
                text,
                variable: true,
                ..
            } => {
                if dialect == Dialect::Sh && super::programs::is_assignment(&text) {
                    previous = Previous::Assignment;
                    continue;
                }
                start = false;
                reading.partial = true;
            }
            Token::Word { text, quoted, .. } => {
                let mut word = text;
                let mut at = command.len() - lexer_left;
                if dialect == Dialect::Cmd && (!quoted || lexer.behind && rest.starts_with('@')) {
                    let length = word.len();
                    word = word.trim_start_matches('@').to_string();
                    at += length - word.len();
                    if word.is_empty() {
                        continue;
                    }
                }
                match kind(&word, quoted, dialect) {
                    Kind::Prefix => called = dialect == Dialect::Cmd,
                    Kind::Assignment => previous = Previous::Assignment,
                    Kind::Unknown | Kind::Program if lexer.behind => {
                        start = false;
                        reading.behind.extend(candidate(&word, called));
                    }
                    Kind::Unknown => {
                        reading.partial = true;
                        break;
                    }
                    // Behind `call`, a comment ends with its command.
                    Kind::Comment if lexer.behind && called => start = false,
                    Kind::Comment => break,
                    Kind::Condition => condition = true,
                    Kind::ChangeFolder => (start, changing, moved) = (false, true, true),
                    Kind::Builtin => start = false,
                    // Its folder is read, but only for `folders`.
                    Kind::Elsewhere => (start, changing, dir, moved) = (false, true, None, true),
                    Kind::Program => {
                        start = false;
                        previous = Previous::Program;
                        reading.programs.push(Found {
                            word,
                            dir: dir.clone(),
                            at,
                            called,
                        });
                    }
                }
            }
        }
    }
    if condition || depth > 0 {
        reading.partial = true;
    }
    reading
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
            let lower = word.to_ascii_lowercase();
            // `echo.`, `cd..` and `dir/b` need no space; `echo.exe` is a file.
            let glued = CMD_BUILTINS.iter().copied().find(|name| {
                lower.strip_prefix(name).is_some_and(|rest| {
                    rest.starts_with(['.', ':', '\\', '/', '+', ','])
                        && ![".exe", ".cmd", ".bat", ".com"].contains(&rest)
                })
            });
            match lower.as_str() {
                // In quotes; see `block` for the others.
                "if" | "for" => Kind::Unknown,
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
                // These end the name of a command, as a space does.
                _ if !quoted && word.contains([',', ';', '=']) => Kind::Unknown,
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

/// Whether cmd would start a batch file for `found`. Where the file cannot be looked up, its
/// written ending tells.
fn is_batch(found: &Found, root: &Path) -> bool {
    const RUN: [&str; 4] = ["com", "exe", "bat", "cmd"];
    let ending = |path: &Path| {
        let ending = path.extension().unwrap_or_default().to_string_lossy();
        ending.to_ascii_lowercase()
    };
    let batch = |ending: &str| matches!(ending, "bat" | "cmd");
    let written = Path::new(&found.word);
    let mut folders = Vec::new();
    if written.is_absolute() {
        folders.push(PathBuf::new());
    } else {
        folders.extend(found.dir.as_ref().map(|dir| root.join(dir)));
        if !found.word.contains(['/', '\\'])
            && let Some(path) = std::env::var_os("PATH")
        {
            folders.extend(std::env::split_paths(&path).filter(|dir| dir.is_absolute()));
        }
    }
    for folder in folders {
        let path = folder.join(written);
        if is_network(&path) && !path.starts_with(root) {
            continue;
        }
        if written.extension().is_some() && path.is_file() {
            return batch(&ending(&path));
        }
        for run in RUN {
            let mut name = path.as_os_str().to_owned();
            name.push(format!(".{run}"));
            if Path::new(&name).is_file() {
                return batch(run);
            }
        }
    }
    batch(&ending(written))
}

/// `command` for `cmd.exe` with `call` before each batch file. Without it cmd does not keep the
/// exit code of a file that ends with a bare `exit /b`, and a failed check would count as passed.
/// `call` reads `^` and `%` a second time, so a command that holds one of them is refused: only
/// its author can tell what it should become. Behind an `if` or `for` it is not always clear
/// which word is the program, so a command with a batch file there is refused as well.
pub(super) fn with_call(command: &str, root: &Path) -> anyhow::Result<String> {
    let mut text = command.to_string();
    let reading = read(command, Dialect::Cmd);
    let batch = |found: &Found| !found.called && is_batch(found, root);
    if let Some(found) = reading.behind.iter().find(|found| batch(found)) {
        anyhow::bail!(
            "the acceptance command names the batch file {0} behind `if` or `for`, where sb does not add `call`. Without it cmd.exe does not always keep the exit code of a batch file, so a failed check could count as passed. Write `call {0}` in the command",
            found.word
        );
    }
    let batches: Vec<Found> = reading.programs.into_iter().filter(batch).collect();
    if let Some(found) = batches.first()
        && command.contains(['^', '%'])
    {
        anyhow::bail!(
            "the acceptance command starts the batch file {0}, whose exit code cmd.exe keeps only after `call`; sb adds `call` by itself, but not to a command with `^` or `%`, which `call` reads a second time. Write `call {0}` in the command and check these characters",
            found.word
        );
    }
    for found in batches.iter().rev() {
        text.insert_str(found.at, "call ");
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
        assert!(shell.behind.is_empty() && shell.programs.len() == 3 && !shell.partial);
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
