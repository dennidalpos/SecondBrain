//! The `kb.db` file of a dossier: its schema and how it is opened.

use super::text::TEXT_HASH_LEN;
use crate::store::{Dossier, Outdated};
use anyhow::{Context as _, Result, bail};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const SCHEMA_VERSION: i64 = 1;

pub fn db_path(d: &Dossier) -> PathBuf {
    d.dir.join("kb.db")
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
             added_by TEXT,
             updated_by TEXT";

/// Refuses a database with the first `sources` schema, whose ids SQLite may give out again, or
/// with the short text hashes written before 2.0.1. It only reads, so the file stays as it is.
fn refuse_outdated(conn: &Connection, file: &Path) -> Result<()> {
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'sources'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(sql) = sql else {
        return Ok(());
    };
    let outdated = !sql.to_ascii_uppercase().contains("AUTOINCREMENT")
        || conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sources WHERE length(text_hash) <> ?1)",
            params![TEXT_HASH_LEN],
            |r| r.get(0),
        )?;
    if outdated {
        return Err(Outdated::new(format!("{} has an old format", file.display())).into());
    }
    Ok(())
}

/// Refuses a database whose schema is newer than this build knows, before anything is written.
fn refuse_newer(conn: &Connection, file: &Path) -> Result<()> {
    let known: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |r| r.get(0),
    )?;
    if !known {
        return Ok(());
    }
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if version.is_some_and(|version| version.parse().unwrap_or(0) > SCHEMA_VERSION) {
        bail!("{} was written by a newer SecondBrain", file.display());
    }
    Ok(())
}

pub(super) fn connect(d: &Dossier, create: bool) -> Result<Option<Connection>> {
    let file = db_path(d);
    if !create && !file.exists() {
        return Ok(None);
    }
    let mut flags = OpenFlags::default();
    // `sb forget` may delete the file after the check above: do not put an empty one back.
    flags.set(OpenFlags::SQLITE_OPEN_CREATE, create);
    let conn = Connection::open_with_flags(&file, flags)
        .with_context(|| format!("opening {}", file.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    refuse_newer(&conn, &file)?;
    refuse_outdated(&conn, &file)?;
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
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    ensure_source_columns(&conn)?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
        params![SCHEMA_VERSION.to_string()],
    )?;
    Ok(Some(conn))
}

/// The signature columns introduced after the initial `sources` schema that are not there yet.
fn missing_source_columns(conn: &Connection) -> Result<Vec<&'static str>> {
    let mut stmt = conn.prepare("PRAGMA table_info(sources)")?;
    let cols: std::collections::HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(["added_by", "updated_by"]
        .into_iter()
        .filter(|name| !cols.contains(*name))
        .collect())
}

/// Adds the missing signature columns. Another process can add them at the same time, so they
/// are looked up again once this one holds the write lock.
fn ensure_source_columns(conn: &Connection) -> Result<()> {
    if missing_source_columns(conn)?.is_empty() {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for name in missing_source_columns(&tx)? {
        tx.execute(&format!("ALTER TABLE sources ADD COLUMN {name} TEXT"), [])?;
    }
    tx.commit()?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    /// Set once the second connection waits for the lock of the first.
    static WAITING: AtomicBool = AtomicBool::new(false);

    fn wait_for_lock(attempt: i32) -> bool {
        WAITING.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(10));
        attempt < 1000
    }

    #[test]
    fn two_processes_can_add_the_signature_columns_at_the_same_time() {
        let file = crate::temp::folder("kb", "columns").join("kb.db");
        let first = Connection::open(&file).unwrap();
        first
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE sources (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT);
                 BEGIN IMMEDIATE;
                 ALTER TABLE sources ADD COLUMN added_by TEXT;
                 ALTER TABLE sources ADD COLUMN updated_by TEXT;",
            )
            .unwrap();
        let other = std::thread::spawn(move || {
            let mut second = Connection::open(&file).unwrap();
            second.busy_handler(Some(wait_for_lock)).unwrap();
            ensure_source_columns(&second).unwrap();
            missing_source_columns(&second).unwrap()
        });
        let started = Instant::now();
        while !WAITING.load(Ordering::SeqCst) {
            assert!(
                !other.is_finished() && started.elapsed() < Duration::from_secs(30),
                "the second connection did not wait for the first"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        first.execute_batch("COMMIT").unwrap();
        assert!(other.join().unwrap().is_empty());
    }
}
