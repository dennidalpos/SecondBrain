//! Sources: documents, notes and extracts kept per repository in `<dossier>/kb.db`.
//!
//! The caller (an agent in a desktop app, or a person) supplies the extracted text; sb never
//! parses a document. The text is cut into chunks and indexed with SQLite FTS5 and BM25. An
//! original file may be copied once into a separate folder that is for the user only: after
//! the copy sb never opens it again, and it is never searched, exported or synchronized.
//! Sources are organized with PARA (project, area, resource, archive).

mod compact;
mod database;
mod journal;
mod originals;
mod pack;
mod text;

use crate::store::{Dossier, Home};
use crate::task::one_line;
use anyhow::{Context as _, Result, anyhow, bail};
pub use compact::{Compaction, compact};
use database::connect;
pub use database::{check, db_path};
pub(crate) use journal::{import_journal_path, recover_import};
use originals::keep_original;
pub use originals::originals_dir;
pub use pack::{PackMode, export_md, export_pack, import_new_pack, import_pack, pack_identity};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use std::fs;
use std::path::Path;
pub use text::chunk_text;
pub(crate) use text::text_hash;
use text::{chunks_hash, refuse_sensitive};

/// Largest extracted text accepted for one source.
pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const PARAS: &[&str] = &["project", "area", "resource", "archive"];
pub const KINDS: &[&str] = &["file", "web", "note", "chat", "connector", "media"];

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
    pub updated_by: Option<String>,
    pub chunks: i64,
    pub tokens: i64,
}

const SELECT: &str = "SELECT s.id, s.kind, s.title, s.origin, s.original_name, s.original_rel,
    s.bytes, s.para, s.tags, s.summary, s.task_id, s.rev, s.supersedes, s.added_at, s.added_by,
    s.updated_by,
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
        updated_by: r.get(15)?,
        chunks: r.get(16)?,
        tokens: r.get(17)?,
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
            ("by", &one_line(new.by.unwrap_or_default())),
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
            // Text that a later revision replaced can come back: nothing lists or finds it now.
            &format!(
                "SELECT s.id FROM sources s WHERE s.text_hash IN (?1, ?2) AND {CURRENT}
                 ORDER BY s.id LIMIT 1"
            ),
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
            new.by.and_then(crate::actor::normalize),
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
        "- Kind: {} · added {}{}{} · {} chunks, ~{} tokens\n",
        src.kind,
        src.added_at,
        src.added_by
            .as_deref()
            .map(|b| format!(" by {b}"))
            .unwrap_or_default(),
        src.updated_by
            .as_deref()
            .map(|u| format!(" · updated by {u}"))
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
    let hits = search(d, query, para, limit)?;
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
    pub by: Option<String>,
    pub allow_sensitive: bool,
}

/// Changes the organization of a source; the text and the original stay as they are.
pub fn update(d: &Dossier, id: i64, change: &Update) -> Result<Source> {
    if !change.allow_sensitive {
        let line = |value: &Option<String>| value.as_deref().map(one_line).unwrap_or_default();
        refuse_sensitive(&[
            ("title", &line(&change.title)),
            ("summary", &line(&change.summary)),
            ("by", &line(&change.by)),
        ])?;
    }
    let updated_by = change.by.as_deref().and_then(crate::actor::normalize);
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
        "UPDATE sources SET title = ?2, para = ?3, summary = ?4, tags = ?5, task_id = ?6,
                            updated_by = coalesce(?7, updated_by) WHERE id = ?1",
        params![
            id,
            title,
            para,
            summary,
            tags_column(&tags),
            task,
            updated_by
        ],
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
        // An error here is not an empty list, which would call every original an orphan.
        let known: Vec<String> = match connect(d, false)? {
            Some(conn) => conn
                .prepare("SELECT original_rel FROM sources WHERE original_rel IS NOT NULL")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            None => Vec::new(),
        };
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

/// Titles and summaries of the sources, earlier revisions included, for `sb check` to keep out of
/// repositories.
/// Sources that cannot be read are an error: without them the check would pass unseen text.
pub fn needles(d: &Dossier) -> Result<Vec<String>> {
    let sources = titles_and_summaries(d).with_context(|| {
        format!(
            "cannot read the sources of {}, so their titles and summaries cannot be checked; run `sb doctor`",
            d.meta.identity
        )
    })?;
    Ok(sources
        .into_iter()
        .flat_map(|(title, summary)| [title, summary])
        .map(|t| t.trim().to_lowercase())
        .filter(|t| t.chars().count() >= 12)
        .collect())
}

fn titles_and_summaries(d: &Dossier) -> Result<Vec<(String, String)>> {
    let Some(conn) = connect(d, false)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare("SELECT title, summary FROM sources")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
