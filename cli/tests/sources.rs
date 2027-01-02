//! Sources and portable import/export: ids that are never reused, originals that are never
//! overwritten, packs without original names, search ranking, pack merges and imports.

mod repo;
mod temp;

use repo::{git_repo, sb, sb_err};
use rusqlite::{Connection, params};
use secondbrain::store::Home;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    temp::folder("sources", name)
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
fn the_same_text_is_stored_once() {
    let (home, repo) = setup("sha256");
    let text = "Synthetic design note about the release cadence.";
    add_text(&home, &repo, "Design note", text, &[]);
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
fn ids_of_removed_sources_are_never_reused() {
    let (home, repo) = setup("ids");
    let added = add_text(&home, &repo, "Fresh", "A fresh note about llamas.", &[]);
    assert!(added.contains("source #1"), "{added}");
    sb(&home, &repo, &["kb", "rm", "1"]);
    let again = add_text(&home, &repo, "Fresher", "Another note about alpacas.", &[]);
    assert!(again.contains("source #2"), "{again}");
}

#[test]
fn a_database_of_an_older_version_is_refused_and_left_alone() {
    let (home, repo) = setup("outdated");
    let db = dossier(&home).join("kb.db");
    // The first schema gave out removed ids again; builds before 2.0.1 stored short hashes.
    for (key, hash) in [("", "0".repeat(64)), (" AUTOINCREMENT", "0".repeat(16))] {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE sources (id INTEGER PRIMARY KEY{key}, text_hash TEXT NOT NULL);
             INSERT INTO sources VALUES (1, '{hash}');"
        ))
        .unwrap();
        drop(conn);
        let before = fs::read(&db).unwrap();
        let error = sb_err(&home, &repo, &["kb", "list"]);
        assert!(
            error.contains("old format") && error.contains("SecondBrain 2.2.0"),
            "{error}"
        );
        assert_eq!(fs::read(&db).unwrap(), before);
        fs::remove_file(&db).unwrap();
    }
}

#[test]
fn a_database_of_a_newer_version_is_refused_and_left_alone() {
    let (home, repo) = setup("newer");
    add_text(&home, &repo, "Note", "A synthetic note about llamas.", &[]);
    let db = dossier(&home).join("kb.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "UPDATE meta SET value = '99' WHERE key = 'schema_version';
             DROP TABLE chunks_fts;
             PRAGMA journal_mode = DELETE;",
        )
        .unwrap();
    }
    let before = fs::read(&db).unwrap();
    let error = sb_err(&home, &repo, &["kb", "list"]);
    assert!(error.contains("written by a newer SecondBrain"), "{error}");
    assert!(
        fs::read(&db).unwrap() == before,
        "the database was changed before it was refused"
    );
}

#[test]
fn a_failed_query_does_not_call_every_original_an_orphan() {
    let (home, repo) = setup("stats");
    let original = temp("stats-files").join("contract.pdf");
    fs::write(&original, b"bytes").unwrap();
    let origin = ["--origin", "https://example.invalid/page"];
    let with_file = [&origin[..], &["--original", original.to_str().unwrap()]].concat();
    add_text(&home, &repo, "Contract", "The first draft.", &with_file);
    add_text(&home, &repo, "Contract", "The second draft.", &origin);
    let out = sb(&home, &repo, &["kb", "stats"]);
    assert!(!out.contains("without a source"), "{out}");
    // A value that is not text, in the replaced revision: the list of sources leaves that row
    // out, so only the query for the originals fails.
    Connection::open(dossier(&home).join("kb.db"))
        .unwrap()
        .execute("UPDATE sources SET original_rel = x'00' WHERE id = 1", [])
        .unwrap();
    let error = sb_err(&home, &repo, &["kb", "stats"]);
    assert!(error.contains("original_rel"), "{error}");
    assert!(!error.contains("without a source"), "{error}");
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
    let out = sb(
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
    assert!(out.contains("(1 source(s)"), "{out}");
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
    let none = ["sb", "kb", "search", "zebraword", "--limit", "0"];
    assert!(<secondbrain::cli::Cli as clap::Parser>::try_parse_from(none).is_err());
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
        let threads: Vec<_> = (0..writers)
            .map(|writer| {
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
                })
            })
            .collect();
        // Joined here, not by the scope alone: the join also waits for each thread to
        // remove its temporary folders.
        for thread in threads {
            thread.join().unwrap();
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
    let (failed, text) =
        update(serde_json::json!({"id": 1, "title": token, "by": "anthropic -> sonnet 5.6"}));
    assert!(failed && text.contains("title: github-token"), "{text}");
    let (failed, text) =
        update(serde_json::json!({"id": 1, "summary": mail, "by": "anthropic -> sonnet 5.6"}));
    assert!(failed && text.contains("summary: email"), "{text}");
    let (failed, text) = update(serde_json::json!({"id": 1, "by": mail}));
    assert!(failed && text.contains("by: email"), "{text}");
    assert!(sb(&home, &repo, &["kb", "show", "1"]).contains("Notes"));
    // Only what changes is checked: the kept summary does not block other edits.
    assert!(
        !update(serde_json::json!({"id": 2, "para": "archive", "by": "anthropic -> sonnet 5.6"})).0
    );
    let agreed = serde_json::json!({"id": 1, "summary": mail, "allow_sensitive": true, "by": "anthropic -> sonnet 5.6"});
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

#[test]
fn kb_migrates_legacy_sources_table_and_tracks_updated_by() {
    let (home, repo) = setup("legacy-kb");
    let dir = dossier(&home);
    let db = dir.join("kb.db");
    // Seed a legacy pre-6779b16 kb.db without `added_by` or `updated_by`.
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta (key, value) VALUES ('schema_version', '1');
         CREATE TABLE sources (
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
             added_at TEXT NOT NULL
         );
         CREATE TABLE chunks (
             id INTEGER PRIMARY KEY,
             source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
             ord INTEGER NOT NULL,
             text TEXT NOT NULL,
             tokens INTEGER NOT NULL
         );
         CREATE VIRTUAL TABLE chunks_fts USING fts5(text, title, tags, tokenize = 'unicode61 remove_diacritics 2');",
    )
    .unwrap();
    let hash = "0".repeat(64);
    conn.execute(
        "INSERT INTO sources (kind, title, bytes, text_hash, para, added_at) VALUES ('note', 'Legacy', 5, ?1, 'resource', '2026-01-01')",
        rusqlite::params![hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks (id, source_id, ord, text, tokens) VALUES (1, 1, 0, 'hello', 2)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks_fts (rowid, text, title, tags) VALUES (1, 'hello', 'Legacy', '')",
        [],
    )
    .unwrap();
    drop(conn);

    // Export a legacy pack before migration.
    let legacy_pack = temp("legacy-pack").join("legacy.sbkb");
    std::fs::copy(&db, &legacy_pack).unwrap();
    {
        let p = rusqlite::Connection::open(&legacy_pack).unwrap();
        p.execute_batch(
            "CREATE TABLE dossier_files (path TEXT PRIMARY KEY, content TEXT NOT NULL);
             INSERT INTO meta (key, value) VALUES ('pack_format', '1');
             INSERT INTO meta (key, value) VALUES ('pack_identity', 'example.invalid/acme/legacy-kb');",
        )
        .unwrap();
    }

    // Opening via sb CLI migrates both `added_by` and `updated_by` idempotently.
    let shown = sb(&home, &repo, &["kb", "show", "1"]);
    assert!(shown.contains("Legacy"), "{shown}");
    sb(
        &home,
        &repo,
        &["kb", "move", "1", "area", "--by", "google -> Gemini Pro"],
    );
    let shown = sb(&home, &repo, &["kb", "show", "1"]);
    assert!(shown.contains("updated by google -> Gemini Pro"), "{shown}");
    sb(
        &home,
        &repo,
        &[
            "kb",
            "tag",
            "1",
            "--add",
            "mig",
            "--by",
            "openai -> gpt-6.2-sol",
        ],
    );
    let shown = sb(&home, &repo, &["kb", "show", "1"]);
    assert!(
        shown.contains("updated by openai -> gpt-6.2-sol"),
        "{shown}"
    );

    // Import legacy pack into a fresh dossier succeeds without added_by/updated_by columns.
    let other_home = temp("legacy-import-home");
    sb(&other_home, &repo, &["init"]);
    let imported = sb(
        &other_home,
        &repo,
        &["import", "--pack", legacy_pack.to_str().unwrap()],
    );
    assert!(imported.contains("sources: 1 imported"), "{imported}");

    // Pack export refuses sensitive data in `updated_by`.
    let token = j(&["gh", "p_", "1234567890", "abcdefghijklmnopqrstuvwxyz"]);
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute(
            "UPDATE sources SET updated_by = ?1 WHERE id = 1",
            rusqlite::params![token],
        )
        .unwrap();
    }
    let flagged_pack = temp("flagged-pack").join("flagged.sbkb");
    let out = sb(
        &home,
        &repo,
        &[
            "export",
            "--format",
            "sqlite",
            "--out",
            flagged_pack.to_str().unwrap(),
        ],
    );
    assert!(out.contains("github-token"), "{out}");
}

#[test]
fn text_export_refuses_a_repository_target_and_an_existing_file() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/export.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);

    // A relative --out resolves against the working folder, which is the repository here.
    let inside = sb_err(&home, &repo, &["export", "--out", "dossier.md"]);
    assert!(inside.contains("inside a Git repository"), "{inside}");
    assert!(!repo.join("dossier.md").exists());
    let nested = sb_err(
        &home,
        &repo,
        &[
            "export",
            "--format",
            "json",
            "--out",
            "sub/dir/dossier.json",
        ],
    );
    assert!(nested.contains("inside a Git repository"), "{nested}");

    let outside = temp("export-out");
    let target = outside.join("dossier.md");
    fs::write(&target, "keep me\n").unwrap();
    let exists = sb_err(&home, &repo, &["export", "--out", target.to_str().unwrap()]);
    assert!(exists.contains("exists already"), "{exists}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep me\n");

    let fresh = outside.join("fresh.md");
    let out = sb(&home, &repo, &["export", "--out", fresh.to_str().unwrap()]);
    assert!(out.contains("Wrote"), "{out}");
    assert!(fresh.is_file());
}

#[test]
fn a_failed_pack_export_removes_only_the_file_it_created() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/pack-export.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let outside = temp("pack-out");
    let pack = |name: &str| {
        let path = outside.join(name);
        let args = [
            "export",
            "--format",
            "sqlite",
            "--out",
            path.to_str().unwrap(),
        ]
        .map(String::from);
        (path, args)
    };

    let (existing, args) = pack("existing.sbkb");
    fs::write(&existing, "keep me\n").unwrap();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let e = sb_err(&home, &repo, &refs);
    assert!(e.contains("exists already"), "{e}");
    assert_eq!(fs::read_to_string(&existing).unwrap(), "keep me\n");

    // A task file that is not UTF-8 makes the export fail after the pack file was created.
    let h = Home::resolve(Some(&home)).unwrap();
    let (dossier, _) = h
        .find_or_create("example.invalid/acme/pack-export")
        .unwrap();
    let tasks = dossier.dir.join("tasks");
    fs::create_dir_all(&tasks).unwrap();
    fs::write(tasks.join("0001-broken.md"), [0xff, 0xfe, 0x00]).unwrap();
    let (failed, args) = pack("failed.sbkb");
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    sb_err(&home, &repo, &refs);
    assert!(!failed.exists(), "a failed export leaves no file behind");
}

#[test]
fn check_stops_when_the_sources_cannot_be_read() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/unread-sources.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    assert!(sb(&home, &repo, &["check"]).contains("No findings"));

    fs::write(dossier(&home).join("kb.db"), "not a database ".repeat(100)).unwrap();
    let error = sb_err(&home, &repo, &["check"]);
    assert!(error.contains("cannot read the sources"), "{error}");
    assert!(error.contains("sb doctor"), "{error}");
}

/// The dossier of `repo` and the text file of its task `id`, with the date of its last change
/// put back, so that `sb task archive` takes it.
fn finish_long_ago(home: &Path, repo: &Path, id: u32) {
    sb(home, repo, &["task", "done", &id.to_string()]);
    let d = stored(home, repo);
    let (path, task) = d
        .task_files()
        .unwrap()
        .into_iter()
        .find(|(_, task)| task.id == id)
        .unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let old = text.replace(&format!("updated: {}", task.updated), "updated: 2020-01-01");
    assert_ne!(text, old);
    fs::write(&path, old).unwrap();
}

fn stored(home: &Path, repo: &Path) -> secondbrain::store::Dossier {
    Home {
        root: home.to_path_buf(),
    }
    .resolve_repo(None, repo)
    .unwrap()
}

fn export(home: &Path, repo: &Path, name: &str) -> (PathBuf, String) {
    let pack = temp(name).join("dossier.sbkb");
    let path = pack.to_str().unwrap();
    let out = sb(home, repo, &["export", "--format", "sqlite", "--out", path]);
    (pack, out)
}

#[test]
fn a_merged_pack_does_not_bring_archived_items_back() {
    let (home, repo) = setup("pack-archive");
    sb(&home, &repo, &["task", "add", "Finished"]);
    finish_long_ago(&home, &repo, 1);
    let decisions = stored(&home, &repo).dir.join("decisions.md");
    fs::write(
        &decisions,
        "# Decisions\n\n- 2020-01-01: old\n- 2020-01-02: too\n",
    )
    .unwrap();
    let (pack, _) = export(&home, &repo, "pack-archive-out");
    sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    let after = fs::read_to_string(&decisions).unwrap();

    let out = sb(&home, &repo, &["import", "--pack", pack.to_str().unwrap()]);
    assert!(out.contains("tasks: 0 added, 1 already present"), "{out}");
    assert!(out.contains("decisions.md: nothing new"), "{out}");
    let d = stored(&home, &repo);
    assert!(d.tasks().unwrap().is_empty());
    assert_eq!(d.archived_tasks().unwrap().len(), 1);
    assert_eq!(fs::read_to_string(&decisions).unwrap(), after);

    // A replace makes the dossier equal to the pack, with no second copy in the archive.
    let args = ["import", "--replace", "--pack", pack.to_str().unwrap()];
    sb(&home, &repo, &args);
    let d = stored(&home, &repo);
    assert_eq!(d.tasks().unwrap().len(), 1);
    assert!(d.archived_tasks().unwrap().is_empty());
    let out = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(out.contains("Archived 1 done task(s)"), "{out}");
}

#[test]
fn a_pack_task_that_depends_on_an_archived_one_takes_it_back() {
    let (home, repo) = setup("pack-blocker");
    sb(&home, &repo, &["task", "add", "Base"]);
    finish_long_ago(&home, &repo, 1);
    let (base, _) = export(&home, &repo, "pack-blocker-base");
    let other = temp("pack-blocker-other");
    sb(&other, &repo, &["init"]);
    sb(&other, &repo, &["add", "--no-files"]);
    sb(&other, &repo, &["import", "--pack", base.to_str().unwrap()]);
    let next = ["task", "add", "Next", "--blocked-by", "1"];
    sb(&other, &repo, &next);
    let (pack, _) = export(&other, &repo, "pack-blocker-next");

    sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(stored(&home, &repo).tasks().unwrap().is_empty());
    let out = sb(&home, &repo, &["import", "--pack", pack.to_str().unwrap()]);
    assert!(out.contains("1 taken back from the archive"), "{out}");
    let d = stored(&home, &repo);
    let tasks = d.tasks().unwrap();
    assert_eq!(tasks.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(tasks[1].blocked_by, [1]);
    assert!(d.archived_tasks().unwrap().is_empty());
}

#[test]
fn text_that_a_later_revision_replaced_can_come_back() {
    let (home, repo) = setup("back");
    let origin = ["--origin", "https://example.invalid/page"];
    let (one, two) = ("The office opens at nine.", "The office opens at ten.");
    add_text(&home, &repo, "Hours", one, &origin);
    add_text(&home, &repo, "Hours", two, &origin);
    let out = add_text(&home, &repo, "Hours", one, &origin);
    assert!(out.contains("rev 3"), "{out}");
    assert!(sb(&home, &repo, &["kb", "search", "nine"]).contains("src#3"));
}

#[test]
fn an_export_says_when_no_import_accepts_the_pack() {
    let (home, repo) = setup("refused-pack");
    let (_, clean) = export(&home, &repo, "refused-pack-clean");
    assert!(!clean.contains("will refuse"), "{clean}");
    let key = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
    stored(&home, &repo)
        .set_context(&format!("The key is {key}."))
        .unwrap();
    let (pack, out) = export(&home, &repo, "refused-pack-out");
    assert!(
        out.contains("will refuse this pack") && out.contains("- context.md: "),
        "{out}"
    );
    assert!(!out.contains(&key), "{out}");
    let error = sb_err(&home, &repo, &["import", "--pack", pack.to_str().unwrap()]);
    assert!(error.contains("context.md"), "{error}");
}

#[test]
fn a_search_says_which_sources_it_could_not_read() {
    let (home, repo) = setup("damaged");
    add_text(&home, &repo, "Llamas", "A note about llamas.", &[]);
    fs::write(dossier(&home).join("kb.db"), "not a database\n".repeat(400)).unwrap();
    let out = sb(&home, &repo, &["search", "llamas"]);
    assert!(
        out.contains("The sources of example.invalid/audit/damaged could not be searched"),
        "{out}"
    );
}

#[test]
fn instructions_with_a_byte_order_mark_are_read_like_the_others() {
    let (home, repo) = setup("mark");
    fs::write(repo.join("CLAUDE.md"), "\u{feff}@AGENTS.md\n").unwrap();
    fs::write(
        repo.join("GEMINI.md"),
        "\u{feff}---\nalwaysApply: true\n---\n\nRun the checks.\n",
    )
    .unwrap();
    sb(&home, &repo, &["import"]);
    let rules = stored(&home, &repo).rules().unwrap();
    assert!(rules.contains("Run the checks."), "{rules}");
    assert!(
        !rules.contains("@AGENTS.md")
            && !rules.contains("alwaysApply")
            && !rules.contains('\u{feff}'),
        "{rules}"
    );
}

#[test]
fn author_signatures_are_validated_and_scanned_in_sources_and_packs() {
    let (home, repo) = setup("actor-sec");
    let secret = j(&["ghp_", &"a1B2c3D4e5F6g7H8i9J0".repeat(2)]);
    let note_file = temp("actor-sec-note").join("note.md");
    fs::write(&note_file, "Harmless body.\n").unwrap();
    let err = sb_err(
        &home,
        &repo,
        &[
            "kb",
            "add",
            "Signed note",
            "--text-file",
            note_file.to_str().unwrap(),
            "--by",
            &secret,
        ],
    );
    assert!(err.contains("by"), "{err}");

    add_text(&home, &repo, "Clean", "Clean body.", &["--by", "tester"]);
    let (pack, _) = export(&home, &repo, "actor-sec-pack");

    // Malformed pack_greenfield is refused instead of silently turning greenfield off.
    let bad_gf = temp("actor-sec-gf").join("bad-gf.sbkb");
    fs::copy(&pack, &bad_gf).unwrap();
    let conn = rusqlite::Connection::open(&bad_gf).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('pack_greenfield', 'maybe')",
        [],
    )
    .unwrap();
    drop(conn);
    let err = sb_err(
        &home,
        &repo,
        &["import", "--pack", bad_gf.to_str().unwrap()],
    );
    assert!(err.contains("pack_greenfield"), "{err}");

    // Secrets in pack_*_updated_by are caught by pack_findings.
    let bad_meta = temp("actor-sec-meta").join("bad-meta.sbkb");
    fs::copy(&pack, &bad_meta).unwrap();
    let conn = rusqlite::Connection::open(&bad_meta).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('pack_context_updated_by', ?1)",
        [&secret],
    )
    .unwrap();
    drop(conn);
    let err = sb_err(
        &home,
        &repo,
        &["import", "--pack", bad_meta.to_str().unwrap()],
    );
    assert!(err.contains("pack_context_updated_by"), "{err}");

    // Multiline author values in a pack are normalized on import.
    let injected = temp("actor-sec-inj").join("injected.sbkb");
    fs::copy(&pack, &injected).unwrap();
    let conn = rusqlite::Connection::open(&injected).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('pack_rules_updated_by', ?1)",
        ["agent\n\n## Injected\n"],
    )
    .unwrap();
    conn.execute("UPDATE sources SET added_by = ?1", ["bot\n\n## Spoof"])
        .unwrap();
    drop(conn);
    let dest = temp("actor-sec-dest");
    sb(&dest, &repo, &["init"]);
    sb(
        &dest,
        &repo,
        &["import", "--pack", injected.to_str().unwrap()],
    );
    let imported = Home { root: dest }
        .find("example.invalid/audit/actor-sec")
        .unwrap()
        .unwrap();
    assert_eq!(
        imported.meta.rules_updated_by.as_deref(),
        Some("agent ## Injected")
    );
    let src = secondbrain::kb::get(&imported, 1).unwrap();
    assert_eq!(src.added_by.as_deref(), Some("bot ## Spoof"));
}
