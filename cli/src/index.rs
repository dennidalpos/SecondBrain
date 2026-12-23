//! A rebuildable search index: SQLite FTS5 with BM25 ranking, in `<data folder>/index.db`.
//!
//! The Markdown files stay the source of truth. Each dossier is indexed as one line per context
//! line, per decision and per task, and re-indexed when the text it holds changes. Deleting
//! `index.db` loses nothing: the next search rebuilds it. No model, no network.
//!
//! `<data folder>/.lock` guards the index between processes. Searches share it; removing the
//! index and forgetting a dossier take it alone, so a search that read a dossier before its
//! deletion cannot write the text into the next index.

use crate::store::{Dossier, Home};
use anyhow::{Context as _, Result, anyhow};
use rusqlite::{Connection, params};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a command waits for the index lock before it gives up.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(10);

pub fn path(home: &Home) -> PathBuf {
    home.root.join("index.db")
}

fn lock_path(home: &Home) -> PathBuf {
    home.root.join(".lock")
}

/// The index lock could not be taken: the index itself is not at fault.
#[derive(Debug)]
struct NotLocked {
    path: PathBuf,
    /// None when another process held the lock for the whole wait.
    error: Option<std::io::Error>,
}

impl std::fmt::Display for NotLocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path.display();
        match &self.error {
            None => write!(
                f,
                "another sb process is using the search index (lock file {path}); try again when it has finished"
            ),
            Some(error) => write!(f, "the search index cannot be locked with {path}: {error}"),
        }
    }
}

impl std::error::Error for NotLocked {}

/// True when `error` is about the index lock, not about the index.
pub(crate) fn is_not_locked(error: &anyhow::Error) -> bool {
    error.downcast_ref::<NotLocked>().is_some()
}

/// The index lock, released when dropped. The OS also releases it when the process ends.
/// A second handle in the same process waits like any other: never ask for it while holding it.
#[must_use]
pub(crate) struct Lock {
    _file: fs::File,
}

/// Lets other searches go on, but keeps out `lock_exclusive`.
pub(crate) fn lock_shared(home: &Home, wait: Duration) -> Result<Lock> {
    lock(&lock_path(home), fs::File::try_lock_shared, wait)
}

/// Keeps out searches, checks and resets of the index.
pub(crate) fn lock_exclusive(home: &Home, wait: Duration) -> Result<Lock> {
    lock(&lock_path(home), fs::File::try_lock, wait)
}

fn lock(
    path: &Path,
    attempt: fn(&fs::File) -> std::result::Result<(), fs::TryLockError>,
    wait: Duration,
) -> Result<Lock> {
    let not_locked = |error| NotLocked {
        path: path.to_path_buf(),
        error,
    };
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| not_locked(Some(error)))?;
    let started = Instant::now();
    loop {
        match attempt(&file) {
            Ok(()) => return Ok(Lock { _file: file }),
            Err(fs::TryLockError::WouldBlock) if started.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(fs::TryLockError::WouldBlock) => return Err(not_locked(None).into()),
            Err(fs::TryLockError::Error(error)) => return Err(not_locked(Some(error)).into()),
        }
    }
}

fn open(home: &Home) -> Result<Connection> {
    let file = path(home);
    let conn = Connection::open(&file).with_context(|| format!("opening {}", file.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS sigs (repo TEXT PRIMARY KEY, sig TEXT NOT NULL);
         CREATE VIRTUAL TABLE IF NOT EXISTS docs USING fts5(
             repo UNINDEXED, display UNINDEXED, text,
             tokenize = 'unicode61 remove_diacritics 2'
         );",
    )?;
    Ok(conn)
}

/// What a dossier contributes: (line shown for a hit, text that is searched).
fn lines(d: &Dossier) -> Result<Vec<(String, String)>> {
    let id = &d.meta.identity;
    let mut out = Vec::new();
    for line in d.context()?.lines().filter(|l| !l.trim().is_empty()) {
        out.push((format!("{id} context: {}", line.trim()), line.to_string()));
    }
    for line in d.decisions()? {
        out.push((
            format!("{id} decision {}", line.trim_start_matches("- ")),
            line,
        ));
    }
    for line in d.archived_decisions()? {
        out.push((
            format!("{id} decision (archived) {}", line.trim_start_matches("- ")),
            line,
        ));
    }
    for t in d.tasks()? {
        out.push((
            format!("{id} {}", t.summary()),
            format!("{}\n{}", t.title, t.body),
        ));
    }
    for t in d.archived_tasks()? {
        out.push((
            format!("{id} {} (archived)", t.summary()),
            format!("{}\n{}", t.title, t.body),
        ));
    }
    Ok(out)
}

/// FNV-1a over everything indexed for one dossier.
fn signature(lines: &[(String, String)]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (display, text) in lines {
        for b in display.bytes().chain([0]).chain(text.bytes()).chain([1]) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{h:016x}:{}", lines.len())
}

fn refresh(conn: &mut Connection, d: &Dossier) -> Result<()> {
    let repo = d.meta.identity.clone();
    let lines = lines(d)?;
    let sig = signature(&lines);
    let current: Option<String> = conn
        .query_row("SELECT sig FROM sigs WHERE repo = ?1", params![repo], |r| {
            r.get(0)
        })
        .ok();
    if current.as_deref() == Some(sig.as_str()) {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM docs WHERE repo = ?1", params![repo])?;
    {
        let mut insert =
            tx.prepare("INSERT INTO docs (repo, display, text) VALUES (?1, ?2, ?3)")?;
        for (display, text) in &lines {
            insert.execute(params![repo, display, text])?;
        }
    }
    tx.execute(
        "INSERT INTO sigs (repo, sig) VALUES (?1, ?2)
         ON CONFLICT(repo) DO UPDATE SET sig = excluded.sig",
        params![repo, sig],
    )?;
    tx.commit()?;
    Ok(())
}

/// Words of the query, quoted so FTS5 syntax in the text cannot break the match.
pub(crate) fn terms(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{}\"*", w.to_lowercase()))
        .collect()
}

fn run_match(conn: &Connection, expr: &str, repos: &[String]) -> Result<Vec<String>> {
    let scope = serde_json::to_string(repos)?;
    let mut stmt = conn.prepare(
        "SELECT display FROM docs
         WHERE docs MATCH ?1 AND repo IN (SELECT value FROM json_each(?2))
         ORDER BY bm25(docs) LIMIT 500",
    )?;
    let rows = stmt.query_map(params![expr, scope], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
}

/// Ranked hits for `query` in the given dossiers: every word must match (prefixes count);
/// when nothing does, any word is enough. A dossier deleted since it was loaded is left out.
pub fn search(home: &Home, dossiers: &[Dossier], query: &str) -> Result<Vec<String>> {
    search_within(home, dossiers, query, LOCK_WAIT)
}

pub(crate) fn search_within(
    home: &Home,
    dossiers: &[Dossier],
    query: &str,
    wait: Duration,
) -> Result<Vec<String>> {
    let words = terms(query);
    if words.is_empty() {
        return Err(anyhow!("the search text is empty"));
    }
    let lock = lock_shared(home, wait)?;
    search_locked(home, dossiers, &words, &lock)
}

/// The part of a search that reads the dossiers and writes the index: it needs the lock until
/// its connection is closed.
fn search_locked(
    home: &Home,
    dossiers: &[Dossier],
    words: &[String],
    _held: &Lock,
) -> Result<Vec<String>> {
    let mut conn = open(home)?;
    let mut repos = Vec::new();
    for d in dossiers.iter().filter(|d| d.is_stored()) {
        refresh(&mut conn, d)?;
        repos.push(d.meta.identity.clone());
    }
    let mut hits = run_match(&conn, &words.join(" AND "), &repos)?;
    if hits.is_empty() && words.len() > 1 {
        hits = run_match(&conn, &words.join(" OR "), &repos)?;
    }
    Ok(hits)
}

/// Checks the index opens and answers, and returns the identities it holds text of; used by
/// `sb doctor`. Without an index it creates nothing, not even the lock file.
pub fn check(home: &Home) -> Result<Vec<String>> {
    if !path(home).exists() {
        return Ok(Vec::new());
    }
    let lock = lock_shared(home, LOCK_WAIT)?;
    check_locked(home, &lock)
}

fn check_locked(home: &Home, _held: &Lock) -> Result<Vec<String>> {
    // It may have been removed during the wait.
    if !path(home).exists() {
        return Ok(Vec::new());
    }
    let conn = open(home)?;
    let state: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if state != "ok" {
        return Err(anyhow!("integrity check: {state}"));
    }
    let mut stmt = conn.prepare("SELECT repo FROM sigs UNION SELECT repo FROM docs")?;
    let repos = stmt.query_map([], |r| r.get(0))?;
    Ok(repos.collect::<rusqlite::Result<Vec<String>>>()?)
}

/// Removes the index and its WAL files; the next search rebuilds it.
pub fn reset(home: &Home) -> Result<()> {
    reset_within(home, LOCK_WAIT)
}

pub(crate) fn reset_within(home: &Home, wait: Duration) -> Result<()> {
    let lock = lock_exclusive(home, wait)?;
    reset_locked(home, &lock)
}

/// `reset` for a caller that already holds the exclusive lock.
pub(crate) fn reset_locked(home: &Home, _held: &Lock) -> Result<()> {
    let base = path(home);
    for suffix in ["", "-wal", "-shm"] {
        let mut p = base.as_os_str().to_owned();
        p.push(suffix);
        let p = PathBuf::from(p);
        if p.exists() {
            fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops;

    const GONE: &str = "example.invalid/team/gone";
    const KEPT: &str = "example.invalid/team/kept";
    const NOW: Duration = Duration::ZERO;

    /// A data folder with two dossiers, each with a word of its own in its context.
    fn home(name: &str) -> Home {
        let root = std::env::temp_dir().join(format!(
            "sb-index-{name}-{}-{}",
            std::process::id(),
            crate::store::unique_token()
        ));
        fs::create_dir_all(&root).unwrap();
        let home = Home { root };
        home.init().unwrap();
        for (identity, word) in [(GONE, "zanzibarquokka"), (KEPT, "platypuslantern")] {
            let (dossier, _) = home.find_or_create(identity).unwrap();
            dossier
                .set_context(&format!("sharedword {word}\n"))
                .unwrap();
        }
        home
    }

    fn index_holds(home: &Home, word: &str) -> bool {
        ["index.db", "index.db-wal", "index.db-shm"]
            .iter()
            .filter_map(|file| fs::read(home.root.join(file)).ok())
            .any(|bytes| bytes.windows(word.len()).any(|w| w == word.as_bytes()))
    }

    #[test]
    fn searches_share_the_lock_and_a_reset_waits_for_them() {
        let home = home("shared");
        let first = lock_shared(&home, NOW).unwrap();
        let second = lock_shared(&home, NOW).unwrap();
        let hits = search_within(&home, &home.dossiers().unwrap(), "sharedword", NOW).unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");

        let error = reset_within(&home, NOW).unwrap_err();
        assert!(is_not_locked(&error), "{error:#}");
        assert!(
            error
                .to_string()
                .contains(&lock_path(&home).display().to_string()),
            "{error:#}"
        );
        assert!(path(&home).is_file());

        drop((first, second));
        reset(&home).unwrap();
        assert!(!path(&home).exists());
        fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn forget_changes_nothing_while_a_search_holds_the_lock() {
        let home = home("forget-busy");
        search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
        let held = lock_shared(&home, NOW).unwrap();

        // A dry run needs no lock.
        let dry = ops::forget_within(&home, GONE, &home.root, true, NOW).unwrap();
        assert!(dry.contains("Would delete"), "{dry}");

        let error = ops::forget_within(&home, GONE, &home.root, false, NOW).unwrap_err();
        assert!(is_not_locked(&error), "{error:#}");
        assert!(format!("{error:#}").contains("nothing was deleted"));
        assert!(!home.root.join("backups").exists());
        let dossier = home.find(GONE).unwrap().unwrap();
        assert!(dossier.context().unwrap().contains("zanzibarquokka"));
        assert!(index_holds(&home, "zanzibarquokka"));

        drop(held);
        let out = ops::forget(&home, GONE, &home.root, false).unwrap();
        assert!(out.contains("search index was removed"), "{out}");
        assert!(home.find(GONE).unwrap().is_none());
        fs::remove_dir_all(&home.root).unwrap();
    }

    /// A file held open on Windows, a folder without write permission elsewhere.
    #[test]
    fn a_forget_that_fails_halfway_still_removes_the_index() {
        let home = home("forget-half");
        search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
        let dossier = home.find(GONE).unwrap().unwrap();
        let stuck = dossier.dir.join("stuck");
        fs::create_dir(&stuck).unwrap();
        fs::write(stuck.join("file.txt"), "x").unwrap();
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 1;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(stuck.join("file.txt"))
                .unwrap()
        };
        #[cfg(unix)]
        let mode = |mode| {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&stuck, fs::Permissions::from_mode(mode)).unwrap();
        };
        #[cfg(unix)]
        mode(0o555);

        let error = ops::forget(&home, GONE, &home.root, false).unwrap_err();
        assert!(format!("{error:#}").contains("a copy is in"), "{error:#}");
        assert!(stuck.join("file.txt").is_file());
        assert!(!index_holds(&home, "zanzibarquokka"));
        assert!(!path(&home).exists());

        #[cfg(windows)]
        drop(held);
        #[cfg(unix)]
        mode(0o755);
        fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn a_lock_file_that_cannot_be_opened_is_not_a_damaged_index() {
        let home = home("lock-folder");
        let loaded = home.dossiers().unwrap();
        search(&home, &loaded, "sharedword").unwrap();
        fs::remove_file(lock_path(&home)).unwrap();
        fs::create_dir(lock_path(&home)).unwrap();
        assert!(is_not_locked(&check(&home).unwrap_err()));
        let out = ops::search(&home, &loaded, "sharedword").unwrap();
        assert!(out.contains(KEPT), "{out}");
        assert!(ops::forget(&home, GONE, &home.root, false).is_err());
        assert!(home.find(GONE).unwrap().is_some());
        assert!(path(&home).is_file());
        fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn a_dossier_forgotten_after_it_was_loaded_is_not_indexed_again() {
        let home = home("forgotten");
        let loaded = home.dossiers().unwrap();
        assert_eq!(loaded.len(), 2);
        search(&home, &loaded, "sharedword").unwrap();
        assert!(index_holds(&home, "zanzibarquokka"));
        ops::forget(&home, GONE, &home.root, false).unwrap();

        let out = ops::search(&home, &loaded, "sharedword").unwrap();
        assert!(out.contains(KEPT) && !out.contains(GONE), "{out}");
        // The index answered, not the plain text search.
        assert!(index_holds(&home, "platypuslantern"));
        assert!(!index_holds(&home, "zanzibarquokka"));
        assert_eq!(check(&home).unwrap(), [KEPT]);

        // The plain text search leaves it out as well.
        let out = ops::search_text(&loaded, "sharedword").unwrap();
        assert!(out.contains(KEPT) && !out.contains(GONE), "{out}");
        fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn a_dossier_left_in_an_old_index_gives_no_hits_once_it_is_deleted() {
        let home = home("old-index");
        let loaded = home.dossiers().unwrap();
        search(&home, &loaded, "sharedword").unwrap();
        // As an earlier build did it: the dossier goes, the index stays.
        fs::remove_dir_all(&loaded[0].dir).unwrap();
        assert!(index_holds(&home, "zanzibarquokka"));
        assert!(search(&home, &loaded, "zanzibarquokka").unwrap().is_empty());
        assert_eq!(search(&home, &loaded, "sharedword").unwrap().len(), 1);
        fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn a_busy_index_is_searched_as_plain_text_and_kept() {
        let home = home("busy");
        let loaded = home.dossiers().unwrap();
        search(&home, &loaded, "sharedword").unwrap();
        let before = fs::read(path(&home)).unwrap();
        // Text the index does not have yet shows which search answered.
        loaded[1].set_context("sharedword freshmarmot\n").unwrap();

        let held = lock_exclusive(&home, LOCK_WAIT).unwrap();
        let error = search_within(&home, &loaded, "sharedword", NOW).unwrap_err();
        assert!(is_not_locked(&error), "{error:#}");
        let out = ops::search_within(&home, &loaded, "freshmarmot", NOW).unwrap();
        assert!(out.contains(KEPT), "{out}");
        assert_eq!(fs::read(path(&home)).unwrap(), before);
        assert!(!index_holds(&home, "freshmarmot"));

        drop(held);
        ops::search(&home, &loaded, "freshmarmot").unwrap();
        assert!(index_holds(&home, "freshmarmot"));
        fs::remove_dir_all(&home.root).unwrap();
    }

    #[test]
    fn the_lock_file_does_not_make_a_new_data_folder_look_customized() {
        let root = std::env::temp_dir().join(format!(
            "sb-index-adopt-{}-{}",
            std::process::id(),
            crate::store::unique_token()
        ));
        fs::create_dir_all(&root).unwrap();
        let home = Home { root };
        home.init().unwrap();
        search(&home, &[], "anything").unwrap();
        assert!(lock_path(&home).is_file());
        assert!(home.can_adopt_remote().unwrap());
        fs::remove_dir_all(&home.root).unwrap();
    }
}
