//! Rules, the managed blocks in agent files, and the bundled skills.

mod repo;
mod temp;

use repo::{git_repo, sb, sb_err};
use secondbrain::store::Home;
use std::fs;
use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    temp::folder("rules", name)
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
