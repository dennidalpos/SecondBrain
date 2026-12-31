use clap::{Arg, Command};

pub(super) fn invocation(prefix: &str, cmd: &Command, focus: Option<&Arg>) -> String {
    let focused = focus.map(|arg| arg.get_id().as_str());
    let mut example = prefix.to_string();
    if prefix == "sb start" && focused == Some("path") {
        example.push_str(" work");
    }
    if prefix == "sb context" && matches!(focused, Some("if_empty" | "by")) {
        example.push_str(" --set");
    }
    if prefix == "sb run" && focused == Some("sandbox_allow_domain") {
        example.push_str(" --sandbox");
    }
    for arg in cmd.get_arguments() {
        if arg.is_required_set() || focused == Some(arg.get_id().as_str()) {
            example.push(' ');
            if let Some(long) = arg.get_long() {
                example.push_str("--");
                example.push_str(long);
                if !arg.get_action().takes_values() {
                    continue;
                }
                example.push(' ');
            }
            example.push_str(value(prefix, arg));
        }
    }
    match (prefix, focused) {
        ("sb task" | "sb finding", _) => example.push_str(" list"),
        ("sb finding add", None) => example.push_str(" \"The login page logs a warning\""),
        ("sb finding add", Some(focus)) if !matches!(focus, "title" | "move_task") => {
            example = example.replacen(
                prefix,
                &format!("{prefix} \"The login page logs a warning\""),
                1,
            );
        }
        ("sb orchestrate", Some("tasks")) => example.push_str(" --start \"Publish the release\""),
        ("sb kb", _) => example.push_str(" list"),
        ("sb kb compact", None) => example.push_str(" --dry-run"),
        ("sb import", Some("repo" | "merge" | "replace")) => {
            example.push_str(" --pack ./team.sbkb")
        }
        ("sb kb add", focus) if focus != Some("text_file") => {
            example = format!("echo \"# Extracted text\" | {example}");
        }
        ("sb rules", _) => example.push_str(" show"),
        ("sb kb tag", None | Some("id" | "by")) => example.push_str(" --add contract,2026"),
        ("sb skill" | "sb mcp profile", _) => example.push_str(" list"),
        ("sb guide", None) => example.push_str(" onboarding"),
        ("sb mcp install" | "sb mcp config" | "sb mcp uninstall", None) => {
            example.push_str(" --client codex");
        }
        ("sb mcp install", Some("no_allow")) => example.push_str(" --client claude-code"),
        ("sb task set", None | Some("id" | "repo")) => example.push_str(" --status blocked"),
        ("sb skill add", None | Some("name")) => example.push_str(" --file ./SKILL.md"),
        ("sb context", Some("set" | "if_empty" | "by")) => {
            example = format!("echo \"The API starts in src/main.rs\" | {example}");
        }
        ("sb rules set", _) => {
            example = format!("echo \"Run cargo test before committing.\" | {example}");
        }
        ("sb rules sync", Some("check")) => {
            example.push_str(" --agent-file ./agent-profile/AGENTS.md")
        }
        ("sb run", None) => example.push_str(" --dry-run"),
        ("sb run", Some(arg)) if arg != "dry_run" => {
            // Codex uses its own sandbox and network profile instead of these two options.
            if matches!(arg, "allow_cmd" | "sandbox_allow_domain") {
                example.push_str(" --agent claude --model opus");
            } else if !matches!(arg, "agent" | "agent_cmd") {
                example.push_str(" --agent codex");
            }
            if !matches!(
                arg,
                "agent_cmd" | "model" | "allow_cmd" | "sandbox_allow_domain"
            ) {
                example.push_str(" --model gpt-6.2-sol");
            }
            if !matches!(arg, "task" | "limit" | "all") {
                example.push_str(" --limit 1");
            }
        }
        _ => {}
    }
    example
}

fn value(prefix: &str, arg: &Arg) -> &'static str {
    match (prefix, arg.get_id().as_str()) {
        (_, "area") => "work",
        ("sb start", "path") => "task add",
        (_, "path") => "./sample-project",
        (_, "files") => "agents,gemini",
        (_, "repo") => "sample-project",
        (_, "budget") => "500",
        (_, "text") => "\"Use SQLite for search because it works offline\"",
        (_, "query") => "\"login redirect\"",
        (_, "topic") => "chat",
        (_, "shell") => "powershell",
        (_, "file") => "./SKILL.md",
        (_, "agent_file") => "./agent-profile/AGENTS.md",
        (_, "agent") => "codex",
        (_, "agent_cmd") => "./my-agent",
        (_, "id" | "task") => "7",
        (_, "limit") => "3",
        (_, "model") => "gpt-6.2-sol",
        (_, "effort") => "high",
        (_, "timeout") => "45",
        ("sb run", "rounds") => "3",
        (_, "remote") => "https://example.invalid/my-private-dossier.git",
        ("sb kb export", "format") => "md",
        ("sb kb export", "out") => "../sample-sources",
        (_, "format") => "json",
        (_, "pack") => "./team.sbkb",
        (_, "out") => "../sample-dossier.md",
        (_, "client") => "codex",
        ("sb greenfield", "state") => "on",
        (_, "folder") => "./work-profile/codex",
        ("sb kb add", "title") => "\"Supplier contract 2026\"",
        ("sb finding add", "title") => "\"The login page logs a warning\"",
        ("sb finding add", "body") => "\"Seen in the console after a redirect\"",
        (_, "found_in" | "move_task") => "7",
        (_, "stops") => "build",
        (_, "start") => "\"Publish the release\"",
        (_, "tasks") => "3,5",
        (_, "title") => "\"Fix the login redirect\"",
        (_, "text_file") => "./extract.md",
        (_, "original") => "./contract.pdf",
        (_, "origin") => "https://example.invalid/contract",
        (_, "kind") => "file",
        (_, "para") => "archive",
        ("sb kb list", "tag") => "contract",
        ("sb start", "update_from") => ".",
        (_, "allow_cmd") => "cargo",
        (_, "tag" | "add" | "remove") => "contract,2026",
        (_, "summary") => "\"Signed supplier contract; renewal due in March\"",
        (_, "chunk") => "2",
        (_, "body") => "\"Preserve the requested return URL\"",
        (_, "priority") => "2",
        (_, "blocked_by") => "3,5",
        (_, "accept") => "\"cargo test\"",
        ("sb task claim", "by") => "docs-agent",
        (_, "author") => "\"anthropic -> sonnet 5.6\"",
        (_, "by") => "\"anthropic -> sonnet 5.6\"",
        (_, "minutes") => "15",
        (_, "older_than") => "90",
        (_, "status") => "blocked",
        (_, "needs_user") => "true",
        ("sb skill add" | "sb skill remove", "name") => "my-checklist",
        (_, "name") => "review-checklist",
        (_, "sandbox_allow_domain") => "crates.io",
        _ => "example",
    }
}
