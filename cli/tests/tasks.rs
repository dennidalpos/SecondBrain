//! Task numbers, claims and the archive of tasks and decisions.

mod repo;
mod temp;

use repo::{git_repo, sb, sb_err};
use secondbrain::store::Home;
use secondbrain::task::Status;
use std::fs;
use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    temp::folder("tasks", name)
}

fn dossier_dir(home: &Path) -> PathBuf {
    fs::read_dir(home.join("repos"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}

/// Dates the `updated:` line of the task files whose name starts with one of `prefixes`.
fn make_old(dossier: &Path, prefixes: &[&str]) {
    for entry in fs::read_dir(dossier.join("tasks")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        if prefixes.iter().any(|p| name.starts_with(p)) {
            let text = fs::read_to_string(&path).unwrap();
            let old: Vec<String> = text
                .lines()
                .map(|l| {
                    if l.starts_with("updated: ") {
                        "updated: 2020-01-01".to_string()
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            fs::write(&path, old.join("\n") + "\n").unwrap();
        }
    }
}

#[test]
fn archived_task_numbers_are_never_reused() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/numbers.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Keep me open"]);
    sb(&home, &repo, &["task", "add", "Done two"]);
    sb(&home, &repo, &["task", "add", "Done three"]);
    sb(&home, &repo, &["task", "done", "2"]);
    sb(&home, &repo, &["task", "done", "3"]);
    let dossier = dossier_dir(&home);
    make_old(&dossier, &["0002", "0003"]);
    let out = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(out.contains("Archived 2 done task(s)"), "{out}");

    let added = sb(&home, &repo, &["task", "add", "After the archive"]);
    assert!(added.contains("#4"), "{added}");
    assert!(!added.contains("#2"), "{added}");
}

#[test]
fn renumbering_skips_archived_numbers() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/renumber.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "First"]);
    sb(&home, &repo, &["task", "add", "Second"]);
    sb(&home, &repo, &["task", "add", "Archived"]);
    sb(&home, &repo, &["task", "done", "3"]);
    let dossier = dossier_dir(&home);
    make_old(&dossier, &["0003"]);
    sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    // Give the second task the number of the first: a duplicate to renumber.
    let second = fs::read_dir(dossier.join("tasks"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("0002"))
        .unwrap();
    let text = fs::read_to_string(&second)
        .unwrap()
        .replacen("id: 2\n", "id: 1\n", 1);
    assert!(text.contains("id: 1\n"), "{text}");
    fs::write(&second, text).unwrap();

    let store = Home {
        root: home.to_path_buf(),
    };
    let d = store.resolve_repo(None, &repo).unwrap();
    let moved = d.reconcile().unwrap().renumbered;
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(moved[0].1, 4, "{moved:?}");
}

#[test]
fn archive_checks_every_destination_before_moving() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/collide.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Alpha"]);
    sb(&home, &repo, &["task", "add", "Beta"]);
    sb(&home, &repo, &["task", "done", "1"]);
    sb(&home, &repo, &["task", "done", "2"]);
    let dossier = dossier_dir(&home);
    make_old(&dossier, &["0001", "0002"]);
    // A file already in the archive under the name of the second task.
    let beta = fs::read_dir(dossier.join("tasks"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("0002"))
        .unwrap();
    let archive = dossier.join("tasks-archive");
    fs::create_dir_all(&archive).unwrap();
    fs::write(archive.join(beta.file_name().unwrap()), "placeholder\n").unwrap();

    let error = sb_err(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(error.contains("already exists"), "{error}");
    let left = fs::read_dir(dossier.join("tasks"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .and_then(|x| x.to_str())
                == Some("md")
        })
        .count();
    assert_eq!(left, 2, "no task may move when one destination collides");
    assert_eq!(fs::read_dir(&archive).unwrap().count(), 1);
}

/// Lines without a date were compared as text and could count as older than any day.
#[test]
fn archiving_keeps_decisions_without_a_date() {
    let home = temp("undated-home");
    let repo = git_repo("https://example.invalid/owner/undated.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let file = dossier_dir(&home).join("decisions.md");
    fs::write(
        &file,
        "# Decisions\n\n- \"Quoted\" choice without a date\n- 100% coverage is not a goal\n- 2020-02-02: Dated choice\n",
    )
    .unwrap();
    let out = sb(&home, &repo, &["task", "archive", "--older-than", "30"]);
    assert!(out.contains("1 decision(s)"), "{out}");
    let kept = fs::read_to_string(&file).unwrap();
    assert!(
        kept.contains("Quoted") && kept.contains("100%") && !kept.contains("Dated choice"),
        "{kept}"
    );
    // The plain search, used when the index does not answer, finds archived entries as well.
    let dossiers = Home { root: home }.dossiers().unwrap();
    let found = secondbrain::ops::search_text(&dossiers, "dated CHOICE").unwrap();
    assert!(found.contains("decision (archived) 2020-02-02"), "{found}");
}

/// A claim lives only while its task is in progress: closing or reopening the task ends it.
#[test]
fn a_task_that_leaves_doing_has_no_holder() {
    let home = temp("claim-home");
    let repo = git_repo("https://example.invalid/owner/claims.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "Claimed work"]);
    let store = Home { root: home.clone() };
    let dossier = store.dossiers().unwrap().remove(0);
    let claim = || {
        let mut task = dossier.task(1).unwrap();
        task.status = Status::Doing;
        task.claimed_by = Some("agent-a".into());
        task.claimed_until = Some(secondbrain::date::now_secs() + 3600);
        dossier.save_task(&task).unwrap();
    };

    claim();
    sb(&home, &repo, &["task", "set", "1", "--priority", "2"]);
    assert_eq!(
        dossier.task(1).unwrap().claimed_by.as_deref(),
        Some("agent-a"),
        "other changes keep the claim"
    );
    for args in [
        &["task", "done", "1"][..],
        &["task", "set", "1", "--status", "todo"],
        &["task", "set", "1", "--status", "blocked"],
    ] {
        claim();
        sb(&home, &repo, args);
        let task = dossier.task(1).unwrap();
        assert!(
            task.claimed_by.is_none() && task.claimed_until.is_none(),
            "{args:?}"
        );
        let list = sb(&home, &repo, &["task", "list", "--all"]);
        assert!(!list.contains("held by"), "{list}");
    }
}

#[test]
fn a_filtered_task_list_names_the_blocker_it_does_not_show() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/waits.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    sb(&home, &repo, &["task", "add", "First"]);
    sb(
        &home,
        &repo,
        &["task", "add", "Second", "--blocked-by", "1"],
    );
    sb(&home, &repo, &["task", "set", "2", "--status", "blocked"]);
    let home = Home { root: home };
    let list = || {
        let reply = secondbrain::mcp::handle(
            &home,
            &repo,
            &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "list_tasks", "arguments": {"status": "blocked"}}}),
        )
        .unwrap();
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let text = list();
    assert!(text.contains("Second · waits for #1"), "{text}");
    assert!(!text.contains("First"), "{text}");
    sb(&home.root, &repo, &["task", "done", "1"]);
    let text = list();
    assert!(
        text.contains("Second") && !text.contains("waits for"),
        "{text}"
    );
}
