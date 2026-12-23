//! Sources: documents, notes and extracts kept per repository in `<dossier>/kb.db`.
//!
//! The caller (an agent in a desktop app, or a person) supplies the extracted text; sb never
//! parses a document. The text is cut into chunks and indexed with SQLite FTS5 and BM25. An
//! original file may be copied once into a separate folder that is for the user only: after
//! the copy sb never opens it again, and it is never searched, exported or synchronized.
//! Sources are organized with PARA (project, area, resource, archive).

use crate::check::{self, Kind, Scope};
use crate::store::{Dossier, Home, read_optional};
use crate::task::{Task, one_line};
use anyhow::{Context as _, Result, anyhow, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Largest extracted text accepted for one source.
pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// About 800 tokens (four characters each).
const CHUNK_CHARS: usize = 3200;
pub const PARAS: &[&str] = &["project", "area", "resource", "archive"];
pub const KINDS: &[&str] = &["file", "web", "note", "chat", "connector", "media"];
const SCHEMA_VERSION: i64 = 1;

pub fn db_path(d: &Dossier) -> PathBuf {
    d.dir.join("kb.db")
}

/// Where the originals of a repository are kept: `SB_ORIGINALS` when set, else `<home>/originals`.
pub fn originals_dir(home: &Home, d: &Dossier) -> Result<PathBuf> {
    let name = d
        .dir
        .file_name()
        .ok_or_else(|| anyhow!("the dossier folder has no name"))?;
    match std::env::var_os("SB_ORIGINALS").filter(|v| !v.is_empty()) {
        Some(base) => {
            let base = PathBuf::from(base);
            let absolute = std::path::absolute(&base).unwrap_or(base);
            if absolute.ancestors().any(|p| p.join(".git").exists()) {
                bail!(
                    "SB_ORIGINALS points inside a Git repository ({}); choose a folder outside any repository",
                    absolute.display()
                );
            }
            Ok(absolute.join(name))
        }
        None => Ok(home.root.join("originals").join(name)),
    }
}

/// Columns of `sources`. `AUTOINCREMENT` keeps the id of a removed source from being given to a
/// new one, so a kept original (named after its id) is never claimed by another source.
const SOURCES_COLUMNS: &str = "
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             kind TEXT NOT NULL,
             title TEXT NOT NULL,
             origin TEXT,
             original_name TEXT,
             original_rel TEXT,
             mime TEXT,
             bytes INTEGER NOT NULL DEFAULT 0,
             text_hash TEXT NOT NULL,
             para TEXT NOT NULL,
             tags TEXT NOT NULL DEFAULT '',
             summary TEXT NOT NULL DEFAULT '',
             task_id INTEGER,
             rev INTEGER NOT NULL DEFAULT 1,
             supersedes INTEGER,
             added_at TEXT NOT NULL,
             added_by TEXT";

const SOURCES_COPY: &str = "id, kind, title, origin, original_name, original_rel, mime, bytes,
             text_hash, para, tags, summary, task_id, rev, supersedes, added_at, added_by";

/// True when `sources` still has the first schema, whose ids SQLite may give out again.
fn sources_reuse_ids(conn: &Connection) -> Result<bool> {
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'sources'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(sql.is_some_and(|s| !s.to_ascii_uppercase().contains("AUTOINCREMENT")))
}

/// One row of `PRAGMA foreign_key_check`: child table, child rowid, parent table.
type ForeignKeyViolation = (String, Option<i64>, String);

fn foreign_key_violations(conn: &Connection) -> Result<BTreeSet<ForeignKeyViolation>> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Fails when `conn` breaks a foreign key that `before` did not already list. Rows that were
/// orphaned before a schema change are left as they are; the change must not add new ones.
fn check_no_new_foreign_key_violations(
    conn: &Connection,
    before: &BTreeSet<ForeignKeyViolation>,
) -> Result<()> {
    let added: Vec<String> = foreign_key_violations(conn)?
        .difference(before)
        .map(|(table, rowid, parent)| match rowid {
            Some(rowid) => format!("{table} row {rowid} -> {parent}"),
            None => format!("{table} -> {parent}"),
        })
        .collect();
    if !added.is_empty() {
        let shown = added.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        let more = added.len().saturating_sub(5);
        bail!(
            "the change would break {} foreign key reference(s) ({shown}{}); nothing was changed",
            added.len(),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        );
    }
    Ok(())
}

/// Rebuilds a `sources` table of the first schema with `AUTOINCREMENT`, in one transaction.
/// Foreign keys are off meanwhile so dropping the old table does not cascade to the chunks; the
/// chunks and their full-text index keep their ids. The sequence starts after the largest
/// source id the database still mentions. As SQLite's table rebuild procedure asks, a
/// `foreign_key_check` runs before the commit: a reference the rebuild broke rolls it back.
fn migrate_sources(conn: &mut Connection) -> Result<()> {
    if !sources_reuse_ids(conn)? {
        return Ok(());
    }
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let migrate = |conn: &mut Connection| -> Result<()> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !sources_reuse_ids(&tx)? {
            return Ok(());
        }
        let orphans_before = foreign_key_violations(&tx)?;
        tx.execute_batch(&format!(
            "DROP TABLE IF EXISTS sources_migrating;
             CREATE TABLE sources_migrating ({SOURCES_COLUMNS});
             INSERT INTO sources_migrating ({SOURCES_COPY}) SELECT {SOURCES_COPY} FROM sources;
             DROP TABLE sources;
             ALTER TABLE sources_migrating RENAME TO sources;"
        ))?;
        let used: i64 = tx.query_row(
            "SELECT max(
                 coalesce((SELECT max(id) FROM sources), 0),
                 coalesce((SELECT max(supersedes) FROM sources), 0),
                 coalesce((SELECT max(source_id) FROM chunks), 0))",
            [],
            |r| r.get(0),
        )?;
        if used > 0 {
            let changed = tx.execute(
                "UPDATE sqlite_sequence SET seq = max(seq, ?1) WHERE name = 'sources'",
                params![used],
            )?;
            if changed == 0 {
                tx.execute(
                    "INSERT INTO sqlite_sequence (name, seq) VALUES ('sources', ?1)",
                    params![used],
                )?;
            }
        }
        check_no_new_foreign_key_violations(&tx, &orphans_before)?;
        tx.commit()?;
        Ok(())
    };
    let result = migrate(conn);
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result.context("upgrading the sources table so source ids are never reused")
}

fn connect(d: &Dossier, create: bool) -> Result<Option<Connection>> {
    let file = db_path(d);
    if !create && !file.exists() {
        return Ok(None);
    }
    let mut flags = OpenFlags::default();
    // `sb forget` may delete the file after the check above: do not put an empty one back.
    flags.set(OpenFlags::SQLITE_OPEN_CREATE, create);
    let mut conn = Connection::open_with_flags(&file, flags)
        .with_context(|| format!("opening {}", file.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sources ({SOURCES_COLUMNS});
         CREATE TABLE IF NOT EXISTS chunks (
             id INTEGER PRIMARY KEY,
             source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
             ord INTEGER NOT NULL,
             text TEXT NOT NULL,
             tokens INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS chunks_by_source ON chunks(source_id, ord);
         CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
             text, title, tags,
             tokenize = 'unicode61 remove_diacritics 2'
         );"
    ))?;
    migrate_sources(&mut conn)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
        params![SCHEMA_VERSION.to_string()],
    )?;
    let version: i64 = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get::<_, String>(0),
        )?
        .parse()
        .unwrap_or(0);
    if version > SCHEMA_VERSION {
        bail!("{} was written by a newer SecondBrain", file.display());
    }
    migrate_text_hashes(&mut conn)?;
    Ok(Some(conn))
}

#[derive(Debug, Clone)]
pub struct Source {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub origin: Option<String>,
    pub original_name: Option<String>,
    pub original_rel: Option<String>,
    pub bytes: i64,
    pub para: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub task_id: Option<i64>,
    pub rev: i64,
    pub supersedes: Option<i64>,
    pub added_at: String,
    pub added_by: Option<String>,
    pub chunks: i64,
    pub tokens: i64,
}

const SELECT: &str = "SELECT s.id, s.kind, s.title, s.origin, s.original_name, s.original_rel,
    s.bytes, s.para, s.tags, s.summary, s.task_id, s.rev, s.supersedes, s.added_at, s.added_by,
    (SELECT count(*) FROM chunks c WHERE c.source_id = s.id),
    (SELECT coalesce(sum(tokens), 0) FROM chunks c WHERE c.source_id = s.id)
    FROM sources s";
/// Sources that no later revision has replaced.
const CURRENT: &str = "s.id NOT IN (SELECT supersedes FROM sources WHERE supersedes IS NOT NULL)";

fn source_row(r: &Row) -> rusqlite::Result<Source> {
    Ok(Source {
        id: r.get(0)?,
        kind: r.get(1)?,
        title: r.get(2)?,
        origin: r.get(3)?,
        original_name: r.get(4)?,
        original_rel: r.get(5)?,
        bytes: r.get(6)?,
        para: r.get(7)?,
        tags: tags_from(&r.get::<_, String>(8)?),
        summary: r.get(9)?,
        task_id: r.get(10)?,
        rev: r.get(11)?,
        supersedes: r.get(12)?,
        added_at: r.get(13)?,
        added_by: r.get(14)?,
        chunks: r.get(15)?,
        tokens: r.get(16)?,
    })
}

fn tags_from(column: &str) -> Vec<String> {
    column
        .split(',')
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn tags_column(tags: &[String]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        format!(",{},", tags.join(","))
    }
}

/// Lowercase tags made of letters, digits, `-` and `_`; a comma also separates tags.
pub fn parse_tags(list: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in list {
        for tag in raw.split(',') {
            let tag = tag.trim().to_lowercase();
            if tag.is_empty() {
                continue;
            }
            if tag.chars().count() > 32
                || !tag
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
            {
                bail!("invalid tag '{tag}': use letters, digits, - and _ (at most 32 characters)");
            }
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
    Ok(out)
}

pub fn check_para(value: &str) -> Result<String> {
    let para = value.trim().to_lowercase();
    if PARAS.contains(&para.as_str()) {
        Ok(para)
    } else {
        bail!("para must be one of project, area, resource or archive")
    }
}

fn check_kind(value: &str) -> Result<String> {
    let kind = value.trim().to_lowercase();
    if KINDS.contains(&kind.as_str()) {
        Ok(kind)
    } else {
        bail!("kind must be one of file, web, note, chat, connector or media")
    }
}

fn fnv64(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Chunks already kept by `compact`, grouped by a fast hash of their normalized text. The hash
/// only picks the group: a chunk is an exact duplicate when its text equals one in the group, so
/// a hash collision never drops a different chunk.
#[derive(Default)]
struct ExactSeen(HashMap<u64, Vec<String>>);

impl ExactSeen {
    fn contains(&self, hash: u64, text: &str) -> bool {
        self.0
            .get(&hash)
            .is_some_and(|kept| kept.iter().any(|k| k == text))
    }

    fn insert(&mut self, hash: u64, text: String) {
        let kept = self.0.entry(hash).or_default();
        if !kept.contains(&text) {
            kept.push(text);
        }
    }
}

/// Hex SHA-256 of `text`: the text hash that source deduplication compares. A collision-resistant
/// hash keeps crafted text from matching a different source.
pub(crate) fn text_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Length of a `text_hash` value; shorter values are FNV-64 hashes written before 2.0.1.
const TEXT_HASH_LEN: i64 = 64;

/// A source's hash derived from its chunks. A pack carries chunks, not the original text, so
/// an imported source is stored under this hash instead of the one the pack claims; `kb add`
/// and imports compare both forms, so the same text is still found once.
fn chunks_hash<S: AsRef<str>>(chunks: &[S]) -> String {
    let joined: Vec<&str> = chunks.iter().map(AsRef::as_ref).collect();
    text_hash(&format!("chunks\u{0}{}", joined.join("\u{0}")))
}

/// Rehashes sources stored with a legacy FNV-64 `text_hash` from their stored chunks, in one
/// transaction. The original text is not kept, so the chunk form is used: `kb add` and imports
/// compare it too, so the same text is still recognised.
fn migrate_text_hashes(conn: &mut Connection) -> Result<()> {
    let legacy = |c: &Connection| -> rusqlite::Result<i64> {
        c.query_row(
            "SELECT count(*) FROM sources WHERE length(text_hash) <> ?1",
            params![TEXT_HASH_LEN],
            |r| r.get(0),
        )
    };
    if legacy(conn)? == 0 {
        return Ok(());
    }
    let migrate = |conn: &mut Connection| -> Result<()> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids: Vec<i64> = tx
            .prepare("SELECT id FROM sources WHERE length(text_hash) <> ?1")?
            .query_map(params![TEXT_HASH_LEN], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in ids {
            let texts: Vec<String> = tx
                .prepare("SELECT text FROM chunks WHERE source_id = ?1 ORDER BY ord")?
                .query_map(params![id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            tx.execute(
                "UPDATE sources SET text_hash = ?1 WHERE id = ?2",
                params![chunks_hash(&texts), id],
            )?;
        }
        tx.commit()?;
        Ok(())
    };
    migrate(conn).context("upgrading the source text hashes to SHA-256")
}

/// The chunk-derived hash of every stored source.
fn stored_chunk_hashes(c: &Connection) -> Result<HashSet<String>> {
    let mut stmt = c.prepare("SELECT source_id, text FROM chunks ORDER BY source_id, ord")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut by_source: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for row in rows {
        let (id, text) = row?;
        by_source.entry(id).or_default().push(text);
    }
    Ok(by_source.values().map(|c| chunks_hash(c)).collect())
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut s: String = text.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

fn tokens(text: &str) -> usize {
    crate::ops::tokens(text)
}

/// Splits one long block at line boundaries (and inside a line only when it must).
fn hard_split(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for line in block.lines() {
        let mut rest = line;
        while rest.chars().count() > CHUNK_CHARS {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            let cut = rest
                .char_indices()
                .nth(CHUNK_CHARS)
                .map_or(rest.len(), |(i, _)| i);
            out.push(rest[..cut].to_string());
            rest = &rest[cut..];
        }
        if !buf.is_empty() && buf.chars().count() + rest.chars().count() + 1 > CHUNK_CHARS {
            out.push(std::mem::take(&mut buf));
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(rest);
    }
    if !buf.trim().is_empty() {
        out.push(buf);
    }
    out
}

/// Mechanical chunking: sections start at Markdown headings, paragraphs are packed up to
/// about 800 tokens, and small neighbouring sections share a chunk.
pub fn chunk_text(text: &str) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if line.starts_with('#') && !current.trim().is_empty() {
            sections.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        sections.push(current);
    }
    let mut out: Vec<String> = Vec::new();
    let mut buf = String::new();
    for section in sections {
        if buf.chars().count() > CHUNK_CHARS / 4 {
            out.push(std::mem::take(&mut buf).trim().to_string());
        }
        for paragraph in section
            .split("\n\n")
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let pieces = if paragraph.chars().count() > CHUNK_CHARS {
                hard_split(paragraph)
            } else {
                vec![paragraph.to_string()]
            };
            for piece in pieces {
                let piece = piece.trim().to_string();
                if piece.is_empty() {
                    continue;
                }
                if !buf.is_empty() && buf.chars().count() + piece.chars().count() + 2 > CHUNK_CHARS
                {
                    out.push(std::mem::take(&mut buf).trim().to_string());
                }
                if !buf.is_empty() {
                    buf.push_str("\n\n");
                }
                buf.push_str(&piece);
            }
        }
    }
    if !buf.trim().is_empty() {
        out.push(buf.trim().to_string());
    }
    out
}

/// Secret and personal-data rules that match the text, as `rule xN`.
fn sensitive(text: &str) -> Vec<String> {
    sensitive_except(text, None)
}

fn sensitive_except(text: &str, allowed: Option<&str>) -> Vec<String> {
    let scope = Scope::default();
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        for f in check::scan_line("source.md", i + 1, line, "source", &scope) {
            if matches!(f.kind, Kind::Secret | Kind::Personal) && allowed != Some(f.rule) {
                *counts.entry(f.rule).or_default() += 1;
            }
        }
    }
    counts
        .into_iter()
        .map(|(rule, n)| format!("{rule} x{n}"))
        .collect()
}

/// Refuses named fields that look like they hold secrets or personal data. An origin may be a
/// path in the user's home folder: that is where most files come from.
fn refuse_sensitive(fields: &[(&str, &str)]) -> Result<()> {
    let found: Vec<String> = fields
        .iter()
        .filter_map(|(name, value)| {
            let hits = sensitive_except(value, (*name == "origin").then_some("home-path"));
            (!hits.is_empty()).then(|| format!("{name}: {}", hits.join(", ")))
        })
        .collect();
    if !found.is_empty() {
        bail!(
            "the source looks like it holds secrets or personal data ({}). Ask the user whether to keep it, then repeat with allow_sensitive (--allow-sensitive)",
            found.join("; ")
        );
    }
    Ok(())
}

fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    let cleaned: String = cleaned.chars().take(80).collect();
    if cleaned.is_empty() {
        "original".into()
    } else {
        cleaned
    }
}

/// Copies the bytes of an original into the user's folder. The file is not read as text or
/// parsed; symlinks and files inside the data folder are refused.
fn keep_original(home: &Home, d: &Dossier, id: i64, from: &Path) -> Result<(String, String, u64)> {
    let meta = fs::symlink_metadata(from).with_context(|| format!("reading {}", from.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("{} is not a regular file", from.display());
    }
    let absolute = fs::canonicalize(from).with_context(|| format!("reading {}", from.display()))?;
    let root = fs::canonicalize(&home.root).unwrap_or_else(|_| home.root.clone());
    if absolute.starts_with(&root) {
        bail!("the original is already inside the SecondBrain folder; pass a file from elsewhere");
    }
    let name = absolute
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let dir = originals_dir(home, d)?;
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let (stored, target) = claim_original_name(&dir, id, &safe_name(&name))?;
    let tmp = dir.join(format!(".{stored}.{}.tmp", crate::store::unique_token()));
    let saved = fs::copy(&absolute, &tmp)
        .with_context(|| format!("copying {}", from.display()))
        .and_then(|bytes| {
            // Replaces only the empty file claimed above, never an earlier original.
            fs::rename(&tmp, &target)
                .with_context(|| format!("saving {}", target.display()))
                .map(|()| bytes)
        });
    match saved {
        Ok(bytes) => Ok((name, stored, bytes)),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            let _ = fs::remove_file(&target);
            Err(e)
        }
    }
}

/// Reserves a name for a new original by creating it empty; an existing file is never reused,
/// so an original kept earlier (for example under an id that a database restore gave out
/// again) cannot be overwritten.
fn claim_original_name(dir: &Path, id: i64, safe: &str) -> Result<(String, PathBuf)> {
    for n in 0..1000u32 {
        let stored = if n == 0 {
            format!("{id}-{safe}")
        } else {
            format!("{id}-{n}-{safe}")
        };
        let target = dir.join(&stored);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(_) => return Ok((stored, target)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", target.display())),
        }
    }
    bail!(
        "could not find a free name for the original of source #{id} in {}",
        dir.display()
    )
}

pub struct NewSource<'a> {
    pub title: &'a str,
    pub text: &'a str,
    pub kind: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub original: Option<&'a Path>,
    pub para: Option<&'a str>,
    pub tags: Vec<String>,
    pub summary: Option<&'a str>,
    pub task: Option<u32>,
    pub by: Option<&'a str>,
    pub allow_sensitive: bool,
}

pub struct Added {
    pub id: i64,
    pub rev: i64,
    pub chunks: usize,
    pub tokens: usize,
    pub original: Option<String>,
}

impl Added {
    pub fn text(&self, title: &str) -> String {
        let mut s = format!(
            "Added source #{} \"{}\" (rev {}, {} chunks, ~{} tokens).\n",
            self.id,
            clip(title, 80),
            self.rev,
            self.chunks,
            self.tokens
        );
        if let Some(path) = &self.original {
            s.push_str(&format!(
                "The original was copied to {path}. sb never opens it again; it is for you only.\n"
            ));
        }
        s
    }
}

fn reindex(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE source_id = ?1)",
        params![id],
    )?;
    conn.execute(
        "INSERT INTO chunks_fts (rowid, text, title, tags)
         SELECT c.id, c.text, s.title, s.tags FROM chunks c
         JOIN sources s ON s.id = c.source_id WHERE s.id = ?1",
        params![id],
    )?;
    Ok(())
}

/// Stores extracted text as a source; returns what was stored.
pub fn add(home: &Home, d: &Dossier, new: NewSource) -> Result<Added> {
    let title: String = one_line(new.title).chars().take(200).collect();
    if title.is_empty() {
        bail!("a source needs a title");
    }
    let text = new.text.replace("\r\n", "\n");
    let text = text.trim();
    if text.is_empty() {
        bail!("the extracted text is empty");
    }
    if text.len() > MAX_TEXT_BYTES {
        bail!(
            "the extracted text is {} bytes; the limit is {MAX_TEXT_BYTES}. Split it into several sources",
            text.len()
        );
    }
    let origin = new.origin.map(one_line).filter(|o| !o.is_empty());
    if !new.allow_sensitive {
        // The whole values, so that a secret cut by a length limit is found too.
        refuse_sensitive(&[
            ("title", &one_line(new.title)),
            ("summary", &one_line(new.summary.unwrap_or_default())),
            ("origin", origin.as_deref().unwrap_or_default()),
            ("text", text),
        ])?;
    }
    if let Some(task) = new.task {
        d.task(task)?;
    }
    let kind = match new.kind {
        Some(k) => check_kind(k)?,
        None if new.original.is_some() => "file".into(),
        None => "note".into(),
    };
    let para = match new.para {
        Some(p) => check_para(p)?,
        None if new.task.is_some() => "project".into(),
        None => "resource".into(),
    };
    let summary: String = one_line(new.summary.unwrap_or_default())
        .chars()
        .take(600)
        .collect();
    let hash = text_hash(text);
    let chunks = chunk_text(text);
    // An imported source is stored under the hash of its chunks.
    let imported_hash = chunks_hash(&chunks);

    let mut conn = connect(d, true)?.expect("created");
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(existing) = tx
        .query_row(
            "SELECT id FROM sources WHERE text_hash IN (?1, ?2) ORDER BY id LIMIT 1",
            params![hash, imported_hash],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        bail!("the same text is already stored as source #{existing}");
    }
    let previous: Option<(i64, i64)> = match &origin {
        Some(o) => tx
            .query_row(
                "SELECT id, rev FROM sources WHERE origin = ?1 ORDER BY rev DESC LIMIT 1",
                params![o],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?,
        None => None,
    };
    let rev = previous.map_or(1, |(_, rev)| rev + 1);
    tx.execute(
        "INSERT INTO sources (kind, title, origin, text_hash, para, tags, summary, task_id, rev,
                              supersedes, added_at, added_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            kind,
            title,
            origin,
            hash,
            para,
            tags_column(&new.tags),
            summary,
            new.task,
            rev,
            previous.map(|(id, _)| id),
            crate::date::today(),
            new.by.map(one_line).filter(|b| !b.is_empty()),
        ],
    )?;
    let id = tx.last_insert_rowid();
    let mut total = 0;
    for (i, chunk) in chunks.iter().enumerate() {
        let cost = tokens(chunk);
        total += cost;
        tx.execute(
            "INSERT INTO chunks (source_id, ord, text, tokens) VALUES (?1, ?2, ?3, ?4)",
            params![id, i as i64, chunk, cost as i64],
        )?;
    }
    reindex(&tx, id)?;
    let mut original = None;
    if let Some(from) = new.original {
        let (name, stored, bytes) = keep_original(home, d, id, from)?;
        tx.execute(
            "UPDATE sources SET original_name = ?2, original_rel = ?3, bytes = ?4 WHERE id = ?1",
            params![id, name, stored, bytes as i64],
        )?;
        original = Some(originals_dir(home, d)?.join(&stored).display().to_string());
    }
    tx.commit()?;
    Ok(Added {
        id,
        rev,
        chunks: chunks.len(),
        tokens: total,
        original,
    })
}

#[derive(Default)]
pub struct Filter<'a> {
    pub para: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub task: Option<u32>,
}

/// Current sources (not replaced by a later revision), newest first, archive last.
pub fn list(d: &Dossier, filter: &Filter) -> Result<Vec<Source>> {
    // Checked before the database is opened, so they are refused without sources too.
    let para = filter.para.map(check_para).transpose()?;
    let tags = filter
        .tag
        .map(|t| parse_tags(&[t.to_string()]))
        .transpose()?
        .unwrap_or_default();
    if tags.len() > 1 {
        bail!(
            "give one tag to filter by, not {} ({})",
            tags.len(),
            tags.join(", ")
        );
    }
    let tag = tags.first();
    let Some(conn) = connect(d, false)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE {CURRENT} ORDER BY (s.para = 'archive'), s.id DESC"
    ))?;
    let rows = stmt.query_map([], source_row)?;
    let mut out = Vec::new();
    for row in rows {
        let s = row?;
        if para.as_ref().is_some_and(|p| &s.para != p)
            || tag.is_some_and(|t| !s.tags.contains(t))
            || filter.task.is_some_and(|t| s.task_id != Some(i64::from(t)))
        {
            continue;
        }
        out.push(s);
    }
    Ok(out)
}

pub fn get(d: &Dossier, id: i64) -> Result<Source> {
    let conn = connect(d, false)?.ok_or_else(|| anyhow!("no source #{id}: none stored yet"))?;
    source_in(&conn, id)
}

/// [`get`] on an open connection or inside its transaction.
fn source_in(conn: &Connection, id: i64) -> Result<Source> {
    conn.query_row(
        &format!("{SELECT} WHERE s.id = ?1"),
        params![id],
        source_row,
    )
    .optional()?
    .ok_or_else(|| anyhow!("no source #{id}; list them with `sb kb list`"))
}

pub fn line(s: &Source) -> String {
    format!("#{} {} {}", s.id, s.para, details(s))
}

/// Title, tags, task and revision of a source, as lists show them after its number and group.
fn details(s: &Source) -> String {
    let mut line = clip(&s.title, 90);
    if !s.tags.is_empty() {
        line.push_str(&format!(" ({})", s.tags.join(", ")));
    }
    if let Some(t) = s.task_id {
        line.push_str(&format!(" · task #{t}"));
    }
    if s.rev > 1 {
        line.push_str(&format!(" · rev {}", s.rev));
    }
    line
}

pub fn list_json(sources: &[Source]) -> serde_json::Value {
    serde_json::Value::Array(
        sources
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "kind": s.kind,
                    "title": s.title,
                    "para": s.para,
                    "tags": s.tags,
                    "summary": s.summary,
                    "task": s.task_id,
                    "origin": s.origin,
                    "original": s.original_name,
                    "rev": s.rev,
                    "chunks": s.chunks,
                    "tokens": s.tokens,
                    "added": s.added_at,
                })
            })
            .collect(),
    )
}

pub fn list_text(sources: &[Source]) -> String {
    if sources.is_empty() {
        return "No sources. Add one with `sb kb add`.\n".into();
    }
    let id_width = sources
        .iter()
        .map(|s| s.id.to_string().len())
        .max()
        .unwrap_or(1);
    let para_width = sources.iter().map(|s| s.para.len()).max().unwrap_or(0);
    let mut s = String::new();
    for src in sources {
        s.push_str(&format!(
            "#{:<id_width$}  {:<para_width$}  {}\n",
            src.id,
            src.para,
            details(src)
        ));
    }
    s
}

/// One source: header, summary and its chunks (all, one, or as many as the budget allows).
pub fn show(d: &Dossier, id: i64, chunk: Option<usize>, budget: Option<usize>) -> Result<String> {
    let src = get(d, id)?;
    let conn = connect(d, false)?.expect("source exists");
    let mut s = format!("# {}\n\n", line(&src));
    s.push_str(&format!(
        "- Kind: {} · added {}{} · {} chunks, ~{} tokens\n",
        src.kind,
        src.added_at,
        src.added_by
            .as_deref()
            .map(|b| format!(" by {b}"))
            .unwrap_or_default(),
        src.chunks,
        src.tokens
    ));
    if let Some(o) = &src.origin {
        s.push_str(&format!("- Origin: {o}\n"));
    }
    if let Some(name) = &src.original_name {
        s.push_str(&format!(
            "- Original: {name} (kept outside sb for the user; sb does not open it)\n"
        ));
    }
    if let Some(prev) = src.supersedes {
        s.push_str(&format!("- Replaces source #{prev}\n"));
    }
    if !src.summary.is_empty() {
        s.push_str(&format!("\nSummary: {}\n", src.summary));
    }
    let mut stmt =
        conn.prepare("SELECT ord, text, tokens FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
    let rows: Vec<(i64, String, i64)> = stmt
        .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let total = rows.len();
    if let Some(n) = chunk {
        let Some((_, text, _)) = rows.iter().find(|(ord, _, _)| *ord + 1 == n as i64) else {
            bail!("source #{id} has {total} chunks; choose 1 to {total}");
        };
        s.push_str(&format!("\n[chunk {n}/{total}]\n{text}\n"));
        return Ok(s);
    }
    let mut used = tokens(&s);
    for (i, (_, text, cost)) in rows.iter().enumerate() {
        let cost = usize::try_from(*cost).unwrap_or(0);
        if budget.is_some_and(|b| used.saturating_add(cost) > b) && i > 0 {
            s.push_str(&format!(
                "\n... {} more chunks: `sb kb show {id} --chunk {}`\n",
                total - i,
                i + 1
            ));
            return Ok(s);
        }
        used = used.saturating_add(cost);
        s.push_str(&format!("\n[chunk {}/{total}]\n{text}\n", i + 1));
    }
    Ok(s)
}

pub struct Hit {
    pub id: i64,
    pub title: String,
    pub para: String,
    pub chunk: usize,
    pub snippet: String,
}

/// Ranked hits (best chunk per source). Every word must match (prefixes count); when nothing
/// does, any word is enough. Archived sources rank lower.
pub fn search(d: &Dossier, query: &str, para: Option<&str>, limit: usize) -> Result<Vec<Hit>> {
    let words = crate::index::terms(query);
    if words.is_empty() {
        bail!("the search text is empty");
    }
    let para = para.map(check_para).transpose()?;
    let Some(conn) = connect(d, false)? else {
        return Ok(Vec::new());
    };
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    // The PARA filter and the best chunk per source are chosen in SQL, before the limit, so a
    // source is never missed because other groups or other chunks filled the first rows.
    let run = |expr: &str| -> Result<Vec<Hit>> {
        let mut stmt = conn.prepare(&format!(
            "WITH matched AS (
                 SELECT s.id, s.title, s.para, c.ord,
                        snippet(chunks_fts, 0, '[', ']', '…', 14) AS snip,
                        bm25(chunks_fts, 1.0, 3.0, 2.0)
                          + CASE s.para WHEN 'archive' THEN 3.0 ELSE 0.0 END AS score
                 FROM chunks_fts
                 JOIN chunks c ON c.id = chunks_fts.rowid
                 JOIN sources s ON s.id = c.source_id
                 WHERE chunks_fts MATCH ?1 AND {CURRENT} AND (?2 IS NULL OR s.para = ?2)
             ),
             ranked AS (
                 SELECT id, title, para, ord, snip, score,
                        row_number() OVER (PARTITION BY id ORDER BY score, ord) AS pick
                 FROM matched
             )
             SELECT id, title, para, ord, snip FROM ranked
             WHERE pick = 1
             ORDER BY score, id
             LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![expr, para, limit], |r| {
            Ok(Hit {
                id: r.get(0)?,
                title: r.get(1)?,
                para: r.get(2)?,
                chunk: usize::try_from(r.get::<_, i64>(3)?).unwrap_or(0) + 1,
                snippet: one_line(&r.get::<_, String>(4)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    };
    let mut hits = run(&words.join(" AND "))?;
    if hits.is_empty() && words.len() > 1 {
        hits = run(&words.join(" OR "))?;
    }
    Ok(hits)
}

pub fn hit_line(h: &Hit) -> String {
    format!(
        "src#{} [{}] {} (chunk {}): {}",
        h.id,
        h.para,
        clip(&h.title, 80),
        h.chunk,
        clip(&h.snippet, 200)
    )
}

pub fn search_text(d: &Dossier, query: &str, para: Option<&str>, limit: usize) -> Result<String> {
    let hits = search(d, query, para, limit.max(1))?;
    if hits.is_empty() {
        return Ok("No matching sources.\n".into());
    }
    let mut s = String::new();
    for h in &hits {
        s.push_str(&format!("- {}\n", hit_line(h)));
    }
    s.push_str("Read one with `sb kb show <ID>` (add --chunk N for a single chunk).\n");
    Ok(s)
}

#[derive(Default)]
pub struct Update {
    pub title: Option<String>,
    pub para: Option<String>,
    pub summary: Option<String>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    /// `Some(0)` clears the task link.
    pub task: Option<u32>,
    pub allow_sensitive: bool,
}

/// Changes the organization of a source; the text and the original stay as they are.
pub fn update(d: &Dossier, id: i64, change: &Update) -> Result<Source> {
    if !change.allow_sensitive {
        let line = |value: &Option<String>| value.as_deref().map(one_line).unwrap_or_default();
        refuse_sensitive(&[
            ("title", &line(&change.title)),
            ("summary", &line(&change.summary)),
        ])?;
    }
    let mut conn = connect(d, false)?.ok_or_else(|| anyhow!("no source #{id}: none stored yet"))?;
    // Read under the write lock, so a change made meanwhile is not written back over.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = source_in(&tx, id)?;
    let mut tags = current.tags.clone();
    for t in parse_tags(&change.add_tags)? {
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    let remove = parse_tags(&change.remove_tags)?;
    tags.retain(|t| !remove.contains(t));
    let title = match &change.title {
        Some(t) => {
            let t: String = one_line(t).chars().take(200).collect();
            if t.is_empty() {
                bail!("a source needs a title");
            }
            t
        }
        None => current.title.clone(),
    };
    let para = match &change.para {
        Some(p) => check_para(p)?,
        None => current.para.clone(),
    };
    let summary: String = match &change.summary {
        Some(s) => one_line(s).chars().take(600).collect(),
        None => current.summary.clone(),
    };
    let task = match change.task {
        Some(0) => None,
        Some(t) => {
            d.task(t)?;
            Some(i64::from(t))
        }
        None => current.task_id,
    };
    tx.execute(
        "UPDATE sources SET title = ?2, para = ?3, summary = ?4, tags = ?5, task_id = ?6 WHERE id = ?1",
        params![id, title, para, summary, tags_column(&tags), task],
    )?;
    reindex(&tx, id)?;
    tx.commit()?;
    drop(conn);
    get(d, id)
}

/// Deletes a source and its chunks. The original, if any, is left where it is.
pub fn remove(home: &Home, d: &Dossier, id: i64) -> Result<String> {
    let mut conn = connect(d, false)?.ok_or_else(|| anyhow!("no source #{id}: none stored yet"))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let src = source_in(&tx, id)?;
    tx.execute(
        "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE source_id = ?1)",
        params![id],
    )?;
    tx.execute(
        "UPDATE sources SET supersedes = ?2 WHERE supersedes = ?1",
        params![id, src.supersedes],
    )?;
    tx.execute("DELETE FROM sources WHERE id = ?1", params![id])?;
    tx.commit()?;
    let mut s = format!("Removed source #{id} \"{}\".\n", clip(&src.title, 80));
    if let Some(rel) = &src.original_rel {
        let path = originals_dir(home, d)?.join(rel);
        s.push_str(&format!(
            "Its original stays at {}; sb never deletes originals.\n",
            path.display()
        ));
    }
    Ok(s)
}

/// Counts, size and originals that no source refers to (names only; no file is opened).
pub fn stats(home: &Home, d: &Dossier) -> Result<String> {
    let sources = list(d, &Filter::default())?;
    let mut s = String::from("Sources\n");
    for para in PARAS {
        let n = sources.iter().filter(|x| x.para == *para).count();
        s.push_str(&format!("- {para:<9} {n}\n"));
    }
    let chunks: i64 = sources.iter().map(|x| x.chunks).sum();
    let toks: i64 = sources.iter().map(|x| x.tokens).sum();
    s.push_str(&format!(
        "- total     {} sources, {chunks} chunks, ~{toks} tokens\n",
        sources.len()
    ));
    if let Ok(meta) = fs::metadata(db_path(d)) {
        s.push_str(&format!("- database  {} KiB\n", meta.len().div_ceil(1024)));
    }
    let dir = originals_dir(home, d)?;
    s.push_str(&format!("- originals {}\n", dir.display()));
    if let Ok(entries) = fs::read_dir(&dir) {
        let known: Vec<String> = connect(d, false)?
            .map(|conn| {
                conn.prepare("SELECT original_rel FROM sources WHERE original_rel IS NOT NULL")
                    .and_then(|mut st| {
                        st.query_map([], |r| r.get::<_, String>(0))?
                            .collect::<rusqlite::Result<Vec<String>>>()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        let orphans: Vec<String> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| !n.ends_with(".tmp") && !known.contains(n))
            .collect();
        if !orphans.is_empty() {
            s.push_str(&format!(
                "- {} originals without a source: {}\n",
                orphans.len(),
                orphans.join(", ")
            ));
        }
    }
    Ok(s)
}

/// Chunks with fewer words than this are only compared for exact duplicates.
const NEAR_MIN_WORDS: usize = 12;
/// Largest Hamming distance between two simhashes that counts as a near duplicate.
const NEAR_DISTANCE: u32 = 3;
const BLOB_MIN: usize = 120;

fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// 64-bit simhash over three-word shingles; None for text too short to compare.
fn simhash(text: &str) -> Option<u64> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    if words.len() < NEAR_MIN_WORDS {
        return None;
    }
    let mut votes = [0_i32; 64];
    for shingle in words.windows(3) {
        let h = mix(fnv64(&shingle.join(" ")));
        for (bit, vote) in votes.iter_mut().enumerate() {
            *vote += if (h >> bit) & 1 == 1 { 1 } else { -1 };
        }
    }
    Some(
        votes
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > 0)
            .fold(0, |acc, (bit, _)| acc | (1_u64 << bit)),
    )
}

fn is_blob_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')
}

/// Drops a line that is one base64 blob and cuts blobs that follow `base64,`; returns the
/// cleaned line and how many blobs went.
fn strip_blobs(line: &str) -> (String, usize) {
    let trimmed = line.trim();
    if trimmed.len() >= BLOB_MIN && trimmed.chars().all(is_blob_char) {
        return (String::new(), 1);
    }
    let mut out = String::new();
    let mut rest = line;
    let mut blobs = 0;
    while let Some(i) = rest.find("base64,") {
        let start = i + "base64,".len();
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let run = tail.find(|c: char| !is_blob_char(c)).unwrap_or(tail.len());
        if run >= BLOB_MIN {
            blobs += 1;
            out.push_str("[blob removed]");
        } else {
            out.push_str(&tail[..run]);
        }
        rest = &tail[run..];
    }
    out.push_str(rest);
    (out, blobs)
}

fn repeatable(line: &str) -> bool {
    let n = line.chars().count();
    (8..=100).contains(&n)
        && !line.starts_with(['#', '-', '*', '|', '>'])
        && line.chars().any(char::is_alphanumeric)
}

struct ChunkRow {
    id: i64,
    source: i64,
    text: String,
    cleaned: String,
}

/// Short lines that open or close pages: present in at least three chunks of one source.
fn repeated_lines(group: &[ChunkRow]) -> HashSet<String> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for row in group {
        let unique: HashSet<&str> = row
            .text
            .lines()
            .map(str::trim)
            .filter(|l| repeatable(l))
            .collect();
        for line in unique {
            *seen.entry(line).or_default() += 1;
        }
    }
    seen.into_iter()
        .filter(|(_, n)| *n >= 3)
        .map(|(l, _)| l.to_string())
        .collect()
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Compaction {
    pub dry_run: bool,
    pub superseded: usize,
    pub exact: usize,
    pub near: usize,
    pub emptied: usize,
    pub header_lines: usize,
    pub blobs: usize,
    pub chunks_before: i64,
    pub chunks_after: i64,
    pub tokens_before: i64,
    pub tokens_after: i64,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl Compaction {
    pub fn text(&self) -> String {
        let mut s = if self.dry_run {
            String::from("Dry run: nothing was changed. A real run would remove:\n")
        } else {
            String::from("Compacted the sources:\n")
        };
        s.push_str(&format!(
            "- superseded revisions: {}\n- exact duplicate chunks: {}\n- near-duplicate chunks: {}\n- chunks left empty by cleaning: {}\n- repeated header/footer lines: {}\n- base64 blobs: {}\n",
            self.superseded, self.exact, self.near, self.emptied, self.header_lines, self.blobs
        ));
        s.push_str(&format!(
            "- chunks {} -> {}, ~{} -> ~{} tokens\n",
            self.chunks_before, self.chunks_after, self.tokens_before, self.tokens_after
        ));
        if !self.dry_run {
            s.push_str(&format!(
                "- database {} KiB -> {} KiB (vacuumed, search index optimized)\n",
                self.bytes_before.div_ceil(1024),
                self.bytes_after.div_ceil(1024)
            ));
        }
        s
    }
}

fn totals(conn: &Connection) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT count(*), coalesce(sum(tokens), 0) FROM chunks",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Mechanical compaction: superseded revisions, repeated headers and footers, base64 blobs,
/// exact duplicate chunks and near-duplicate chunks (simhash). The first copy is kept, and
/// a source never loses its last chunk. With `dry_run` the work is rolled back.
pub fn compact(d: &Dossier, dry_run: bool) -> Result<Compaction> {
    let mut report = Compaction {
        dry_run,
        ..Default::default()
    };
    let Some(mut conn) = connect(d, false)? else {
        return Ok(report);
    };
    let size = || fs::metadata(db_path(d)).map_or(0, |m| m.len());
    report.bytes_before = size();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    (report.chunks_before, report.tokens_before) = totals(&tx)?;

    let old: Vec<i64> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM sources WHERE id IN (SELECT supersedes FROM sources WHERE supersedes IS NOT NULL)",
        )?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for id in &old {
        tx.execute(
            "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE source_id = ?1)",
            params![id],
        )?;
        tx.execute("DELETE FROM sources WHERE id = ?1", params![id])?;
    }
    tx.execute(
        "UPDATE sources SET supersedes = NULL
         WHERE supersedes IS NOT NULL AND supersedes NOT IN (SELECT id FROM sources)",
        [],
    )?;
    report.superseded = old.len();

    let mut rows: Vec<ChunkRow> = {
        let mut stmt =
            tx.prepare("SELECT id, source_id, text FROM chunks ORDER BY source_id, ord")?;
        stmt.query_map([], |r| {
            let text: String = r.get(2)?;
            Ok(ChunkRow {
                id: r.get(0)?,
                source: r.get(1)?,
                cleaned: text.clone(),
                text,
            })
        })?
        .collect::<rusqlite::Result<_>>()?
    };

    for group in rows.chunk_by_mut(|a, b| a.source == b.source) {
        let repeated = if group.len() >= 3 {
            repeated_lines(group)
        } else {
            HashSet::new()
        };
        for row in group.iter_mut() {
            let mut lines: Vec<String> = Vec::new();
            let mut changed = false;
            for line in row.text.lines() {
                if repeated.contains(line.trim()) {
                    report.header_lines += 1;
                    changed = true;
                    continue;
                }
                let (clean, blobs) = strip_blobs(line);
                if blobs > 0 {
                    report.blobs += blobs;
                    changed = true;
                    if clean.trim().is_empty() {
                        continue;
                    }
                }
                lines.push(clean);
            }
            if changed {
                row.cleaned = lines.join("\n").trim().to_string();
            }
        }
    }

    let mut remaining: HashMap<i64, usize> = HashMap::new();
    for row in &rows {
        *remaining.entry(row.source).or_default() += 1;
    }
    let mut seen_exact = ExactSeen::default();
    let mut seen_near: Vec<u64> = Vec::new();
    let mut removed: Vec<i64> = Vec::new();
    let mut rewritten: Vec<(i64, String, i64)> = Vec::new();
    let mut touched: BTreeSet<i64> = BTreeSet::new();
    for row in &mut rows {
        let normalized = row.cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        let exact = fnv64(&normalized);
        let near = simhash(&normalized);
        let reason = if normalized.is_empty() {
            Some(0)
        } else if seen_exact.contains(exact, &normalized) {
            Some(1)
        } else if near.is_some_and(|h| {
            seen_near
                .iter()
                .any(|s| (s ^ h).count_ones() <= NEAR_DISTANCE)
        }) {
            Some(2)
        } else {
            None
        };
        let left = remaining.entry(row.source).or_default();
        if let Some(reason) = reason.filter(|_| *left > 1) {
            *left -= 1;
            removed.push(row.id);
            touched.insert(row.source);
            match reason {
                0 => report.emptied += 1,
                1 => report.exact += 1,
                _ => report.near += 1,
            }
            continue;
        }
        if normalized.is_empty() {
            // The last chunk of a source stays as it was.
            row.cleaned = row.text.clone();
        } else {
            seen_near.extend(near);
            seen_exact.insert(exact, normalized);
        }
        if row.cleaned != row.text {
            let cost = tokens(&row.cleaned) as i64;
            rewritten.push((row.id, row.cleaned.clone(), cost));
            touched.insert(row.source);
        }
    }

    for id in &removed {
        tx.execute("DELETE FROM chunks_fts WHERE rowid = ?1", params![id])?;
        tx.execute("DELETE FROM chunks WHERE id = ?1", params![id])?;
    }
    for (id, text, cost) in &rewritten {
        tx.execute(
            "UPDATE chunks SET text = ?2, tokens = ?3 WHERE id = ?1",
            params![id, text, cost],
        )?;
    }
    for source in &touched {
        let ids: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT id FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
            stmt.query_map(params![source], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for (ord, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE chunks SET ord = ?2 WHERE id = ?1",
                params![id, ord as i64],
            )?;
        }
        reindex(&tx, *source)?;
    }
    (report.chunks_after, report.tokens_after) = totals(&tx)?;

    if dry_run {
        tx.rollback()?;
        report.bytes_after = report.bytes_before;
        return Ok(report);
    }
    tx.commit()?;
    conn.execute_batch("INSERT INTO chunks_fts(chunks_fts) VALUES('optimize');")?;
    conn.execute_batch("VACUUM;")?;
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    report.bytes_after = size();
    Ok(report)
}

/// A short "Sources" section for the repository context; None when there are none.
pub fn overview(d: &Dossier, budget_left: Option<usize>) -> Result<Option<String>> {
    let sources = list(d, &Filter::default())?;
    if sources.is_empty() {
        return Ok(None);
    }
    let counts: Vec<String> = PARAS
        .iter()
        .map(|p| format!("{p} {}", sources.iter().filter(|s| s.para == *p).count()))
        .collect();
    let mut s = format!(
        "\n## Sources ({}: {})\n\n",
        sources.len(),
        counts.join(", ")
    );
    let with_summary = budget_left.is_none_or(|l| l >= 300);
    let shown = if budget_left.is_some_and(|l| l < 120) {
        0
    } else {
        5
    };
    for src in sources.iter().filter(|x| x.para != "archive").take(shown) {
        s.push_str(&format!(
            "- src#{} [{}] {}",
            src.id,
            src.para,
            clip(&src.title, 80)
        ));
        if with_summary && !src.summary.is_empty() {
            s.push_str(&format!(": {}", clip(&src.summary, 120)));
        }
        s.push('\n');
    }
    s.push_str("- Search: `sb kb search <words>`; read: `sb kb show <ID>` (MCP `search_sources`, `get_source`)\n");
    Ok(Some(s))
}

/// Titles and summaries of the sources, for `sb check` to keep out of repositories.
/// Sources that cannot be read are an error: without them the check would pass unseen text.
pub fn needles(d: &Dossier) -> Result<Vec<String>> {
    let sources = list(d, &Filter::default()).with_context(|| {
        format!(
            "cannot read the sources of {}, so their titles and summaries cannot be checked; run `sb doctor`",
            d.meta.identity
        )
    })?;
    Ok(sources
        .into_iter()
        .flat_map(|s| [s.title, s.summary])
        .map(|t| t.trim().to_lowercase())
        .filter(|t| t.chars().count() >= 12)
        .collect())
}

/// Checks the database opens and answers; used by `sb doctor`.
pub fn check(d: &Dossier) -> Result<()> {
    let Some(conn) = connect(d, false)? else {
        return Ok(());
    };
    let state: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if state != "ok" {
        bail!("integrity check: {state}");
    }
    conn.query_row("SELECT count(*) FROM chunks", [], |r| r.get::<_, i64>(0))?;
    Ok(())
}

/// Format of a repository pack (`.sbkb`): the kb tables plus `dossier_files`.
const PACK_FORMAT: &str = "1";

/// Paths a pack may carry: the dossier files and task files, nothing else.
fn pack_path_ok(path: &str) -> bool {
    match path.strip_prefix("tasks/") {
        Some(name) => {
            name.ends_with(".md")
                && !name.starts_with('.')
                && !name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        }
        None => matches!(path, "context.md" | "decisions.md" | "rules.md"),
    }
}

/// context, decisions, rules and task files of a dossier, as `(pack path, text)`.
fn dossier_files(d: &Dossier) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for name in ["context.md", "decisions.md", "rules.md"] {
        if let Some(text) = read_optional(&d.dir.join(name))? {
            out.push((name.to_string(), text));
        }
    }
    for (path, _) in d.task_files()? {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("task file name is not text: {}", path.display()))?;
        let rel = format!("tasks/{name}");
        if !pack_path_ok(&rel) {
            bail!("task file {name} has a name a pack cannot carry");
        }
        let text = fs::read_to_string(&path)?;
        out.push((rel, text));
    }
    Ok(out)
}

/// Writes the sources of `d` and its context, decisions, rules and tasks to a new SQLite file.
/// No original files and no checkout paths are included, and an origin that is a path in a home
/// folder is left out, as `import_pack_into` would refuse the pack for it.
pub fn export_pack(d: &Dossier, out: &Path) -> Result<String> {
    // Reserve the name with an empty file (VACUUM INTO accepts one), so the cleanup below can
    // only ever remove a file this export created, never one that appeared after a check.
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)
    {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => bail!(
            "{} exists already; choose a file that does not exist",
            out.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("creating {}", out.display())),
    }
    let build = || -> Result<(i64, usize, usize)> {
        let conn = connect(d, true)?.expect("created");
        conn.execute("VACUUM INTO ?1", params![out.to_string_lossy()])?;
        drop(conn);
        let mut pack = Connection::open(out)?;
        // secure_delete zeroes the space the original names leave behind, and the final VACUUM
        // rewrites the file, so no name survives in a free page.
        pack.execute_batch(
            "PRAGMA journal_mode = DELETE;
             PRAGMA secure_delete = ON;
             UPDATE sources SET original_name = NULL, original_rel = NULL;
             CREATE TABLE dossier_files (path TEXT PRIMARY KEY, content TEXT NOT NULL);",
        )?;
        let origins = drop_home_origins(&pack)?;
        let files = dossier_files(d)?;
        let tx = pack.transaction()?;
        for (key, value) in [
            ("pack_format", PACK_FORMAT),
            ("pack_identity", d.meta.identity.as_str()),
        ] {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![key, value],
            )?;
        }
        for (path, content) in &files {
            tx.execute(
                "INSERT INTO dossier_files (path, content) VALUES (?1, ?2)",
                params![path, content],
            )?;
        }
        tx.commit()?;
        pack.execute_batch("VACUUM;")?;
        let sources = pack.query_row(
            &format!("SELECT count(*) FROM sources s WHERE {CURRENT}"),
            [],
            |r| r.get(0),
        )?;
        Ok((sources, files.len(), origins))
    };
    match build() {
        Ok((sources, files, origins)) => {
            let mut message = format!(
                "Wrote {} ({sources} source(s), {files} dossier file(s); no originals, no paths)\n",
                out.display()
            );
            if origins > 0 {
                message.push_str(&format!(
                    "Left out {origins} origin(s) that are paths in a home folder.\n"
                ));
            }
            Ok(message)
        }
        Err(e) => {
            let _ = fs::remove_file(out);
            Err(e)
        }
    }
}

/// Clears, in every revision, the origins that `pack_findings` would report as a home folder
/// path. Returns how many different origins that was.
fn drop_home_origins(pack: &Connection) -> Result<usize> {
    let mut stmt = pack.prepare("SELECT id, origin FROM sources WHERE origin IS NOT NULL")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut dropped = BTreeSet::new();
    for (id, origin) in rows {
        if sensitive(&origin)
            .iter()
            .any(|hit| hit.starts_with("home-path "))
        {
            pack.execute(
                "UPDATE sources SET origin = NULL WHERE id = ?1",
                params![id],
            )?;
            dropped.insert(origin);
        }
    }
    Ok(dropped.len())
}

/// Opens a pack read-only and checks its format and schema; returns it with its identity.
fn open_pack(pack: &Path) -> Result<(Connection, String)> {
    if !pack.is_file() {
        bail!("{} is not a file", pack.display());
    }
    let conn = Connection::open_with_flags(pack, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", pack.display()))?;
    let meta = |key: &str| -> Result<Option<String>> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|_| anyhow!("{} is not a SecondBrain pack", pack.display()))
    };
    let (Some(format), Some(schema), Some(identity)) = (
        meta("pack_format")?,
        meta("schema_version")?,
        meta("pack_identity")?,
    ) else {
        bail!("{} is not a SecondBrain pack", pack.display());
    };
    if format != PACK_FORMAT || schema.parse::<i64>().unwrap_or(i64::MAX) > SCHEMA_VERSION {
        bail!(
            "{} was written by a newer SecondBrain (pack format {format}, schema {schema})",
            pack.display()
        );
    }
    conn.query_row("SELECT count(*) FROM dossier_files", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(|_| anyhow!("{} is not a SecondBrain pack", pack.display()))?;
    Ok((conn, identity))
}

/// The repository identity a pack was exported from (after the format and schema checks).
pub fn pack_identity(pack: &Path) -> Result<String> {
    Ok(open_pack(pack)?.1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PackMode {
    Merge,
    Replace,
}

struct PackSource {
    id: i64,
    kind: String,
    title: String,
    origin: Option<String>,
    mime: Option<String>,
    bytes: i64,
    text_hash: String,
    para: String,
    tags: String,
    summary: String,
    task_id: Option<i64>,
    rev: i64,
    supersedes: Option<i64>,
    added_at: String,
    added_by: Option<String>,
}

/// Secrets and personal data anywhere in the pack, as `where: rule xN`.
fn pack_findings(conn: &Connection, files: &[(String, String)]) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for (path, content) in files {
        let hits = sensitive(content);
        if !hits.is_empty() {
            found.push(format!("{path}: {}", hits.join(", ")));
        }
    }
    let mut stmt = conn.prepare(
        "SELECT id, title || char(10) || summary || char(10) || coalesce(origin, '') FROM sources",
    )?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, text) = row?;
        let hits = sensitive(&text);
        if !hits.is_empty() {
            found.push(format!("source #{id} details: {}", hits.join(", ")));
        }
    }
    let mut stmt = conn.prepare("SELECT source_id, text FROM chunks")?;
    let mut by_source: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, text) = row?;
        by_source.entry(id).or_default().extend(sensitive(&text));
    }
    for (id, hits) in by_source.into_iter().filter(|(_, h)| !h.is_empty()) {
        found.push(format!("source #{id} text: {}", hits.join(", ")));
    }
    Ok(found)
}

/// Copies what `replace` is about to overwrite to `<home>/backups/<dossier>-<time>/`.
fn backup_dossier(home: &Home, d: &Dossier, had_database: bool) -> Result<PathBuf> {
    let name = d
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("the dossier folder has no name"))?;
    let dest = home.root.join("backups").join(format!(
        "{name}-{}-{}",
        crate::date::now_secs(),
        crate::store::unique_token()
    ));
    fs::create_dir_all(dest.join("tasks"))?;
    for name in ["repo.json", "context.md", "decisions.md", "rules.md"] {
        if d.dir.join(name).is_file() {
            fs::copy(d.dir.join(name), dest.join(name))?;
        }
    }
    for (path, _) in d.task_files()? {
        if let Some(name) = path.file_name() {
            fs::copy(&path, dest.join("tasks").join(name))?;
        }
    }
    if had_database {
        let conn = Connection::open_with_flags(db_path(d), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute(
            "VACUUM INTO ?1",
            params![dest.join("kb.db").to_string_lossy()],
        )?;
    }
    Ok(dest)
}

struct PackFileChange {
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
}

impl PackFileChange {
    fn plan(path: PathBuf, after: Option<String>, changes: &mut Vec<Self>) -> Result<()> {
        let before = read_optional(&path)?;
        if before != after {
            changes.push(Self {
                path,
                before,
                after,
            });
        }
        Ok(())
    }

    fn write(&self, text: Option<&str>) -> Result<()> {
        match text {
            Some(text) => crate::store::write_atomic(&self.path, text),
            None => fs::remove_file(&self.path)
                .with_context(|| format!("removing {}", self.path.display())),
        }
    }
}

/// The file a pack import writes before it touches dossier files: each file's previous text
/// and a token that the import's SQLite transaction also stores. If the process ends between
/// the file writes and the commit, the next dossier lock finishes the job: with the token in
/// kb.db the import is complete, without it the files go back to their previous text.
const IMPORT_JOURNAL: &str = "import-journal.json";
const IMPORT_MARKER: &str = "import_journal";

#[derive(serde::Serialize, serde::Deserialize)]
struct ImportJournal {
    token: String,
    files: Vec<JournalFile>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct JournalFile {
    /// Relative to the dossier folder.
    path: String,
    before: Option<String>,
}

pub(crate) fn import_journal_path(dir: &Path) -> PathBuf {
    dir.join(IMPORT_JOURNAL)
}

/// Writes the journal for `changes` and stores its token in `tx`. Returns the journal path,
/// or None when no dossier file changes.
fn begin_import_journal(
    dir: &Path,
    changes: &[PackFileChange],
    tx: &rusqlite::Transaction<'_>,
) -> Result<Option<PathBuf>> {
    if changes.is_empty() {
        return Ok(None);
    }
    let files = changes
        .iter()
        .map(|change| {
            let relative = change
                .path
                .strip_prefix(dir)
                .ok()
                .and_then(|p| p.to_str())
                .filter(|p| journal_path_ok(p))
                .ok_or_else(|| {
                    anyhow!("{} is outside the dossier folder", change.path.display())
                })?;
            Ok(JournalFile {
                path: relative.replace('\\', "/"),
                before: change.before.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let token = crate::store::unique_token();
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![IMPORT_MARKER, token],
    )?;
    let path = import_journal_path(dir);
    fs::create_dir_all(dir)?;
    crate::store::write_atomic(
        &path,
        &serde_json::to_string(&ImportJournal { token, files })?,
    )?;
    Ok(Some(path))
}

/// A journal path: relative, with plain components only.
fn journal_path_ok(path: &str) -> bool {
    let path = Path::new(path);
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Finishes a pack import that ended between its file writes and its commit, as described at
/// [`IMPORT_JOURNAL`]. Call it with the dossier lock held. Returns what it did, if anything.
pub(crate) fn recover_import(dir: &Path) -> Result<Option<String>> {
    let journal_file = import_journal_path(dir);
    let Some(text) = read_optional(&journal_file)? else {
        return Ok(None);
    };
    let journal: ImportJournal = serde_json::from_str(&text)
        .with_context(|| format!("reading the import journal {}", journal_file.display()))?;
    let database = dir.join("kb.db");
    let conn = if database.is_file() {
        let conn = Connection::open(&database)
            .with_context(|| format!("opening {}", database.display()))?;
        conn.busy_timeout(Duration::from_secs(10))?;
        Some(conn)
    } else {
        None
    };
    let marker: Option<String> = match &conn {
        Some(conn) => conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![IMPORT_MARKER],
                |r| r.get(0),
            )
            .optional()
            .or_else(|error| match error {
                // A kb.db without a meta table never stored a marker.
                rusqlite::Error::SqliteFailure(_, Some(ref m)) if m.contains("no such table") => {
                    Ok(None)
                }
                error => Err(error),
            })?,
        None => None,
    };
    let complete = marker.as_deref() == Some(journal.token.as_str());
    if !complete {
        for file in journal.files.iter().rev() {
            if !journal_path_ok(&file.path) {
                bail!(
                    "the import journal {} names an unexpected file '{}'; it was left in place",
                    journal_file.display(),
                    file.path
                );
            }
            let path = dir.join(&file.path);
            match &file.before {
                Some(text) => crate::store::write_atomic(&path, text)?,
                None => match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error).with_context(|| format!("removing {}", path.display()));
                    }
                },
            }
        }
    }
    fs::remove_file(&journal_file)
        .with_context(|| format!("removing {}", journal_file.display()))?;
    if let (Some(conn), Some(_)) = (&conn, &marker) {
        conn.execute("DELETE FROM meta WHERE key = ?1", params![IMPORT_MARKER])?;
    }
    let note = if complete {
        "an interrupted pack import had already committed; its journal was removed".into()
    } else {
        format!(
            "an interrupted pack import was rolled back; {} dossier file(s) restored",
            journal.files.len()
        )
    };
    // Standard error, so MCP output on standard output stays clean.
    eprintln!("sb: {note}");
    Ok(Some(note))
}

/// Ends the process at `name` when `SB_TEST_ABORT_AT` names it, so tests can interrupt an
/// operation the way a crash would. Debug builds only.
#[cfg(debug_assertions)]
fn abort_point(name: &str) {
    if std::env::var("SB_TEST_ABORT_AT").as_deref() == Ok(name) {
        std::process::exit(86);
    }
}

#[cfg(not(debug_assertions))]
fn abort_point(_: &str) {}

/// Keep SQLite uncommitted until the file changes succeed. Restore the files already changed
/// if a later file operation or the database commit fails. `journal` (from
/// [`begin_import_journal`]) is removed once the outcome is settled here.
fn apply_pack_files(
    changes: &[PackFileChange],
    tx: rusqlite::Transaction<'_>,
    journal: Option<&Path>,
) -> Result<()> {
    let mut applied = 0;
    let writes = changes.iter().try_for_each(|change| {
        change.write(change.after.as_deref())?;
        applied += 1;
        Ok(())
    });
    if writes.is_ok() {
        abort_point("pack-after-files");
    }
    let remove_journal = || {
        if let Some(journal) = journal {
            let _ = fs::remove_file(journal);
        }
    };
    let restore = |error: anyhow::Error| {
        let failures: Vec<String> = changes[..applied]
            .iter()
            .rev()
            .filter_map(|change| change.write(change.before.as_deref()).err())
            .map(|error| format!("{error:#}"))
            .collect();
        if failures.is_empty() {
            remove_journal();
            error
        } else {
            // The journal stays, so the next dossier lock tries the restore again.
            anyhow!(
                "{error:#}; could not restore previous dossier files: {}",
                failures.join(", ")
            )
        }
    };
    match writes {
        Ok(()) => {
            tx.commit().map_err(|error| restore(error.into()))?;
            abort_point("pack-after-commit");
            remove_journal();
            Ok(())
        }
        Err(error) => Err(restore(error)),
    }
}

fn task_path_key(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) {
        name.to_lowercase()
    } else {
        name.into_owned()
    }
}

/// Plan identity and display-number mappings before copying tasks, dependencies or sources.
fn plan_pack_tasks(
    d: &Dossier,
    pack_tasks: Vec<(PathBuf, Task)>,
    replace: bool,
    changes: &mut Vec<PackFileChange>,
    notes: &mut Vec<String>,
) -> Result<HashMap<u32, u32>> {
    // Checks that the local tasks carry stable keys (`sb doctor --fix` migrates older ones).
    d.tasks()?;
    let local = d.task_files()?;
    let mut paths: HashMap<_, _> = local
        .iter()
        .map(|(path, _)| (task_path_key(path), path))
        .collect();
    let mut final_tasks: Vec<_> = if replace {
        Vec::new()
    } else {
        local.iter().map(|(_, task)| task.clone()).collect()
    };
    let local_keys = crate::store::task_keys(&final_tasks)?;
    let mut pack_keys = HashMap::new();
    let mut pack_ids = HashSet::new();
    let mut pack_paths = HashSet::new();
    for (path, task) in &pack_tasks {
        if !pack_ids.insert(task.id) || !pack_paths.insert(task_path_key(path)) {
            bail!(
                "the pack has a duplicate task number or file at {}",
                path.display()
            );
        }
        if let Some(key) = &task.key
            && pack_keys.insert(key.clone(), task.id).is_some()
        {
            bail!("the pack has duplicate task identities");
        }
    }
    let mut local_ids: HashSet<_> = final_tasks.iter().map(|task| task.id).collect();
    if local_ids.len() != final_tasks.len() {
        bail!("local task numbers are ambiguous; review `sb doctor` before importing");
    }
    if !replace {
        local_ids.extend(d.archived_tasks()?.iter().map(|task| task.id));
    }
    let mut next = local_ids
        .union(&pack_ids)
        .copied()
        .max()
        .unwrap_or_default();
    let mut mapped = HashMap::new();
    let mut pending = Vec::new();
    let mut pending_paths = HashSet::new();
    let mut kept = 0;
    for (path, mut task) in pack_tasks {
        let original_id = task.id;
        if let Some(&id) = task.key.as_ref().and_then(|key| local_keys.get(key)) {
            mapped.insert(original_id, id);
            kept += 1;
            continue;
        }
        if local_ids.contains(&task.id) {
            next = next
                .checked_add(1)
                .ok_or_else(|| anyhow!("task ids exhausted"))?;
            task.id = next;
        }
        let target = if replace {
            paths.remove(&task_path_key(&path)).cloned().unwrap_or(path)
        } else if paths.contains_key(&task_path_key(&path)) {
            d.tasks_dir().join(format!(
                "{:04}-{}.md",
                task.id,
                crate::store::unique_token()
            ))
        } else {
            path
        };
        let target_key = task_path_key(&target);
        if (!replace && paths.contains_key(&target_key)) || !pending_paths.insert(target_key) {
            bail!("task filename {} is already in use", target.display());
        }
        mapped.insert(original_id, task.id);
        pending.push((target, task));
    }

    let added = pending.len();
    let removed = if replace { paths.len() } else { 0 };
    if replace {
        for (path, _) in &local {
            if paths.contains_key(&task_path_key(path)) {
                PackFileChange::plan(path.clone(), None, changes)?;
            }
        }
    }
    let mut id_keys: HashMap<u32, String> = final_tasks
        .iter()
        .chain(pending.iter().map(|(_, task)| task))
        .filter_map(|task| task.key.clone().map(|key| (task.id, key)))
        .collect();
    if !replace {
        id_keys.extend(
            d.archived_tasks()?
                .into_iter()
                .filter_map(|task| task.key.map(|key| (task.id, key))),
        );
    }
    for (path, mut task) in pending {
        let id = task.id;
        let mut blockers = Vec::new();
        if task.blocker_keys.is_empty() {
            for blocker in &task.blocked_by {
                match mapped.get(blocker) {
                    Some(&id) => blockers.push(id),
                    None if task.is_open() => {
                        bail!("imported task #{id} refers to missing pack task #{blocker}")
                    }
                    None => {}
                }
            }
        } else {
            for key in &task.blocker_keys {
                let blocker = local_keys
                    .get(key)
                    .copied()
                    .or_else(|| pack_keys.get(key).and_then(|id| mapped.get(id)).copied());
                match blocker {
                    Some(id) => blockers.push(id),
                    None if task.is_open() => {
                        bail!("imported task #{id} has a missing blocker key")
                    }
                    None => {}
                }
            }
        }
        if task.blocker_keys.is_empty() {
            task.blocker_keys = blockers
                .iter()
                .map(|blocker| {
                    id_keys
                        .get(blocker)
                        .cloned()
                        .ok_or_else(|| anyhow!("imported task #{id} has a blocker without a key"))
                })
                .collect::<Result<_>>()?;
        }
        task.blocked_by = blockers;
        PackFileChange::plan(path, Some(task.to_markdown()), changes)?;
        final_tasks.push(task);
    }
    let keys = crate::store::task_keys(&final_tasks)?;
    for task in &mut final_tasks {
        if !task.blocker_keys.is_empty()
            && let Some(ids) = crate::store::resolve_blocker_keys(task, &keys)
        {
            task.blocked_by = ids;
        }
    }
    crate::store::validate_graph(&final_tasks)?;
    notes.push(format!(
        "tasks: {added} {}, {kept} already present{}",
        if replace { "written" } else { "added" },
        if replace {
            format!(", {removed} removed")
        } else {
            String::new()
        },
    ));
    Ok(mapped)
}

fn plan_pack_notes(
    d: &Dossier,
    files: &[(String, String)],
    replace: bool,
    changes: &mut Vec<PackFileChange>,
    notes: &mut Vec<String>,
) -> Result<()> {
    for name in ["context.md", "decisions.md", "rules.md"] {
        let incoming = files
            .iter()
            .find(|(path, _)| path == name)
            .map(|(_, text)| text);
        if incoming.is_none() && !replace {
            continue;
        }
        let path = d.dir.join(name);
        let before = read_optional(&path)?;
        let local = before.as_deref().unwrap_or_default();
        let (after, note) = match incoming {
            Some(text) if replace => (Some(text.clone()), "replaced".to_owned()),
            None if before.is_some() => (None, "removed (not in the pack)".to_owned()),
            None => continue,
            Some(text) if name == "decisions.md" => {
                let have: HashSet<&str> = local.lines().collect();
                let new: Vec<_> = text
                    .lines()
                    .filter(|l| l.starts_with("- ") && !have.contains(l))
                    .collect();
                if new.is_empty() {
                    notes.push(format!("{name}: nothing new"));
                    continue;
                }
                let mut all = if local.trim().is_empty() {
                    "# Decisions\n\n".to_owned()
                } else {
                    local.to_owned()
                };
                if !all.ends_with('\n') {
                    all.push('\n');
                }
                for line in &new {
                    all.push_str(line);
                    all.push('\n');
                }
                (Some(all), format!("{} new line(s)", new.len()))
            }
            Some(text) if local.trim().is_empty() => {
                (Some(text.clone()), "taken from the pack".to_owned())
            }
            Some(_) => {
                notes.push(format!("{name}: kept the local text"));
                continue;
            }
        };
        notes.push(format!("{name}: {note}"));
        if before != after {
            changes.push(PackFileChange {
                path,
                before,
                after,
            });
        }
    }
    Ok(())
}

/// Brings a pack into the dossier `d`. `Merge` adds what is missing; `Replace` makes the dossier
/// equal to the pack after a backup. The pack is checked (format, schema, identity, secrets)
/// before anything is written; `dry_run` writes nothing.
pub fn import_pack(
    home: &Home,
    d: &Dossier,
    pack: &Path,
    mode: PackMode,
    dry_run: bool,
) -> Result<String> {
    let import = || import_pack_into(home, d, pack, mode, dry_run, false);
    if dry_run {
        import()
    } else {
        d.with_lock(import)
    }
}

pub fn import_new_pack(
    home: &Home,
    identity: &str,
    pack: &Path,
    mode: PackMode,
    dry_run: bool,
) -> Result<String> {
    let draft = home.draft_dossier(identity);
    if dry_run {
        let plan = import_pack_into(home, &draft, pack, mode, true, true)?;
        return Ok(format!(
            "Dry run: would create a dossier for {identity}\n{plan}"
        ));
    }
    draft.with_lock(|| match home.find(identity)? {
        Some(d) if d.dir == draft.dir => import_pack_into(home, &d, pack, mode, false, false),
        Some(d) => import_pack(home, &d, pack, mode, false),
        None => import_pack_into(home, &draft, pack, mode, false, true),
    })
}

/// A pack source's chunks as stored in the pack: `(ord, text, tokens)` in `ord` order.
fn pack_chunk_rows(src: &Connection, id: i64) -> Result<Vec<(i64, String, i64)>> {
    let mut stmt =
        src.prepare("SELECT ord, text, tokens FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
    let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn import_pack_into(
    home: &Home,
    d: &Dossier,
    pack: &Path,
    mode: PackMode,
    dry_run: bool,
    new_dossier: bool,
) -> Result<String> {
    let (src, identity) = open_pack(pack)?;
    if identity != d.meta.identity {
        bail!(
            "the pack belongs to {identity}, not to {}; pass --repo for that repository",
            d.meta.identity
        );
    }
    let replace = mode == PackMode::Replace;
    let mut files = Vec::new();
    {
        let mut stmt = src.prepare("SELECT path, content FROM dossier_files ORDER BY path")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (path, content) = row?;
            if !pack_path_ok(&path) {
                bail!("the pack carries an unexpected file '{path}'");
            }
            files.push((path, content));
        }
    }
    let mut pack_tasks = Vec::new();
    for (path, content) in &files {
        if path.starts_with("tasks/") {
            let path = d.dir.join(path);
            let mut task = Task::parse(content)
                .with_context(|| format!("task file {} in the pack", path.display()))?;
            // A pack from a build before stable task keys: give its tasks the keys that build
            // derived from their file names, so its own dependencies keep their meaning.
            task.key
                .get_or_insert_with(|| crate::legacy::task_key(&path));
            pack_tasks.push((path, task));
        }
    }
    let found = pack_findings(&src, &files)?;
    if !found.is_empty() {
        bail!(
            "the pack looks like it holds secrets or personal data and was not imported:\n- {}",
            found.join("\n- ")
        );
    }

    let mut changes = Vec::new();
    let mut notes = Vec::new();
    plan_pack_notes(d, &files, replace, &mut changes, &mut notes)?;
    let task_ids = plan_pack_tasks(d, pack_tasks, replace, &mut changes, &mut notes)?;
    if new_dossier {
        for (path, text) in d.meta_files()?.into_iter().rev() {
            PackFileChange::plan(path, Some(text), &mut changes)?;
        }
    }

    // Sources to bring in.
    let mut picks: Vec<PackSource> = Vec::new();
    {
        let mut stmt = src.prepare(
            "SELECT id, kind, title, origin, mime, bytes, text_hash, para, tags, summary, task_id,
                    rev, supersedes, added_at, added_by FROM sources ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PackSource {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                origin: r.get(3)?,
                mime: r.get(4)?,
                bytes: r.get(5)?,
                text_hash: r.get(6)?,
                para: r.get(7)?,
                tags: r.get(8)?,
                summary: r.get(9)?,
                task_id: r.get(10)?,
                rev: r.get(11)?,
                supersedes: r.get(12)?,
                added_at: r.get(13)?,
                added_by: r.get(14)?,
            })
        })?;
        for row in rows {
            picks.push(row?);
        }
    }
    // The hash the pack claims is not trusted: a damaged or crafted one could skip a different
    // local source as a duplicate, or later refuse unrelated text in `kb add`. It is derived
    // from the pack's own chunks before deduplication and storage.
    for s in &mut picks {
        let texts: Vec<String> = pack_chunk_rows(&src, s.id)?
            .into_iter()
            .map(|(_, text, _)| text)
            .collect();
        s.text_hash = chunks_hash(&texts);
    }
    let replaced: HashSet<i64> = picks.iter().filter_map(|s| s.supersedes).collect();
    let database = db_path(d);
    let had_database = database.try_exists()?;
    let mut conn = if !dry_run {
        connect(d, true)?
    } else if had_database {
        Some(Connection::open_with_flags(
            &database,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    } else {
        None
    };
    let tx;
    let view = if dry_run {
        tx = None;
        conn.as_ref()
    } else {
        tx = conn
            .as_mut()
            .map(|conn| conn.transaction_with_behavior(TransactionBehavior::Immediate))
            .transpose()?;
        tx.as_deref()
    };
    let existing: HashSet<String> = match view {
        Some(c) if !replace => {
            // A local source added with `kb add` is stored under the hash of its full text, so
            // its chunk-derived hash is compared too.
            let mut stmt = c.prepare("SELECT text_hash FROM sources")?;
            let mut known: HashSet<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            known.extend(stored_chunk_hashes(c)?);
            known
        }
        _ => HashSet::new(),
    };
    let total_picks = picks.len();
    if !replace {
        picks.retain(|s| !replaced.contains(&s.id) && !existing.contains(&s.text_hash));
    }
    for s in &picks {
        check_kind(&s.kind)?;
        check_para(&s.para)?;
        parse_tags(&tags_from(&s.tags))?;
    }
    let skipped_sources = if replace {
        0
    } else {
        total_picks - picks.len()
    };
    // A merged source whose origin is already here becomes the current revision and the local
    // one drops out of lists and searches. That is intended, but a pack could use it to hide a
    // local source, so each one is named in the report.
    let mut hidden_locals: Vec<(i64, String, String)> = Vec::new();
    if !replace && let Some(c) = view {
        let mut stmt = c.prepare(
            "SELECT id, title FROM sources WHERE origin = ?1
             ORDER BY rev DESC, id DESC LIMIT 1",
        )?;
        let mut seen = HashSet::new();
        for origin in picks.iter().filter_map(|s| s.origin.as_deref()) {
            if !seen.insert(origin) {
                continue;
            }
            let local: Option<(i64, String)> = stmt
                .query_row(params![origin], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((id, title)) = local {
                hidden_locals.push((id, one_line(&title), one_line(origin)));
            }
        }
    }

    let mut out = String::new();
    out.push_str(&format!(
        "{} {} from {}\n",
        if dry_run { "Dry run:" } else { "Imported" },
        d.meta.identity,
        pack.display()
    ));

    let backup = if replace && !dry_run && !new_dossier {
        Some(backup_dossier(home, d, had_database)?)
    } else {
        None
    };
    if let Some(tx) = tx {
        let pack_chunks = |id: i64| pack_chunk_rows(&src, id);
        if replace {
            tx.execute_batch("DELETE FROM chunks_fts; DELETE FROM chunks; DELETE FROM sources;")?;
        }
        for s in &picks {
            let task_id = s
                .task_id
                .and_then(|id| u32::try_from(id).ok())
                .and_then(|id| task_ids.get(&id).copied());
            let tags = tags_column(&parse_tags(&tags_from(&s.tags))?);
            // The pack has no originals, so its ids name no file. `AUTOINCREMENT` keeps the
            // sequence above every id used before the replace, so a later `kb add` never takes
            // the id (and the original's name) of a source that was removed here.
            let id = if replace {
                tx.execute(
                        "INSERT INTO sources (id, kind, title, origin, mime, bytes, text_hash, para,
                                              tags, summary, task_id, rev, supersedes, added_at, added_by)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                        params![
                            s.id, s.kind, s.title, s.origin, s.mime, s.bytes, s.text_hash, s.para,
                            tags, s.summary, task_id, s.rev, s.supersedes, s.added_at, s.added_by
                        ],
                    )?;
                s.id
            } else {
                // A source whose origin is already here becomes the next revision of the local
                // latest one, so each origin keeps a single current source.
                let previous: Option<(i64, i64)> = match &s.origin {
                    Some(origin) => tx
                        .query_row(
                            "SELECT id, rev FROM sources WHERE origin = ?1
                             ORDER BY rev DESC, id DESC LIMIT 1",
                            params![origin],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?,
                    None => None,
                };
                let rev = previous.map_or(1, |(_, rev)| rev + 1);
                tx.execute(
                        "INSERT INTO sources (kind, title, origin, mime, bytes, text_hash, para,
                                              tags, summary, task_id, rev, supersedes, added_at, added_by)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                        params![
                            s.kind, s.title, s.origin, s.mime, s.bytes, s.text_hash, s.para, tags,
                            s.summary, task_id, rev, previous.map(|(id, _)| id), s.added_at,
                            s.added_by
                        ],
                    )?;
                tx.last_insert_rowid()
            };
            // Order and token counts are derived here, not trusted from the pack: a damaged
            // pack with negative values would otherwise break budgets and chunk numbers.
            for (ord, (_, text, _)) in pack_chunks(s.id)?.into_iter().enumerate() {
                let ord = i64::try_from(ord)?;
                let cost = i64::try_from(tokens(&text))?;
                tx.execute(
                    "INSERT INTO chunks (source_id, ord, text, tokens) VALUES (?1, ?2, ?3, ?4)",
                    params![id, ord, text, cost],
                )?;
            }
            reindex(&tx, id)?;
        }
        let journal = begin_import_journal(&d.dir, &changes, &tx)?;
        apply_pack_files(&changes, tx, journal.as_deref())?;
    }
    out.push_str(&format!(
        "- sources: {} {}{}\n",
        picks.len(),
        if dry_run { "to import" } else { "imported" },
        if skipped_sources > 0 {
            format!(", {skipped_sources} already present or superseded")
        } else {
            String::new()
        }
    ));
    if !hidden_locals.is_empty() {
        out.push_str(&format!(
            "- local sources {} by a pack source with the same origin; an older revision is no longer listed or searched, `sb kb show <id>` still shows it and `sb kb compact` drops it:\n",
            if dry_run {
                "that would be replaced"
            } else {
                "replaced"
            }
        ));
        for (id, title, origin) in &hidden_locals {
            out.push_str(&format!("  - #{id} {title} ({origin})\n"));
        }
    }

    for note in notes {
        out.push_str(&format!("- {note}\n"));
    }
    if let Some(b) = backup {
        out.push_str(&format!(
            "Backup of the previous dossier: {}\n",
            b.display()
        ));
    }
    Ok(out)
}

/// One Markdown file per current source in `dir` (front matter, then the text).
pub fn export_md(d: &Dossier, dir: &Path) -> Result<String> {
    if dir.is_file() {
        bail!("{} is a file", dir.display());
    }
    if dir.is_dir() && fs::read_dir(dir)?.next().is_some() {
        bail!(
            "{} is not empty; choose an empty or new folder",
            dir.display()
        );
    }
    let sources = list(d, &Filter::default())?;
    let conn = connect(d, false)?;
    fs::create_dir_all(dir)?;
    let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    for s in &sources {
        let mut text = String::new();
        if let Some(conn) = &conn {
            let mut stmt =
                conn.prepare("SELECT text FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
            let parts: Vec<String> = stmt
                .query_map(params![s.id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            text = parts.join("\n\n");
        }
        let mut md = format!(
            "---\nid: {}\ntitle: {}\nkind: {}\n",
            s.id,
            q(&s.title),
            s.kind
        );
        if let Some(o) = &s.origin {
            md.push_str(&format!("origin: {}\n", q(o)));
        }
        md.push_str(&format!("para: {}\n", s.para));
        let tags: Vec<String> = s.tags.iter().map(|t| q(t)).collect();
        md.push_str(&format!("tags: [{}]\n", tags.join(", ")));
        if !s.summary.is_empty() {
            md.push_str(&format!("summary: {}\n", q(&s.summary)));
        }
        if let Some(t) = s.task_id {
            md.push_str(&format!("task: {t}\n"));
        }
        md.push_str(&format!(
            "rev: {}\nadded: {}\n---\n\n{}\n",
            s.rev, s.added_at, text
        ));
        let slug: String = safe_name(&s.title)
            .trim_matches('_')
            .chars()
            .take(50)
            .collect::<String>()
            .to_lowercase();
        let slug = if slug.is_empty() {
            "source".into()
        } else {
            slug
        };
        crate::store::write_atomic(&dir.join(format!("{:04}-{slug}.md", s.id)), &md)?;
    }
    Ok(format!(
        "Wrote {} source(s) as Markdown to {}\n",
        sources.len(),
        dir.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_duplicates_need_equal_text_not_only_an_equal_hash() {
        let mut seen = ExactSeen::default();
        let kept = "local chunk text".to_string();
        let hash = fnv64(&kept);
        seen.insert(hash, kept.clone());
        assert!(seen.contains(hash, &kept), "identical text is a duplicate");
        assert!(
            !seen.contains(hash, "crafted text with a colliding hash"),
            "a different text under the same hash is kept"
        );
        assert!(!seen.contains(fnv64("other"), "other"));
        seen.insert(hash, "crafted text with a colliding hash".into());
        assert!(seen.contains(hash, "crafted text with a colliding hash"));
        assert!(seen.contains(hash, &kept));
    }

    #[test]
    fn a_schema_change_that_breaks_a_reference_is_rolled_back() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE sources (id INTEGER PRIMARY KEY);
             CREATE TABLE chunks (id INTEGER PRIMARY KEY,
                                  source_id INTEGER NOT NULL REFERENCES sources(id));
             INSERT INTO sources VALUES (1), (2);
             INSERT INTO chunks VALUES (10, 1), (20, 2), (30, 9);",
        )
        .unwrap();
        let before = foreign_key_violations(&conn).unwrap();
        assert_eq!(before.len(), 1, "chunk 30 was already an orphan");
        check_no_new_foreign_key_violations(&conn, &before).unwrap();

        let tx = conn.transaction().unwrap();
        tx.execute("DELETE FROM sources WHERE id = 2", []).unwrap();
        let error = check_no_new_foreign_key_violations(&tx, &before)
            .unwrap_err()
            .to_string();
        assert!(error.contains("1 foreign key"), "{error}");
        assert!(error.contains("chunks row 20 -> sources"), "{error}");
        assert!(!error.contains("row 30"), "{error}");
        drop(tx);
        let sources: i64 = conn
            .query_row("SELECT count(*) FROM sources", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sources, 2, "the failed change was rolled back");
    }

    #[test]
    fn pack_file_failure_restores_written_files_and_rolls_back_sqlite() {
        let dir = crate::temp::folder("kb", "pack");
        let existing = dir.join("context.md");
        let new = dir.join("rules.md");
        let failed = dir.join("decisions.md");
        fs::write(&existing, "previous context").unwrap();
        let mut changes = Vec::new();
        PackFileChange::plan(existing.clone(), Some("new context".into()), &mut changes).unwrap();
        PackFileChange::plan(new.clone(), Some("new rules".into()), &mut changes).unwrap();

        // The destination is replaced after planning, so applying its removal fails.
        changes.push(PackFileChange {
            path: failed.clone(),
            before: Some("previous decisions".into()),
            after: None,
        });
        fs::create_dir(&failed).unwrap();

        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute("CREATE TABLE sources (id INTEGER)", [])
            .unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO sources VALUES (1)", []).unwrap();
        assert!(apply_pack_files(&changes, tx, None).is_err());
        assert_eq!(fs::read_to_string(&existing).unwrap(), "previous context");
        assert!(!new.exists());
        let count: i64 = conn
            .query_row("SELECT count(*) FROM sources", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        fs::remove_dir(failed).unwrap();
        fs::remove_file(existing).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn pack_paths_are_limited_to_dossier_files() {
        assert!(pack_path_ok("context.md") && pack_path_ok("tasks/0001-x.md"));
        for bad in [
            "paths.json",
            "../x.md",
            "tasks/../x.md",
            "tasks/a/b.md",
            "tasks/.md.md",
            "kb.db",
            "tasks/x.txt",
        ] {
            assert!(!pack_path_ok(bad), "{bad}");
        }
    }

    #[test]
    fn chunks_follow_headings_and_stay_within_the_limit() {
        let text = "# One\n\nfirst paragraph\n\n## Two\n\nsecond paragraph\n";
        assert_eq!(chunk_text(text).len(), 1, "small sections share a chunk");
        let long = format!("# Big\n\n{}\n", "word ".repeat(2000));
        let chunks = chunk_text(&long);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS));
        let one_line = "x".repeat(CHUNK_CHARS * 2 + 5);
        assert!(
            chunk_text(&one_line)
                .iter()
                .all(|c| c.chars().count() <= CHUNK_CHARS)
        );
        assert!(chunk_text("   \n").is_empty());
    }

    #[test]
    fn tags_are_normalized_and_validated() {
        assert_eq!(
            parse_tags(&["Invoice, 2026".into(), "invoice".into()]).unwrap(),
            ["invoice", "2026"]
        );
        assert!(parse_tags(&["bad tag!".into()]).is_err());
        assert_eq!(
            tags_from(&tags_column(&["a".into(), "b".into()])),
            ["a", "b"]
        );
    }

    #[test]
    fn para_and_kind_are_checked() {
        assert_eq!(check_para(" Archive ").unwrap(), "archive");
        assert!(check_para("inbox").is_err());
        assert!(check_kind("pdf").is_err());
    }

    fn words(prefix: &str, n: usize) -> String {
        (0..n)
            .map(|i| format!("{prefix}{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn simhash_tells_near_duplicates_from_other_text() {
        let base = words("delta", 150);
        let near = format!("{} extra", words("delta", 149));
        let (a, b) = (simhash(&base).unwrap(), simhash(&near).unwrap());
        assert!(
            (a ^ b).count_ones() <= NEAR_DISTANCE,
            "{}",
            (a ^ b).count_ones()
        );
        let other = simhash(&words("omega", 150)).unwrap();
        assert!((a ^ other).count_ones() > NEAR_DISTANCE);
        assert!(simhash("too short to compare").is_none());
    }

    #[test]
    fn blobs_and_repeated_lines_are_found() {
        let blob = "QUJD".repeat(40);
        assert_eq!(strip_blobs(&blob), (String::new(), 1));
        let (line, n) = strip_blobs(&format!("![x](data:image/png;base64,{blob}) end"));
        assert_eq!(
            (line.as_str(), n),
            ("![x](data:image/png;base64,[blob removed]) end", 1)
        );
        assert_eq!(strip_blobs("plain words"), ("plain words".to_string(), 0));
        assert!(repeatable("Acme Corp - Page footer"));
        assert!(!repeatable("- a list item here"));
    }

    #[test]
    fn original_names_are_made_safe() {
        assert_eq!(
            safe_name("../my report (final).pdf"),
            "_my_report__final_.pdf"
        );
        assert_eq!(safe_name("..."), "original");
    }
}
