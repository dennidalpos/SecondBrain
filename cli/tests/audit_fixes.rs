//! Regression tests for task numbering, archiving, export targets, bundled skills and
//! pointer files, on temporary homes and temporary Git repositories.

mod temp;

use clap::Parser;
use secondbrain::cli::{Cli, run};
use secondbrain::doctor::{self, Options, State};
use secondbrain::mcp_install::{Dirs, Launch, Overrides};
use secondbrain::store::Home;
use secondbrain::task::Status;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    temp::folder("fix", name)
}

fn git_repo(remote: &str) -> PathBuf {
    let p = temp("repo");
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&p)
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", remote]);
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
    let moved = d.renumber_duplicates().unwrap();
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
fn bundled_skills_cannot_be_removed_or_replaced() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/skills.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["skill", "update"]);
    let stored = home
        .join("skills")
        .join("review-checklist")
        .join("SKILL.md");
    let before = fs::read_to_string(&stored).unwrap();

    let removed = sb_err(&home, &repo, &["skill", "remove", "review-checklist"]);
    assert!(removed.contains("shipped with sb"), "{removed}");
    assert!(stored.is_file());

    let file = temp("skill-src").join("SKILL.md");
    fs::write(&file, "---\nname: x\ndescription: Mine\n---\nBody\n").unwrap();
    let replaced = sb_err(
        &home,
        &repo,
        &[
            "skill",
            "add",
            "review-checklist",
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(replaced.contains("shipped with sb"), "{replaced}");
    assert_eq!(fs::read_to_string(&stored).unwrap(), before);

    // Other names still work.
    sb(
        &home,
        &repo,
        &[
            "skill",
            "add",
            "my-review",
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(sb(&home, &repo, &["skill", "remove", "my-review"]).contains("Removed"));
}

#[test]
fn doctor_fix_does_not_create_pointer_files_left_out() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/pointers.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--files", "agents"]);
    assert!(repo.join("AGENTS.md").is_file());
    assert!(!repo.join("CLAUDE.md").exists());

    let user = temp("user");
    let dirs = Dirs {
        config: user.join("config"),
        local: None,
        overrides: Overrides::default(),
        home: user,
    };
    let launch = Launch {
        command: std::env::current_exe().unwrap().display().to_string(),
        sb_home: Some(home.display().to_string()),
    };
    let found = doctor::run(
        &Home {
            root: home.to_path_buf(),
        },
        &Options {
            fix: true,
            launch: &launch,
            dirs: &dirs,
            external: false,
        },
    )
    .unwrap();
    assert!(!repo.join("CLAUDE.md").exists());
    assert!(!repo.join("GEMINI.md").exists());
    for name in ["CLAUDE.md", "GEMINI.md"] {
        assert!(
            found.iter().any(|f| f.state == State::Manual
                && f.text.contains(&format!("{name} is missing"))
                && f.text.contains("sb add")),
            "{found:?}"
        );
    }

    // The command in the finding creates the file when the user wants it.
    let root = repo.display().to_string();
    sb(&home, &repo, &["add", &root, "--files", "claude"]);
    assert_eq!(
        fs::read_to_string(repo.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
}

#[test]
fn mcp_tools_reject_mistyped_optional_arguments() {
    use serde_json::{Value, json};
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/mcp-types.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let h = Home::resolve(Some(&home)).unwrap();
    let call = |name: &str, args: Value| -> Value {
        secondbrain::mcp::handle(
            &h,
            &repo,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}),
        )
        .unwrap()["result"]
            .clone()
    };
    let error = |result: &Value| {
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_string()
    };

    // A repository that is not a string must not fall back to the server's own checkout.
    let r = call("add_task", json!({"title": "Wrong target", "repo": 123}));
    assert!(error(&r).contains("repo must be a string"));
    let r = call(
        "add_task",
        json!({"title": "Flag as text", "needs_user": "yes"}),
    );
    assert!(error(&r).contains("needs_user must be a boolean"));
    let r = call("add_task", json!({"title": "Body as list", "body": ["x"]}));
    assert!(error(&r).contains("body must be a string"));
    let r = call("list_tasks", json!({"status": 3}));
    assert!(error(&r).contains("status must be a string"));
    let r = call("list_tasks", json!([1, 2]));
    assert!(error(&r).contains("arguments must be a JSON object"));
    let listed = call("list_tasks", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    assert!(
        !listed["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Wrong target"),
        "no task was created by the rejected calls"
    );

    // null arguments still mean none.
    let r = call("list_tasks", Value::Null);
    assert_eq!(r["isError"], false, "{r}");

    // A named repository that does not resolve is an error, not the general rules alone.
    let r = call("get_rules", json!({"repo": "example.invalid/acme/missing"}));
    error(&r);
    let r = call("get_rules", json!({}));
    assert_eq!(r["isError"], false, "{r}");
}

/// A BEGIN marker without its END (or a second one) leaves no safe block to replace: taking
/// everything up to the next END would delete the text a person wrote in between.
#[test]
fn damaged_block_markers_never_cost_the_users_text() {
    const BEGIN: &str = "<!-- secondbrain:begin -->";
    const END: &str = "<!-- secondbrain:end -->";
    let home = temp("markers-home");
    let repo = git_repo("https://example.invalid/owner/markers.git");
    let agents = repo.join("AGENTS.md");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);

    let unclosed = format!("# Mine\n{BEGIN}\nMy own rules\n");
    fs::write(&agents, &unclosed).unwrap();
    let error = sb_err(&home, &repo, &["add", "--files", "agents"]);
    assert!(error.contains("SecondBrain markers"), "{error}");
    assert_eq!(fs::read_to_string(&agents).unwrap(), unclosed);

    let doubled = format!("# Mine\n{BEGIN}\nMy own rules\n{BEGIN}\nold\n{END}\n");
    fs::write(&agents, &doubled).unwrap();
    let out = sb(&home, &repo, &["rules", "sync"]);
    assert!(
        out.contains("skipped") && out.contains("0 file(s) updated"),
        "{out}"
    );
    assert_eq!(fs::read_to_string(&agents).unwrap(), doubled);
    let out = sb(&home, &repo, &["unlink"]);
    assert!(out.contains("remove the block by hand"), "{out}");
    assert!(out.contains("Unlinked"), "{out}");
    assert_eq!(fs::read_to_string(&agents).unwrap(), doubled);

    sb(&home, &repo, &["add", "--no-files"]);
    fs::write(&agents, format!("# Mine\n\n{BEGIN}\nold\n{END}\n")).unwrap();
    sb(&home, &repo, &["rules", "sync"]);
    sb(&home, &repo, &["unlink"]);
    assert_eq!(fs::read_to_string(&agents).unwrap(), "# Mine\n");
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

#[test]
fn check_stops_when_the_sources_cannot_be_read() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/unread-sources.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    assert!(sb(&home, &repo, &["check"]).contains("No findings"));

    fs::write(
        dossier_dir(&home).join("kb.db"),
        "not a database ".repeat(100),
    )
    .unwrap();
    let error = sb_err(&home, &repo, &["check"]);
    assert!(error.contains("cannot read the sources"), "{error}");
    assert!(error.contains("sb doctor"), "{error}");
}

#[test]
fn unreadable_rules_never_empty_the_managed_blocks() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/linked.git");
    let other = git_repo("https://example.invalid/acme/not-linked.git");
    sb(&home, &repo, &["init"]);
    fs::write(home.join("rules.md"), "Keep this rule.\n").unwrap();
    sb(&home, &repo, &["add"]);
    let agents = fs::read_to_string(repo.join("AGENTS.md")).unwrap();
    assert!(agents.contains("Keep this rule."), "{agents}");

    fs::write(home.join("rules.md"), b"Keep \xff this rule.\n").unwrap();
    for args in [
        &["rules", "sync"][..],
        &["rules", "sync", "--agent-file", "AGENTS.md"],
        &["rules", "show"],
    ] {
        let error = sb_err(&home, &repo, args);
        assert!(error.contains("rules.md"), "{args:?}: {error}");
    }
    assert_eq!(fs::read_to_string(repo.join("AGENTS.md")).unwrap(), agents);

    // A checkout is not left half linked.
    sb_err(&home, &other, &["add"]);
    assert!(!other.join("AGENTS.md").exists());
    assert_eq!(fs::read_dir(home.join("repos")).unwrap().count(), 1);

    // A client can still connect.
    let reply = secondbrain::mcp::handle(
        &Home { root: home },
        &repo,
        &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    )
    .unwrap();
    assert!(reply["result"]["protocolVersion"].is_string(), "{reply}");
}

#[test]
fn rules_sync_goes_on_after_a_file_it_cannot_write() {
    let home = temp("home");
    let first = git_repo("https://example.invalid/acme/a.git");
    let second = git_repo("https://example.invalid/acme/b.git");
    sb(&home, &first, &["init"]);
    sb(&home, &first, &["add"]);
    sb(&home, &second, &["add"]);
    fs::write(home.join("rules.md"), "A new rule.\n").unwrap();

    // Windows refuses to replace a read-only file, Unix to write in a read-only folder.
    let locked = if cfg!(windows) {
        first.join("AGENTS.md")
    } else {
        first.clone()
    };
    let before = fs::metadata(&locked).unwrap().permissions();
    let mut read_only = before.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&locked, read_only).unwrap();
    let error = sb_err(&home, &first, &["rules", "sync"]);
    fs::set_permissions(&locked, before).unwrap();

    assert!(error.contains("1 file(s) updated."), "{error}");
    assert!(error.contains("1 file(s) could not be written"), "{error}");
    let has_rule = |repo: &Path| {
        fs::read_to_string(repo.join("AGENTS.md"))
            .unwrap()
            .contains("A new rule.")
    };
    assert!(!has_rule(&first));
    assert!(has_rule(&second));
    assert!(sb(&home, &first, &["rules", "sync"]).contains("1 file(s) updated."));
    assert!(has_rule(&first));
}

#[test]
fn rules_show_refuses_an_unknown_repository() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/known.git");
    sb(&home, &repo, &["init"]);
    let error = sb_err(&home, &repo, &["rules", "show", "--repo", "mistyped"]);
    assert!(error.contains("unknown repository 'mistyped'"), "{error}");
    // A checkout that is not linked still gets the general rules.
    assert!(sb(&home, &repo, &["rules", "show"]).contains("## General rules"));
}

#[test]
fn sync_leaves_out_the_previous_context() {
    let home = temp("home");
    let repo = git_repo("https://example.invalid/acme/backup.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add", "--no-files"]);
    let dossier = dossier_dir(&home);
    fs::write(dossier.join("context.md.bak"), "The old state.\n").unwrap();
    // A data folder of an earlier version, whose ignore file lacks the line.
    let ignore = home.join(".gitignore");
    let old = fs::read_to_string(&ignore)
        .unwrap()
        .replace("/repos/*/context.md.bak\n", "");
    fs::write(&ignore, old).unwrap();

    secondbrain::sync::ensure_ignore(&Home { root: home.clone() }).unwrap();
    let out = Command::new("git")
        .arg("-C")
        .arg(&home)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    let listed = String::from_utf8(out.stdout).unwrap();
    assert!(listed.contains("repo.json"), "{listed}");
    assert!(!listed.contains("context.md.bak"), "{listed}");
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
    assert!(!list().contains("waits for"));
}
