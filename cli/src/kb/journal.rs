//! The file changes of a pack import, and the journal that finishes or undoes one that was
//! interrupted.

use crate::store::read_optional;
use anyhow::{Context as _, Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) struct PackFileChange {
    pub(super) path: PathBuf,
    pub(super) before: Option<String>,
    pub(super) after: Option<String>,
}

impl PackFileChange {
    pub(super) fn plan(
        path: PathBuf,
        after: Option<String>,
        changes: &mut Vec<Self>,
    ) -> Result<()> {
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
pub(super) fn begin_import_journal(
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
    crate::style::eprint(&format!("sb: {note}\n"));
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
pub(super) fn apply_pack_files(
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
