//! Sources and portable import/export: ids that are never reused, originals that are never
//! overwritten, packs without original names, search ranking, pack merges and imports.

use clap::Parser;
use rusqlite::{Connection, params};
use secondbrain::cli::{Cli, run};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "sb-kbaudit-{name}-{}-{nanos}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}

fn git_repo(remote: &str) -> PathBuf {
    let p = temp("repo");
    for args in [
        &["init", "-q"][..],
        &["remote", "add", "origin", remote][..],
    ] {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&p)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    p
}

fn sb(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let mut argv = vec!["sb", "--home", home.to_str().unwrap()];
    argv.extend_from_slice(args);
    run(Cli::try_parse_from(argv).unwrap(), cwd).unwrap()
}

fn sb_err(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let mut argv = vec!["sb", "--home", home.to_str().unwrap()];
    argv.extend_from_slice(args);
    format!(
        "{:#}",
        run(Cli::try_parse_from(argv).unwrap(), cwd).unwrap_err()
    )
}

/// Joins pieces so scanners do not match a sample secret in this file.
fn j(parts: &[&str]) -> String {
    parts.concat()
}

fn setup(name: &str) -> (PathBuf, PathBuf) {
    let home = temp(&format!("{name}-home"));
    let repo = git_repo(&format!("https://example.invalid/audit/{name}.git"));
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    (home, repo)
}

fn dossier(home: &Path) -> PathBuf {
    fs::read_dir(home.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}

fn add_text(home: &Path, repo: &Path, title: &str, text: &str, extra: &[&str]) -> String {
    let file = temp("text").join("extract.md");
    fs::write(&file, text).unwrap();
    let mut args = vec!["kb", "add", title, "--text-file", file.to_str().unwrap()];
    args.extend_from_slice(extra);
    sb(home, repo, &args)
}

#[test]
fn legacy_text_hashes_are_rehashed_with_sha256_and_still_deduplicate() {
    let (home, repo) = setup("sha256");
    let text = "Synthetic design note about the release cadence.";
    add_text(&home, &repo, "Design note", text, &[]);
    let db = dossier(&home).join("kb.db");
    let hash = |conn: &Connection| -> String {
        conn.query_row("SELECT text_hash FROM sources WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    {
        let conn = Connection::open(&db).unwrap();
        let stored = hash(&conn);
        assert_eq!(stored.len(), 64, "{stored}");
        assert!(stored.bytes().all(|b| b.is_ascii_hexdigit()), "{stored}");
        // Put back the 16-digit FNV-64 form a build before 2.0.1 stored.
        conn.execute(
            "UPDATE sources SET text_hash = '0123456789abcdef' WHERE id = 1",
            [],
        )
        .unwrap();
    }

    // Opening the database rehashes the legacy value from the stored chunks.
    sb(&home, &repo, &["kb", "list"]);
    let migrated = hash(&Connection::open(&db).unwrap());
    assert_eq!(migrated.len(), 64, "{migrated}");
    assert_ne!(migrated, "0123456789abcdef");

    // The same text is still recognised, and different text is not blocked.
    let copy = temp("dup").join("copy.md");
    fs::write(&copy, text).unwrap();
    let dup = sb_err(
        &home,
        &repo,
        &["kb", "add", "Copy", "--text-file", copy.to_str().unwrap()],
    );
    assert!(dup.contains("already stored as source #1"), "{dup}");
    let other = add_text(&home, &repo, "Other", "A different synthetic note.", &[]);
    assert!(!other.contains("already stored"), "{other}");
}

#[test]
fn an_old_sources_table_is_migrated_and_ids_are_never_reused() {
    let (home, repo) = setup("migrate");
    let db = dossier(&home).join("kb.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('schema_version', '1');
             CREATE TABLE sources (
                 id INTEGER PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, origin TEXT,
                 original_name TEXT, original_rel TEXT, mime TEXT,
                 bytes INTEGER NOT NULL DEFAULT 0, text_hash TEXT NOT NULL, para TEXT NOT NULL,
                 tags TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '', task_id INTEGER,
                 rev INTEGER NOT NULL DEFAULT 1, supersedes INTEGER, added_at TEXT NOT NULL,
                 added_by TEXT
             );
             CREATE TABLE chunks (
                 id INTEGER PRIMARY KEY,
                 source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
                 ord INTEGER NOT NULL, text TEXT NOT NULL, tokens INTEGER NOT NULL
             );
             CREATE INDEX chunks_by_source ON chunks(source_id, ord);
             CREATE VIRTUAL TABLE chunks_fts USING fts5(
                 text, title, tags, tokenize = 'unicode61 remove_diacritics 2'
             );",
        )
        .unwrap();
        for (id, title, origin, rev, supersedes) in [
            (1, "First note", None, 1, None),
            (2, "Old plan", Some("plan"), 1, None),
            (5, "New plan", Some("plan"), 2, Some(2)),
        ] {
            conn.execute(
                "INSERT INTO sources (id, kind, title, origin, text_hash, para, tags, rev,
                                      supersedes, added_at)
                 VALUES (?1, 'note', ?2, ?3, ?4, 'resource', ',old,', ?5, ?6, '2026-01-01')",
                params![id, title, origin, format!("hash{id}"), rev, supersedes],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO chunks (id, source_id, ord, text, tokens) VALUES (?1, ?1, 0, ?2, 3)",
                params![id, format!("migrationword text of source {id}")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO chunks_fts (rowid, text, title, tags) VALUES (?1, ?2, ?3, ',old,')",
                params![id, format!("migrationword text of source {id}"), title],
            )
            .unwrap();
        }
    }

    // Opening the database migrates it; a second open finds nothing to do.
    let listing = sb(&home, &repo, &["kb", "list"]);
    assert!(
        listing.contains("#1 ") && listing.contains("#5 ") && !listing.contains("#2 "),
        "{listing}"
    );
    sb(&home, &repo, &["kb", "list"]);
    let found = sb(&home, &repo, &["kb", "search", "migrationword"]);
    assert!(
        found.contains("src#1") && found.contains("src#5"),
        "{found}"
    );
    {
        let conn = Connection::open(&db).unwrap();
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'sources'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sql.contains("AUTOINCREMENT"), "{sql}");
        let counts: (i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM sources), (SELECT count(*) FROM chunks)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (3, 3), "no row lost, no chunk cascaded away");
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'sources_migrating'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }

    let added = add_text(&home, &repo, "Fresh", "A fresh note about llamas.", &[]);
    assert!(added.contains("source #6"), "{added}");
    sb(&home, &repo, &["kb", "rm", "6"]);
    let again = add_text(&home, &repo, "Fresher", "Another note about alpacas.", &[]);
    assert!(
        again.contains("source #7"),
        "a removed id is not given out again: {again}"
    );
}

#[test]
fn the_sources_migration_checks_foreign_keys_and_keeps_older_orphans() {
    let (home, repo) = setup("migrate-fk");
    let db = dossier(&home).join("kb.db");
    {
        let conn = Connection::open(&db).unwrap();
        // Older builds did not always enforce foreign keys, so such a database can hold orphans.
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('schema_version', '1');
             CREATE TABLE sources (
                 id INTEGER PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, origin TEXT,
                 original_name TEXT, original_rel TEXT, mime TEXT,
                 bytes INTEGER NOT NULL DEFAULT 0, text_hash TEXT NOT NULL, para TEXT NOT NULL,
                 tags TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '', task_id INTEGER,
                 rev INTEGER NOT NULL DEFAULT 1, supersedes INTEGER, added_at TEXT NOT NULL,
                 added_by TEXT
             );
             CREATE TABLE chunks (
                 id INTEGER PRIMARY KEY,
                 source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
                 ord INTEGER NOT NULL, text TEXT NOT NULL, tokens INTEGER NOT NULL
             );
             CREATE INDEX chunks_by_source ON chunks(source_id, ord);
             CREATE VIRTUAL TABLE chunks_fts USING fts5(
                 text, title, tags, tokenize = 'unicode61 remove_diacritics 2'
             );
             INSERT INTO sources (id, kind, title, text_hash, para, added_at)
                 VALUES (1, 'note', 'Kept', 'hash1', 'resource', '2026-01-01');
             INSERT INTO chunks VALUES (1, 1, 0, 'kept text', 2);
             INSERT INTO chunks VALUES (2, 4, 0, 'orphan from an older version', 4);",
        )
        .unwrap();
    }

    // The chunk of a source that no longer exists was there before: it does not block the
    // upgrade, and the check finds no new broken reference.
    let listing = sb(&home, &repo, &["kb", "list"]);
    assert!(listing.contains("#1 "), "{listing}");
    let conn = Connection::open(&db).unwrap();
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'sources'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(sql.contains("AUTOINCREMENT"), "{sql}");
    let orphans: Vec<(String, i64, String)> = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(orphans, vec![("chunks".into(), 2, "sources".into())]);
    let seq: i64 = conn
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'sources'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seq, 4, "the orphan's source id is not given out again");
}

#[test]
fn an_existing_original_is_never_overwritten() {
    let (home, repo) = setup("originals");
    let files = temp("originals-files");
    let original = files.join("contract.pdf");
    fs::write(&original, b"new bytes").unwrap();
    let kept = home
        .join("originals")
        .join(dossier(&home).file_name().unwrap());
    fs::create_dir_all(&kept).unwrap();
    // A file under the name the next source would take, left by an earlier source.
    fs::write(kept.join("1-contract.pdf"), b"precious").unwrap();
    let out = add_text(
        &home,
        &repo,
        "Contract",
        "The renewal is due in March.",
        &["--original", original.to_str().unwrap()],
    );
    assert!(out.contains("source #1"), "{out}");
    assert_eq!(fs::read(kept.join("1-contract.pdf")).unwrap(), b"precious");
    assert_eq!(
        fs::read(kept.join("1-1-contract.pdf")).unwrap(),
        b"new bytes"
    );
    let names: Vec<String> = fs::read_dir(&kept)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "no temporary file is left: {names:?}");
}

#[test]
fn a_pack_holds_no_original_name_in_any_page() {
    let (home, repo) = setup("packbytes");
    let files = temp("packbytes-files");
    let name = "quarterly-supplier-agreement-signed-copy.pdf";
    let original = files.join(name);
    fs::write(&original, [0xff_u8, 0x00]).unwrap();
    add_text(
        &home,
        &repo,
        "Agreement",
        "The agreement renews every quarter.",
        &["--original", original.to_str().unwrap()],
    );
    let pack = files.join("out.sbkb");
    sb(
        &home,
        &repo,
        &[
            "export",
            "--format",
            "sqlite",
            "--out",
            pack.to_str().unwrap(),
        ],
    );
    let bytes = fs::read(&pack).unwrap();
    let needle = name.as_bytes();
    assert!(
        !bytes.windows(needle.len()).any(|w| w == needle),
        "the original name is not in the pack file"
    );
    let stem = b"quarterly-supplier";
    assert!(!bytes.windows(stem.len()).any(|w| w == stem));
}

#[test]
fn search_filters_groups_and_picks_one_chunk_per_source_before_the_limit() {
    let (home, repo) = setup("search");
    add_text(
        &home,
        &repo,
        "Zoo area note",
        "The keepers feed the zebraword at noon, then clean the enclosure and log the visit.",
        &["--para", "area"],
    );
    let mut big = String::new();
    for i in 0..350 {
        big.push_str(&format!("# Part {i}\n\n{}\n\n", "zebraword ".repeat(90)));
    }
    let out = add_text(&home, &repo, "Zebra encyclopedia", &big, &[]);
    assert!(out.contains("350 chunks"), "{out}");

    let in_area = sb(
        &home,
        &repo,
        &["kb", "search", "zebraword", "--para", "area"],
    );
    assert!(in_area.contains("src#1"), "{in_area}");
    assert!(!in_area.contains("src#2"), "{in_area}");
    let all = sb(&home, &repo, &["kb", "search", "zebraword"]);
    assert!(all.contains("src#1") && all.contains("src#2"), "{all}");
    assert_eq!(all.matches("src#2").count(), 1, "one hit per source: {all}");
    let one = sb(&home, &repo, &["kb", "search", "zebraword", "--limit", "1"]);
    assert_eq!(one.matches("src#").count(), 1, "{one}");
}

#[test]
fn a_merged_pack_source_becomes_the_next_revision_with_normalized_tags() {
    let sender = temp("merge-sender");
    let (home, repo) = setup("merge");
    let files = temp("merge-files");
    sb(&sender, &repo, &["init"]);
    sb(&sender, &repo, &["add", "--no-files"]);
    add_text(
        &sender,
        &repo,
        "Price list",
        "Prices for the second half of the year.",
        &["--origin", "https://example.invalid/prices"],
    );
    let pack = files.join("prices.sbkb");
    sb(
        &sender,
        &repo,
        &[
            "export",
            "--format",
            "sqlite",
            "--out",
            pack.to_str().unwrap(),
        ],
    );
    {
        let conn = Connection::open(&pack).unwrap();
        conn.execute("UPDATE sources SET tags = 'Pricing, Draft'", [])
            .unwrap();
    }

    add_text(
        &home,
        &repo,
        "Price list",
        "Prices for the first half of the year.",
        &["--origin", "https://example.invalid/prices"],
    );
    // The local source the pack takes over is named, in the dry run and in the real run.
    let dry = sb(
        &home,
        &repo,
        &["import", "--dry-run", "--pack", pack.to_str().unwrap()],
    );
    assert!(
        dry.contains("local sources that would be replaced by a pack source with the same origin"),
        "{dry}"
    );
    assert!(
        dry.contains("  - #1 Price list (https://example.invalid/prices)"),
        "{dry}"
    );
    let imported = sb(&home, &repo, &["import", "--pack", pack.to_str().unwrap()]);
    assert!(
        imported.contains("local sources replaced by a pack source with the same origin"),
        "{imported}"
    );
    assert!(
        imported.contains("  - #1 Price list (https://example.invalid/prices)"),
        "{imported}"
    );
    assert!(sb(&home, &repo, &["kb", "show", "1"]).contains("Price list"));
    let again = sb(&home, &repo, &["import", "--pack", pack.to_str().unwrap()]);
    assert!(
        !again.contains("local sources replaced"),
        "a source already present replaces nothing: {again}"
    );
    let listing = sb(&home, &repo, &["kb", "list"]);
    assert_eq!(
        listing.matches("Price list").count(),
        1,
        "one current source per origin: {listing}"
    );
    assert!(listing.contains("#2 "), "{listing}");
    let conn = Connection::open(dossier(&home).join("kb.db")).unwrap();
    let (rev, supersedes, tags): (i64, Option<i64>, String) = conn
        .query_row(
            "SELECT rev, supersedes, tags FROM sources WHERE id = 2",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((rev, supersedes), (2, Some(1)));
    assert_eq!(tags, ",pricing,draft,");
    assert!(sb(&home, &repo, &["kb", "list", "--tag", "pricing"]).contains("#2 "));
}

#[test]
fn import_reports_original_line_numbers_and_dry_run_matches_the_real_run() {
    let (home, repo) = setup("import");
    let key = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
    let agents = format!(
        "<!-- secondbrain:begin -->\n## SecondBrain\none\ntwo\nthree\n<!-- secondbrain:end -->\n\n# Repo\n\nRun the checks.\nToken {key} here.\n"
    );
    fs::write(repo.join("GEMINI.md"), &agents).unwrap();
    let out = sb(&home, &repo, &["import", "--dry-run"]);
    assert!(out.contains("GEMINI.md: skipped"), "{out}");
    assert!(
        out.contains("line 11 ("),
        "the line of the file itself: {out}"
    );

    fs::remove_file(repo.join("GEMINI.md")).unwrap();
    let same = "# Repo\n\nRun cargo fmt before a commit.\n";
    fs::write(repo.join("AGENTS.md"), same).unwrap();
    fs::write(repo.join("CLAUDE.md"), same).unwrap();
    let dry = sb(&home, &repo, &["import", "--dry-run"]);
    assert!(
        dry.contains("AGENTS.md: 3 line(s) would be imported"),
        "{dry}"
    );
    assert!(dry.contains("CLAUDE.md: already in the rules"), "{dry}");
    let real = sb(&home, &repo, &["import"]);
    assert!(real.contains("AGENTS.md: 3 line(s) imported"), "{real}");
    assert!(real.contains("CLAUDE.md: already in the rules"), "{real}");
}

#[test]
fn an_export_path_that_climbs_out_of_the_data_folder_into_a_repository_is_refused() {
    let (home, repo) = setup("climb");
    let name = repo.file_name().unwrap().to_str().unwrap();
    let sneaky = home
        .join("..")
        .join(name)
        .join("out.sbkb")
        .to_string_lossy()
        .into_owned();
    let e = sb_err(
        &home,
        &repo,
        &["export", "--format", "sqlite", "--out", &sneaky],
    );
    assert!(e.contains("inside a Git repository"), "{e}");
    assert!(!repo.join("out.sbkb").exists());
}

/// A receiver dossier with a task that depends on another, a source and a context, and a pack
/// from a sender with other tasks, another context and a source of its own.
fn interrupted_import_fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let sender = temp(&format!("{name}-sender"));
    let (home, repo) = setup(name);
    sb(&sender, &repo, &["init"]);
    sb(&sender, &repo, &["add", "--no-files"]);
    sb(&sender, &repo, &["task", "add", "Sender task"]);
    fs::write(dossier(&sender).join("context.md"), "Sender context\n").unwrap();
    add_text(
        &sender,
        &repo,
        "Sender notes",
        "Notes from the sender.",
        &[],
    );
    let pack = temp(&format!("{name}-files")).join("sender.sbkb");
    sb(
        &sender,
        &repo,
        &[
            "export",
            "--format",
            "sqlite",
            "--out",
            pack.to_str().unwrap(),
        ],
    );

    sb(&home, &repo, &["task", "add", "First"]);
    sb(
        &home,
        &repo,
        &["task", "add", "Second", "--blocked-by", "1"],
    );
    fs::write(dossier(&home).join("context.md"), "Receiver context\n").unwrap();
    add_text(
        &home,
        &repo,
        "Receiver notes",
        "Notes kept by the receiver.",
        &[],
    );
    (home, repo, pack)
}

/// Runs the sb binary with an abort point; the process must end there.
fn import_aborted_at(home: &Path, repo: &Path, pack: &Path, point: &str) {
    let out = Command::new(env!("CARGO_BIN_EXE_sb"))
        .current_dir(repo)
        .env("SB_TEST_ABORT_AT", point)
        .args(["--home", home.to_str().unwrap()])
        .args(["import", "--replace", "--pack", pack.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(86),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dossier(home).join("import-journal.json").is_file());
}

fn source_titles(home: &Path) -> Vec<String> {
    let conn = Connection::open(dossier(home).join("kb.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT title FROM sources ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn an_import_interrupted_before_its_commit_is_rolled_back_on_the_next_start() {
    let (home, repo, pack) = interrupted_import_fixture("abort-files");
    import_aborted_at(&home, &repo, &pack, "pack-after-files");
    // The files were already replaced; SQLite was not.
    assert_eq!(
        fs::read_to_string(dossier(&home).join("context.md")).unwrap(),
        "Sender context\n"
    );

    let tasks = sb(&home, &repo, &["task", "list"]);
    assert!(!dossier(&home).join("import-journal.json").exists());
    assert_eq!(
        fs::read_to_string(dossier(&home).join("context.md")).unwrap(),
        "Receiver context\n"
    );
    assert!(
        tasks.contains("First") && tasks.contains("Second"),
        "{tasks}"
    );
    assert!(!tasks.contains("Sender task"), "{tasks}");
    let second = fs::read_dir(dossier(&home).join("tasks"))
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap_or_default())
        .find(|t| t.contains("title: \"Second\""))
        .unwrap();
    assert!(
        second.contains("blocked_by: 1"),
        "the dependency is intact: {second}"
    );
    assert_eq!(source_titles(&home), ["Receiver notes"]);

    // The import still works afterwards.
    sb(
        &home,
        &repo,
        &["import", "--replace", "--pack", pack.to_str().unwrap()],
    );
    assert_eq!(source_titles(&home), ["Sender notes"]);
}

#[test]
fn an_import_interrupted_after_its_commit_is_kept_on_the_next_start() {
    let (home, repo, pack) = interrupted_import_fixture("abort-commit");
    import_aborted_at(&home, &repo, &pack, "pack-after-commit");

    let tasks = sb(&home, &repo, &["task", "list"]);
    assert!(!dossier(&home).join("import-journal.json").exists());
    assert_eq!(
        fs::read_to_string(dossier(&home).join("context.md")).unwrap(),
        "Sender context\n"
    );
    assert!(tasks.contains("Sender task"), "{tasks}");
    assert!(!tasks.contains("Second"), "{tasks}");
    assert_eq!(source_titles(&home), ["Sender notes"]);
    let conn = Connection::open(dossier(&home).join("kb.db")).unwrap();
    let markers: i64 = conn
        .query_row(
            "SELECT count(*) FROM meta WHERE key = 'import_journal'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(markers, 0);
}

/// Each add reads before it writes: without the write lock from the start, two of them can
/// block each other and SQLite refuses one at once, whatever the busy timeout.
#[test]
fn sources_added_at_the_same_time_are_all_stored() {
    let (home, repo) = setup("parallel");
    add_text(&home, &repo, "First", "the first text", &[]);
    let (writers, each) = (4, 4);
    std::thread::scope(|scope| {
        for writer in 0..writers {
            let (home, repo) = (&home, &repo);
            scope.spawn(move || {
                for n in 0..each {
                    let text = format!("text {n} of writer {writer}");
                    add_text(home, repo, &format!("w{writer}-{n}"), &text, &[]);
                    sb(
                        home,
                        repo,
                        &["kb", "tag", "1", "--add", &format!("t{writer}-{n}")],
                    );
                }
            });
        }
    });
    let list = sb(&home, &repo, &["kb", "list"]);
    assert!(list.matches("w").count() >= writers * each, "{list}");
    let first = sb(&home, &repo, &["kb", "show", "1"]);
    for writer in 0..writers {
        for n in 0..each {
            assert!(first.contains(&format!("t{writer}-{n}")), "{first}");
        }
    }
}

#[test]
fn a_pack_leaves_out_home_folder_origins_so_that_it_can_be_imported() {
    let (home, repo) = setup("homeorigin");
    let path = j(&["C:\\Us", "ers\\janeroe\\quarterly-notes.md"]);
    let unix = j(&["/ho", "me/janeroe/minutes.md"]);
    let address = j(&["file:///ho", "me/janeroe/agenda.md"]);
    let url = "https://example.invalid/prices";
    // Two revisions of one file: the superseded one loses its origin too.
    add_text(&home, &repo, "Notes", "Text one.", &["--origin", &path]);
    add_text(&home, &repo, "Notes", "Text two.", &["--origin", &path]);
    add_text(&home, &repo, "Minutes", "Text three.", &["--origin", &unix]);
    add_text(
        &home,
        &repo,
        "Agenda",
        "Text four.",
        &["--origin", &address],
    );
    add_text(&home, &repo, "Prices", "Text five.", &["--origin", url]);
    let origins = |db: PathBuf| -> Vec<Option<String>> {
        let conn = Connection::open(db).unwrap();
        let mut stmt = conn
            .prepare("SELECT origin FROM sources ORDER BY id")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let local = origins(dossier(&home).join("kb.db"));

    let pack = temp("homeorigin-files").join("out.sbkb");
    let file = pack.to_str().unwrap();
    let out = sb(
        &home,
        &repo,
        &["export", "--format", "sqlite", "--out", file],
    );
    assert!(
        out.contains("Left out 3 origin(s) that are paths in a home folder."),
        "{out}"
    );
    let bytes = fs::read(&pack).unwrap();
    for needle in ["janeroe", "quarterly-notes", "minutes.md", "agenda.md"] {
        assert!(
            !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
            "{needle} is still in the pack file"
        );
    }
    assert_eq!(origins(dossier(&home).join("kb.db")), local);
    assert_eq!(local[0].as_deref(), Some(path.as_str()));

    let other = temp("homeorigin-other");
    sb(&other, &repo, &["init"]);
    sb(&other, &repo, &["add", "--no-files"]);
    sb(&other, &repo, &["import", "--pack", file]);
    // The superseded revision is not merged.
    assert_eq!(
        origins(dossier(&other).join("kb.db")),
        [None, None, None, Some(url.to_string())]
    );

    // A pack written by an earlier version still holds the path and is still refused.
    Connection::open(&pack)
        .unwrap()
        .execute("UPDATE sources SET origin = ?1 WHERE id = 1", params![path])
        .unwrap();
    let e = sb_err(&other, &repo, &["import", "--pack", file]);
    assert!(e.contains("source #1 details: home-path"), "{e}");
}

#[test]
fn title_summary_and_origin_are_checked_like_the_text() {
    let (home, repo) = setup("details");
    let file = temp("details-text").join("plain.md");
    fs::write(&file, "Plain synthetic text.").unwrap();
    let file = file.to_str().unwrap();
    let token = j(&["ghp_", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8"]);
    let mail = j(&["jane.roe", "@", "contoso.com"]);
    let login = j(&["https://jane:", "Tr0ub4dor&3x", "@files.contoso.com/a"]);
    // Longer than the stored title: the part that is cut off counts as well.
    let long = format!("{} {token}", "word ".repeat(39));

    let refused = |title: &str, extra: &[&str]| {
        let mut args = vec!["kb", "add", title, "--text-file", file];
        args.extend_from_slice(extra);
        sb_err(&home, &repo, &args)
    };
    for (error, expected) in [
        (refused(&token, &[]), "title: github-token"),
        (refused(&long, &[]), "title: github-token"),
        (
            refused("T", &["--summary", &token]),
            "summary: github-token",
        ),
        (refused("T", &["--origin", &mail]), "origin: email"),
        (refused("T", &["--origin", &login]), "url-credentials x1"),
    ] {
        assert!(error.contains(expected), "{expected}: {error}");
        assert!(error.contains("--allow-sensitive"), "{error}");
        assert!(!error.contains(&token), "{error}");
    }

    // A file in the home folder is an ordinary origin, but not an ordinary title.
    let path = j(&["C:\\Us", "ers\\janeroe\\notes.md"]);
    assert!(refused(&path, &[]).contains("title: home-path"));
    add_text(&home, &repo, "Notes", "Text one.", &["--origin", &path]);
    let kept = ["--summary", token.as_str(), "--allow-sensitive"];
    add_text(&home, &repo, "Kept", "Text two.", &kept);

    let store = secondbrain::store::Home { root: home.clone() };
    let update = |args: serde_json::Value| {
        let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "update_source", "arguments": args}});
        let reply = secondbrain::mcp::handle(&store, &repo, &request).unwrap();
        (
            reply["result"]["isError"].as_bool().unwrap(),
            reply["result"]["content"][0]["text"].to_string(),
        )
    };
    let (failed, text) = update(serde_json::json!({"id": 1, "title": token}));
    assert!(failed && text.contains("title: github-token"), "{text}");
    let (failed, text) = update(serde_json::json!({"id": 1, "summary": mail}));
    assert!(failed && text.contains("summary: email"), "{text}");
    assert!(sb(&home, &repo, &["kb", "show", "1"]).contains("Notes"));
    // Only what changes is checked: the kept summary does not block other edits.
    assert!(!update(serde_json::json!({"id": 2, "para": "archive"})).0);
    let agreed = serde_json::json!({"id": 1, "summary": mail, "allow_sensitive": true});
    assert!(!update(agreed).0);
}

#[test]
fn a_tag_filter_of_several_tags_is_refused() {
    let (home, repo) = setup("tagfilter");
    let store = secondbrain::store::Home { root: home.clone() };
    let mcp = |tag: &str| {
        let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "list_sources", "arguments": {"tag": tag}}});
        let reply = secondbrain::mcp::handle(&store, &repo, &request).unwrap();
        (
            reply["result"]["isError"].as_bool().unwrap(),
            reply["result"]["content"][0]["text"].to_string(),
        )
    };
    let refused = "give one tag to filter by, not 2 (a, b)";
    let check = || {
        let err = sb_err(&home, &repo, &["kb", "list", "--tag", "A, b,a"]);
        assert!(err.contains(refused), "{err}");
        let (is_error, text) = mcp("a,b");
        assert!(is_error && text.contains(refused), "{text}");
    };

    // Without sources there is no database yet.
    assert!(!dossier(&home).join("kb.db").exists());
    check();

    add_text(&home, &repo, "Tagged", "Synthetic note.", &["--tag", "a"]);
    add_text(&home, &repo, "Other", "Another note.", &["--tag", "b"]);
    check();
    // One tag, however it is written, filters as before; an empty filter does not filter.
    for tag in ["a", " A ", "a,a", "a,"] {
        let list = sb(&home, &repo, &["kb", "list", "--tag", tag]);
        assert!(list.contains("#1 ") && !list.contains("#2 "), "{list}");
        let (is_error, text) = mcp(tag);
        assert!(!is_error, "{text}");
        assert!(text.contains("#1 ") && !text.contains("#2 "), "{text}");
    }
    for tag in ["", ","] {
        let list = sb(&home, &repo, &["kb", "list", "--tag", tag]);
        assert!(list.contains("#1 ") && list.contains("#2 "), "{list}");
    }
}

#[test]
fn an_unknown_para_filter_is_refused_without_sources_too() {
    let (home, repo) = setup("parafilter");
    let store = secondbrain::store::Home { root: home.clone() };
    let mcp = |para: &str| {
        let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "list_sources", "arguments": {"para": para}}});
        let reply = secondbrain::mcp::handle(&store, &repo, &request).unwrap();
        (
            reply["result"]["isError"].as_bool().unwrap(),
            reply["result"]["content"][0]["text"].to_string(),
        )
    };
    // Without sources there is no database yet.
    assert!(!dossier(&home).join("kb.db").exists());
    let (without, message) = mcp("inbox");
    assert!(
        without && message.contains("para must be one of"),
        "{message}"
    );
    assert!(!mcp("archive").0);

    add_text(&home, &repo, "Note", "Synthetic note.", &[]);
    assert_eq!(mcp("inbox"), (true, message));
}
