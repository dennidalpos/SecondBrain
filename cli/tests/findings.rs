//! Findings, and the round of `sb orchestrate` that turns new tasks into them.

mod repo;
mod support;
mod temp;

use repo::{git_repo, sb, sb_err};
use secondbrain::store::{Dossier, Home};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// A data folder and a linked repository with the tasks `titles`.
fn setup(name: &str, titles: &[&str]) -> (PathBuf, PathBuf, Dossier) {
    let home = temp::folder("findings", "home");
    let repo = git_repo(&format!("https://example.invalid/acme/{name}.git"));
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    for title in titles {
        sb(&home, &repo, &["task", "add", title]);
    }
    let dossier = Home { root: home.clone() }
        .resolve_repo(None, &repo)
        .unwrap();
    (home, repo, dossier)
}

fn mcp(home: &Path, repo: &Path, name: &str, args: Value) -> (bool, String) {
    let home = Home {
        root: home.to_path_buf(),
    };
    let reply = secondbrain::mcp::handle(
        &home,
        repo,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
    )
    .unwrap();
    let result = &reply["result"];
    (
        result["isError"] == true,
        result["content"][0]["text"].as_str().unwrap().to_string(),
    )
}

/// The file in `folder` of the dossier whose name starts with `prefix`.
fn file(dossier: &Dossier, folder: &str, prefix: &str) -> PathBuf {
    fs::read_dir(dossier.dir.join(folder))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix))
        .unwrap()
}

#[test]
fn an_open_round_stores_every_new_task_as_a_finding() {
    let (home, repo, dossier) = setup("round", &["First", "Second", "Later"]);
    let goal = "Publish the release by Friday";
    let started = sb(
        &home,
        &repo,
        &["orchestrate", "--start", goal, "--tasks", "1,2"],
    );
    assert!(started.contains("2 task(s)"), "{started}");

    let cli = sb(
        &home,
        &repo,
        &["task", "add", "From a terminal", "--body", "Kept text"],
    );
    assert!(cli.contains("Stored as finding #4, not as a task"), "{cli}");
    assert!(cli.contains("sb finding promote 4"), "{cli}");
    let (failed, text) = mcp(
        &home,
        &repo,
        "add_task",
        json!({"title": "From a client", "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(!failed && text.contains("Stored as finding #5"), "{text}");

    let tasks = sb(&home, &repo, &["task", "list", "--all"]);
    assert!(!tasks.contains("From a"), "{tasks}");
    let findings = sb(&home, &repo, &["finding", "list"]);
    assert!(findings.contains("From a terminal"), "{findings}");
    assert!(findings.contains("From a client"), "{findings}");
    let shown = sb(&home, &repo, &["finding", "show", "4"]);
    assert!(shown.contains("Kept text"), "{shown}");
    let wrong = sb_err(&home, &repo, &["task", "show", "4"]);
    assert!(wrong.contains("sb finding show 4"), "{wrong}");

    // A later process sees the same round; the overviews name findings only as a number.
    let out = sb(&home, &repo, &["orchestrate"]);
    let list = out
        .strip_suffix(&sb(&home, &repo, &["guide", "orchestrate"]))
        .unwrap();
    assert!(list.contains(goal), "{list}");
    assert!(list.contains("2 of 2 task(s) still open"), "{list}");
    assert!(
        list.contains("Not in this round, leave them alone: 1"),
        "{list}"
    );
    assert!(list.contains("not part of the work: 2"), "{list}");
    let context = sb(&home, &repo, &["context"]);
    assert!(context.contains(goal), "{context}");
    assert!(context.contains("Findings stored: 2"), "{context}");
    for text in [list, &context] {
        assert!(!text.contains("From a"), "{text}");
    }

    let twice = sb_err(&home, &repo, &["orchestrate", "--start", "Another"]);
    assert!(twice.contains(goal), "{twice}");
    let closed = sb(&home, &repo, &["orchestrate", "--close"]);
    assert!(closed.contains("3 open task(s), 2 finding(s)"), "{closed}");
    let added = sb(&home, &repo, &["task", "add", "After the round"]);
    assert!(added.contains("Created #6"), "{added}");
    assert_eq!(dossier.tasks().unwrap().len(), 4);
    let none = sb_err(&home, &repo, &["orchestrate", "--close"]);
    assert!(none.contains("no round is open"), "{none}");
}

#[test]
fn a_round_is_complete_when_only_the_owner_can_go_on() {
    let (home, repo, dossier) = setup("complete", &["Ready", "Unprepared", "Waits for two"]);
    let store = Home { root: home.clone() };
    support::confirm(&store, &dossier, 1);
    support::confirm(&store, &dossier, 3);
    sb(&home, &repo, &["task", "set", "3", "--blocked-by", "2"]);
    sb(&home, &repo, &["orchestrate", "--start", "Finish"]);
    let complete = "The round is complete";
    assert!(!sb(&home, &repo, &["orchestrate"]).contains(complete));
    sb(&home, &repo, &["task", "claim", "1", "--by", "agent"]);
    assert!(!sb(&home, &repo, &["orchestrate"]).contains(complete));
    sb(&home, &repo, &["task", "done", "1"]);
    let out = sb(&home, &repo, &["orchestrate"]);
    assert!(out.contains("cannot go on without the owner"), "{out}");
    assert!(out.contains("Unprepared"), "{out}");
    sb(&home, &repo, &["task", "done", "2"]);
    sb(&home, &repo, &["task", "done", "3"]);
    let out = sb(&home, &repo, &["orchestrate"]);
    assert!(out.contains("no task of it is open"), "{out}");
}

#[test]
fn a_damaged_round_never_opens_the_list_again() {
    let (home, repo, dossier) = setup("damaged", &["First"]);
    sb(&home, &repo, &["orchestrate", "--start", "Finish"]);
    fs::write(dossier.dir.join("runs/round.json"), "{").unwrap();
    let error = sb_err(&home, &repo, &["task", "add", "New"]);
    assert!(error.contains("sb orchestrate --close"), "{error}");
    assert_eq!(dossier.tasks().unwrap().len(), 1);
    sb(&home, &repo, &["orchestrate", "--close"]);
    sb(&home, &repo, &["task", "add", "New"]);
}

#[test]
fn a_finding_is_promoted_or_dropped() {
    let (home, repo, dossier) = setup("promote", &["First"]);
    let (failed, text) = mcp(
        &home,
        &repo,
        "add_finding",
        json!({"title": "Odd warning", "body": "Seen in the log", "found_in": 1, "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(!failed, "{text}");
    sb(
        &home,
        &repo,
        &["finding", "add", "Broken", "--stops", "build"],
    );
    sb(&home, &repo, &["finding", "add", "Not needed"]);
    let list = sb(&home, &repo, &["finding", "list"]);
    assert!(list.starts_with("#3"), "what stops the work first: {list}");
    assert!(
        list.contains("stops the work: the build is broken"),
        "{list}"
    );
    assert!(list.contains("found in #1"), "{list}");

    sb(&home, &repo, &["finding", "drop", "4"]);
    assert!(!sb(&home, &repo, &["finding", "list"]).contains("Not needed"));
    let all = sb(&home, &repo, &["finding", "list", "--all", "--json"]);
    let all: Value = serde_json::from_str(&all).unwrap();
    assert_eq!(all[2]["dropped"], true, "{all}");
    assert_eq!(all[1]["found_in"], 1, "{all}");
    assert!(sb_err(&home, &repo, &["finding", "drop", "4"]).contains("already"));

    // Only what stops the work joins an open round.
    sb(&home, &repo, &["orchestrate", "--start", "Finish"]);
    let out = sb(&home, &repo, &["finding", "promote", "2"]);
    assert!(out.contains("waits for the next one"), "{out}");
    let (_, out) = mcp(
        &home,
        &repo,
        "promote_finding",
        json!({"id": 3, "by": "anthropic -> sonnet 5.6"}),
    );
    assert!(out.contains("part of the open round"), "{out}");
    let round = sb(&home, &repo, &["orchestrate"]);
    assert!(round.contains("2 of 2 task(s) still open"), "{round}");

    let task = dossier.task(2).unwrap();
    assert_eq!(
        (task.title.as_str(), task.body.as_str()),
        ("Odd warning", "Seen in the log")
    );
    assert_eq!(dossier.tasks().unwrap().len(), 3);
    assert!(sb_err(&home, &repo, &["finding", "show", "2"]).contains("no finding #2"));
}

#[test]
fn a_task_becomes_a_finding_with_its_number_and_text() {
    let (home, repo, dossier) = setup("move", &["Rare case", "Depends on it", "In work"]);
    sb(&home, &repo, &["task", "set", "1", "--body", "All details"]);
    sb(&home, &repo, &["task", "set", "2", "--blocked-by", "1"]);
    let move_it = ["finding", "add", "--move-task", "1"];
    let refused = sb_err(&home, &repo, &move_it);
    assert!(refused.contains("task #2 waits for #1"), "{refused}");
    support::confirm(&Home { root: home.clone() }, &dossier, 3);
    sb(&home, &repo, &["task", "claim", "3", "--by", "agent"]);
    let refused = sb_err(&home, &repo, &["finding", "add", "--move-task", "3"]);
    assert!(refused.contains("is doing"), "{refused}");

    sb(&home, &repo, &["task", "set", "2", "--blocked-by", ""]);
    sb(&home, &repo, &move_it);
    assert!(!sb(&home, &repo, &["task", "list"]).contains("Rare case"));
    let finding = dossier.finding(1).unwrap();
    assert_eq!(finding.body, "All details");
    let hits = sb(&home, &repo, &["search", "details"]);
    assert!(hits.contains("#1 finding Rare case"), "{hits}");
    let export = home.join("export.md");
    let note = sb(&home, &repo, &["export", "--out", export.to_str().unwrap()]);
    assert!(note.contains("Left out 1 finding(s)"), "{note}");

    // Its number is not given to another task, and it comes back as it was.
    assert!(sb(&home, &repo, &["task", "add", "New"]).contains("#4"));
    sb(&home, &repo, &["finding", "promote", "1"]);
    assert_eq!(dossier.task(1).unwrap().body, "All details");
}

/// What a sync of two machines can bring together.
#[test]
fn reconcile_settles_findings_and_tasks_of_two_machines() {
    let (home, repo, dossier) = setup("machines", &["First", "Second", "Third"]);
    // The other machine gave the number of a task to a finding.
    sb(&home, &repo, &["finding", "add", "Same number"]);
    let path = file(&dossier, "findings", "0004");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replacen("id: 4\n", "id: 1\n", 1)).unwrap();
    // It also made a task a finding that is a blocker here.
    sb(&home, &repo, &["task", "set", "3", "--blocked-by", "2"]);
    let blocker = file(&dossier, "tasks", "0002");
    let moved = dossier
        .dir
        .join("findings")
        .join(blocker.file_name().unwrap());
    fs::rename(&blocker, &moved).unwrap();

    let done = dossier.reconcile().unwrap();
    assert_eq!(done.restored, [(2, "Second".to_string())]);
    assert_eq!(done.renumbered, [(1, 4, "Same number".to_string())]);
    assert_eq!(dossier.task(1).unwrap().title, "First");
    assert_eq!(dossier.finding(4).unwrap().title, "Same number");
    assert_eq!(dossier.task(3).unwrap().blocked_by, [2]);
}

#[test]
fn a_pack_does_not_bring_back_a_task_that_is_a_finding() {
    let (home, repo, dossier) = setup("pack", &["Stays", "Set aside"]);
    let pack = home.join("dossier.sqlite");
    let pack = pack.to_str().unwrap();
    sb(
        &home,
        &repo,
        &["export", "--format", "sqlite", "--out", pack],
    );
    sb(&home, &repo, &["finding", "add", "--move-task", "2"]);
    sb(&home, &repo, &["import", "--pack", pack]);
    assert_eq!(dossier.tasks().unwrap().len(), 1);
    assert_eq!(dossier.finding(2).unwrap().title, "Set aside");

    // Equal to the pack means one copy there, as a task.
    sb(&home, &repo, &["import", "--pack", pack, "--replace"]);
    assert_eq!(dossier.task(2).unwrap().title, "Set aside");
    assert!(dossier.findings().unwrap().is_empty());
}
