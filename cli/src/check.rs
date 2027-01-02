//! `sb check`: scans what a push would publish for secrets, personal data and dossier text.
//!
//! Surfaces: the working tree (tracked and untracked, not ignored files) and the lines added
//! by the commits that are not on any remote yet (`--history`: every commit), with the messages
//! of those commits and of the annotated tags that are pushed (`--history`: every tag).
//! Silence a reviewed false positive with `sb-check: ignore` on the line, or with its
//! fingerprint and a reason in a tracked `.sbcheck-ignore` file at the repository root (its
//! staged copy is read; an untracked one is not applied).

use crate::store::{Dossier, write_atomic};
use anyhow::{Context as _, Result, anyhow, bail};
use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const IGNORE_FILE: &str = ".sbcheck-ignore";
pub const INLINE_IGNORE: &str = "sb-check: ignore";
const TAG_MESSAGE: &str = "<tag message>";
/// The path of a file, or the folder of a tree, that a tag names without a commit.
const TAG_OBJECT: &str = "<tag object>";
const HOOK_MARKER: &str = "# Installed by `sb check --install-hook`.";
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const ZERO_SHA: &str = "0000000000000000000000000000000000000000";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Secret,
    Personal,
    Dossier,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    pub kind: Kind,
    pub path: String,
    pub line: usize,
    /// `working`, or the short id of the commit that adds the line.
    pub surface: String,
    /// The matched text, shortened for secrets.
    pub excerpt: String,
    pub fingerprint: String,
}

struct Rule {
    name: &'static str,
    kind: Kind,
    re: Regex,
    /// Index of the capture group that holds the value; 0 is the whole match.
    group: usize,
    /// The value is unquoted, so it must also look like a secret rather than code or a word.
    bare: bool,
}

/// Credential names, optionally after an identifier prefix such as `DB_` or `aws_secret_`.
const CREDENTIAL_NAME: &str = r"(?:^|[^A-Za-z0-9])(?:[A-Za-z0-9]+[_-])*(?:password|passwd|pwd|secret|secret[_-]?key|api[_-]?key|access[_-]?key|auth[_-]?token|client[_-]?secret)\b";

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let r = |name, kind, pattern: &str, group| Rule {
            name,
            kind,
            re: Regex::new(pattern).expect("valid rule pattern"),
            group,
            bare: false,
        };
        let quoted = format!(r#"(?i){CREDENTIAL_NAME}["']?\s*[:=]\s*["']([^"'\s]{{8,}})["']"#);
        // An unquoted value (`.env`, YAML, INI) ends at whitespace, a comment, a separator,
        // a closing quote or the end of the line. It never starts like a reference or code.
        let bare = format!(
            r#"(?i){CREDENTIAL_NAME}["']?\s*[:=]\s*([A-Za-z0-9_+][^"'\s#,;(){{}}\[\]<>`]{{7,}})(?:[\s#,;"'`]|$)"#
        );
        vec![
            r("private-key", Kind::Secret, r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----", 0),
            r("aws-access-key", Kind::Secret, r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
            r("github-token", Kind::Secret, r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{60,})\b", 0),
            r("anthropic-key", Kind::Secret, r"\bsk-ant-[A-Za-z0-9_-]{20,}", 0),
            r("openai-key", Kind::Secret, r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{32,}", 0),
            r("slack-token", Kind::Secret, r"\bxox[abprs]-[A-Za-z0-9-]{10,}", 0),
            r("google-api-key", Kind::Secret, r"\bAIza[0-9A-Za-z_-]{35}\b", 0),
            r("stripe-live-key", Kind::Secret, r"\b(?:sk|rk)_live_[0-9A-Za-z]{20,}", 0),
            r("credential-assignment", Kind::Secret, &quoted, 1),
            Rule {
                bare: true,
                ..r("credential-assignment", Kind::Secret, &bare, 1)
            },
            r("url-credentials", Kind::Secret, r"\b[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@]+:([^/\s:@]{6,})@", 1),
            r("email", Kind::Personal, r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", 0),
            // Some editors write the colon of the drive as `%3A` in a `file:` address.
            r("home-path", Kind::Personal, r#"(?i)\b[A-Z](?::|%3A)[\\/]{1,2}Users[\\/]{1,2}([^\\/\s'"<>`|:*?,;()]+)"#, 1),
            // A `file:` address may name a host, but no drive: that is for the rule above.
            r("home-path", Kind::Personal, r#"(?:^|[\s'"`(=]|\b(?i:file):(?://[^/\s'"<>`:]*)?)/(?:Users|home)/([^/\s'"<>`,;()]+)"#, 1),
        ]
    })
}

/// Words that mark a whole value, or one of its words, as a placeholder.
const PLACEHOLDER_WORDS: &[&str] = &[
    "example",
    "examples",
    "changeme",
    "placeholder",
    "redacted",
    "dummy",
    "sample",
    "fake",
    "mock",
    "fixture",
    "synthetic",
    "test",
    "tests",
    "testing",
    "todo",
    "tbd",
    "xxx",
];
/// Whole values (separators removed) that name a credential instead of holding one.
const PLACEHOLDER_VALUES: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "secretkey",
    "authtoken",
    "clientsecret",
    "mypassword",
    "mysecret",
    "yoursecret",
    "yourpassword",
];
/// Template and masking markers: `${VAR}`, `{{ var }}`, `$(command)`, `***`, `...`.
const PLACEHOLDER_MARKERS: &[&str] = &["${", "{{", "$(", "***", "..."];
const SAFE_EMAIL_DOMAINS: &[&str] = &[
    "example.com",
    "example.org",
    "example.net",
    "users.noreply.github.com",
    "noreply.github.com",
    "localhost",
];
const SAFE_EMAIL_SUFFIXES: &[&str] = &[".example", ".invalid", ".test", ".local", ".localhost"];
const GENERIC_USERS: &[&str] = &[
    "public",
    "default",
    "default user",
    "all users",
    "runner",
    "runneradmin",
    "user",
    "username",
    "you",
    "me",
    "name",
    "example",
    "someone",
    "home",
    "shared",
    "root",
    "ubuntu",
    "vscode",
    "codespace",
    "node",
    "app",
    "admin",
    "administrator",
    "workspace",
    "dev",
    "developer",
    "coder",
    "gitpod",
    "jovyan",
    "vagrant",
    "docker",
    "ec2-user",
    "pi",
    "<user>",
    "<username>",
    "$user",
    "%username%",
    "$env:username",
    "{user}",
    "*",
    "...",
];

fn is_placeholder(value: &str) -> bool {
    let v = value.to_lowercase();
    let first = v.chars().next().unwrap_or('x');
    let compact: String = v
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.'))
        .collect();
    let windows_var = v.len() > 2
        && v.starts_with('%')
        && v.ends_with('%')
        && v[1..v.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    v.starts_with('$')
        || v.starts_with("your")
        || compact.starts_with("changeme")
        || v.starts_with('<')
        || (v.contains('<') && v.contains('>'))
        || windows_var
        || PLACEHOLDER_MARKERS.iter().any(|m| v.contains(m))
        || v.chars().all(|c| c == first)
        || v.chars().all(|c| matches!(c, 'x' | '*' | '-' | '_' | '.'))
        || PLACEHOLDER_VALUES.contains(&compact.as_str())
        || v.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| PLACEHOLDER_WORDS.contains(&word))
}

/// An unquoted value that looks like a secret: letters with digits or symbols, and not an
/// identifier, a path or an address.
fn looks_like_secret(value: &str) -> bool {
    static IDENTIFIER: OnceLock<Regex> = OnceLock::new();
    let identifier = IDENTIFIER.get_or_init(|| {
        Regex::new(r"^(?:[A-Za-z_]\w*(?:(?:\.|::|->)[A-Za-z_]\w*)+|[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+)$")
            .expect("valid identifier pattern")
    });
    let letters = value.chars().any(|c| c.is_ascii_alphabetic());
    let digits = value.chars().any(|c| c.is_ascii_digit());
    let symbols = value
        .chars()
        .any(|c| matches!(c, '!' | '@' | '%' | '^' | '&' | '*' | '+' | '=' | '~' | '?'));
    letters
        && (digits || symbols)
        && !value.contains("://")
        && !looks_like_path(value)
        && !identifier.is_match(value)
}

/// A file path rather than a key: absolute, home-relative or explicitly relative. Base64 keys
/// such as AWS secret access keys contain `/` in the middle, so a slash alone is not a path.
fn looks_like_path(value: &str) -> bool {
    ["/", "./", "../", "~/", ".\\", "..\\"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        || value.as_bytes().get(1..3) == Some(b":\\")
        || value.as_bytes().get(1..3) == Some(b":/")
}

/// What a scan knows beyond the line itself.
#[derive(Default)]
pub struct Scope {
    /// Dossier text that must not appear in the repository (lowercase).
    pub needles: Vec<String>,
    /// The repository folder name: `/home/<repo>` in a Dockerfile is the app user, not a person.
    pub repo: String,
    /// All needles as one search, built at the first line; None when it cannot be built.
    any_needle: OnceLock<Option<Regex>>,
}

impl Scope {
    /// Whether a needle can be in the lowercase line. One search for all of them: a search for
    /// each in turn takes too long with the lines of the task bodies.
    fn may_hold_needle(&self, lower: &str) -> bool {
        let any = self.any_needle.get_or_init(|| {
            let all: Vec<String> = self.needles.iter().map(|n| regex::escape(n)).collect();
            regex::RegexBuilder::new(&all.join("|"))
                .size_limit(256 << 20)
                .build()
                .ok()
        });
        any.as_ref().is_none_or(|any| any.is_match(lower))
    }
}

/// License, notice and vendored data files: their contact addresses are public by design.
fn is_notice_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or_default();
    const NAMES: &[&str] = &[
        "license",
        "licence",
        "copying",
        "notice",
        "authors",
        "contributors",
        "maintainers",
        "credits",
        "third-party",
        "third_party",
        "thirdparty",
        "patents",
    ];
    const FILES: &[&str] = &[
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "cargo.lock",
        "go.sum",
        "composer.lock",
        "poetry.lock",
        "gemfile.lock",
        "public_suffix_list.dat",
    ];
    const DIRS: &[&str] = &[
        "vendor/",
        "node_modules/",
        "third_party/",
        "third-party/",
        "licenses/",
    ];
    NAMES.iter().any(|n| name.starts_with(n))
        || FILES.contains(&name)
        || DIRS
            .iter()
            .any(|d| lower.starts_with(d) || lower.contains(&format!("/{d}")))
}

/// Test code, where generic `password = "..."` values are fixtures.
fn is_test_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.split('/').any(|part| {
        matches!(
            part,
            "test" | "tests" | "spec" | "specs" | "__tests__" | "testdata" | "fixtures"
        ) || part.contains("_test.")
            || part.contains(".test.")
            || part.contains(".spec.")
            || part.starts_with("test_")
    })
}

/// Rule-specific exceptions for a match at `start..end` of `line` in `path`.
fn accepted(
    rule: &Rule,
    path: &str,
    scope: &Scope,
    line: &str,
    value: &str,
    start: usize,
    end: usize,
) -> bool {
    if rule.kind == Kind::Personal && is_notice_file(path) {
        return false;
    }
    match rule.name {
        "credential-assignment" if is_test_path(path) => false,
        "credential-assignment" if rule.bare => !is_placeholder(value) && looks_like_secret(value),
        "credential-assignment" | "url-credentials" => !is_placeholder(value),
        "email" => {
            let before = line[..start].chars().next_back();
            let after = line[end..].chars().next();
            // git@github.com:owner/name and https://user:token@host are addresses, not emails.
            let remote = after == Some(':')
                && line[end + 1..]
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace());
            let mailto = line[..start]
                .get(start.saturating_sub("mailto:".len())..)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("mailto:"));
            if !mailto && (remote || matches!(before, Some(':') | Some('/'))) {
                return false;
            }
            let domain = value.rsplit('@').next().unwrap_or_default().to_lowercase();
            let local = value.split('@').next().unwrap_or_default().to_lowercase();
            !(SAFE_EMAIL_DOMAINS.contains(&domain.as_str())
                || SAFE_EMAIL_SUFFIXES.iter().any(|s| domain.ends_with(s))
                || local.contains("noreply")
                || local == "git")
        }
        "home-path" => {
            let name = value.to_lowercase();
            name.chars().count() >= 2
                && name.chars().next().is_some_and(char::is_alphanumeric)
                && name != scope.repo
                && !GENERIC_USERS.contains(&name.as_str())
        }
        _ => true,
    }
}

fn fnv(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn excerpt(kind: Kind, text: &str) -> String {
    let short: String = text.chars().take(60).collect();
    match kind {
        Kind::Secret => format!("{}...", text.chars().take(4).collect::<String>()),
        _ if short.len() < text.len() => format!("{short}..."),
        _ => short,
    }
}

/// A line of a task body as it is compared, lowercase: without its list, heading and quote
/// marks, at least 60 characters and with words of the owner or an agent.
fn body_needle(line: &str) -> Option<String> {
    const MARKS: &[char] = &['-', '*', '+', '#', '>', ' ', '\t'];
    let mut line = line.trim().trim_start_matches(MARKS);
    if let Some((number, rest)) = line.split_once(['.', ')'])
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && rest.starts_with(' ')
    {
        line = rest.trim_start_matches(MARKS);
    }
    for checkbox in ["[ ] ", "[x] ", "[X] "] {
        line = line.strip_prefix(checkbox).unwrap_or(line);
    }
    if line.chars().count() < 60 || !line.chars().any(char::is_alphanumeric) {
        return None;
    }
    let lower = line.to_lowercase();
    let comment = lower.starts_with("<!--") && lower.find("-->") == Some(lower.len() - 3);
    let address = lower.trim_matches(['<', '>']);
    let url_only = (address.starts_with("http://") || address.starts_with("https://"))
        && !address.contains(char::is_whitespace);
    // The note of an interrupted `sb run` that has no log and no error is all its own text.
    let interrupted = lower.starts_with("interrupted by ")
        && (lower.ends_with("; changes are left in the worktree.")
            || lower.ends_with("; no file changed."));
    (!comment && !url_only && !interrupted).then_some(lower)
}

/// Text from the dossier that must not appear in the repository.
/// What was archived is as private as the rest.
pub fn dossier_needles(d: &Dossier) -> Result<Vec<String>> {
    let mut needles = Vec::new();
    let files = d.task_files()?.into_iter();
    for (_, t) in files
        .chain(d.archived_task_files()?)
        .chain(d.finding_files()?)
    {
        if t.title.chars().count() >= 24 {
            needles.push(t.title.to_lowercase());
        }
        needles.extend(t.body.lines().filter_map(body_needle));
    }
    let context = crate::store::read_optional(&d.dir.join("context.md"))?.unwrap_or_default();
    for line in context.lines() {
        let line = line.trim().trim_start_matches(['-', '*', '#', ' ']);
        if line.chars().count() >= 40 {
            needles.push(line.to_lowercase());
        }
    }
    for line in d.decisions()?.into_iter().chain(d.archived_decisions()?) {
        let text = line.trim_start_matches("- ");
        let text = text.split_once(": ").map_or(text, |(_, t)| t);
        if text.chars().count() >= 30 {
            needles.push(text.to_lowercase());
        }
    }
    needles.extend(crate::kb::needles(d)?);
    needles.sort();
    needles.dedup();
    Ok(needles)
}

/// Every finding on one line of `path`.
pub fn scan_line(
    path: &str,
    line_no: usize,
    line: &str,
    surface: &str,
    scope: &Scope,
) -> Vec<Finding> {
    let mut out = Vec::new();
    LineScan::default().piece(path, &Piece::whole(line_no, line), surface, scope, &mut out);
    out
}

/// A line, or one of the overlapping pieces a long line is read in.
struct Piece<'a> {
    number: usize,
    text: &'a str,
    /// Matches starting in `from..until` belong to this piece, both char boundaries of `text`.
    /// The text before `from` is the end of the previous piece, for rules that look at the
    /// character before a match; the text from `until` on is repeated by the next piece.
    from: usize,
    until: usize,
    /// The line ends with this piece.
    last: bool,
}

impl<'a> Piece<'a> {
    fn whole(number: usize, text: &'a str) -> Self {
        Self {
            number,
            text,
            from: 0,
            until: text.len(),
            last: true,
        }
    }
}

/// Scans a line piece by piece and reports what a scan of the whole line would: each match once,
/// and nothing when an ignore marker is anywhere on the line.
#[derive(Default)]
struct LineScan {
    ignored: bool,
    /// Findings held until the line ends, as a marker can still follow.
    found: Vec<Finding>,
    /// For each rule, how far its last match reaches into the next piece.
    covered: Vec<usize>,
}

impl LineScan {
    fn piece(
        &mut self,
        path: &str,
        piece: &Piece,
        surface: &str,
        scope: &Scope,
        out: &mut Vec<Finding>,
    ) {
        if piece.text.contains(INLINE_IGNORE) {
            self.ignored = true;
            self.found.clear();
        }
        if !self.ignored {
            self.scan(path, piece, surface, scope);
        }
        if piece.last {
            out.append(&mut self.found);
            *self = Self::default();
        }
    }

    fn scan(&mut self, path: &str, piece: &Piece, surface: &str, scope: &Scope) {
        let line = piece.text;
        // Pieces come with boundaries; stay safe on any input rather than panic.
        let boundary = |at: usize| {
            let mut at = at.min(line.len());
            while !line.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let (from, until) = (boundary(piece.from), boundary(piece.until));
        self.covered.resize(rules().len(), 0);
        let mut seen = HashSet::new();
        // The values found by a rule for secrets, by their place in the line.
        let mut values = HashSet::new();
        for (rule, covered) in rules().iter().zip(&mut self.covered) {
            let mut at = boundary(from + std::mem::take(covered));
            // Unlike a search in `line[at..]`, this sees the character before `at`.
            while let Some(caps) = rule.re.captures_at(line, at) {
                let whole = caps.get(0).expect("whole match");
                if whole.start() >= until || whole.is_empty() {
                    break;
                }
                // What ends a value can also start the next name, as in `A_KEY=… B_KEY=…`.
                at = caps
                    .get(rule.group)
                    .map_or(whole.end(), |value| value.end());
                *covered = at.saturating_sub(until);
                let Some(m) = caps.get(rule.group) else {
                    continue;
                };
                if !accepted(
                    rule,
                    path,
                    scope,
                    line,
                    m.as_str(),
                    whole.start(),
                    whole.end(),
                ) {
                    continue;
                }
                // A token matched by a specific rule is not reported again by a generic one. The
                // match of an assignment starts at the name, so its value is compared as well;
                // one that only contains the token is another value and stays a finding.
                if rule.kind == Kind::Secret
                    && (!seen.insert(whole.start()) || !values.insert(m.range()))
                {
                    continue;
                }
                self.found.push(Finding {
                    rule: rule.name,
                    kind: rule.kind,
                    path: path.to_string(),
                    line: piece.number,
                    surface: surface.to_string(),
                    excerpt: excerpt(rule.kind, m.as_str()),
                    fingerprint: fnv(&format!("{}\0{path}\0{}", rule.name, m.as_str())),
                });
            }
        }
        if !scope.needles.is_empty() {
            let lower = line.to_lowercase();
            if !scope.may_hold_needle(&lower) {
                return;
            }
            // Lowercasing works per character, so these are `from` and `until` in `lower`.
            let lower_from = line[..from].to_lowercase().len();
            let lower_until = line[..until].to_lowercase().len();
            for n in &scope.needles {
                if lower
                    .match_indices(n.as_str())
                    .any(|(start, _)| (lower_from..lower_until).contains(&start))
                {
                    self.found.push(Finding {
                        rule: "dossier-text",
                        kind: Kind::Dossier,
                        path: path.to_string(),
                        line: piece.number,
                        surface: surface.to_string(),
                        excerpt: excerpt(Kind::Dossier, n),
                        fingerprint: fnv(&format!("dossier-text\0{path}\0{n}")),
                    });
                }
            }
        }
    }
}

/// Every finding in the lines of one file. The ignore file is scanned too, with the
/// fingerprint at the start of each line left out: a secret pasted into it is published.
fn scan_text(path: &str, text: &str, surface: &str, scope: &Scope, out: &mut Vec<Finding>) {
    let mut scan = LineScan::default();
    for (i, line) in text.lines().enumerate() {
        let piece = Piece::whole(i + 1, line);
        scan_file_piece(&mut scan, path, piece, surface, scope, out);
    }
}

fn scan_file_piece(
    scan: &mut LineScan,
    path: &str,
    piece: Piece,
    surface: &str,
    scope: &Scope,
    out: &mut Vec<Finding>,
) {
    // Only the first piece of a line starts at 0, and only it can start with a fingerprint.
    if path == IGNORE_FILE && piece.from == 0 {
        let text = without_fingerprint(piece.text);
        let piece = Piece {
            text: &text,
            ..piece
        };
        scan.piece(path, &piece, surface, scope, out);
    } else {
        scan.piece(path, &piece, surface, scope, out);
    }
}

/// An ignore-file line with its leading fingerprint blanked out.
fn without_fingerprint(line: &str) -> std::borrow::Cow<'_, str> {
    let start = line.len() - line.trim_start().len();
    let end = line[start..]
        .find(|c: char| c.is_whitespace() || c == '#')
        .map_or(line.len(), |n| start + n);
    let token = &line[start..end];
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_hexdigit()) {
        return line.into();
    }
    format!("{}{}", " ".repeat(end), &line[end..]).into()
}

pub(crate) fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = crate::git::command()
        .arg("--no-replace-objects")
        .arg("-C")
        .arg(root)
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(root, args)?).into_owned())
}

/// Formats that are binary or compressed even when the first bytes look like text.
const BINARY_EXTENSIONS: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "gif", "webp", "ico", "icns", "bmp", "tif", "tiff", "zip", "gz",
    "tgz", "7z", "rar", "jar", "docx", "xlsx", "pptx", "odt", "ods", "woff", "woff2", "ttf", "otf",
    "exe", "dll", "so", "dylib", "bin", "class", "pyc", "wasm", "mp3", "mp4", "mov", "avi",
    "sqlite", "db",
];

pub(crate) enum Content {
    Text(String),
    /// Left out only for its size: as far as its first 8 KiB tell, it is text.
    TooLarge,
    /// There, but it cannot be read: nothing shows that it is binary.
    Unreadable,
    Skipped,
}

/// A file's text as a scan reads it: not a known binary format, not a link, at most
/// `MAX_FILE_BYTES`, no NUL in the first 8 KiB; invalid UTF-8 is replaced, not skipped.
pub(crate) fn read_file(path: &Path) -> Content {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_lowercase();
    if BINARY_EXTENSIONS.contains(&ext.as_str()) {
        return Content::Skipped;
    }
    // A symlink is pushed as its target path, not the target's content, which may lie outside
    // the repository; the commit scan covers the link itself.
    let failed = |error: std::io::Error| match error.kind() {
        // Git still lists a file that was deleted or whose folder is now a file.
        ErrorKind::NotFound | ErrorKind::NotADirectory => Content::Skipped,
        _ => Content::Unreadable,
    };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) => return failed(error),
    };
    if !meta.is_file() {
        return Content::Skipped;
    }
    if meta.len() > MAX_FILE_BYTES {
        let mut start = Vec::new();
        let read = fs::File::open(path).and_then(|f| f.take(8192).read_to_end(&mut start));
        return match read {
            Ok(_) if decode(start).is_none() => Content::Skipped,
            Ok(_) => Content::TooLarge,
            Err(error) => failed(error),
        };
    }
    let mut bytes = Vec::new();
    let read = fs::File::open(path).and_then(|mut f| f.read_to_end(&mut bytes));
    if let Err(error) = read {
        return failed(error);
    }
    match decode(bytes) {
        Some(text) => Content::Text(text),
        None => Content::Skipped,
    }
}

/// The content as UTF-8, or `None` when it is binary.
fn decode(mut bytes: Vec<u8>) -> Option<String> {
    if let Some(big_endian) = utf16_mark(&bytes) {
        let mut text = Vec::new();
        Utf16::new(&bytes[2..], big_endian)
            .read_to_end(&mut text)
            .ok()?;
        bytes = text;
    }
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether `content` starts with the mark of UTF-16 text, which Windows PowerShell 5 writes with
/// `>`: true for big endian.
fn utf16_mark(content: &[u8]) -> Option<bool> {
    match content {
        [0xFF, 0xFE, ..] => Some(false),
        [0xFE, 0xFF, ..] => Some(true),
        _ => None,
    }
}

/// Reads UTF-16 without its mark as UTF-8; what is not valid is replaced.
struct Utf16<R> {
    inner: R,
    big_endian: bool,
    /// Bytes read that do not make a whole character yet.
    rest: Vec<u8>,
    text: std::io::Cursor<Vec<u8>>,
}

impl<R: Read> Utf16<R> {
    fn new(inner: R, big_endian: bool) -> Self {
        Self {
            inner,
            big_endian,
            rest: Vec::new(),
            text: std::io::Cursor::default(),
        }
    }
}

impl<R: Read> Read for Utf16<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let read = self.text.read(buf)?;
            if read > 0 || buf.is_empty() {
                return Ok(read);
            }
            let before = self.rest.len();
            (&mut self.inner).take(8192).read_to_end(&mut self.rest)?;
            let end = self.rest.len() == before;
            if end && before == 0 {
                return Ok(0);
            }
            let mut units: Vec<u16> = self
                .rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| {
                    if self.big_endian {
                        u16::from_be_bytes(pair)
                    } else {
                        u16::from_le_bytes(pair)
                    }
                })
                .collect();
            // The second half of the last character can still come.
            if !end && matches!(units.last(), Some(0xD800..=0xDBFF)) {
                units.pop();
            }
            if end {
                self.rest.clear();
            } else {
                self.rest.drain(..units.len() * 2);
            }
            self.text = std::io::Cursor::new(String::from_utf16_lossy(&units).into_bytes());
        }
    }
}

/// The paths that are untracked or differ from `HEAD`, in the index or in the working tree.
fn changed_since_head(root: &Path) -> Result<HashSet<String>> {
    // `status` compares the content of a file whose time alone changed. Without the optional
    // lock it does not rewrite the index of a checkout that another program may be using.
    let status = git(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
    )
    .context("finding which files left out changed since the last commit")?;
    // Each entry is two letters of state, a space and the path from the top folder.
    Ok(status
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .map(str::to_string)
        .collect())
}

/// What the scan of the working tree read and left out.
struct Working {
    files: usize,
    too_large: Vec<String>,
    unreadable: Vec<String>,
}

/// The files left out for their size, or because they cannot be read, are those that are new or
/// changed since the last commit: an unchanged one was checked in the commit that added it.
fn scan_working(root: &Path, scope: &Scope, out: &mut Vec<Finding>) -> Result<Working> {
    let list = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut files: Vec<&str> = list.split('\0').filter(|f| !f.is_empty()).collect();
    files.sort_unstable();
    files.dedup();
    let mut scanned = 0;
    let mut too_large = Vec::new();
    let mut unreadable = Vec::new();
    for f in files {
        match read_file(&root.join(f)) {
            Content::Text(text) => {
                scanned += 1;
                scan_text(f, &text, "working", scope, out);
            }
            Content::TooLarge => too_large.push(f.to_string()),
            Content::Unreadable => unreadable.push(f.to_string()),
            Content::Skipped => {}
        }
    }
    if !too_large.is_empty() || !unreadable.is_empty() {
        let changed = changed_since_head(root)?;
        too_large.retain(|f| changed.contains(f));
        unreadable.retain(|f| changed.contains(f));
    }
    Ok(Working {
        files: scanned,
        too_large,
        unreadable,
    })
}

/// One `git cat-file --batch` process that answers blob requests in turn, so a scan does not
/// start a Git process per blob.
struct BlobReader {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
}

impl BlobReader {
    fn start(root: &Path) -> Result<Self> {
        use std::process::Stdio;
        let mut child = crate::git::command()
            .arg("--no-replace-objects")
            .arg("-C")
            .arg(root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("running git cat-file --batch")?;
        let input = child.stdin.take().context("git cat-file has no input")?;
        let output = child.stdout.take().context("git cat-file has no output")?;
        Ok(Self {
            child,
            input,
            output: std::io::BufReader::new(output),
        })
    }

    /// Calls `each` for every line of a blob, as [`text_lines`] does, or not at all when it has
    /// a NUL in its first 8 KiB. At most [`LINE_CHUNK`] bytes of it are held in memory.
    fn lines(&mut self, object: &str, each: impl FnMut(Piece)) -> Result<()> {
        use std::io::{BufRead, Write};
        writeln!(self.input, "{object}").context("writing to git cat-file")?;
        self.input.flush().context("writing to git cat-file")?;
        let mut header = String::new();
        self.output
            .read_line(&mut header)
            .context("reading from git cat-file")?;
        let mut parts = header.split_ascii_whitespace();
        let (Some(_), Some(kind), Some(size)) = (parts.next(), parts.next(), parts.next()) else {
            bail!(
                "git cat-file could not read object {object}: {}",
                header.trim()
            );
        };
        if kind != "blob" {
            bail!("git object {object} is a {kind}, not a blob");
        }
        let size: u64 = size.parse().context("git cat-file object size")?;
        text_lines((&mut self.output).take(size), each).context("reading from git cat-file")?;
        // One line feed follows the content; a missing one means the content was cut short.
        let mut end = [0];
        self.output
            .read_exact(&mut end)
            .context("reading from git cat-file")?;
        Ok(())
    }
}

/// Most bytes of one line held in memory: a longer line is passed on in overlapping pieces.
const LINE_CHUNK: usize = 1024 * 1024;
/// Bytes each piece of a long line repeats from the end of the previous one: a match up to this
/// long that crosses a cut is still found whole.
const LINE_OVERLAP: usize = 4096;

/// Reads `content` to its end and calls `each` for its lines, split as `str::lines` does; invalid
/// UTF-8 is replaced. A line longer than [`LINE_CHUNK`] comes in [`Piece`]s under the same
/// number, each overlapping the previous by about [`LINE_OVERLAP`] bytes. Content with a
/// NUL in the first 8 KiB is binary: it is read and dropped.
fn text_lines(content: impl std::io::BufRead, each: impl FnMut(Piece)) -> std::io::Result<()> {
    text_lines_in(content, LINE_CHUNK, LINE_OVERLAP, each)
}

fn text_lines_in(
    mut content: impl std::io::BufRead,
    chunk: usize,
    overlap: usize,
    mut each: impl FnMut(Piece),
) -> std::io::Result<()> {
    let mut start = Vec::new();
    (&mut content).take(8192).read_to_end(&mut start)?;
    match utf16_mark(&start) {
        Some(big_endian) => {
            let text = Utf16::new(start[2..].chain(content), big_endian);
            let mut text = std::io::BufReader::new(text);
            let mut start = Vec::new();
            (&mut text).take(8192).read_to_end(&mut start)?;
            utf8_lines_in(start, &mut text, chunk, overlap, &mut each)
        }
        None => utf8_lines_in(start, &mut content, chunk, overlap, &mut each),
    }
}

/// [`text_lines_in`] for UTF-8, of which `start` holds the first 8 KiB.
fn utf8_lines_in(
    start: Vec<u8>,
    mut content: &mut dyn std::io::BufRead,
    chunk: usize,
    overlap: usize,
    each: &mut dyn FnMut(Piece),
) -> std::io::Result<()> {
    use std::io::BufRead as _;
    debug_assert!(overlap >= 8 && 2 * overlap <= chunk);
    if start.contains(&0) {
        std::io::copy(&mut content, &mut std::io::sink())?;
        return Ok(());
    }
    let mut content = start.as_slice().chain(content);
    let mut line = Vec::new();
    let mut number = 0;
    // `line` starts with the overlap of a piece of the same line already passed on, after
    // `context` bytes: the last character before that piece's cut.
    let mut continued = false;
    let mut context = 0;
    loop {
        let room = (chunk - line.len()) as u64;
        let read = (&mut content).take(room).read_until(b'\n', &mut line)?;
        if read == 0 && !continued {
            return Ok(());
        }
        if !continued {
            number += 1;
        }
        if read > 0 && line.len() >= chunk && line.last() != Some(&b'\n') {
            // Cut on a character boundary so both pieces decode the same way.
            let mut cut = line.len() - overlap;
            while cut > 0 && line.len() - cut < overlap + 4 && line[cut] & 0xC0 == 0x80 {
                cut -= 1;
            }
            each(Piece {
                number,
                text: &String::from_utf8_lossy(&line),
                from: String::from_utf8_lossy(&line[..context]).len(),
                until: String::from_utf8_lossy(&line[..cut]).len(),
                last: false,
            });
            let mut before = cut - 1;
            while cut - before < 4 && line[before] & 0xC0 == 0x80 {
                before -= 1;
            }
            line.drain(..before);
            context = cut - before;
            continued = true;
            continue;
        }
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        }
        let text = String::from_utf8_lossy(&line);
        each(Piece {
            from: String::from_utf8_lossy(&line[..context]).len(),
            ..Piece::whole(number, &text)
        });
        line.clear();
        continued = false;
        context = 0;
    }
}

impl Drop for BlobReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Scans what the pushed `object` publishes outside every commit: the messages of an annotated
/// tag and of the tags it points to, and the file or tree a tag names instead of a commit.
fn scan_tag(
    root: &Path,
    object: &str,
    scope: &Scope,
    seen: &mut HashSet<String>,
    out: &mut Vec<Finding>,
) -> Result<()> {
    let mut next = Some(object.to_string());
    while let Some(object) = next.take() {
        if !seen.insert(object.clone()) {
            break;
        }
        match git(root, &["cat-file", "-t", &object])?.trim() {
            "tag" => {}
            "blob" => {
                let mut scan = LineScan::default();
                BlobReader::start(root)?.lines(&object, |piece| {
                    scan_file_piece(&mut scan, TAG_OBJECT, piece, &object, scope, out);
                })?;
                break;
            }
            "tree" => {
                scan_tree(root, &object, scope, out)?;
                break;
            }
            _ => break,
        }
        let text = git(root, &["cat-file", "tag", &object])?;
        let (header, message) = text.split_once("\n\n").unwrap_or((&text, ""));
        for (line, content) in message.lines().enumerate() {
            out.extend(scan_line(TAG_MESSAGE, line + 1, content, &object, scope));
        }
        next = header
            .lines()
            .find_map(|line| line.strip_prefix("object "))
            .map(str::to_string);
    }
    Ok(())
}

/// Scans every file of a tree that belongs to no commit.
fn scan_tree(root: &Path, tree: &str, scope: &Scope, out: &mut Vec<Finding>) -> Result<()> {
    let list = git_bytes(root, &["ls-tree", "-r", "-z", tree])?;
    let mut blobs = BlobReader::start(root)?;
    for entry in list.split(|byte| *byte == 0).filter(|e| !e.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        let (header, name) = entry.split_once('\t').context("missing Git path")?;
        let mut parts = header.split_ascii_whitespace();
        let (Some(_), Some(kind), Some(object)) = (parts.next(), parts.next(), parts.next()) else {
            bail!("unexpected entry in the tree {tree}");
        };
        if kind != "blob" {
            continue;
        }
        let path = format!("{TAG_OBJECT}/{name}");
        let mut scan = LineScan::default();
        blobs.lines(object, |piece| {
            scan_file_piece(&mut scan, &path, piece, tree, scope, out);
        })?;
    }
    Ok(())
}

/// Scan commit messages and Git blobs, including changes introduced by merges. One `git log`
/// lists the commits with their messages and one `git cat-file --batch` reads the blobs; only
/// the list of changed files is asked per commit.
pub(crate) fn scan_git_commits(
    root: &Path,
    revs: &[&str],
    scope: &Scope,
    out: &mut Vec<Finding>,
) -> Result<usize> {
    let mut args = vec![
        "-c",
        "log.showSignature=false",
        "log",
        "-z",
        "--format=%H%n%B",
    ];
    args.extend_from_slice(revs);
    args.push("--");
    let log = git_bytes(root, &args)?;
    let mut count = 0;
    let mut seen = HashSet::new();
    let mut blobs: Option<BlobReader> = None;
    for record in log.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let record = String::from_utf8_lossy(record);
        let (commit, message) = record.split_once('\n').unwrap_or((&record, ""));
        let commit = commit.trim();
        count += 1;
        for (line, content) in message.lines().enumerate() {
            out.extend(scan_line(
                "<commit message>",
                line + 1,
                content,
                commit,
                scope,
            ));
        }
        let changes = git_bytes(
            root,
            &[
                "diff-tree",
                "--root",
                "-m",
                "-r",
                "--no-commit-id",
                "--no-renames",
                "--no-abbrev",
                "--diff-filter=AMT",
                "-z",
                commit,
            ],
        )?;
        let mut fields = changes.split(|byte| *byte == 0);
        while let Some(header) = fields.next().filter(|header| !header.is_empty()) {
            let header = std::str::from_utf8(header)?;
            let mut parts = header.split_ascii_whitespace();
            let mode = parts.nth(1).context("missing Git object mode")?;
            let object = parts.nth(1).context("missing Git blob ID")?;
            let name = fields.next().context("missing Git path")?;
            if mode == "160000" || !seen.insert((name.to_vec(), object.to_string())) {
                continue;
            }
            let name = String::from_utf8_lossy(name);
            let reader = match &mut blobs {
                Some(reader) => reader,
                None => blobs.insert(BlobReader::start(root)?),
            };
            let mut scan = LineScan::default();
            reader.lines(object, |piece| {
                scan_file_piece(&mut scan, &name, piece, commit, scope, out);
            })?;
        }
    }
    Ok(count)
}

/// The `.sbcheck-ignore` that Git tracks: its staged copy at the repository root, or `None`
/// when the file is not in the index. An untracked or Git-ignored copy in the working tree is
/// never read, so a file nobody committed cannot silence findings.
fn tracked_ignore_text(root: &Path) -> Option<String> {
    git_bytes(root, &["show", &format!(":{IGNORE_FILE}")])
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Fingerprints listed in the tracked `.sbcheck-ignore` (first word of each line; `#` starts a
/// comment). The staged copy is read, not the working tree.
pub fn ignored(root: &Path) -> HashSet<String> {
    tracked_ignore_text(root)
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim())
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_lowercase)
        .collect()
}

/// A warning when the working-tree `.sbcheck-ignore` is not what [`ignored`] applies: the file
/// is not tracked (or is ignored by Git), or it has changes that are not staged.
pub fn ignore_file_warning(root: &Path) -> Option<String> {
    let working = fs::read(root.join(IGNORE_FILE)).ok()?;
    let normalize = |text: &str| text.replace("\r\n", "\n");
    match tracked_ignore_text(root) {
        None => Some(format!(
            "{IGNORE_FILE} is not tracked by Git, so it was not applied. Review it, then `git add {IGNORE_FILE}`."
        )),
        Some(staged) if normalize(&staged) != normalize(&String::from_utf8_lossy(&working)) => {
            Some(format!(
                "{IGNORE_FILE} has changes that are not staged; only the staged copy was applied. Review them, then `git add {IGNORE_FILE}`."
            ))
        }
        Some(_) => None,
    }
}

pub struct Report {
    pub findings: Vec<Finding>,
    pub files: usize,
    /// New or changed text files of the working tree left out for their size.
    pub too_large: Vec<String>,
    /// New or changed files of the working tree that could not be read.
    pub unreadable: Vec<String>,
    pub commits: usize,
    pub dossier_checked: bool,
    /// Set when the working-tree ignore file differs from the tracked one that was applied.
    pub ignore_warning: Option<String>,
}

pub enum Range {
    /// Commits not on any remote.
    Unpushed,
    /// Every commit of every ref.
    History,
    /// The refs a pre-push hook received and the remote (name or URL) it pushes to.
    Push {
        revs: Vec<String>,
        remote: Option<String>,
    },
}

pub fn scan(root: &Path, dossier: Option<&Dossier>, range: &Range) -> Result<Report> {
    let scope = Scope {
        needles: dossier
            .map(dossier_needles)
            .transpose()?
            .unwrap_or_default(),
        repo: root
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default(),
        ..Scope::default()
    };
    let mut raw = Vec::new();
    let working = scan_working(root, &scope, &mut raw)?;
    let revs: Vec<String> = match range {
        Range::Unpushed => {
            let has_head = git(root, &["rev-parse", "--verify", "-q", "HEAD"]).is_ok();
            if has_head {
                vec!["HEAD".into(), "--not".into(), "--remotes".into()]
            } else {
                Vec::new()
            }
        }
        Range::History => vec!["--all".into()],
        Range::Push { revs, .. } => revs.clone(),
    };
    let commits = if revs.is_empty() {
        0
    } else if let Range::Push { remote, .. } = range {
        // Remote-tracking refs of the remote being pushed to hold commits it already has.
        // Other remotes are not trusted: a commit only on a private remote is still scanned.
        let known = remote
            .as_deref()
            .and_then(|remote| destination_refs(root, remote));
        let mut count = 0;
        let mut tags = HashSet::new();
        for rev in &revs {
            // A new branch, or a remote tip that does not exist locally: scan the local side
            // back to what the destination already holds, or all of it when that is unknown.
            let local_side = match rev.split_once("..") {
                Some((base, head)) if git(root, &["cat-file", "-e", base]).is_err() => Some(head),
                Some(_) => None,
                None => Some(rev.as_str()),
            };
            let args = match (local_side, &known) {
                (Some(head), Some(known)) => vec![head, "--not", known.as_str()],
                (Some(head), None) => vec![head],
                (None, _) => vec![rev.as_str()],
            };
            count += scan_git_commits(root, &args, &scope, &mut raw)?;
            let tip = rev.split_once("..").map_or(rev.as_str(), |(_, tip)| tip);
            scan_tag(root, tip, &scope, &mut tags, &mut raw)?;
        }
        count
    } else {
        scan_git_commits(
            root,
            &revs.iter().map(String::as_str).collect::<Vec<_>>(),
            &scope,
            &mut raw,
        )?
    };

    if matches!(range, Range::History) {
        let mut tags = HashSet::new();
        let format = "--format=%(objecttype) %(objectname)";
        for line in git(root, &["for-each-ref", format, "refs/tags"])?.lines() {
            if let Some((kind, object)) = line.split_once(' ')
                && kind != "commit"
            {
                scan_tag(root, object, &scope, &mut tags, &mut raw)?;
            }
        }
    }

    let skip = ignored(root);
    let mut seen = HashSet::new();
    let findings = raw
        .into_iter()
        .filter(|f| !skip.contains(&f.fingerprint))
        .filter(|f| seen.insert((f.fingerprint.clone(), f.surface == "working")))
        .collect();
    Ok(Report {
        findings,
        files: working.files,
        too_large: working.too_large,
        unreadable: working.unreadable,
        commits,
        dossier_checked: dossier.is_some(),
        ignore_warning: ignore_file_warning(root),
    })
}

pub fn report_text(r: &Report) -> String {
    let mut s = String::new();
    for f in &r.findings {
        let place = if f.surface == "working" {
            String::new()
        } else {
            let object = if f.path == TAG_MESSAGE || f.path.starts_with(TAG_OBJECT) {
                "tag"
            } else {
                "commit"
            };
            format!(" ({object} {})", f.surface)
        };
        s.push_str(&format!(
            "{}:{}  {}{}  {}  [{}]\n",
            f.path, f.line, f.rule, place, f.excerpt, f.fingerprint
        ));
    }
    let dossier = if r.dossier_checked {
        ""
    } else {
        "; dossier text not checked (repository not added)"
    };
    if r.findings.is_empty() {
        s.push_str(&format!(
            "No findings in {} files and {} commit(s){dossier}.\n",
            r.files, r.commits
        ));
    } else {
        s.push_str(&format!(
            "\n{} finding(s) in {} files and {} commit(s){dossier}.\n\
             Fix them, or for a reviewed false positive add `{INLINE_IGNORE}` to the line or the fingerprint and a reason to {IGNORE_FILE}.\n\
             A secret already committed stays in history: rotate it, then rewrite the unpushed commits.\n",
            r.findings.len(),
            r.files,
            r.commits
        ));
    }
    s.push_str(&left_out_notes(r));
    if let Some(warning) = &r.ignore_warning {
        s.push_str(&format!("Warning: {warning}\n"));
    }
    s
}

/// The lines that name the files left out of the working tree, for their size or because they
/// cannot be read; empty when there are none.
pub fn left_out_notes(r: &Report) -> String {
    let one = "It is checked in the commit that adds or changes it.";
    let several = "They are checked in the commits that add or change them.";
    [
        name_too_large(&r.too_large, one, several),
        name_left_out(&r.unreadable, "cannot be read", one, several),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The line that names the files left out for their size, with the caller's own words, for one
/// file or several, on where they are checked instead.
pub(crate) fn name_too_large(files: &[String], one: &str, several: &str) -> Option<String> {
    let reason = format!("over {} MiB", MAX_FILE_BYTES / (1024 * 1024));
    name_left_out(files, &reason, one, several)
}

/// Names the first ten files, then gives a count.
fn name_left_out(files: &[String], reason: &str, one: &str, several: &str) -> Option<String> {
    const NAMED: usize = 10;
    let checked = match files.len() {
        0 => return None,
        1 => one,
        _ => several,
    };
    let mut names = files[..files.len().min(NAMED)].join(", ");
    if files.len() > NAMED {
        names.push_str(&format!(" and {} more", files.len() - NAMED));
    }
    Some(format!(
        "Not checked in the working tree, {reason}: {names}. {checked}\n"
    ))
}

fn is_zero_oid(oid: &str) -> bool {
    oid == ZERO_SHA || oid.len() == 64 && oid.bytes().all(|b| b == b'0')
}

/// The `--remotes=<name>/*` argument for a configured remote, or `None` for a URL, an unknown
/// name or one with glob characters.
fn destination_refs(root: &Path, remote: &str) -> Option<String> {
    if remote.is_empty() || remote.contains(['*', '?', '[', '\\']) {
        return None;
    }
    let configured = git(root, &["remote"]).ok()?;
    configured
        .lines()
        .any(|name| name == remote)
        .then(|| format!("--remotes={remote}/*"))
}

/// Revision arguments for the refs a pre-push hook receives on standard input. A line that is
/// not understood is an error: skipped, its commits would leave without a scan.
pub fn hook_revs(stdin: &str) -> Result<Vec<String>> {
    let mut revs = Vec::new();
    for line in stdin.lines().filter(|line| !line.trim().is_empty()) {
        let oid = |value: &&str| {
            matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
        };
        // `<local ref> <local id> <remote ref> <remote id>`, read from the end: Git passes the
        // local ref as it was typed, so `main@{1 day ago}` brings spaces of its own.
        let mut parts = line.trim_end().rsplitn(4, ' ');
        let (remote, _, local) = (parts.next(), parts.next(), parts.next());
        let (Some(local), Some(remote), Some(_)) =
            (local.filter(oid), remote.filter(oid), parts.next())
        else {
            bail!("cannot read what Git is about to push ({line}), so it was not checked");
        };
        // A deleted ref publishes nothing.
        if is_zero_oid(local) {
            continue;
        }
        if is_zero_oid(remote) {
            revs.push(local.to_string());
        } else {
            revs.push(format!("{remote}..{local}"));
        }
    }
    Ok(revs)
}

fn hook_path(root: &Path) -> Result<PathBuf> {
    let p = git(root, &["rev-parse", "--git-path", "hooks/pre-push"])?;
    let p = PathBuf::from(p.trim());
    Ok(if p.is_absolute() { p } else { root.join(p) })
}

/// Where the pre-push hook stands in a checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HookState {
    /// The hook, or a managed block in an existing hook, runs `sb check --hook`.
    Installed,
    /// No pre-push hook yet: `install_hook` writes one.
    Missing,
    /// A hook not written by sb: `install_hook` adds a managed block and keeps a backup.
    Foreign,
    /// A hook inside the working tree (`core.hooksPath` pointing into the repository): it is
    /// repository content, so sb leaves it alone.
    InWorkTree,
    /// A hook folder outside both the repository's Git folder and its working tree, as with a
    /// global `core.hooksPath`: other repositories run the same hook, so sb only reports it.
    Shared,
    /// A hook written by someone else for an interpreter other than a POSIX shell.
    OtherInterpreter,
    /// Git or the file could not be read.
    Unknown,
}

pub(crate) fn hook_state(root: &Path) -> HookState {
    let Ok(path) = hook_path(root) else {
        return HookState::Unknown;
    };
    let place = hook_place(root, &path);
    match fs::read_to_string(&path) {
        Ok(text) if text.contains(HOOK_MARKER) => HookState::Installed,
        Ok(_) | Err(_) if place == HookPlace::WorkTree => HookState::InWorkTree,
        Ok(_) if place == HookPlace::Shared => HookState::Shared,
        Ok(text) if !shell_script(&text) => HookState::OtherInterpreter,
        Ok(_) => HookState::Foreign,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if place == HookPlace::Shared {
                HookState::Shared
            } else {
                HookState::Missing
            }
        }
        Err(_) => HookState::Unknown,
    }
}

pub(crate) fn hook_status(root: &Path) -> &'static str {
    match hook_state(root) {
        HookState::Installed => "SecondBrain hook installed",
        HookState::Missing => "hook not installed; `sb start` or `sb doctor --fix` installs it",
        HookState::Foreign => {
            "custom hook without `sb check`; `sb start` or `sb doctor --fix` adds it"
        }
        HookState::InWorkTree => {
            "hook folder is inside the repository (core.hooksPath); add `sb check --hook` there yourself"
        }
        HookState::Shared => {
            "hook folder is outside the repository (core.hooksPath) and may serve other repositories; run `sb check --install-hook` to add `sb check` to it, or add it yourself"
        }
        HookState::OtherInterpreter => {
            "custom hook is not a shell script; add a call to `sb check --hook` to it yourself"
        }
        HookState::Unknown => "hook could not be checked",
    }
}

/// Whether a hook runs in a POSIX shell, so a shell block can go into it. A hook without an
/// interpreter line is run by Git's `sh`.
fn shell_script(text: &str) -> bool {
    let Some(line) = text.lines().next().and_then(|l| l.strip_prefix("#!")) else {
        return true;
    };
    let mut words = line.split_whitespace();
    let base = |w: &str| w.rsplit(['/', '\\']).next().unwrap_or(w).to_string();
    let mut program = words.next().map(base).unwrap_or_default();
    if program == "env" {
        program = words
            .find(|w| !w.starts_with('-'))
            .map(base)
            .unwrap_or_default();
    }
    matches!(
        program.trim_end_matches(".exe"),
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash" | "busybox"
    )
}

/// Where a pre-push hook lives, which decides whether sb may write it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HookPlace {
    /// In the repository's own Git folder (the default `hooks` folder).
    GitDir,
    /// In the working tree, as with `core.hooksPath` set to a tracked folder such as `.husky`.
    WorkTree,
    /// Anywhere else, as with a global `core.hooksPath`: a folder other repositories may share.
    Shared,
}

fn hook_place(root: &Path, hook: &Path) -> HookPlace {
    let Ok(common) = git(root, &["rev-parse", "--git-common-dir"]) else {
        return HookPlace::GitDir;
    };
    let common = PathBuf::from(common.trim());
    let common = if common.is_absolute() {
        common
    } else {
        root.join(common)
    };
    // The hook, or even its folder, may not exist yet: resolve the nearest existing ancestor
    // and keep the rest, so both sides of each comparison have the same form.
    let real = |p: &Path| {
        let mut rest = Vec::new();
        let mut base = p;
        loop {
            if let Ok(real) = fs::canonicalize(base) {
                return rest
                    .iter()
                    .rev()
                    .fold(real, |path: PathBuf, part| path.join(part));
            }
            match (base.parent(), base.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name.to_os_string());
                    base = parent;
                }
                _ => return p.to_path_buf(),
            }
        }
    };
    let (root, common, hook) = (real(root), real(&common), real(hook));
    if hook.starts_with(&common) {
        HookPlace::GitDir
    } else if hook.starts_with(&root) {
        HookPlace::WorkTree
    } else {
        HookPlace::Shared
    }
}

fn hook_in_work_tree(root: &Path, hook: &Path) -> bool {
    hook_place(root, hook) == HookPlace::WorkTree
}

const BLOCK_BEGIN: &str = "# >>> sb pre-push >>>";
const BLOCK_END: &str = "# <<< sb pre-push <<<";
/// The hook lines that run the check. `$1` is the remote (or URL) Git pushes to.
const HOOK_EXEC: &str = "exec sb check --hook --remote \"$1\"";
const HOOK_PIPE: &str = "printf '%s\\n' \"$sb_refs\" | sb check --hook --remote \"$1\" || exit $?";
/// The managed block added to a pre-push hook written by someone else. It reads the pushed
/// refs, runs `sb check` on them, and hands the same refs on to the rest of the hook.
fn hook_block(eol: &str) -> String {
    [
        BLOCK_BEGIN,
        HOOK_MARKER,
        "# Blocks the push when `sb check` reports findings, then hands the refs on to the rest of this hook.",
        "sb_refs=$(cat)",
        HOOK_PIPE,
        "exec 0<<SB_REFS",
        "$sb_refs",
        "SB_REFS",
        BLOCK_END,
        "",
    ]
    .join(eol)
}

fn backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".sb-backup");
    PathBuf::from(backup)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<()> {
    Ok(())
}

/// Installs the hook. `shared` allows writing a hook folder outside the repository
/// (a global `core.hooksPath`), which other repositories run too: only an explicit
/// `sb check --install-hook` passes it, never the automatic repairs of `sb add`, `sb start` or
/// `sb doctor --fix`.
pub fn install_hook(root: &Path, shared: bool) -> Result<String> {
    let path = hook_path(root)?;
    if !shared && hook_place(root, &path) == HookPlace::Shared {
        bail!(
            "{} is outside the repository (core.hooksPath) and may serve other repositories, so sb does not change it on its own; run `sb check --install-hook` to add `sb check` to it, or add it yourself",
            path.display()
        );
    }
    match fs::read_to_string(&path) {
        Ok(existing) if existing.contains(HOOK_MARKER) => Ok(format!(
            "The pre-push hook is already installed: {}\n",
            path.display()
        )),
        Ok(_) | Err(_) if hook_in_work_tree(root, &path) => bail!(
            "{} is inside the repository (core.hooksPath), so sb does not write it; add `sb check --hook` to it yourself",
            path.display()
        ),
        Ok(existing) if !shell_script(&existing) => bail!(
            "{} is not a shell script, so sb does not change it; add a call to `sb check --hook` to it yourself",
            path.display()
        ),
        Ok(existing) => {
            let backup = backup_path(&path);
            if !backup.exists() {
                write_atomic(&backup, &existing)?;
            }
            let eol = if existing.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let block = hook_block(eol);
            // The block goes first, after the interpreter line, so it sees the refs before
            // the rest of the hook reads them or exits.
            let updated = match existing.split_once('\n') {
                Some((first, rest)) if first.starts_with("#!") => {
                    format!("{first}\n{block}{rest}")
                }
                _ if existing.starts_with("#!") => format!("{existing}{eol}{block}"),
                _ => format!("#!/bin/sh{eol}{block}{existing}"),
            };
            write_atomic(&path, &updated)?;
            make_executable(&path)?;
            Ok(format!(
                "Added `sb check --hook` to the existing pre-push hook: {} (backup: {})\n",
                path.display(),
                backup.display()
            ))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            write_atomic(
                &path,
                &format!(
                    "#!/bin/sh\n{HOOK_MARKER}\n# Blocks the push when `sb check` reports findings.\n{HOOK_EXEC}\n"
                ),
            )?;
            make_executable(&path)?;
            Ok(format!("Installed the pre-push hook: {}\n", path.display()))
        }
        Err(error) => Err(anyhow!("cannot read {}: {error}", path.display())),
    }
}

/// Removes the managed block from a hook that holds other commands.
fn without_block(text: &str) -> Option<String> {
    let start = text.find(BLOCK_BEGIN)?;
    let end = text[start..].find(BLOCK_END)? + start + BLOCK_END.len();
    let end = match text[end..].strip_prefix("\r\n") {
        Some(_) => end + 2,
        None if text[end..].starts_with('\n') => end + 1,
        None => end,
    };
    Some(format!("{}{}", &text[..start], &text[end..]))
}

pub fn uninstall_hook(root: &Path) -> Result<String> {
    let path = hook_path(root)?;
    match fs::read_to_string(&path) {
        Ok(text) if text.contains(BLOCK_BEGIN) => {
            let rest = without_block(&text).ok_or_else(|| {
                anyhow!(
                    "{} has an incomplete sb block; remove it by hand",
                    path.display()
                )
            })?;
            write_atomic(&path, &rest)?;
            make_executable(&path)?;
            Ok(format!(
                "Removed `sb check --hook` from the pre-push hook: {}\n",
                path.display()
            ))
        }
        Ok(text) if text.contains(HOOK_MARKER) => {
            fs::remove_file(&path)?;
            Ok(format!("Removed the pre-push hook: {}\n", path.display()))
        }
        Ok(_) => Err(anyhow!(
            "{} was not written by sb; it stays",
            path.display()
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Ok("No pre-push hook installed.\n".into())
        }
        // A hook that cannot be read may still be installed: say so rather than "none".
        Err(error) => Err(anyhow!("cannot read {}: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_on(line: &str) -> Vec<&'static str> {
        scan_line("f.txt", 1, line, "working", &Scope::default())
            .into_iter()
            .map(|f| f.rule)
            .collect()
    }

    /// Joins pieces at run time, so this file never holds a whole sample and `sb check` stays quiet on it.
    fn j(parts: &[&str]) -> String {
        parts.concat()
    }

    #[test]
    fn secrets() {
        assert_eq!(
            rules_on(&j(&["-----BEGIN OPENSSH PRI", "VATE KEY-----"])),
            ["private-key"]
        );
        assert_eq!(
            rules_on(&j(&["key = AKIA", "ABCDEFGHIJKLMNOP"])),
            ["aws-access-key"]
        );
        assert_eq!(
            rules_on(&format!("t=ghp_{}", "a".repeat(36))),
            ["github-token"]
        );
        assert_eq!(
            rules_on(&format!("k: sk-ant-api03-{}", "b1".repeat(20))),
            ["anthropic-key"]
        );
        assert_eq!(
            rules_on(&j(&[r#"password = "hunter2"#, r#"hunter2""#])),
            ["credential-assignment"]
        );
        assert!(rules_on(r#"password = "${DB_PASSWORD}""#).is_empty());
        assert!(rules_on(r#"api_key: "your-api-key-here""#).is_empty());
        assert_eq!(
            rules_on(&j(&["https://bob:s3cr3t", "Value@host", ".io/x"])),
            ["url-credentials"]
        );
        assert!(rules_on("https://user:tok@github.com/owner/name").is_empty());
    }

    #[test]
    fn credential_names_with_identifier_prefixes() {
        for line in [
            j(&[r#"DB_PASSWORD="s3cret"#, r#"Value9""#]),
            j(&["POSTGRES_PASSWORD: 'K9xv", "Lm2qWt'"]),
            j(&[r#"aws_secret_access_key = "wJal"#, r#"rXUtnFEMI7K9q""#]),
            j(&[r#"export MY_APP_API_KEY="q7Rt"#, r#"Zp3LmN""#]),
            j(&[r#"{"client-secret": "Zx81"#, r#"Qw7Lp2"}"#]),
        ] {
            assert_eq!(rules_on(&line), ["credential-assignment"], "{line}");
        }
        // A longer name that only contains the keyword is something else.
        assert!(rules_on(&j(&[r#"password_hash_algo = "argon"#, r#"2id-v19""#])).is_empty());
        assert!(rules_on(&j(&[r#"xpassword = "s3cret"#, r#"Value9""#])).is_empty());
    }

    #[test]
    fn unquoted_credential_values() {
        for line in [
            j(&["SECRET_KEY=abcd", "1234efgh"]),
            j(&["DB_PASSWORD=Zq8wL", "m4tRv # production"]),
            j(&["password: Hunter", "2Hunter2"]),
            j(&["api_key = Qm9vL", "2xKp+Zt=="]),
            j(&["Server=db;Password=Pa55", "w0rdXy;Database=app"]),
            j(&["aws_secret_access_key = Zk3rT", "q/Lm9Wx2/Pv7Yb4Nc8"]),
        ] {
            assert_eq!(rules_on(&line), ["credential-assignment"], "{line}");
        }
        for line in [
            "password = None",
            "secret: true",
            "password=$PASSWORD",
            "password: ${DB_PASSWORD}",
            "password = os.environ[\"DB_PASSWORD\"]",
            "password = config.password",
            "password = settings.db_password2",
            "secret_key = self.config2.secret_key",
            "SECRET_KEY=SECRET_KEY_V2",
            "api_key = get_api_key()",
            "let password = format!(\"{user}\");",
            "password: String,",
            "password: &'static str,",
            "secret = secret::Secret2::new(x)",
            "password_file=/run/secrets/db1",
            "password = ./secrets/db1.txt",
            "secret_key: ~/keys/app2.pem",
            "password=C:/vault/pass2.txt",
            "secret: https://vault.example.invalid/v1/kv",
            "DB_PASSWORD=changeme123",
            "API_KEY=your_api_key_2",
            "PASSWORD=%DB_PASSWORD%",
            "password: <password1>",
            "if password == expected2:",
            "password := lookup2(x)",
            "passwords = abc12345xyz",
        ] {
            assert!(rules_on(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn placeholders_are_whole_values_or_clear_patterns() {
        for value in [
            "${DB_PASSWORD}",
            "$DB_PASSWORD",
            "$(cat secret.txt)",
            "{{ db_password }}",
            "<your-token>",
            "your-api-key-here",
            "xxxxxxxx",
            "XXXX-XXXX-XXXX",
            "********",
            "changeme",
            "change-me",
            "example-password",
            "dummy_value_1",
            "test",
            "my-test-key",
            "%DB_PASSWORD%",
            "PASSWORD",
            "secret_key",
            "abc...xyz",
        ] {
            assert!(is_placeholder(value), "{value}");
        }
        for value in [
            "p%40ssw0rd99",
            "Latest2024!x",
            "Contest2024x",
            "Tokenizer9z",
            "Passwordless7",
            "s3cr3tValue",
            "Yo9urmom",
        ] {
            assert!(!is_placeholder(value), "{value}");
        }
        assert_eq!(
            rules_on(&j(&[r#"password = "p%40ss"#, r#"w0rd99""#])),
            ["credential-assignment"]
        );
        assert_eq!(
            rules_on(&j(&[r#"password: "Latest"#, r#"2024!x""#])),
            ["credential-assignment"]
        );
        assert_eq!(
            rules_on(&j(&["https://bob:p%40ss", "w0rd99@host", ".io/x"])),
            ["url-credentials"]
        );
        assert!(rules_on("https://bob:password@host.io/x").is_empty());
    }

    #[test]
    fn ignore_file_lines_lose_only_their_fingerprint() {
        assert_eq!(
            without_fingerprint("0123456789abcdef  reviewed"),
            "                  reviewed"
        );
        assert_eq!(without_fingerprint("  abcdef01# note"), "          # note");
        assert_eq!(without_fingerprint("reason only"), "reason only");
        assert_eq!(without_fingerprint(""), "");
        let token = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
        let found = |line: &str| {
            let mut out = Vec::new();
            scan_text(IGNORE_FILE, line, "working", &Scope::default(), &mut out);
            out.into_iter().map(|f| f.rule).collect::<Vec<_>>()
        };
        assert!(found("0123456789abcdef  reviewed: public address").is_empty());
        assert_eq!(
            found(&format!("0123456789abcdef  rotated {token}")),
            ["github-token"]
        );
    }

    #[test]
    fn personal_data() {
        let email = j(&["mario.rossi", "@", "studio.it"]);
        assert_eq!(rules_on(&format!("contact {email}")), ["email"]);
        assert!(rules_on("git@github.com:owner/name.git").is_empty());
        assert!(rules_on("test@example.invalid and 1+bot@users.noreply.github.com").is_empty());
        assert_eq!(rules_on(&j(&[r"C:\Us", r"ers\Mario\repo"])), ["home-path"]);
        assert_eq!(rules_on(&j(&["see /ho", "me/mario/x"])), ["home-path"]);
        assert!(rules_on(r"C:\Users\Public\x and /home/runner/work").is_empty());
        assert!(rules_on(&format!("{email}  {INLINE_IGNORE}")).is_empty());
    }

    #[test]
    fn home_paths_in_file_addresses() {
        let unix = j(&["/ho", "me/mario/x"]);
        let mac = j(&["/Us", "ers/mario/x"]);
        for line in [
            format!("file://{unix}"),
            format!("file://{mac}"),
            format!("file://localhost{unix}"),
            format!("File://files.example.invalid{mac}"),
            format!("FILE:{unix}"),
            format!("see [notes](file://{unix}) today"),
            format!("a link <file://{mac}> here"),
            // A drive letter is for the Windows rule, and is reported once.
            j(&["file:///C:/Us", "ers/mario/x"]),
            j(&["file://C:/Us", "ers/mario/x"]),
            j(&["file:///C%3A/Us", "ers/mario/x"]),
            j(&["file:///c%3a/Us", "ers/mario/x"]),
        ] {
            assert_eq!(rules_on(&line), ["home-path"], "{line}");
        }
        for line in [
            j(&["https://example.invalid/ho", "me/news"]),
            j(&["https://example.invalid/us", "ers/list"]),
            j(&["https://example.invalid/Us", "ers/list"]),
            j(&["profile://localhost/ho", "me/mario"]),
            j(&["profile:/ho", "me/mario"]),
            // Here `home` is the host, not a folder.
            j(&["file://ho", "me/mario"]),
            j(&["file:///ho", "me/runner/work"]),
            j(&["file://localhost/Us", "ers/<name>/x"]),
            j(&["file:///C%3A/Us", "ers/Public/x"]),
            j(&["file:///C%3B/Us", "ers/mario/x"]),
        ] {
            assert!(rules_on(&line).is_empty(), "{line}");
        }
        let scope = Scope {
            needles: Vec::new(),
            repo: "shopapp".into(),
            ..Scope::default()
        };
        let line = j(&["file:///ho", "me/shopapp/app"]);
        assert!(scan_line("Dockerfile", 1, &line, "working", &scope).is_empty());
    }

    #[test]
    fn dossier_text_and_fingerprints() {
        let needles = Scope {
            needles: vec!["migrate the billing export to v2".to_string()],
            repo: String::new(),
            ..Scope::default()
        };
        let f = scan_line(
            "README.md",
            3,
            "TODO: Migrate the billing export to v2 soon",
            "working",
            &needles,
        );
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].rule, f[0].kind), ("dossier-text", Kind::Dossier));
        let again = scan_line(
            "README.md",
            9,
            "Migrate the billing export to v2",
            "abc1234",
            &needles,
        );
        assert_eq!(again[0].fingerprint, f[0].fingerprint);
    }

    #[test]
    fn needles_hold_the_private_lines_of_task_bodies() {
        let root = crate::temp::folder("check-needles", "home");
        let home = crate::store::Home::resolve(Some(&root)).unwrap();
        home.init().unwrap();
        let d = home.create("example.invalid/owner/needles").unwrap();
        let private = "Ask Maria whether the Contract of the warehouse is renewed in June";
        let body = [
            format!("  > 1. {private}"),
            format!("+ [x] {private} or July"),
            "interrupted by Ctrl+C; no file changed (the disk of the office server is full)."
                .to_string(),
            "interrupted by the end of the terminal or session; changes are left in the worktree."
                .to_string(),
            format!("<https://example.invalid/{}>", "b".repeat(60)),
            format!("see https://example.invalid/{}", "c".repeat(60)),
            "-".repeat(80),
        ]
        .join("\n");
        d.add_task("Short", &body, None, false).unwrap();
        let mut expected = vec![
            private.to_lowercase(),
            format!("{private} or July").to_lowercase(),
            "interrupted by ctrl+c; no file changed (the disk of the office server is full)."
                .to_string(),
            format!("see https://example.invalid/{}", "c".repeat(60)),
        ];
        expected.sort();
        assert_eq!(dossier_needles(&d).unwrap(), expected);

        let scope = Scope {
            needles: dossier_needles(&d).unwrap(),
            ..Scope::default()
        };
        // A needle is text, not a pattern.
        let line =
            "Interrupted by Ctrl+C; no file changed (the disk of the office server is full).";
        assert_eq!(scan_line("a.md", 1, line, "working", &scope).len(), 1);

        std::fs::write(d.tasks_dir().join("9-broken.md"), "no front matter").unwrap();
        assert!(dossier_needles(&d).is_err());
    }

    #[test]
    fn notice_test_and_app_user_exceptions() {
        let scope = Scope {
            needles: Vec::new(),
            repo: "shopapp".into(),
            ..Scope::default()
        };
        let on = |path: &str, line: &str| -> Vec<&'static str> {
            scan_line(path, 1, line, "working", &scope)
                .into_iter()
                .map(|f| f.rule)
                .collect()
        };
        let email = j(&["jane.doe", "@", "studio.it"]);
        let key = j(&["AKIA", "ABCDEFGHIJKLMNOP"]);
        // Contact addresses in license and vendored files are public; secrets are not.
        assert!(on("THIRD-PARTY-NOTICES.txt", &email).is_empty());
        assert!(on("src/vendor/lib/AUTHORS", &email).is_empty());
        assert!(on("data/public_suffix_list.dat", &email).is_empty());
        assert_eq!(on("LICENSE", &key), ["aws-access-key"]);
        assert_eq!(on("src/app.rs", &email), ["email"]);
        // Generic credential values in tests are fixtures; real token formats still count.
        let assignment = j(&[r#"password = "hunter2"#, r#"hunter2""#]);
        assert!(on("tests/login_test.go", &assignment).is_empty());
        assert!(on("src/auth.spec.ts", &assignment).is_empty());
        assert_eq!(on("src/config.rs", &assignment), ["credential-assignment"]);
        assert!(on("src/config.rs", r#"token = "$OPENAI_API_KEY_VALUE""#).is_empty());
        // The app's own user in a container, and fragments that are not names.
        assert!(on("Dockerfile", &j(&["WORKDIR /ho", "me/shopapp/app"])).is_empty());
        assert!(on("setup.md", &j(&["cd /ho", "me/workspace/x"])).is_empty());
        assert_eq!(
            on("a.md", &j(&["see /ho", "me/mario, then"])),
            ["home-path"]
        );
        assert!(on("x.ts", "join('/home/', u)").is_empty());
        assert_eq!(
            on("Dockerfile", &j(&["COPY . /ho", "me/mario/app"])),
            ["home-path"]
        );
    }

    #[test]
    fn blob_lines_match_str_lines_and_binary_is_dropped() {
        let long = "x".repeat(9000);
        for text in [
            "",
            "a",
            "a\n",
            "a\r\nb\r",
            "\n\nc",
            &format!("{long}\r\n{long}"),
            &format!("{}\r\nnext\n", "y".repeat(8191)),
        ] {
            let mut lines = Vec::new();
            text_lines(text.as_bytes(), |piece| {
                assert_eq!((piece.from, piece.until), (0, piece.text.len()));
                assert!(piece.last);
                lines.push((piece.number, piece.text.to_string()))
            })
            .unwrap();
            let expected: Vec<(usize, String)> = text
                .lines()
                .enumerate()
                .map(|(i, line)| (i + 1, line.to_string()))
                .collect();
            assert_eq!(lines, expected);
        }
        let mut seen = 0;
        let mut binary: &[u8] = b"text\n\0more\n";
        text_lines(&mut binary, |_| seen += 1).unwrap();
        assert_eq!(seen, 0);
        assert!(binary.is_empty(), "read to the end");
        let mut read = Vec::new();
        text_lines(&b"bad \xff byte"[..], |piece| {
            read.push(piece.text.to_string())
        })
        .unwrap();
        assert_eq!(read, ["bad \u{fffd} byte"]);
    }

    #[test]
    fn a_long_line_comes_in_overlapping_pieces_that_cover_it_once() {
        let line: String = (0..300)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let accented = format!("{}é{}", "x".repeat(47), "y".repeat(80));
        for text in [line.clone(), accented] {
            let mut pieces = Vec::new();
            text_lines_in(format!("one\n{text}\r\nthree").as_bytes(), 64, 16, |p| {
                pieces.push((p.number, p.text.to_string(), p.from..p.until, p.last))
            })
            .unwrap();
            assert_eq!(pieces.first().map(|p| p.1.as_str()), Some("one"));
            assert_eq!(
                pieces.last().map(|p| (p.0, p.1.as_str())),
                Some((3, "three"))
            );
            let middle = &pieces[1..pieces.len() - 1];
            assert!(middle.len() > 2, "{middle:?}");
            assert!(
                middle
                    .iter()
                    .all(|(n, piece, ..)| *n == 2 && piece.len() <= 64)
            );
            let joined: String = middle
                .iter()
                .map(|(_, piece, own, _)| &piece[own.clone()])
                .collect();
            assert_eq!(joined, text);
            // Each piece repeats the end of the previous one, after the character before it.
            assert_eq!(middle[0].2.start, 0);
            for pair in middle.windows(2) {
                let ((_, first, own, _), (_, second, next, _)) = (&pair[0], &pair[1]);
                assert!(second[next.start..].starts_with(&first[own.end..]));
                let before = second[..next.start].chars().collect::<Vec<_>>();
                assert_eq!(before, [first[..own.end].chars().next_back().unwrap()]);
            }
            let ends: Vec<bool> = middle.iter().map(|p| p.3).collect();
            assert_eq!(ends.iter().filter(|last| **last).count(), 1);
            assert_eq!(ends.last(), Some(&true));
        }
    }

    #[test]
    fn pieces_of_a_line_with_invalid_utf8_scan_without_panicking() {
        let mut bytes = b"start ".to_vec();
        for i in 0..400u32 {
            bytes.extend_from_slice(match i % 7 {
                0 => &b"\x80\x80\x80\x80\x80"[..],
                1 => "é".as_bytes(),
                2 => &b"\xf0\x9f"[..],
                3 => "😀".as_bytes(),
                4 => &b"\xe2\x82"[..],
                _ => b"ab",
            });
        }
        let mut pieces = 0;
        let (mut scan, mut found) = (LineScan::default(), Vec::new());
        text_lines_in(bytes.as_slice(), 64, 16, |piece| {
            pieces += 1;
            assert!(piece.text.is_char_boundary(piece.from));
            assert!(piece.text.is_char_boundary(piece.until));
            scan.piece("f.txt", &piece, "c", &Scope::default(), &mut found);
        })
        .unwrap();
        assert!(pieces > 10);
    }

    /// What a scan of `text` finds when it reads lines in pieces of 64 bytes.
    fn in_pieces(path: &str, text: &str, overlap: usize, scope: &Scope) -> Vec<Finding> {
        let (mut scan, mut found) = (LineScan::default(), Vec::new());
        text_lines_in(text.as_bytes(), 64, overlap, |piece| {
            scan_file_piece(&mut scan, path, piece, "c", scope, &mut found);
        })
        .unwrap();
        found
    }

    #[test]
    fn a_long_line_has_the_findings_of_the_whole_line_wherever_it_is_cut() {
        let samples = [
            // No match on the whole line: a cut before the slash must not act as a line start.
            j(&["docs/ho", "me/mario/x"]),
            j(&["xAKIA", "ABCDEFGHIJKLMNOP"]),
            // One match, and not a second one for the part after a cut.
            j(&["mario.ro", "ssi@azienda", ".it"]),
            j(&["é /ho", "me/mario/x"]),
            j(&["AKIA", "ABCDEFGHIJKLMNOP"]),
        ];
        for (sample, matches) in samples.iter().zip([0, 0, 1, 1, 1]) {
            for offset in 0..130 {
                let line = format!("{} {sample} {}", "-".repeat(offset), " -".repeat(80));
                let summary = |found: Vec<Finding>| -> Vec<_> {
                    found
                        .into_iter()
                        .map(|f| (f.rule, f.line, f.fingerprint))
                        .collect()
                };
                let whole = summary(scan_line("f.txt", 1, &line, "c", &Scope::default()));
                let pieces = summary(in_pieces("f.txt", &line, 32, &Scope::default()));
                assert_eq!(pieces, whole, "{sample} at {offset}");
                assert_eq!(whole.len(), matches, "{sample} at {offset}");
            }
        }
    }

    #[test]
    fn an_ignore_marker_covers_a_long_line_and_only_that_line() {
        let key = j(&["AKIA", "ABCDEFGHIJKLMNOP"]);
        for offset in 0..130 {
            let gap = " ".repeat(offset);
            for line in [
                format!("{gap}{INLINE_IGNORE} {} {key} -", "-".repeat(150)),
                format!("{key} {}{gap}{INLINE_IGNORE}", "- ".repeat(75)),
            ] {
                let text = format!("{key} a\n{line}\n{key} b\n");
                let found = in_pieces("f.txt", &text, 32, &Scope::default());
                let lines: Vec<_> = found.iter().map(|f| f.line).collect();
                assert_eq!(lines, [1, 3], "offset {offset}");
            }
        }
    }

    #[test]
    fn a_secret_across_a_cut_in_a_long_line_is_reported_once() {
        let key = j(&["AKIA", "ABCDEFGHIJKLMNOP"]);
        let needle = "migrate the billing export";
        let scope = Scope {
            needles: vec![needle.to_string()],
            repo: "shopapp".into(),
            ..Scope::default()
        };
        for offset in 0..130 {
            let line = format!(
                "{}{key} {}{}",
                " ".repeat(offset),
                "Migrate the Billing Export",
                " ".repeat(200)
            );
            let text = format!("first\n{line}\nlast\n");
            let found = in_pieces("f.txt", &text, 32, &scope);
            let rules: Vec<_> = found.iter().map(|f| (f.rule, f.line)).collect();
            assert_eq!(
                rules,
                [("aws-access-key", 2), ("dossier-text", 2)],
                "offset {offset}"
            );
            assert_eq!(
                found[0].fingerprint,
                scan_line("f.txt", 2, &line, "c", &scope)[0].fingerprint
            );
        }
    }

    #[test]
    fn a_line_with_several_credentials_reports_each() {
        let (a, b) = (j(&["a1B2", "c3D4e5"]), j(&["Zy9x", "Wv8u7T"]));
        for (line, found) in [
            (format!("API_KEY={a} SECRET_KEY={b}"), 2),
            (format!("DB_PASSWORD=placeholder-value1 API_KEY={b}"), 1),
            (format!("Server=db;Password=changeme123;Pwd={b}"), 1),
            (format!("api_key=\"{a}\",secret_key=\"{b}\""), 2),
        ] {
            assert_eq!(
                rules_on(&line),
                vec!["credential-assignment"; found],
                "{line}"
            );
        }
    }

    #[test]
    fn a_mail_link_is_an_address_and_a_remote_is_not() {
        let email = j(&["mario.rossi", "@", "studio.it"]);
        for line in [
            format!("<a href=\"mailto:{email}\">"),
            format!("[mail](MAILTO:{email})"),
            format!("{email}: call first"),
            format!("write to {email}:"),
        ] {
            assert_eq!(rules_on(&line), ["email"], "{line}");
        }
        for line in [
            j(&["deploy", "@", "git.studio.it:team/tool.git"]),
            j(&["ssh://deploy", "@", "git.studio.it/tool.git"]),
        ] {
            assert!(rules_on(&line).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_token_in_an_assignment_is_reported_once() {
        let github = format!("ghp_{}", "a1B2".repeat(9));
        let anthropic = j(&["sk-", "ant-", &"b1".repeat(20)]);
        for (token, rule) in [(&github, "github-token"), (&anthropic, "anthropic-key")] {
            for line in [
                format!("API_KEY={token}"),
                format!("api_key: \"{token}\""),
                format!("first={token} API_KEY={token}"),
            ] {
                let found = line.matches(token.as_str()).count();
                assert_eq!(rules_on(&line), vec![rule; found], "{line}");
            }
            // A longer value holds more than the token, and another value is another secret.
            let longer = format!("API_KEY=\"{token}/hunter2hunter2\"");
            assert_eq!(rules_on(&longer), [rule, "credential-assignment"]);
            let other = j(&["API_KEY=", token, " DB_PASSWORD=hunter2", "hunter2"]);
            assert_eq!(rules_on(&other), [rule, "credential-assignment"]);
        }
    }

    #[test]
    fn utf16_text_is_read_and_other_content_with_nul_is_not() {
        let text = format!(
            "caff\u{e8} \u{1f980}\r\n{}\nlast",
            "x\u{1f980}".repeat(9000)
        );
        let expected: Vec<String> = text.lines().map(str::to_string).collect();
        let dir = crate::temp::folder("check", "utf16");
        for big_endian in [false, true] {
            let mut bytes = Vec::new();
            for unit in "\u{feff}".encode_utf16().chain(text.encode_utf16()) {
                bytes.extend(if big_endian {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                });
            }
            let mut lines = Vec::new();
            text_lines(&bytes[..], |piece| lines.push(piece.text.to_string())).unwrap();
            assert_eq!(lines, expected);
            let file = dir.join("notes.txt");
            fs::write(&file, &bytes).unwrap();
            assert!(matches!(read_file(&file), Content::Text(read) if read == text));
        }
        // UTF-32 starts like UTF-16, and so can binary content.
        let mut seen = 0;
        text_lines(&b"\xff\xfe\0\0a\0\0\0"[..], |_| seen += 1).unwrap();
        assert_eq!(seen, 0);
        // An odd last byte is dropped.
        let mut lines = Vec::new();
        text_lines(&b"\xff\xfea\0b"[..], |piece| {
            lines.push(piece.text.to_string())
        })
        .unwrap();
        assert_eq!(lines, ["a"]);
    }

    #[test]
    fn pre_push_ranges() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let input = format!(
            "refs/heads/x {a} refs/heads/x {b}\nrefs/heads/new {a} refs/heads/new {ZERO_SHA}\nrefs/heads/gone {ZERO_SHA} refs/heads/gone {b}\n"
        );
        assert_eq!(hook_revs(&input).unwrap(), [format!("{b}..{a}"), a.clone()]);
        // Git passes the local ref as it was typed.
        for typed in ["main@{1 day ago}", ":/first words", "HEAD"] {
            let line = format!("{typed} {a} refs/heads/x {ZERO_SHA}\n");
            assert_eq!(hook_revs(&line).unwrap(), [a.as_str()], "{typed}");
        }
        assert!(hook_revs("\n").unwrap().is_empty());
        for bad in [
            format!("HEAD {a} refs/heads/x"),
            format!("HEAD abc refs/heads/x {b}"),
            "HEAD".into(),
        ] {
            assert!(hook_revs(&bad).is_err(), "{bad}");
        }
    }
}
