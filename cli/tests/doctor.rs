//! `sb doctor` on a temporary home, temporary repositories and temporary client folders.

mod profile;
mod temp;

use clap::Parser;
use profile::isolated;
use secondbrain::cli::{Cli, run};
use secondbrain::doctor::{self, Options, State};
use secondbrain::mcp_install::{Dirs, Launch, Overrides};
use secondbrain::store::Home;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    temp::folder("doc", name)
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

fn check(home: &Path, dirs: &Dirs, fix: bool) -> Vec<doctor::Finding> {
    let launch = Launch {
        command: std::env::current_exe().unwrap().display().to_string(),
        sb_home: Some(home.display().to_string()),
    };
    doctor::run(
        &Home {
            root: home.to_path_buf(),
        },
        &Options {
            fix,
            launch: &launch,
            dirs,
            external: false,
        },
    )
    .unwrap()
}

fn dirs() -> Dirs {
    let home = temp("user");
    Dirs {
        config: home.join("config"),
        local: None,
        overrides: Overrides::default(),
        home,
    }
}

#[test]
fn finds_a_packaged_claude_desktop_registration() {
    let mut dirs = dirs();
    let local = dirs.home.join("local");
    dirs.local = Some(local.clone());
    let config =
        local.join("Packages/Claude_test/LocalCache/Roaming/Claude/claude_desktop_config.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        r#"{"mcpServers":{"secondbrain":{"command":"sb","args":["mcp"]}}}"#,
    )
    .unwrap();
    let client = secondbrain::mcp_install::find("claude-desktop").unwrap();
    assert_eq!(
        secondbrain::mcp_install::config_path(&client, &dirs),
        Some(config)
    );
    assert_eq!(
        secondbrain::mcp_install::registration(&client, &dirs, false)
            .unwrap()
            .map(|found| (found.command, found.home)),
        Some(("sb".into(), None))
    );
}

#[test]
fn clean_setup_has_no_findings() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/clean.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    assert!(check(&home, &dirs(), false).is_empty());
}

#[test]
fn forgets_missing_checkouts_and_rewrites_stale_blocks() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/drift.git");
    let gone = git_repo("https://github.com/acme/drift.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    sb(&home, &gone, &["add"]);
    fs::remove_dir_all(&gone).unwrap();
    fs::remove_file(repo.join("CLAUDE.md")).unwrap();
    fs::write(
        home.join("rules.md"),
        "# Rules\n\n- A new rule that the linked block does not have yet.\n",
    )
    .unwrap();
    let d = dirs();

    let before = fs::read_to_string(repo.join("AGENTS.md")).unwrap();
    let found = check(&home, &d, false);
    assert_eq!(found.len(), 3, "{found:?}");
    let fixable = found.iter().filter(|f| f.state == State::Fixable).count();
    assert_eq!(fixable, 2, "{found:?}");
    // A missing pointer file may be deliberate: it is reported with the command, never recreated.
    let missing = |findings: &[doctor::Finding]| {
        findings.iter().any(|f| {
            f.state == State::Manual
                && f.text.contains("CLAUDE.md is missing")
                && f.text.contains("--files claude")
        })
    };
    assert!(missing(&found), "{found:?}");
    assert_eq!(fs::read_to_string(repo.join("AGENTS.md")).unwrap(), before);
    assert!(!repo.join("CLAUDE.md").exists());

    let fixed = check(&home, &d, true);
    assert_eq!(
        fixed.iter().filter(|f| f.state == State::Fixed).count(),
        2,
        "{fixed:?}"
    );
    assert!(missing(&fixed), "{fixed:?}");
    assert!(
        fs::read_to_string(repo.join("AGENTS.md"))
            .unwrap()
            .contains("A new rule")
    );
    assert!(!repo.join("CLAUDE.md").exists());
    let after = check(&home, &d, false);
    assert!(after.len() == 1 && missing(&after), "{after:?}");
}

#[test]
fn reports_what_needs_a_decision() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/moved.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args([
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/renamed.git",
        ])
        .status()
        .unwrap();
    let found = check(&home, &dirs(), true);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].state, State::Manual);
    assert!(found[0].text.contains("github.com/acme/renamed"));
    assert!(doctor::unresolved(&found));
}

#[test]
fn suggests_forget_for_a_folder_that_now_belongs_to_another_dossier() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/upstream.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    // The checkout moves to a fork, which is linked too: the folder is in both dossiers.
    let set_url = |dir: &Path, url: &str| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["remote", "set-url", "origin", url])
                .status()
                .unwrap()
                .success()
        )
    };
    set_url(&repo, "https://github.com/acme/fork.git");
    sb(&home, &repo, &["add"]);

    let found = check(&home, &dirs(), true);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].state, State::Manual);
    assert_eq!(found[0].scope, "github.com/acme/upstream");
    assert!(
        found[0]
            .text
            .contains("now a checkout of github.com/acme/fork")
            && found[0]
                .text
                .contains("`sb forget github.com/acme/upstream`"),
        "{found:?}"
    );

    // Following the advice clears the finding and keeps the fork's dossier.
    sb(&home, &repo, &["forget", "github.com/acme/upstream"]);
    assert!(check(&home, &dirs(), false).is_empty());
    assert!(sb(&home, &repo, &["repos"]).contains("github.com/acme/fork"));
}

#[test]
fn does_not_suggest_forget_while_another_checkout_still_holds_the_dossier() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/upstream.git");
    let other = git_repo("https://github.com/acme/upstream.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    sb(&home, &other, &["add"]);
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "remote",
                "set-url",
                "origin",
                "https://github.com/acme/fork.git"
            ])
            .status()
            .unwrap()
            .success()
    );
    sb(&home, &repo, &["add"]);

    let found = check(&home, &dirs(), false);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].state, State::Manual);
    assert!(
        found[0].text.contains("found github.com/acme/fork")
            && !found[0].text.contains("sb forget"),
        "{found:?}"
    );
}

#[test]
fn repairs_an_mcp_entry_that_points_nowhere() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/mcp.git");
    sb(&home, &repo, &["init"]);
    let d = dirs();
    let file = d.config.join("Claude").join("claude_desktop_config.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let stale = temp("missing").join("old");
    fs::write(
        &file,
        format!(
            r#"{{"mcpServers":{{"secondbrain":{{"command":"C:/nowhere/sb.exe","args":["mcp"],"env":{{"SB_HOME":{}}}}},"other":{{"command":"x"}}}}}}"#,
            serde_json::to_string(&stale.display().to_string()).unwrap()
        ),
    )
    .unwrap();

    let found = check(&home, &d, false);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].state, State::Fixable);

    let fixed = check(&home, &d, true);
    assert!(fixed.iter().all(|f| f.state == State::Fixed), "{fixed:?}");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"other\""), "other servers are kept");
    assert!(!text.contains("nowhere"));
    assert!(check(&home, &d, false).is_empty());
}

#[test]
fn an_mcp_repair_changes_only_what_is_broken() {
    let home = temp("home");
    let other = temp("other-home");
    let repo = git_repo("https://github.com/acme/mcp-parts.git");
    sb(&home, &repo, &["init"]);
    sb(&other, &repo, &["init"]);
    let d = dirs();
    let file = d.home.join(".copilot").join("mcp-config.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // A file from an earlier first change: the copy of this one must not depend on it.
    let first = file.with_file_name("mcp-config.json.sb-backup");
    fs::write(&first, "{}").unwrap();
    let mut config = serde_json::json!({"mcpServers": {"secondbrain": {
        "command": "C:/nowhere/sb.exe",
        "args": ["mcp"],
        "tools": ["get_context"],
        "timeout": 5000,
        "env": {"SB_HOME": other.display().to_string(), "TOKEN": "x"}
    }}});
    let original = config.to_string();
    fs::write(&file, &original).unwrap();

    let found = check(&home, &d, true);
    assert!(
        has(&found, State::Fixed, "(backup: ")
            && has(&found, State::Manual, "the client reads other data"),
        "{found:?}"
    );
    let read = || -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap()
    };
    let now = read();
    let command = now["mcpServers"]["secondbrain"]["command"].clone();
    assert_ne!(command, "C:/nowhere/sb.exe");
    config["mcpServers"]["secondbrain"]["command"] = command;
    assert_eq!(now, config, "only the command changed");
    let fixed = found.iter().find(|f| f.state == State::Fixed).unwrap();
    let backup = fixed.text.split("(backup: ").nth(1).unwrap();
    let backup = backup.strip_suffix(')').unwrap();
    assert_eq!(fs::read_to_string(backup).unwrap(), original);
    assert_eq!(fs::read_to_string(&first).unwrap(), "{}");
}

#[test]
fn client_variables_do_not_lead_a_repair_out_of_the_temporary_folders() {
    // A profile whose registration is broken for every client that a variable can move.
    let profile = temp("profile");
    let json = r#"{"mcpServers":{"secondbrain":{"command":"C:/nowhere/sb.exe","args":["mcp"]}}}"#;
    let toml = "[mcp_servers.secondbrain]\ncommand = 'C:/nowhere/sb.exe'\nargs = ['mcp']\n";
    let files = [
        (".claude.json", json),
        ("claude_desktop_config.json", json),
        ("config.toml", toml),
        ("mcp-config.json", json),
        ("devin/mcp_config.json", json),
        (".gemini/settings.json", json),
    ];
    for (name, text) in files {
        let path = profile.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "repairs_an_mcp_entry_that_points_nowhere"]);
    for name in [
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_DESKTOP_CONFIG_DIR",
        "CODEX_HOME",
        "COPILOT_HOME",
        "DEVIN_CONFIG_HOME",
        "GEMINI_CLI_HOME",
    ] {
        child.env(name, &profile);
    }
    let output = child.output().unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && out.contains("1 passed"),
        "{out}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (name, text) in files {
        assert_eq!(fs::read_to_string(profile.join(name)).unwrap(), text);
    }
    // Four files and two folders: no backup or settings file was added.
    assert_eq!(fs::read_dir(&profile).unwrap().count(), files.len());
}

#[test]
fn renumbers_a_duplicate_task_id() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/dup.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    sb(&home, &repo, &["task", "add", "First"]);
    let tasks = fs::read_dir(home.join("repos"))
        .unwrap()
        .map(|e| e.unwrap().path().join("tasks"))
        .find(|p| p.is_dir())
        .unwrap();
    let first = fs::read_dir(&tasks)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "md"))
        .unwrap();
    let text = fs::read_to_string(&first).unwrap();
    fs::write(
        tasks.join("0001-second.md"),
        text.replace("task_key: \"", "task_key: \"second-")
            .replace("First", "Second"),
    )
    .unwrap();
    let d = dirs();

    let found = check(&home, &d, false);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].state, State::Fixable);
    assert!(tasks.join("0001-second.md").exists());

    let fixed = check(&home, &d, true);
    assert!(fixed.iter().all(|f| f.state == State::Fixed), "{fixed:?}");
    let data = Home { root: home.clone() };
    let records = data
        .resolve_repo(None, &repo)
        .unwrap()
        .task_files()
        .unwrap();
    assert_eq!(
        records.iter().map(|(_, task)| task.id).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(
        tasks.join("0001-second.md").exists(),
        "a task's file identity stays fixed"
    );
    assert!(check(&home, &d, false).is_empty());
}

#[test]
fn a_dependency_kept_only_by_number_is_never_guessed() {
    let home = Home {
        root: temp("ambiguous-home"),
    };
    home.init().unwrap();
    let repo = git_repo("https://example.invalid/fixtures/ambiguous.git");
    let d = home.create("example.invalid/fixtures/ambiguous").unwrap();
    let mut files = Vec::new();
    for (file, id, title, dependency) in [
        ("a.md", 1, "First", ""),
        ("b.md", 1, "Second", ""),
        (
            "c.md",
            2,
            "Dependent",
            "blocked_by: 1
",
        ),
    ] {
        let text = format!(
            "---
id: {id}
task_key: key-{id}-{file}
title: {title}
{dependency}---
"
        )
        .replace(".md", "");
        let path = d.tasks_dir().join(file);
        fs::write(&path, &text).unwrap();
        files.push((path, text));
    }
    let output = isolated(env!("CARGO_BIN_EXE_sb"), &temp("profile"))
        .current_dir(&repo)
        .arg("--home")
        .arg(&home.root)
        .arg("start")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && out.contains("dependency only by number"),
        "{out}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(d.ready_tasks().is_err());
    let fixed = check(&home.root, &dirs(), true);
    assert!(
        fixed
            .iter()
            .any(|f| f.state == State::Manual && f.text.contains("dependency only by number")),
        "{fixed:?}"
    );
    let error = d.reconcile().unwrap_err().to_string();
    assert!(error.contains("ambiguous blocker"), "{error}");
    for (path, text) in files {
        assert_eq!(fs::read_to_string(path).unwrap(), text);
    }
}

#[test]
fn data_of_older_versions_is_refused_and_left_alone() {
    let home = Home {
        root: temp("outdated-home"),
    };
    home.init().unwrap();
    let repo = git_repo("https://github.com/acme/Old.git");
    sb(&home.root, &repo, &["add", "--no-files"]);
    sb(&home.root, &repo, &["task", "add", "First"]);
    let d = home.resolve_repo(None, &repo).unwrap();
    let refused = |state: &str| {
        let found = check(&home.root, &dirs(), true);
        assert!(
            found.iter().any(|f| f.state == State::Manual
                && f.text.contains(state)
                && f.text.contains("SecondBrain 2.2.0")),
            "{state}: {found:?}"
        );
    };

    // A task file without a stable key.
    let (file, _) = d.task_files().unwrap().remove(0);
    let task = fs::read_to_string(&file).unwrap();
    let keyless: String = task
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("task_key:"))
        .collect();
    fs::write(&file, &keyless).unwrap();
    let error = format!("{:#}", d.tasks().unwrap_err());
    assert!(error.contains("SecondBrain 2.2.0"), "{error}");
    refused("no stable key");
    assert_eq!(fs::read_to_string(&file).unwrap(), keyless);
    fs::write(&file, &task).unwrap();
    let archive = d.dir.join("tasks-archive");
    fs::create_dir_all(&archive).unwrap();
    fs::write(
        archive.join("0009-done.md"),
        "---\nid: 9\ntask_key: done-9\ntitle: Done\nstatus: done\nblocked_by: 8\n---\n",
    )
    .unwrap();
    let found = check(&home.root, &dirs(), false);
    assert!(found.is_empty(), "{found:?}");

    // Checkout folders in repo.json.
    let meta = d.dir.join("repo.json");
    let text = fs::read_to_string(&meta).unwrap();
    let listed = text.replacen('{', "{\"paths\": [\"/work/old\"],", 1);
    fs::write(&meta, &listed).unwrap();
    let Err(error) = home.resolve_repo(None, &repo) else {
        panic!("checkout folders in repo.json must not be read");
    };
    assert!(format!("{error:#}").contains("paths.json"), "{error:#}");
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(&home.root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-q"]).status.success());
    let remote = temp("remote").display().to_string();
    assert!(git(&["init", "-q", "--bare", &remote]).status.success());
    let error = secondbrain::sync::run(&home, Some(&remote), true).unwrap_err();
    assert!(format!("{error:#}").contains("paths.json"), "{error:#}");
    assert!(
        !git(&["rev-parse", "--verify", "-q", "HEAD"])
            .status
            .success(),
        "nothing was committed"
    );
    assert_eq!(fs::read_to_string(&meta).unwrap(), listed);
    fs::write(&meta, &text).unwrap();

    // A folder with a name of 1.0.0: no second dossier is made beside it.
    let old = home.repos_dir().join("github.com--acme--Old");
    fs::rename(&d.dir, &old).unwrap();
    let Err(error) = home.find_or_create(&d.meta.identity) else {
        panic!("an old dossier folder must not be read");
    };
    let error = format!("{error:#}");
    assert!(
        error.contains("old name") && error.contains("SecondBrain 2.2.0"),
        "{error}"
    );
    refused("old name");
    assert!(old.is_dir() && !d.dir.exists());
}

/// The dossier of `identity` in `home`, for changing what it records.
fn dossier(home: &Path, identity: &str) -> secondbrain::store::Dossier {
    let home = Home {
        root: home.to_path_buf(),
    };
    home.find(identity).unwrap().unwrap()
}

fn has(findings: &[doctor::Finding], state: State, text: &str) -> bool {
    findings
        .iter()
        .any(|f| f.state == state && f.text.contains(text))
}

#[test]
fn sets_up_a_missing_home_and_restores_missing_rules() {
    let home = temp("home").join("new");
    let found = check(&home, &dirs(), false);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(has(&found, State::Fixable, "is not set up"), "{found:?}");
    assert!(!home.exists(), "a check writes nothing");
    let fixed = check(&home, &dirs(), true);
    assert!(has(&fixed, State::Fixed, "is not set up"), "{fixed:?}");
    assert!(check(&home, &dirs(), false).is_empty());

    fs::remove_file(home.join("rules.md")).unwrap();
    let found = check(&home, &dirs(), false);
    assert!(
        has(&found, State::Fixable, "rules.md is missing"),
        "{found:?}"
    );
    check(&home, &dirs(), true);
    assert!(home.join("rules.md").is_file());
}

#[test]
fn reports_dossier_folders_it_cannot_use_and_leaves_them_alone() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/twin.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    let original = dossier(&home, "github.com/acme/twin").dir;
    let repos = home.join("repos");
    let (copy, empty, broken) = (
        repos.join("zz-copy"),
        repos.join("zz-empty"),
        repos.join("zz-broken"),
    );
    for dir in [&copy, &empty, &broken] {
        fs::create_dir(dir).unwrap();
    }
    fs::copy(original.join("repo.json"), copy.join("repo.json")).unwrap();
    fs::write(broken.join("repo.json"), "{").unwrap();

    let found = check(&home, &dirs(), true);
    let of = |scope: &str| -> Vec<doctor::Finding> {
        found.iter().filter(|f| f.scope == scope).cloned().collect()
    };
    assert!(found.iter().all(|f| f.state == State::Manual), "{found:?}");
    assert!(
        has(&of("zz-copy"), State::Manual, "rename it by hand"),
        "{found:?}"
    );
    assert!(has(&found, State::Manual, "same identity as"), "{found:?}");
    assert!(
        has(&of("zz-empty"), State::Manual, "not a dossier"),
        "{found:?}"
    );
    assert!(
        has(&of("zz-broken"), State::Manual, "repo.json cannot be read"),
        "{found:?}"
    );
    assert!(copy.is_dir() && empty.is_dir() && original.is_dir());
    assert_eq!(fs::read_to_string(broken.join("repo.json")).unwrap(), "{");
}

/// A folder on a volume that is not there: an unused drive letter, or a mount folder.
fn offline_folder() -> Option<String> {
    if cfg!(windows) {
        ('D'..='Z')
            .rev()
            .map(|letter| format!("{letter}:\\"))
            .find(|root| {
                fs::metadata(root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
            .map(|root| format!("{root}work\\repo"))
    } else {
        Some("/mnt/sb-doctor-test-not-mounted/repo".into())
    }
}

#[test]
fn forgets_useless_checkout_records_but_keeps_an_offline_one() {
    const ID: &str = "github.com/acme/records";
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/records.git");
    let plain = git_repo("https://github.com/acme/records.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    sb(&home, &plain, &["add"]);
    fs::rename(plain.join(".git"), plain.join("git-moved")).unwrap();
    let mut d = dossier(&home, ID);
    let twice = format!("{}/", d.meta.paths[0]);
    d.meta.paths.push(twice);
    let offline = offline_folder();
    d.meta.paths.extend(offline.clone());
    d.save_meta().unwrap();
    let recorded = d.meta.paths.clone();

    let found = check(&home, &dirs(), false);
    assert!(
        has(&found, State::Fixable, "is recorded twice"),
        "{found:?}"
    );
    assert!(
        has(&found, State::Fixable, "is not a Git repository any more"),
        "{found:?}"
    );
    assert_eq!(dossier(&home, ID).meta.paths, recorded);

    let fixed = check(&home, &dirs(), true);
    assert_eq!(
        fixed.iter().filter(|f| f.state == State::Fixed).count(),
        2,
        "{fixed:?}"
    );
    let mut kept = vec![recorded[0].clone()];
    if let Some(offline) = offline {
        assert!(
            has(&fixed, State::Manual, "not available now, so it was kept"),
            "{fixed:?}"
        );
        kept.push(offline);
    }
    assert_eq!(dossier(&home, ID).meta.paths, kept);
    assert!(plain.join("AGENTS.md").is_file(), "the folder is untouched");
}

#[test]
fn compares_recorded_folders_with_the_case_rules_of_the_platform() {
    const ID: &str = "github.com/acme/cased";
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/cased.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    let mut d = dossier(&home, ID);
    let recorded = PathBuf::from(&d.meta.paths[0]);
    let name = recorded.file_name().unwrap().to_str().unwrap();
    let other = recorded.with_file_name(name.to_uppercase());
    d.meta.paths.push(other.display().to_string());
    d.save_meta().unwrap();

    let found = check(&home, &dirs(), false);

    // Where case counts, the second spelling names a folder that does not exist.
    let ignores_case = cfg!(any(windows, target_os = "macos"));
    assert_eq!(
        has(&found, State::Fixable, "is recorded twice"),
        ignores_case,
        "{found:?}"
    );
    assert_eq!(
        has(&found, State::Fixable, "no longer exists"),
        !ignores_case,
        "{found:?}"
    );
}

#[test]
fn keeps_a_checkout_that_git_cannot_read() {
    const ID: &str = "github.com/acme/refused";
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/refused.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    let recorded = dossier(&home, ID).meta.paths;
    let config = repo.join(".git").join("config");
    let good = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{good}broken [section\n")).unwrap();

    let found = check(&home, &dirs(), true);
    assert!(
        has(&found, State::Manual, "so the checkout was kept"),
        "{found:?}"
    );
    assert!(!has(&found, State::Fixed, "forget"), "{found:?}");
    assert_eq!(dossier(&home, ID).meta.paths, recorded);

    fs::write(&config, good).unwrap();
    assert!(check(&home, &dirs(), true).is_empty());
}

#[test]
fn leaves_the_blocks_alone_when_the_rules_cannot_be_read() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/unreadable-rules.git");
    sb(&home, &repo, &["init"]);
    fs::write(home.join("rules.md"), "Keep this rule.\n").unwrap();
    sb(&home, &repo, &["add"]);
    let agents = fs::read_to_string(repo.join("AGENTS.md")).unwrap();
    assert!(agents.contains("Keep this rule."), "{agents}");
    fs::write(home.join("rules.md"), b"Keep \xff this rule.\n").unwrap();

    let found = check(&home, &dirs(), true);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        has(&found, State::Manual, "cannot read shared rules"),
        "{found:?}"
    );
    assert_eq!(fs::read_to_string(repo.join("AGENTS.md")).unwrap(), agents);
}

#[test]
fn rebuilds_a_broken_index_but_never_a_broken_source_database() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/broken-db.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    let garbage = "not a database ".repeat(100);
    let index = home.join("index.db");
    let sources = dossier(&home, "github.com/acme/broken-db")
        .dir
        .join("kb.db");
    fs::write(&index, &garbage).unwrap();
    fs::write(&sources, &garbage).unwrap();

    let fixed = check(&home, &dirs(), true);
    assert_eq!(fixed.len(), 2, "{fixed:?}");
    assert!(
        has(&fixed, State::Fixed, "index.db does not answer"),
        "{fixed:?}"
    );
    assert!(
        has(&fixed, State::Manual, "kb.db does not answer"),
        "{fixed:?}"
    );
    assert!(!index.exists());
    assert_eq!(fs::read_to_string(&sources).unwrap(), garbage);
}

#[test]
fn reports_a_client_that_reads_another_data_folder() {
    let home = temp("home");
    let other = temp("other-home");
    let repo = git_repo("https://github.com/acme/two-homes.git");
    sb(&home, &repo, &["init"]);
    sb(&other, &repo, &["init"]);
    let d = dirs();
    let file = d.home.join(".cursor").join("mcp.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let config = serde_json::json!({"mcpServers": {"secondbrain": {
        "command": "sb", "args": ["mcp"], "env": {"SB_HOME": other.display().to_string()}
    }}})
    .to_string();
    fs::write(&file, &config).unwrap();

    let found = check(&home, &d, true);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].scope, "mcp cursor");
    assert!(
        has(&found, State::Manual, "the client reads other data"),
        "{found:?}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), config);
}

/// Copies the test program next to `data`, as `<data>/bin/<name>`: its default data folder.
fn program_of(data: &Path) -> String {
    let bin = data.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let name = if cfg!(windows) { "sb.exe" } else { "sb" };
    fs::copy(std::env::current_exe().unwrap(), bin.join(name)).unwrap();
    bin.join(name).display().to_string()
}

#[test]
fn reports_the_data_folder_of_the_arguments_and_of_the_program() {
    let home = temp("home");
    let other = temp("other-home");
    let repo = git_repo("https://github.com/acme/three-homes.git");
    sb(&home, &repo, &["init"]);
    sb(&other, &repo, &["init"]);
    let d = dirs();
    let file = d.home.join(".cursor").join("mcp.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let [ours, theirs] = [&home, &other].map(|root| root.display().to_string());
    let missing = other.join("missing").display().to_string();
    let command = program_of(&other);
    let env = serde_json::json!({"SB_HOME": ours});
    for (entry, expected) in [
        // `--home` wins over a right SB_HOME.
        (
            serde_json::json!({"command": "sb", "args": ["--home", theirs, "mcp"], "env": env}),
            Some("the client reads other data"),
        ),
        (
            serde_json::json!({"command": "sb", "args": [format!("--home={missing}"), "mcp"]}),
            Some("is not a SecondBrain folder"),
        ),
        (
            serde_json::json!({"command": command, "args": ["mcp"]}),
            Some("names no data folder"),
        ),
        (
            serde_json::json!({"command": "sb", "args": ["--home", ours, "mcp"]}),
            None,
        ),
        (
            serde_json::json!({"command": command, "args": ["mcp"], "env": env}),
            None,
        ),
    ] {
        let config = serde_json::json!({"mcpServers": {"secondbrain": entry}}).to_string();
        fs::write(&file, &config).unwrap();
        let found = check(&home, &d, true);
        assert_eq!(found.len(), expected.iter().len(), "{config}: {found:?}");
        if let Some(text) = expected {
            assert!(has(&found, State::Manual, text), "{found:?}");
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), config);
    }
}

#[test]
fn reports_a_client_configuration_it_cannot_read_and_a_disabled_entry() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/client-files.git");
    sb(&home, &repo, &["init"]);
    let d = dirs();
    let cursor = d.home.join(".cursor").join("mcp.json");
    let codex = d.home.join(".codex");
    fs::create_dir_all(cursor.parent().unwrap()).unwrap();
    fs::create_dir_all(&codex).unwrap();
    fs::write(&cursor, "{ not json").unwrap();
    let entry = format!(
        "[mcp_servers.secondbrain]\ncommand = 'sb'\nargs = ['mcp']\nenabled = false\nenv = {{ SB_HOME = '{}' }}\n",
        home.display()
    );
    fs::write(codex.join("config.toml"), &entry).unwrap();
    let found = check(&home, &d, true);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(has(&found, State::Manual, "is not known"), "{found:?}");
    assert!(has(&found, State::Manual, "enabled = false"), "{found:?}");
    assert_eq!(fs::read_to_string(&cursor).unwrap(), "{ not json");

    fs::remove_file(&cursor).unwrap();
    let command = std::env::current_exe().unwrap().display().to_string();
    fs::write(
        codex.join("config.toml"),
        entry.replace("'sb'", &format!("'{command}'")),
    )
    .unwrap();
    let added = record(&home, "codex", &codex, &d).unwrap();
    assert!(added.contains("enabled = false"), "{added}");
}

#[cfg(windows)]
#[test]
fn a_profile_or_program_under_another_spelling_is_the_same() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/spelling.git");
    sb(&home, &repo, &["init"]);
    let d = dirs();
    let folder = temp("desktop");
    let link = temp("links").join("desktop");
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&folder)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let command = std::env::current_exe().unwrap().display().to_string();
    let config = serde_json::json!({"mcpServers": {"secondbrain": {
        "command": command.replace('\\', "/"), "args": ["mcp"],
        "env": {"SB_HOME": home.display().to_string()}
    }}});
    fs::write(
        folder.join("claude_desktop_config.json"),
        config.to_string(),
    )
    .unwrap();
    let added = record(&home, "claude-desktop", &folder, &d).unwrap();
    assert!(added.contains("No problems found"), "{added}");
    let again = record(&home, "claude-desktop", &link, &d).unwrap();
    assert!(again.starts_with("Already recorded"), "{again}");
}

#[test]
fn reports_agent_files_it_cannot_read_or_that_lost_their_import() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/agent-files.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    fs::write(repo.join("CLAUDE.md"), "My notes.\n").unwrap();
    let found = check(&home, &dirs(), true);
    assert!(
        has(&found, State::Manual, "does not import AGENTS.md"),
        "{found:?}"
    );
    assert_eq!(
        fs::read_to_string(repo.join("CLAUDE.md")).unwrap(),
        "My notes.\n"
    );

    fs::remove_file(repo.join("AGENTS.md")).unwrap();
    fs::create_dir(repo.join("AGENTS.md")).unwrap();
    let found = check(&home, &dirs(), true);
    assert!(has(&found, State::Manual, "cannot read"), "{found:?}");
    assert!(repo.join("AGENTS.md").is_dir());
}

#[test]
fn removes_an_index_with_text_of_a_deleted_dossier() {
    let home = temp("home");
    let gone = git_repo("https://github.com/acme/index-gone.git");
    let kept = git_repo("https://github.com/acme/index-kept.git");
    sb(&home, &gone, &["init"]);
    for (repo, title) in [(&gone, "zanzibarquokka"), (&kept, "platypuslantern")] {
        sb(&home, repo, &["add"]);
        sb(&home, repo, &["task", "add", title]);
    }
    let about_index = |fix| -> Vec<_> {
        let mut found = check(&home, &dirs(), fix);
        found.retain(|f| f.scope == "search index");
        found
    };
    let index = home.join("index.db");
    let lock = home.join(".lock");

    // Without an index there is nothing to say, and a check creates neither file.
    assert!(about_index(false).is_empty());
    assert!(!index.exists() && !lock.exists());

    sb(&home, &kept, &["search", "platypuslantern"]);
    assert!(index.is_file());
    assert!(about_index(false).is_empty());

    // An unreadable dossier would look deleted, so nothing is said about the index.
    let meta = dossier(&home, "github.com/acme/index-gone")
        .dir
        .join("repo.json");
    let text = fs::read_to_string(&meta).unwrap();
    fs::write(&meta, "not JSON").unwrap();
    assert!(about_index(true).is_empty());
    assert!(index.is_file());
    fs::write(&meta, text).unwrap();
    assert!(about_index(false).is_empty());

    // A folder without repo.json is what Git leaves of a dossier deleted on another machine.
    fs::remove_file(&meta).unwrap();
    let found = about_index(false);
    assert!(
        has(&found, State::Fixable, "still holds text of 1 dossier(s)"),
        "{found:?}"
    );

    // As an earlier version left it: the dossier is gone, its text is still in the index.
    fs::remove_dir_all(meta.parent().unwrap()).unwrap();
    let found = about_index(false);
    assert!(
        has(&found, State::Fixable, "still holds text of 1 dossier(s)"),
        "{found:?}"
    );
    assert!(index.is_file());
    let fixed = about_index(true);
    assert!(
        has(&fixed, State::Fixed, "still holds text of 1 dossier(s)"),
        "{fixed:?}"
    );
    for file in ["index.db", "index.db-wal", "index.db-shm"] {
        assert!(!home.join(file).exists(), "{file} is still there");
    }

    assert!(sb(&home, &kept, &["search", "platypuslantern"]).contains("index-kept"));
    assert!(about_index(false).is_empty());
}

#[test]
fn removes_the_wal_files_of_an_index_that_is_gone() {
    let home = temp("home");
    sb(&home, &home, &["init"]);
    let about_index = |fix| -> Vec<_> {
        let mut found = check(&home, &dirs(), fix);
        found.retain(|f| f.scope == "search index");
        found
    };
    let files = ["index.db", "index.db-wal", "index.db-shm", ".lock"];

    // With no file of an index there is nothing to say or to create.
    assert!(about_index(true).is_empty());
    for file in files {
        assert!(!home.join(file).exists(), "{file} was created");
    }

    for (left, names) in [
        (&["index.db-wal"][..], "index.db-wal is left; it"),
        (&["index.db-shm"][..], "index.db-shm is left; it"),
        (
            &["index.db-wal", "index.db-shm"][..],
            "index.db-wal and index.db-shm are left; they",
        ),
    ] {
        for file in left {
            fs::write(home.join(file), "zanzibarquokka").unwrap();
        }
        let text = format!("index.db is gone but {names} can still hold text of dossiers");

        let found = about_index(false);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(has(&found, State::Fixable, &text), "{found:?}");
        assert!(!home.join("index.db").exists());
        for file in left {
            assert_eq!(fs::read(home.join(file)).unwrap(), b"zanzibarquokka");
        }

        let fixed = about_index(true);
        assert!(has(&fixed, State::Fixed, &text), "{fixed:?}");
        for file in &files[..3] {
            assert!(!home.join(file).exists(), "{file} is still there");
        }
        assert!(about_index(false).is_empty());
    }
}

/// `sb doctor` asks `claude mcp get` for Claude Code. The real program would write the account of
/// the person running the tests into the temporary profile, so a process of `isolated` must not
/// start a `claude` on their PATH. The test runs itself again as that person: with a `claude` on
/// PATH that leaves a mark, and with the variables of a Claude session.
#[test]
fn isolated_programs_do_not_start_the_installed_claude() {
    const NAME: &str = "isolated_programs_do_not_start_the_installed_claude";
    const SESSION: [&str; 3] = ["CLAUDECODE", "CLAUDE_CODE_USER_EMAIL", "ANTHROPIC_API_KEY"];
    const INSTALLED: &str = "SB_TEST_INSTALLED_CLAUDE";

    let Some(installed) = std::env::var_os(INSTALLED).map(PathBuf::from) else {
        let installed = temp("installed-claude");
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(installed.clone()).chain(std::env::split_paths(&path)),
        )
        .unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env(INSTALLED, &installed)
            .env("PATH", path)
            .envs(SESSION.map(|name| (name, "of-the-caller")))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };

    // Written here, where no other test forks meanwhile and keeps the file busy on Unix.
    let (file, script) = if cfg!(windows) {
        (
            "claude.cmd",
            "@echo off\r\necho x>\"%~dp0started\"\r\nexit /b 1\r\n",
        )
    } else {
        ("claude", "#!/bin/sh\n: >\"${0%/*}/started\"\nexit 1\n")
    };
    let program = installed.join(file);
    fs::write(&program, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(secondbrain::run::which("claude"), Some(program));

    let home = temp("claude-home");
    let profile = temp("profile");
    for command in ["init", "doctor"] {
        let mut sb = isolated(env!("CARGO_BIN_EXE_sb"), &profile);
        for name in SESSION {
            assert!(
                sb.get_envs().any(|(n, v)| n == name && v.is_none()),
                "{name} reaches the program"
            );
        }
        let output = sb
            .current_dir(&home)
            .arg("--home")
            .arg(&home)
            .arg(command)
            .output()
            .unwrap();
        // `doctor` may report findings (exit code 2); it must have run.
        assert!(
            matches!(output.status.code(), Some(0 | 2)),
            "{command}: {output:?}"
        );
    }
    assert!(!installed.join("started").exists(), "claude was started");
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

/// Every file below `root` with its content.
fn contents(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    found
}

fn record(home: &Path, client: &str, folder: &Path, dirs: &Dirs) -> anyhow::Result<String> {
    let command = std::env::current_exe().unwrap().display().to_string();
    let home = Home {
        root: home.to_path_buf(),
    };
    secondbrain::profiles::add(&home, client, folder, folder, dirs, &command)
}

/// The findings about recorded profiles, as `scope: text`; `--fix` must leave them all manual.
fn about_profiles(home: &Path, dirs: &Dirs, fix: bool) -> Vec<String> {
    check(home, dirs, fix)
        .into_iter()
        .filter(|f| f.scope.starts_with("profile"))
        .map(|f| {
            assert_eq!(f.state, State::Manual, "{f:?}");
            format!("{}: {}", f.scope, f.text)
        })
        .collect()
}

#[test]
fn reports_recorded_profiles_and_never_writes_in_them() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/profiles.git");
    sb(&home, &repo, &["init"]);
    let d = dirs();
    let profiles = temp("profiles");
    let [claude, desktop, codex] = ["claude", "desktop", "codex"].map(|name| {
        let folder = profiles.join(name);
        fs::create_dir(&folder).unwrap();
        folder
    });
    let entry = r#"{"mcpServers":{"secondbrain":{"command":"C:/nowhere/sb.exe","args":["mcp"]}}}"#;
    fs::write(claude.join(".claude.json"), entry).unwrap();
    fs::write(claude.join("CLAUDE.md"), "# Mine\n").unwrap();
    fs::write(desktop.join("claude_desktop_config.json"), "{ not json").unwrap();

    // Nothing looks at them before they are recorded.
    assert!(check(&home, &d, false).is_empty());
    record(&home, "claude-code", &claude, &d).unwrap();
    record(&home, "claude-desktop", &desktop, &d).unwrap();
    let added = record(&home, "Codex", &codex, &d).unwrap();
    assert!(added.contains("not registered"), "{added}");
    let again = record(&home, "codex", &codex, &d).unwrap();
    assert!(again.starts_with("Already recorded"), "{again}");

    let before = contents(&profiles);
    for fix in [false, true] {
        let found = about_profiles(&home, &d, fix);
        let has = |client: &str, text: &str| {
            let scope = format!("profile {client} ");
            assert_eq!(
                found
                    .iter()
                    .filter(|f| f.starts_with(&scope) && f.contains(text))
                    .count(),
                1,
                "{client}, {text}: {found:#?}"
            );
        };
        has("claude-code", "starts C:/nowhere/sb.exe");
        has("claude-code", "the SecondBrain allow rules are missing");
        has("claude-code", "CLAUDE.md has no SecondBrain block");
        has("claude-desktop", "cannot be checked");
        has("codex", "sb mcp install --client codex");
        has("codex", "AGENTS.md is missing");
        assert_eq!(found.len(), 6, "{found:#?}");
    }
    assert_eq!(contents(&profiles), before);

    // Another data folder, an outdated block and a folder that is gone.
    let other = temp("other-home");
    sb(&other, &repo, &["init"]);
    let command = std::env::current_exe().unwrap().display().to_string();
    let registered = |data: &Path| {
        serde_json::json!({"mcpServers": {"secondbrain": {
            "command": command, "args": ["mcp"], "env": {"SB_HOME": data.display().to_string()}
        }}})
        .to_string()
    };
    fs::write(claude.join(".claude.json"), registered(&other)).unwrap();
    let instructions = claude.join("CLAUDE.md");
    let sync = ["rules", "sync", "--agent-file"];
    let sync = |home| {
        let file = instructions.to_str().unwrap();
        sb(home, &repo, &[&sync[..], &[file]].concat())
    };
    sync(&home);
    let current = fs::read_to_string(&instructions).unwrap();
    fs::write(&instructions, current.replace("## SecondBrain", "## Old")).unwrap();
    fs::remove_dir_all(&desktop).unwrap();
    let found = about_profiles(&home, &d, false).join("\n");
    for text in [
        "the client reads other data",
        "CLAUDE.md is not current",
        "sb mcp profile remove --client claude-desktop",
    ] {
        assert!(found.contains(text), "{text}: {found}");
    }

    // An aligned profile has no finding.
    fs::write(claude.join(".claude.json"), registered(&home)).unwrap();
    sync(&home);
    let found = about_profiles(&home, &d, false).join("\n");
    assert!(!found.contains("claude-code"), "{found}");
}

#[test]
fn doctor_checks_allow_rules_in_recorded_claude_profiles_without_duplicates() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/allow-profiles.git");
    sb(&home, &repo, &["init"]);
    let active = temp("active-claude");
    let recorded = temp("recorded-claude");
    let d = Dirs {
        home: temp("user-home"),
        config: temp("config"),
        local: None,
        overrides: secondbrain::mcp_install::Overrides {
            claude: Some(active.clone()),
            ..Default::default()
        },
    };
    let command = std::env::current_exe().unwrap().display().to_string();
    let entry = serde_json::json!({"mcpServers": {"secondbrain": {
        "command": command, "args": ["mcp"], "env": {"SB_HOME": home.display().to_string()}
    }}})
    .to_string();
    let rules = secondbrain::mcp_install::claude_allow_rules();
    let partial = serde_json::json!({"permissions": {"allow": [rules[0]]}}).to_string();
    let full = serde_json::json!({"permissions": {"allow": rules}}).to_string();

    for dir in [&active, &recorded] {
        fs::write(dir.join(".claude.json"), &entry).unwrap();
        let file = dir.join("CLAUDE.md");
        sb(
            &home,
            &repo,
            &["rules", "sync", "--agent-file", file.to_str().unwrap()],
        );
    }
    fs::write(active.join("settings.json"), &partial).unwrap();
    fs::write(recorded.join("settings.json"), &partial).unwrap();
    record(&home, "claude-code", &active, &d).unwrap();
    record(&home, "claude-code", &recorded, &d).unwrap();

    // The active profile warning comes from `mcp claude-code` only; the recorded one gets its own.
    let all: Vec<String> = check(&home, &d, false)
        .into_iter()
        .map(|f| format!("{}: {}", f.scope, f.text))
        .collect();
    let allow_hits: Vec<&String> = all
        .iter()
        .filter(|line| line.contains("SecondBrain allow rules are missing"))
        .collect();
    assert_eq!(allow_hits.len(), 2, "{all:#?}");
    assert!(allow_hits.iter().any(|l| l.starts_with("mcp claude-code:")));
    assert!(
        allow_hits
            .iter()
            .any(|l| l.starts_with("profile claude-code ")
                && l.contains(&recorded.display().to_string()))
    );

    // Completing the recorded profile removes its finding while keeping it aligned.
    fs::write(recorded.join("settings.json"), &full).unwrap();
    let after = about_profiles(&home, &d, false);
    assert!(
        !after
            .iter()
            .any(|line| line.contains("allow rules are missing")),
        "{after:#?}"
    );
}

#[test]
fn reports_claude_settings_whose_allow_rules_cannot_be_read() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/broken-settings.git");
    sb(&home, &repo, &["init"]);
    let active = temp("active-claude");
    let mut dirs = dirs();
    dirs.overrides.claude = Some(active.clone());
    let command = std::env::current_exe().unwrap().display().to_string();
    let entry = serde_json::json!({"mcpServers": {"secondbrain": {
        "command": command, "args": ["mcp"], "env": {"SB_HOME": home.display().to_string()}
    }}});
    fs::write(active.join(".claude.json"), entry.to_string()).unwrap();
    sb(
        &home,
        &repo,
        &[
            "rules",
            "sync",
            "--agent-file",
            active.join("CLAUDE.md").to_str().unwrap(),
        ],
    );
    assert!(check(&home, &dirs, false).is_empty());

    let settings = active.join("settings.json");
    let broken = r#"{"permissions": {"allow": [}"#;
    fs::write(&settings, broken).unwrap();
    // Recorded as well, the active profile is still reported once.
    record(&home, "claude-code", &active, &dirs).unwrap();
    for fix in [false, true] {
        let found = check(&home, &dirs, fix);
        assert_eq!(found.len(), 1, "{:?}", texts(&found));
        assert_eq!(found[0].scope, "mcp claude-code");
        assert!(
            has(&found, State::Manual, "the allow rules cannot be checked")
                && has(&found, State::Manual, "settings.json"),
            "{:?}",
            texts(&found)
        );
        assert_eq!(fs::read_to_string(&settings).unwrap(), broken);
    }
}

fn texts(findings: &[doctor::Finding]) -> Vec<&str> {
    findings.iter().map(|f| f.text.as_str()).collect()
}

#[test]
fn a_damaged_profile_list_is_reported_and_not_replaced() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/profile-list.git");
    sb(&home, &repo, &["init"]);
    let d = dirs();
    let folder = temp("codex");
    let file = home.join("profiles").join("profiles.json");
    fs::create_dir(home.join("profiles")).unwrap();
    for text in ["[{", r#"[{"client":"unknown","folder":"x"}]"#] {
        fs::write(&file, text).unwrap();
        let found = about_profiles(&home, &d, true);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("were not checked"), "{found:?}");
        assert!(record(&home, "codex", &folder, &d).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
    }
}

#[test]
fn profile_commands_keep_the_list_on_this_machine() {
    let home = temp("home");
    let user = temp("user");
    let codex = user.join("work").join("codex");
    fs::create_dir_all(&codex).unwrap();
    let sb = |args: &[&str]| {
        let output = isolated(env!("CARGO_BIN_EXE_sb"), &user)
            .current_dir(&user)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (
            output.status.code(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    };
    assert_eq!(sb(&["init"]).0, Some(0));
    let folder = "work/../work/codex/";
    let add = ["mcp", "profile", "add", "--client", "codex", folder];
    let list = ["mcp", "profile", "list"];
    assert!(sb(&list).1.contains("No profiles recorded"));
    assert_eq!(
        sb(&["mcp", "profile", "add", "--client", "codex", "gone"]).0,
        Some(1)
    );
    assert_eq!(sb(&add).0, Some(0));
    let (_, listed) = sb(&list);
    assert_eq!(listed.lines().count(), 1, "{listed}");
    assert!(listed.starts_with("codex "), "{listed}");

    let (code, found) = sb(&["doctor"]);
    assert_eq!(code, Some(2), "{found}");
    assert!(found.contains("[manual] profile codex "), "{found}");
    // The start screen speaks only of the profile in use.
    let (code, start) = sb(&["start", "--details"]);
    assert_eq!(code, Some(0), "{start}");
    assert!(!start.contains("profile codex"), "{start}");

    let ignored = Command::new("git")
        .arg("-C")
        .arg(&home)
        .args(["check-ignore", "-q", "profiles/profiles.json"])
        .status()
        .unwrap();
    assert!(ignored.success(), "the list would be synced");

    // A profile can be taken off the list after its folder was deleted.
    fs::remove_dir_all(&codex).unwrap();
    let remove = ["mcp", "profile", "remove", "--client", "codex", folder];
    assert_eq!(sb(&remove).0, Some(0));
    assert_eq!(sb(&remove).0, Some(1));
    assert!(sb(&list).1.contains("No profiles recorded"));
}

#[test]
fn mcp_commands_take_a_client_in_any_case() {
    let home = temp("home");
    let user = temp("user");
    for args in [
        &["init"][..],
        &["mcp", "install", "--client", "Codex"],
        &["mcp", "align", "--client", "CODEX", "--check"],
        &["mcp", "config", "--client", "VSCode"],
        &["mcp", "uninstall", "--client", "Codex"],
    ] {
        let output = isolated(env!("CARGO_BIN_EXE_sb"), &user)
            .current_dir(&user)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }
}

#[test]
fn an_unreadable_dossier_does_not_hide_a_damaged_source_database() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/zeta.git");
    sb(&home, &repo, &["init"]);
    sb(&home, &repo, &["add"]);
    let data = Home { root: home.clone() };
    let good = data.resolve_repo(None, &repo).unwrap();
    fs::write(good.dir.join("kb.db"), "not a database\n".repeat(400)).unwrap();
    let bad = data.create("github.com/acme/alpha").unwrap();
    fs::write(bad.dir.join("repo.json"), "{").unwrap();
    let found = check(&home, &dirs(), false);
    for text in ["repo.json cannot be read", "kb.db does not answer"] {
        assert!(found.iter().any(|f| f.text.contains(text)), "{found:?}");
    }
}

#[test]
fn antigravity_mcp_install_align_uninstall_and_doctor_checks_gemini_md() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/ag.git");
    sb(&home, &repo, &["init"]);
    let user = temp("user");
    let ag_dir = temp("ag-config");
    let d = Dirs {
        home: user.clone(),
        config: user.join("config"),
        local: None,
        overrides: secondbrain::mcp_install::Overrides {
            antigravity: Some(ag_dir.clone()),
            ..Default::default()
        },
    };
    let run_sb = |args: &[&str]| {
        let out = isolated(env!("CARGO_BIN_EXE_sb"), &user)
            .env("ANTIGRAVITY_CONFIG_DIR", &ag_dir)
            .current_dir(&user)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };

    // Unregistered Antigravity produces no doctor finding.
    let before = check(&home, &d, false);
    assert!(
        !before.iter().any(|f| f.scope.contains("antigravity")),
        "{before:#?}"
    );

    // `clients` and `config` mention Antigravity and `mcp_config.json`.
    let clients = run_sb(&["mcp", "clients"]);
    assert!(clients.contains("antigravity"), "{clients}");
    let cfg_text = run_sb(&["mcp", "config", "--client", "antigravity"]);
    assert!(cfg_text.contains("mcp_config.json"), "{cfg_text}");

    // Seed another server and install; backup is created and other server stays.
    let cfg_path = ag_dir.join("mcp_config.json");
    fs::write(&cfg_path, r#"{"mcpServers":{"other":{"command":"echo"}}}"#).unwrap();
    run_sb(&["mcp", "install", "--client", "antigravity"]);
    let installed = fs::read_to_string(&cfg_path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&installed).unwrap();
    assert!(parsed["mcpServers"]["other"].is_object(), "{installed}");
    assert!(
        parsed["mcpServers"]["secondbrain"]["command"].is_string(),
        "{installed}"
    );
    let backups: Vec<_> = fs::read_dir(&ag_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("mcp_config.json.sb-backup.")
        })
        .collect();
    assert!(!backups.is_empty(), "expected backup file");

    // `align --check` succeeds.
    run_sb(&["mcp", "align", "--client", "antigravity", "--check"]);

    // Registered without GEMINI.md -> doctor reports missing instructions (read-only).
    let findings = check(&home, &d, true);
    assert!(
        findings.iter().any(|f| f.scope == "mcp antigravity"
            && f.text.contains("GEMINI.md is missing")
            && f.text.contains("sb rules sync --agent-file")),
        "{findings:#?}"
    );
    let gemini = ag_dir.join("GEMINI.md");
    assert!(!gemini.exists(), "doctor --fix must not write GEMINI.md");

    // Outdated GEMINI.md -> doctor reports it.
    let sync_args = ["rules", "sync", "--agent-file", gemini.to_str().unwrap()];
    run_sb(&sync_args);
    let aligned_text = fs::read_to_string(&gemini).unwrap();
    fs::write(&gemini, aligned_text.replace("## SecondBrain", "## Old")).unwrap();
    let stale = check(&home, &d, false);
    assert!(
        stale
            .iter()
            .any(|f| f.scope == "mcp antigravity" && f.text.contains("not current")),
        "{stale:#?}"
    );

    // Aligned GEMINI.md -> no antigravity instruction finding.
    run_sb(&sync_args);
    let clean = check(&home, &d, false);
    assert!(
        !clean
            .iter()
            .any(|f| f.scope == "mcp antigravity" && f.text.contains("GEMINI.md")),
        "{clean:#?}"
    );

    // Uninstall removes only secondbrain and leaves the other server.
    run_sb(&["mcp", "uninstall", "--client", "antigravity"]);
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert!(after["mcpServers"]["other"].is_object(), "{after}");
    assert!(after["mcpServers"].get("secondbrain").is_none(), "{after}");
}

#[test]
fn gemini_cli_doctor_checks_gemini_md_read_only() {
    let home = temp("home");
    let repo = git_repo("https://github.com/acme/gem.git");
    sb(&home, &repo, &["init"]);
    let user = temp("user");
    let gem_home = temp("gem-home");
    let gem_dir = gem_home.join(".gemini");
    fs::create_dir_all(&gem_dir).unwrap();
    let d = Dirs {
        home: user.clone(),
        config: user.join("config"),
        local: None,
        overrides: secondbrain::mcp_install::Overrides {
            gemini: Some(gem_home.clone()),
            ..Default::default()
        },
    };
    let run_sb = |args: &[&str]| {
        let out = isolated(env!("CARGO_BIN_EXE_sb"), &user)
            .env("GEMINI_CLI_HOME", &gem_home)
            .current_dir(&user)
            .arg("--home")
            .arg(&home)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };

    // Unregistered Gemini CLI produces no doctor finding.
    let before = check(&home, &d, false);
    assert!(
        !before.iter().any(|f| f.scope.contains("gemini")),
        "{before:#?}"
    );

    // Register Gemini CLI without GEMINI.md -> doctor reports missing instructions (read-only).
    run_sb(&["mcp", "install", "--client", "gemini"]);
    let findings = check(&home, &d, true);
    assert!(
        findings.iter().any(|f| f.scope == "mcp gemini"
            && f.text.contains("GEMINI.md is missing")
            && f.text.contains("sb rules sync --agent-file")),
        "{findings:#?}"
    );
    let gemini_md = gem_dir.join("GEMINI.md");
    assert!(!gemini_md.exists(), "doctor --fix must not write GEMINI.md");

    // Outdated GEMINI.md -> doctor reports it.
    let sync_args = ["rules", "sync", "--agent-file", gemini_md.to_str().unwrap()];
    run_sb(&sync_args);
    let aligned_text = fs::read_to_string(&gemini_md).unwrap();
    fs::write(&gemini_md, aligned_text.replace("## SecondBrain", "## Old")).unwrap();
    let stale = check(&home, &d, false);
    assert!(
        stale
            .iter()
            .any(|f| f.scope == "mcp gemini" && f.text.contains("not current")),
        "{stale:#?}"
    );

    // Aligned GEMINI.md -> no gemini instruction finding.
    run_sb(&sync_args);
    let clean = check(&home, &d, false);
    assert!(
        !clean
            .iter()
            .any(|f| f.scope == "mcp gemini" && f.text.contains("GEMINI.md")),
        "{clean:#?}"
    );
}
