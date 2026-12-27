//! A rebuildable search index: SQLite FTS5 with BM25 ranking, in `<data folder>/index.db`.
//!
//! The Markdown files stay the source of truth. Each dossier is indexed as one line per context
//! line, per decision and per task, and re-indexed when the text it holds changes. Deleting
//! `index.db` loses nothing: the next search rebuilds it. No model, no network.
//!
//! `<data folder>/.lock` guards the index between processes. Searches share it; removing the
//! index, forgetting a dossier and giving it another identity take it alone, so a search that
//! read a dossier before the change cannot write the old text into the next index.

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

/// What follows `index.db` in the names of its files: the database, then SQLite's WAL files.
const SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];

fn file(home: &Home, suffix: &str) -> PathBuf {
    let mut p = path(home).into_os_string();
    p.push(suffix);
    PathBuf::from(p)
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

/// True when another process held the index lock for the whole wait.
pub(crate) fn is_busy(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<NotLocked>()
        .is_some_and(|e| e.error.is_none())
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
                #[cfg(test)]
                crate::store::blocked::met();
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
    for f in d.findings()? {
        out.push((
            format!("{id} {}", crate::findings::summary(&f)),
            format!("{}\n{}", f.title, f.body),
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

/// The names of the WAL files left without their `index.db`, for example because another program
/// held them open during a reset; used by `sb doctor`. It opens no database, which would create
/// one, and without such files it creates nothing, not even the lock file.
pub(crate) fn leftovers(home: &Home) -> Result<Vec<String>> {
    leftovers_with(home, || lock_shared(home, LOCK_WAIT))
}

/// `leftovers` with the step that takes the shared lock between its two looks.
fn leftovers_with(home: &Home, lock: impl FnOnce() -> Result<Lock>) -> Result<Vec<String>> {
    if path(home).exists() || wal_files(home).is_empty() {
        return Ok(Vec::new());
    }
    // A reset removes index.db before the others: wait for it to finish, then look again.
    let _lock = lock()?;
    // A search creates index.db before the others, so look for it last.
    let left = wal_files(home);
    Ok(if path(home).exists() {
        Vec::new()
    } else {
        left
    })
}

/// The names of the WAL files that exist.
fn wal_files(home: &Home) -> Vec<String> {
    SUFFIXES[1..]
        .iter()
        .map(|suffix| file(home, suffix))
        .filter(|p| p.exists())
        .filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .collect()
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
    for suffix in SUFFIXES {
        let p = file(home, suffix);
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
    use crate::store::blocked;

    const GONE: &str = "example.invalid/team/gone";
    const KEPT: &str = "example.invalid/team/kept";
    /// Only while a test holds the lock, or before anyone took it alone. On Unix a program that
    /// another test starts can keep a lock for a moment after its release, until it runs.
    const NOW: Duration = Duration::ZERO;
    const BUSY: &str =
        "The search index could not be used because another sb process is using it, ";
    const UNUSABLE: &str = "The search index could not be used, so ";

    /// A data folder with two dossiers, each with a word of its own in its context.
    fn home(name: &str) -> Home {
        let root = crate::temp::folder("index", name);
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

    fn add_source(home: &Home, d: &Dossier, text: &str) {
        let new = crate::kb::NewSource {
            title: "Notes",
            text,
            kind: None,
            origin: None,
            original: None,
            para: None,
            tags: Vec::new(),
            summary: None,
            task: None,
            by: None,
            allow_sensitive: false,
        };
        crate::kb::add(home, d, new).unwrap();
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
    }

    #[cfg(windows)]
    #[test]
    fn a_forget_waits_for_a_knowledge_base_in_use() {
        let home = home("forget-kb-open");
        let dossier = home.find(GONE).unwrap().unwrap();
        add_source(&home, &dossier, "zanzibarquokka");
        // A connection that has read, as a search has, holds kb.db and its mapped -shm file.
        let held = rusqlite::Connection::open(crate::kb::db_path(&dossier)).unwrap();
        let sources: i64 = held
            .query_row("SELECT count(*) FROM sources", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sources, 1);
        assert!(dossier.dir.join("kb.db-shm").is_file());
        // Released only once the deletion has failed on it; the forget gives up by itself.
        blocked::then(move || drop(held));

        ops::forget(&home, GONE, &home.root, false).unwrap();
        assert!(
            !blocked::pending(),
            "the forget never met the open database"
        );

        assert!(!dossier.dir.exists());
        let backups: Vec<_> = fs::read_dir(home.root.join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        assert!(backups[0].join("kb.db").is_file());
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
    }

    /// A Git repository without a remote inside the data folder: its folder and local identity.
    fn checkout(home: &Home, name: &str) -> (PathBuf, String) {
        let folder = home.root.join("checkouts").join(name);
        fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "-q"]);
        let (_, identity) = ops::checkout(&folder).unwrap();
        assert!(identity.starts_with("local/"), "{identity}");
        (folder, identity)
    }

    fn git(folder: &Path, args: &[&str]) {
        let mut command = crate::git::command();
        command.arg("-C").arg(folder).args(args);
        assert!(command.status().unwrap().success());
    }

    /// Every file below `dir` with its content.
    fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(files(&path));
            } else {
                out.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
        out
    }

    #[test]
    fn a_relink_to_another_identity_removes_the_index() {
        let home = home("relink");
        let (folder, local) = checkout(&home, "proj");
        let relinked = |from: &str, to: &str| {
            search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
            assert!(check(&home).unwrap().iter().any(|id| id == from));
            let out = ops::relink(&home, from, &folder).unwrap();
            assert!(out.contains(&format!("Relinked {to}")), "{out}");
            assert!(out.contains("search index was removed"), "{out}");
            assert!(check(&home).unwrap().is_empty());

            let hits = search(&home, &home.dossiers().unwrap(), "zanzibarquokka").unwrap();
            assert!(hits.len() == 1 && hits[0].starts_with(to), "{hits:?}");
            let indexed = check(&home).unwrap();
            assert!(!indexed.iter().any(|id| id == from), "{indexed:?}");
        };
        // The remote is gone, then it is back.
        relinked(GONE, &local);
        let url = format!("https://{GONE}.git");
        git(&folder, &["remote", "add", "origin", &url]);
        relinked(&local, GONE);

        // Without an index there is nothing to say about it.
        reset(&home).unwrap();
        git(&folder, &["remote", "remove", "origin"]);
        let out = ops::relink(&home, GONE, &folder).unwrap();
        assert!(!out.contains("search index"), "{out}");
    }

    #[test]
    fn a_relink_to_another_identity_changes_nothing_while_a_search_holds_the_lock() {
        let home = home("relink-busy");
        let (folder, local) = checkout(&home, "proj");
        // An empty dossier that records the folder: a relink takes the folder from it.
        let (mut other, _) = home.find_or_create("local/other@0123456789abcdef").unwrap();
        let (root, _) = ops::checkout(&folder).unwrap();
        other.add_path(&root);
        other.save_meta().unwrap();
        search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
        let before = files(&home.repos_dir());

        let held = lock_shared(&home, NOW).unwrap();
        let error = ops::relink_within(&home, GONE, &folder, NOW, || ()).unwrap_err();
        assert!(is_not_locked(&error), "{error:#}");
        assert!(format!("{error:#}").contains("nothing was changed"));
        assert_eq!(files(&home.repos_dir()), before);
        assert!(index_holds(&home, "zanzibarquokka"));

        drop(held);
        ops::relink(&home, GONE, &folder).unwrap();
        assert!(home.find(&local).unwrap().unwrap().has_path(&root));
        assert!(!Dossier::load(&other.dir).unwrap().has_path(&root));
    }

    #[test]
    fn a_relink_that_keeps_the_identity_leaves_a_busy_index_alone() {
        let home = home("relink-same");
        let (folder, local) = checkout(&home, "proj");
        home.find_or_create(&local).unwrap();
        search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
        let moved = home.root.join("checkouts").join("moved");
        fs::rename(&folder, &moved).unwrap();

        let held = lock_shared(&home, NOW).unwrap();
        let out = ops::relink_within(&home, &local, &moved, NOW, || ()).unwrap();
        assert!(out.contains(&format!("Relinked {local}")), "{out}");
        assert!(!out.contains("search index"), "{out}");
        assert!(index_holds(&home, "zanzibarquokka"));
        drop(held);
    }

    #[test]
    fn a_relink_that_waited_for_the_lock_keeps_what_changed_meanwhile() {
        let home = home("relink-wait");
        let (folder, local) = checkout(&home, "proj");
        let added = home.root.join("checkouts").join("added");
        fs::create_dir(&added).unwrap();
        let added = added.to_string_lossy().into_owned();

        let held = lock_shared(&home, NOW).unwrap();
        // The dossier changes and the lock is released only once the relink waits for it.
        let other = Home {
            root: home.root.clone(),
        };
        let path = added.clone();
        blocked::then(move || {
            let mut dossier = other.find(GONE).unwrap().unwrap();
            dossier.add_path(&path);
            dossier.save_meta().unwrap();
            drop(held);
        });
        ops::relink(&home, GONE, &folder).unwrap();
        assert!(!blocked::pending(), "the relink never waited for the lock");
        assert!(home.find(&local).unwrap().unwrap().has_path(&added));
    }

    #[test]
    fn a_relink_removes_the_index_only_once_the_dossier_was_renamed() {
        let home = home("relink-half");
        let (folder, local) = checkout(&home, "proj");
        search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
        // Refused before the renaming: another dossier that holds work records the folder.
        let (mut other, _) = home.find_or_create("local/other@0123456789abcdef").unwrap();
        other.set_context("Work\n").unwrap();
        other.add_path(&ops::checkout(&folder).unwrap().0);
        other.save_meta().unwrap();
        let error = ops::relink(&home, GONE, &folder).unwrap_err();
        assert!(format!("{error:#}").contains("holds work"), "{error:#}");
        assert!(index_holds(&home, "zanzibarquokka"));
        fs::remove_dir_all(&other.dir).unwrap();

        // A folder in place of the dossier's lock file: the step after the renaming fails.
        let lock = home.find(GONE).unwrap().unwrap().tasks_dir().join(".lock");
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        let error = ops::relink(&home, GONE, &folder).unwrap_err();
        assert!(format!("{error:#}").contains("dossier lock"), "{error:#}");
        assert!(home.find(&local).unwrap().is_some());
        assert!(!path(&home).exists());
    }

    #[test]
    fn a_relink_says_when_the_old_folder_came_back() {
        const NOTE: &str = "Another program wrote to the old dossier folder";
        let home = home("relink-returned");
        let (folder, local) = checkout(&home, "proj");
        let url = format!("https://{GONE}.git");

        // Nothing came back, in either direction.
        let out = ops::relink(&home, GONE, &folder).unwrap();
        assert!(!out.contains(NOTE), "{out}");
        git(&folder, &["remote", "add", "origin", &url]);
        let out = ops::relink(&home, &local, &folder).unwrap();
        assert!(!out.contains(NOTE), "{out}");
        git(&folder, &["remote", "remove", "origin"]);

        // A client that loaded the dossier before the renaming adds a task after it.
        let stale = home.find(GONE).unwrap().unwrap();
        let write = || {
            stale.add_task("Stray task", "", None, false).unwrap();
        };
        let out = ops::relink_within(&home, GONE, &folder, NOW, write).unwrap();
        assert!(out.contains(&format!("Relinked {local}")), "{out}");
        let note = out.lines().last().unwrap();
        assert!(note.starts_with(NOTE), "{out}");
        assert!(note.contains(&stale.dir.display().to_string()), "{out}");
        assert!(note.contains(&local), "{out}");
        assert!(!out.contains("Stray task"), "{out}");
        let stray = stale.tasks().unwrap();
        assert!(stray.len() == 1 && stray[0].title == "Stray task");

        let relinked = home.find(&local).unwrap().unwrap();
        assert_ne!(relinked.dir, stale.dir);
        assert!(relinked.has_path(&ops::checkout(&folder).unwrap().0));
        assert_eq!(relinked.context().unwrap(), "sharedword zanzibarquokka\n");
        assert!(relinked.tasks().unwrap().is_empty());

        // The same when a step after the renaming fails, here on a folder in place of the lock file.
        fs::remove_dir_all(&stale.dir).unwrap();
        git(&folder, &["remote", "add", "origin", &url]);
        let lock = relinked.tasks_dir().join(".lock");
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        let write = || {
            relinked.add_task("Stray task", "", None, false).unwrap();
        };
        let error = ops::relink_within(&home, &local, &folder, NOW, write).unwrap_err();
        let error = format!("{error:#}");
        assert!(error.starts_with(NOTE), "{error}");
        assert!(
            error.contains(&relinked.dir.display().to_string()),
            "{error}"
        );
        assert!(error.contains(GONE), "{error}");
        assert!(error.contains("opening dossier lock"), "{error}");
        assert_eq!(relinked.tasks().unwrap().len(), 1);
    }

    /// Windows does not remove a file that another program holds open.
    #[cfg(windows)]
    #[test]
    fn a_relink_that_cannot_remove_the_index_says_what_to_do() {
        use std::os::windows::fs::OpenOptionsExt;
        let home = home("relink-stuck");
        let (folder, local) = checkout(&home, "proj");
        search(&home, &home.dossiers().unwrap(), "sharedword").unwrap();
        const FILE_SHARE_READ: u32 = 1;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path(&home))
            .unwrap();
        let out = ops::relink(&home, GONE, &folder).unwrap();
        assert!(out.contains(&format!("Relinked {local}")), "{out}");
        assert!(out.contains("sb doctor --fix"), "{out}");
        assert!(!out.contains("index was removed"), "{out}");
        drop(held);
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
        assert!(out.starts_with(UNUSABLE), "{out}");
        assert!(out.contains(KEPT), "{out}");
        assert!(ops::forget(&home, GONE, &home.root, false).is_err());
        assert!(home.find(GONE).unwrap().is_some());
        assert!(path(&home).is_file());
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
    }

    #[test]
    fn a_search_without_the_index_says_so_and_finds_the_sources() {
        let home = home("notice");
        let loaded = home.dossiers().unwrap();
        let kept = loaded.iter().find(|d| d.meta.identity == KEPT).unwrap();
        add_source(&home, kept, "The sharedword of the source.");
        let ask = |query: &str| ops::search_within(&home, &loaded, query, NOW).unwrap();
        let expected = |out: &str, notice: &str| {
            let lines: Vec<_> = out.lines().collect();
            assert_eq!(lines.len(), 4, "{out}");
            assert!(lines[0].starts_with(notice), "{out}");
            assert!(lines[1..3].iter().all(|l| l.contains(" context: ")));
            assert!(lines[3].starts_with(&format!("{KEPT} src#1 ")), "{out}");
        };
        let normal = ask("sharedword");
        assert_eq!(normal.lines().count(), 3, "{normal}");
        assert!(!normal.contains("search index"), "{normal}");
        assert_eq!(ask("absentword"), "Nothing found for 'absentword'.\n");

        let held = lock_exclusive(&home, LOCK_WAIT).unwrap();
        let out = ask("sharedword");
        expected(&out, BUSY);
        assert!(out.lines().next().unwrap().ends_with("Try again later."));
        let out = ask("absentword");
        assert!(out.starts_with(BUSY), "{out}");
        assert!(out.ends_with("\nNothing found for 'absentword'.\n"));

        // The notice is no hit: it neither counts nor is cut.
        let many = "sharedword\n".repeat(60);
        kept.set_context(&many).unwrap();
        let out = ask("sharedword");
        assert!(out.starts_with(BUSY), "{out}");
        assert_eq!(out.lines().count(), 52, "{out}");
        assert!(out.contains("... 12 more results"), "{out}");
        kept.set_context("sharedword\n").unwrap();
        drop(held);

        // A folder in place of the index can be neither opened nor removed as a file.
        reset(&home).unwrap();
        fs::create_dir(path(&home)).unwrap();
        let out = ops::search(&home, &loaded, "sharedword").unwrap();
        expected(&out, UNUSABLE);
        assert!(out.lines().next().unwrap().contains("`sb doctor`"));
        assert!(!out.contains(&home.root.display().to_string()), "{out}");
    }

    #[test]
    fn a_search_without_the_index_leaves_out_the_sources_of_a_deleted_dossier() {
        let home = home("notice-deleted");
        let loaded = home.dossiers().unwrap();
        for d in &loaded {
            add_source(&home, d, "The sharedword of the source.");
        }
        let gone = loaded.iter().find(|d| d.meta.identity == GONE).unwrap();
        let held = lock_exclusive(&home, LOCK_WAIT).unwrap();

        // Halfway through the deletion: the sources are still there.
        fs::remove_file(gone.dir.join("repo.json")).unwrap();
        let out = ops::search_within(&home, &loaded, "sharedword", NOW).unwrap();
        assert!(out.contains(&format!("{KEPT} src#1 ")), "{out}");
        assert!(!out.contains(GONE), "{out}");

        fs::remove_dir_all(&gone.dir).unwrap();
        let out = ops::search_within(&home, &loaded, "sharedword", NOW).unwrap();
        assert!(!out.contains(GONE), "{out}");
        assert!(!gone.dir.exists());
        drop(held);
    }

    #[test]
    fn a_query_of_punctuation_does_not_blame_the_index() {
        let home = home("punctuation");
        let loaded = home.dossiers().unwrap();
        loaded[0].set_context("one -> two\n").unwrap();
        search(&home, &loaded, "one").unwrap();
        let out = ops::search_within(&home, &loaded, "->", NOW).unwrap();
        assert_eq!(
            out,
            format!("{} context: one -> two\n", loaded[0].meta.identity)
        );
        assert!(path(&home).is_file());
    }

    const WAL_FILES: [&str; 2] = ["index.db-wal", "index.db-shm"];

    /// A data folder with WAL files left without their index.db.
    fn home_with_leftovers(name: &str) -> Home {
        let home = home(name);
        for file in WAL_FILES {
            fs::write(home.root.join(file), "x").unwrap();
        }
        assert!(!path(&home).exists());
        home
    }

    /// What `leftovers` reports when another holder of the lock makes `change` between its first
    /// look and the moment it gets the lock.
    fn leftovers_after(home: &Home, change: impl FnOnce(&Lock)) -> Vec<String> {
        let mut looked = false;
        let left = leftovers_with(home, || {
            looked = true;
            let held = lock_exclusive(home, LOCK_WAIT)?;
            change(&held);
            drop(held);
            lock_shared(home, LOCK_WAIT)
        });
        assert!(looked, "it did not take the lock");
        left.unwrap()
    }

    #[test]
    fn leftovers_say_when_the_lock_is_busy() {
        let home = home_with_leftovers("leftovers-busy");
        let held = lock_exclusive(&home, LOCK_WAIT).unwrap();
        let error = leftovers_with(&home, || lock_shared(&home, NOW)).unwrap_err();
        assert!(is_busy(&error), "{error:#}");
        drop(held);
    }

    /// The control for the two tests below: the wait alone does not empty the result.
    #[test]
    fn leftovers_that_stay_during_the_wait_are_reported() {
        let home = home_with_leftovers("leftovers-stay");
        assert_eq!(leftovers_after(&home, |_| ()), WAL_FILES);
    }

    #[test]
    fn leftovers_removed_during_the_wait_are_not_reported() {
        let home = home_with_leftovers("leftovers-removed");
        let left = leftovers_after(&home, |held| reset_locked(&home, held).unwrap());
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn leftovers_are_not_reported_when_the_index_came_back_during_the_wait() {
        let home = home_with_leftovers("leftovers-back");
        let left = leftovers_after(&home, |_| fs::write(path(&home), "").unwrap());
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(wal_files(&home), WAL_FILES);
    }

    #[test]
    fn the_lock_file_does_not_make_a_new_data_folder_look_customized() {
        let root = crate::temp::folder("index", "adopt");
        let home = Home { root };
        home.init().unwrap();
        search(&home, &[], "anything").unwrap();
        assert!(lock_path(&home).is_file());
        assert!(home.can_adopt_remote().unwrap());
    }
}
