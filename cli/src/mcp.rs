//! A small MCP server over stdio (newline-delimited JSON-RPC 2.0), for desktop apps and
//! agents without a shell. Run it with `sb mcp`; it exposes the same operations as the CLI.

use crate::findings;
use crate::kb;
use crate::ops;
use crate::store::Home;
use crate::task::{Status, one_line, parse_priority};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read as _, Write};
use std::path::{Path, PathBuf};

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Longest message accepted on standard input.
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const BY_DESC: &str = "Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6').";

/// Per-connection state for an MCP session (captures `clientInfo.name` from `initialize`).
#[derive(Default)]
pub struct Session {
    client: Option<String>,
}

pub fn serve(home: Home) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_io(&home, &cwd, &mut stdin.lock(), &mut stdout.lock())
}

/// Serves newline-delimited messages from `input` until it ends. A line over the size limit or
/// with invalid UTF-8 gets an error reply, and the server keeps reading.
fn serve_io(
    home: &Home,
    cwd: &Path,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    let mut buf = Vec::new();
    let mut session = Session::default();
    loop {
        buf.clear();
        let read = input
            .take(MAX_MESSAGE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)
            .context("reading standard input")?;
        if read == 0 {
            return Ok(());
        }
        let reply = if buf.len() > MAX_MESSAGE_BYTES && buf.last() != Some(&b'\n') {
            // Drop the rest of the oversized line without holding it in memory.
            input.skip_until(b'\n').context("reading standard input")?;
            Some(error(
                Value::Null,
                -32600,
                &format!("message too large (limit {MAX_MESSAGE_BYTES} bytes)"),
            ))
        } else {
            match std::str::from_utf8(&buf) {
                Err(_) => Some(error(
                    Value::Null,
                    -32700,
                    "parse error: message is not valid UTF-8",
                )),
                Ok(line) if line.trim().is_empty() => None,
                Ok(line) => match serde_json::from_str::<Value>(line) {
                    Ok(Value::Array(batch)) => handle_batch(home, cwd, &batch, &mut session),
                    Ok(msg) => handle_session(home, cwd, &msg, &mut session),
                    Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
                },
            }
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
}

/// Answers a JSON-RPC batch with one array of replies, or nothing when it holds only
/// notifications. Protocol 2025-03-26 requires servers to accept batches; later revisions
/// removed them. `initialize` must not be part of one.
fn handle_batch(home: &Home, cwd: &Path, batch: &[Value], session: &mut Session) -> Option<Value> {
    if batch.is_empty() {
        return Some(error(Value::Null, -32600, "invalid request: empty batch"));
    }
    let replies: Vec<Value> = batch
        .iter()
        .filter_map(|msg| match msg.get("method").and_then(Value::as_str) {
            Some("initialize") => Some(error(
                msg.get("id").cloned().unwrap_or(Value::Null),
                -32600,
                "invalid request: initialize cannot be part of a batch",
            )),
            _ => handle_session(home, cwd, msg, session),
        })
        .collect();
    (!replies.is_empty()).then_some(Value::Array(replies))
}

/// Answers one JSON-RPC message; notifications and responses get no answer.
pub fn handle(home: &Home, cwd: &Path, msg: &Value) -> Option<Value> {
    handle_session(home, cwd, msg, &mut Session::default())
}

/// Like [`handle`], keeping `clientInfo.name` from `initialize` across calls on one connection.
pub fn handle_session(
    home: &Home,
    cwd: &Path,
    msg: &Value,
    session: &mut Session,
) -> Option<Value> {
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        if msg.get("result").is_some() || msg.get("error").is_some() {
            return None;
        }
        let id = msg.get("id").filter(|id| id.is_string() || id.is_number());
        return Some(error(
            id.cloned().unwrap_or(Value::Null),
            -32600,
            "invalid request: a message needs a method",
        ));
    };
    let id = msg.get("id").cloned()?;
    let params = &msg["params"];
    let result = match method {
        "initialize" => {
            if let Some(client) = params["clientInfo"]["name"]
                .as_str()
                .and_then(crate::actor::normalize)
            {
                session.client = Some(client);
            }
            let protocol = params["protocolVersion"]
                .as_str()
                .filter(|requested| PROTOCOLS.contains(requested))
                .unwrap_or(PROTOCOLS[0]);
            // Unreadable rules must not keep a client from connecting.
            let body = home.rules().map(|rules| crate::block::body(&rules));
            let version = body
                .as_deref()
                .ok()
                .and_then(crate::block::directive_version)
                .unwrap_or("unknown");
            json!({
            "protocolVersion": protocol,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "secondbrain", "version": env!("CARGO_PKG_VERSION")},
            "instructions": format!("SecondBrain managed directive version: {version}. Private project context, decisions and tasks. Call get_context at the start of work on a linked repository; pass `repo` (from list_repos) when the server does not run inside that repository. Sign every write call with required `by` (or `author` on claim_task/update_task/release_task) as `<provider> -> <model>` (e.g. `anthropic -> sonnet 5.6`). If the user wants to set up a repository with missing or empty context, read get_guide(topic: onboarding). To work through tasks in chat, read get_guide(topic: chat). To coordinate all open tasks with subagents, read get_guide(topic: orchestrate).")
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let args = params
                .get("arguments")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| json!({}));
            // https://modelcontextprotocol.io/specification/2025-11-25/server/tools (read
            // 2026-12-26): an unknown tool is an error of the protocol, not a tool result.
            if !tool_names().iter().any(|known| known == name) {
                return Some(error(id, -32602, &format!("unknown tool: {name}")));
            }
            match call(home, cwd, name, &args, session) {
                Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
                Err(e) => {
                    json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true})
                }
            }
        }
        _ => return Some(error(id, -32601, &format!("method not found: {method}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
#[test]
fn negotiates_only_implemented_revisions() {
    let home = Home {
        root: PathBuf::from("nonexistent-mcp-fixture"),
    };
    for (requested, expected) in [
        ("2024-11-05", "2024-11-05"),
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-11-25"),
        ("2026-07-28", "2025-11-25"),
    ] {
        let reply = handle(
                &home,
                Path::new("."),
                &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":requested}}),
            ).unwrap();
        assert_eq!(reply["result"]["protocolVersion"], expected);
    }
}

#[cfg(test)]
#[test]
fn session_requires_explicit_author_instead_of_client_info() {
    let root = crate::temp::folder("mcp", "session-actor");
    let home = Home {
        root: root.join("home"),
    };
    home.init().unwrap();
    let d = home.create("local/actor-demo").unwrap();
    let mut session = Session::default();
    let init = handle_session(
        &home,
        &root,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "clientInfo": {"name": "claude-desktop"}
            }
        }),
        &mut session,
    )
    .unwrap();
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("<provider> -> <model>")
    );

    // Omitting `by` must fail with an actionable error instead of falling back to clientInfo.name.
    if std::env::var_os(crate::actor::ENV).is_none() {
        let missing = handle_session(
            &home,
            &root,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "add_task",
                    "arguments": {"repo": "local/actor-demo", "title": "Unsigned"}
                }
            }),
            &mut session,
        )
        .unwrap();
        assert_eq!(missing["result"]["isError"], true, "{missing}");
        let msg = missing["result"]["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("claude-desktop"), "{msg}");
        assert!(msg.contains("<provider> -> <model>"), "{msg}");
    }

    // Explicit `by` succeeds and records the signature.
    handle_session(
        &home,
        &root,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "add_task",
                "arguments": {
                    "repo": "local/actor-demo",
                    "title": "Explicitly signed",
                    "by": "anthropic -> sonnet 5.6"
                }
            }
        }),
        &mut session,
    )
    .unwrap();
    let t1 = d.task(1).unwrap();
    assert_eq!(t1.created_by.as_deref(), Some("anthropic -> sonnet 5.6"));
    assert_eq!(t1.updated_by.as_deref(), Some("anthropic -> sonnet 5.6"));

    handle_session(
        &home,
        &root,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "add_decision",
                "arguments": {
                    "repo": "local/actor-demo",
                    "text": "Prefer signed writes",
                    "by": "anthropic -> sonnet 5.6"
                }
            }
        }),
        &mut session,
    )
    .unwrap();
    let decisions = d.decisions().unwrap();
    assert!(
        decisions[0].ends_with("[by: anthropic -> sonnet 5.6]"),
        "{decisions:?}"
    );
}

#[cfg(test)]
#[test]
fn bad_lines_get_errors_and_the_server_keeps_serving() {
    let home = Home {
        root: PathBuf::from("nonexistent-mcp-fixture"),
    };
    let ping = br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#;
    let mut input = Vec::new();
    input.extend_from_slice(b"{\"x\": \"\xff\xfe\"}\n");
    input.extend_from_slice(ping);
    input.push(b'\n');
    input.extend(std::iter::repeat_n(b'a', MAX_MESSAGE_BYTES + 10));
    input.push(b'\n');
    input.extend_from_slice(b"\r\n");
    input.extend_from_slice(ping);
    let mut output = Vec::new();
    serve_io(&home, Path::new("."), &mut &input[..], &mut output).unwrap();
    let replies: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 4, "{replies:?}");
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[0]["id"], Value::Null);
    assert_eq!(replies[1]["id"], 7);
    assert_eq!(replies[2]["error"]["code"], -32600);
    assert_eq!(replies[2]["id"], Value::Null);
    assert_eq!(replies[3]["id"], 7);
    assert!(replies[3].get("result").is_some());
}

#[cfg(test)]
#[test]
fn an_example_of_a_ready_handoff_answers_every_question() {
    let ready: Vec<Value> = EXAMPLES
        .iter()
        .filter(|(key, _)| key.starts_with("prepare_task"))
        .map(|(_, text)| serde_json::from_str(text).unwrap())
        .filter(|example: &Value| example["decision"] == "ready")
        .collect();
    assert!(!ready.is_empty());
    for example in ready {
        for key in [
            "checks",
            "commands",
            "inputs",
            "decisions",
            "authorizations",
        ] {
            assert!(example[key].is_string(), "{key} in {example}");
        }
    }
}

#[test]
fn what_is_not_a_request_gets_the_error_of_the_protocol() {
    let home = Home {
        root: PathBuf::from("nonexistent-mcp-fixture"),
    };
    let ask = |message: Value| handle(&home, Path::new("."), &message);
    for (message, id) in [
        (json!(5), Value::Null),
        (json!({"foo": 1}), Value::Null),
        (json!({"id": 1}), json!(1)),
        (json!({"id": "a", "method": 5}), json!("a")),
    ] {
        let reply = ask(message.clone()).unwrap();
        assert_eq!(reply["error"]["code"], -32600, "{message}");
        assert_eq!(reply["id"], id, "{message}");
    }
    assert!(ask(json!({"id": 1, "result": {}})).is_none());
    assert!(ask(json!({"method": "notifications/initialized"})).is_none());

    let call = |name: &str, arguments: Value| {
        ask(json!({"id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}))
        .unwrap()
    };
    assert_eq!(call("nope", json!({}))["error"]["code"], -32602);
    let refused = call("get_guide", json!({"topik": "chat"}));
    assert_eq!(refused["result"]["isError"], true);
    let text = refused["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("'topik'") && text.contains("it takes: topic"),
        "{text}"
    );
}

#[test]
fn batches_get_one_array_of_replies() {
    let home = Home {
        root: PathBuf::from("nonexistent-mcp-fixture"),
    };
    let input = concat!(
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},5,{"foo":"boo"},{"jsonrpc":"2.0","id":"b","method":"nope"},{"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}]"#,
        "\n",
        r#"[{"jsonrpc":"2.0","method":"notifications/initialized"}]"#,
        "\n[]\n",
        r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#,
        "\n",
    );
    let mut output = Vec::new();
    serve_io(&home, Path::new("."), &mut input.as_bytes(), &mut output).unwrap();
    let replies: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 3, "{replies:?}");
    let batch = replies[0].as_array().unwrap();
    assert_eq!(batch.len(), 5, "{batch:?}");
    assert_eq!(batch[0], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
    for invalid in &batch[1..3] {
        assert_eq!(invalid["error"]["code"], -32600);
        assert_eq!(invalid["id"], Value::Null);
    }
    assert_eq!(batch[3]["error"]["code"], -32601);
    assert_eq!(batch[3]["id"], "b");
    assert_eq!(batch[4]["error"]["code"], -32600);
    assert_eq!(batch[4]["id"], 3);
    assert_eq!(replies[1]["error"]["code"], -32600);
    assert_eq!(replies[1]["id"], Value::Null);
    assert_eq!(replies[2]["id"], 9);
}

#[cfg(test)]
#[test]
fn a_line_of_exactly_the_limit_is_accepted() {
    let home = Home {
        root: PathBuf::from("nonexistent-mcp-fixture"),
    };
    let mut line = br#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#.to_vec();
    line.resize(MAX_MESSAGE_BYTES, b' ');
    line.push(b'\n');
    let mut output = Vec::new();
    serve_io(&home, Path::new("."), &mut &line[..], &mut output).unwrap();
    let reply: Value = serde_json::from_slice(output.trim_ascii()).unwrap();
    assert_eq!(reply["id"], 3);
}

#[cfg(test)]
#[test]
fn guide_lists_every_advertised_tool() {
    let guide = crate::guide::text(Some("mcp")).unwrap();
    let listed = guide
        .split("Tools:")
        .nth(1)
        .expect("tool list in the MCP guide");
    let listed: Vec<&str> = listed
        .split([',', '.', ' ', '\n'])
        .filter(|t| !t.is_empty())
        .collect();
    let advertised: Vec<String> = tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for name in &advertised {
        assert!(
            listed.contains(&name.as_str()),
            "{name} missing from the MCP guide"
        );
    }
    for name in &listed {
        assert!(
            advertised.iter().any(|a| a == name),
            "{name} is not an MCP tool"
        );
    }
}

fn repo_prop() -> Value {
    json!({"type": "string", "description": "Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository."})
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false}
    })
}

fn tools() -> Vec<Value> {
    vec![
        tool(
            "list_repos",
            "List the repositories SecondBrain knows, with their open task counts.",
            json!({}),
            &[],
        ),
        tool(
            "link_repo",
            "Link a local Git checkout and create its private dossier if needed. Use when the user wants to onboard a repository. Existing dossier data is preserved. The onboarding guide explains how to inspect the checkout and save an initial context.",
            json!({
                "path": {"type": "string", "description": "Absolute path to the Git checkout on the machine running sb mcp."},
                "link_agent_files": {"type": "boolean", "description": "Write the managed AGENTS.md block and Claude and Gemini pointers if requested; defaults to false."}
            }),
            &["path"],
        ),
        tool(
            "get_context",
            "Repository notes, recent decisions, tasks and Git recovery. Records a private local checkpoint of the observed checkout. Call it before working on the repository. Pass budget (tokens) to keep the answer small.",
            json!({
                "repo": repo_prop(),
                "budget": {"type": "integer", "minimum": 1, "description": "Approximate token limit; rules are complete; a large state loses whole sections, tasks and decisions are trimmed to fit."}
            }),
            &[],
        ),
        tool(
            "list_tasks",
            "List a repository's tasks; open ones unless status is given.",
            json!({
                "repo": repo_prop(),
                "status": {"type": "string", "description": "Which tasks; open by default.", "enum": ["open", "all", "todo", "doing", "blocked", "done"]}
            }),
            &[],
        ),
        tool(
            "get_task",
            "Show one task with its full description.",
            json!({"repo": repo_prop(), "id": {"type": "integer", "description": "Task number."}}),
            &["id"],
        ),
        tool(
            "add_task",
            "Create a task.",
            json!({
                "repo": repo_prop(),
                "title": {"type": "string", "description": "Task title."},
                "body": {"type": "string", "description": "Markdown description and acceptance criteria."},
                "priority": {"type": "integer", "minimum": 1, "maximum": 4, "description": "Priority from 1 (highest) to 4."},
                "needs_user": {"type": "boolean", "description": "True when a person must act or decide."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["title", "by"],
        ),
        tool(
            "add_finding",
            "Store a problem seen along the way that nobody asked to solve now. It is not a task and does not show in task lists.",
            json!({
                "repo": repo_prop(),
                "title": {"type": "string", "description": "Short title."},
                "body": {"type": "string", "description": "What was seen and the evidence."},
                "found_in": {"type": "integer", "description": "Task it was seen in."},
                "stops": {"type": "string", "enum": findings::STOP_VALUES, "description": "Only when the work cannot go on without it: the task cannot be completed, the build is broken, data is lost, or this round introduced a security hole."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["title", "by"],
        ),
        tool(
            "list_findings",
            "List the stored findings. Consult them when a problem comes up; do not work on them unless the owner asks.",
            json!({
                "repo": repo_prop(),
                "all": {"type": "boolean", "description": "Include dropped findings."}
            }),
            &[],
        ),
        tool(
            "get_finding",
            "Show one finding with its evidence.",
            json!({"repo": repo_prop(), "id": {"type": "integer", "description": "Finding number."}}),
            &["id"],
        ),
        tool(
            "promote_finding",
            "Make a finding a task, when the owner decided it or it stops the work. In an open round only one that stops the work joins the round.",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Finding number."},
                "stops": {"type": "string", "enum": findings::STOP_VALUES, "description": "Why the work cannot go on without it."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["id", "by"],
        ),
        tool(
            "drop_finding",
            "Discard a finding: it leaves the default list and stays readable with all.",
            json!({"repo": repo_prop(), "id": {"type": "integer", "description": "Finding number."}, "by": {"type": "string", "description": BY_DESC}}),
            &["id", "by"],
        ),
        tool(
            "start_round",
            "Open a round of orchestrate after the owner's go-ahead: its list of tasks is closed, and until close_round every new task is stored as a finding.",
            json!({
                "repo": repo_prop(),
                "goal": {"type": "string", "description": "Goal of the round in the owner's words, one sentence."},
                "tasks": {"type": "array", "items": {"type": "integer"}, "description": "Numbers of the open tasks in the round; all open tasks by default."}
            }),
            &["goal"],
        ),
        tool(
            "close_round",
            "Close the open round. Its tasks stay as they are and new tasks are tasks again.",
            json!({"repo": repo_prop()}),
            &[],
        ),
        tool(
            "ready_tasks",
            "List the tasks that can start now: todo, unblocked by other tasks, not claimed, not waiting on a person.",
            json!({"repo": repo_prop()}),
            &[],
        ),
        tool(
            "claim_task",
            "Take a ready task so no other agent works on it; the claim expires after `minutes`. Fails if the task is not ready.",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Task number."},
                "by": {"type": "string", "description": "Who claims it, for example the agent name."},
                "author": {"type": "string", "description": BY_DESC},
                "minutes": {"type": "integer", "minimum": 1, "description": "Lease length; 30 by default."}
            }),
            &["id", "by", "author"],
        ),
        tool(
            "release_task",
            "Give a claimed task back (it becomes todo again).",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Task number."},
                "by": {"type": "string", "description": "If set, release only if this holder still owns the active claim."},
                "author": {"type": "string", "description": BY_DESC}
            }),
            &["id", "author"],
        ),
        tool(
            "update_task",
            "Change a task's status, title, priority, needs_user flag, body or blockers.",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Task number."},
                "by": {"type": "string", "description": "If set, update only if this holder still owns the active claim."},
                "author": {"type": "string", "description": BY_DESC},
                "status": {"type": "string", "description": "New status.", "enum": ["todo", "doing", "blocked", "done"]},
                "title": {"type": "string", "description": "New title."},
                "priority": {"type": "integer", "minimum": 1, "maximum": 4, "description": "New priority from 1 (highest) to 4."},
                "needs_user": {"type": "boolean", "description": "True when a person must act or decide."},
                "body": {"type": "string", "description": "New Markdown description and acceptance criteria."},
                "blocked_by": {"type": "array", "items": {"type": "integer"}, "description": "Ids of tasks that must be done first; an empty list clears."}
            }),
            &["id", "author"],
        ),
        tool(
            "prepare_queue",
            "List tasks waiting for an interview or owner input. Use the client's structured question tool and wait for every required answer before saving as ready.",
            json!({"repo": repo_prop()}),
            &[],
        ),
        tool(
            "prepare_task",
            "Save a task handoff. Ready requires explicit answers for every category, owner confirmation, and the interview revision from get_task. Use hold for unresolved questions. The acceptance command cannot be set here.",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Task number."},
                "scope": {"type": "string", "description": "Files or areas in scope."},
                "acceptance": {"type": "string", "description": "Result and acceptance criteria."},
                "checks": {"type": "string", "description": "Checks to run before the task counts as done."},
                "commands": {"type": "string", "description": "Programs the agent may run without asking, comma separated."},
                "inputs": {"type": "string", "description": "Inputs or access needed; note what is missing."},
                "decisions": {"type": "string", "description": "Decisions or constraints; note open ones."},
                "authorizations": {"type": "string", "description": "Approvals given before the run (push, installs, network, deletions, accounts); note missing ones."},
                "confirmed": {"type": "boolean", "description": "Required for ready. True only after the owner has confirmed the scope, all answers and required authorizations."},
                "allow_commit": {"type": "boolean", "description": "Required for ready. True only if the owner expressly authorizes sb run to create local commits for this task on its runner branch."},
                "revision": {"type": "string", "description": "Interview revision from get_task before asking the owner. Required for ready."},
                "decision": {"type": "string", "enum": ["ready", "hold"], "description": "ready if the agent has everything, hold if a person must still act."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["id", "scope", "acceptance", "decision", "by"],
        ),
        tool(
            "add_decision",
            "Record a durable decision as one dated line. sb adds the current UTC date, so do not start the text with one.",
            json!({"repo": repo_prop(), "text": {"type": "string", "description": "The decision and its reason on one line."}, "by": {"type": "string", "description": BY_DESC}}),
            &["text", "by"],
        ),
        tool(
            "set_context",
            "Replace the repository's current-state notes (keep them short).",
            json!({"repo": repo_prop(), "text": {"type": "string", "description": "Non-blank current-state notes in Markdown."}, "if_empty": {"type": "boolean", "description": "Save initial context only if the dossier still has no context."}, "by": {"type": "string", "description": BY_DESC}}),
            &["text", "by"],
        ),
        tool(
            "get_guide",
            "Explain SecondBrain workflows and commands.",
            json!({"topic": {"type": "string", "description": "overview, commands, onboarding, tasks, prepare, chat, orchestrate, sources, rules, skills, run, check or mcp. Defaults to overview."}}),
            &[],
        ),
        tool(
            "get_rules",
            "The general rules and the repository's own rules.",
            json!({"repo": repo_prop()}),
            &[],
        ),
        tool(
            "set_repo_rules",
            "Replace the repository's own rules (kept in the private dossier, not in the repository).",
            json!({"repo": repo_prop(), "text": {"type": "string", "description": "Markdown rules that replace the repository's own rules."}, "by": {"type": "string", "description": BY_DESC}}),
            &["text", "by"],
        ),
        tool(
            "set_greenfield",
            "Enable or disable greenfield mode for a repository (pauses new database migrations while leaving existing ones untouched).",
            json!({
                "repo": repo_prop(),
                "enabled": {"type": "boolean", "description": "True to enable greenfield mode (pause new migrations), false to disable it."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["enabled", "by"],
        ),
        tool(
            "list_skills",
            "List the skills kept in SecondBrain with their descriptions.",
            json!({}),
            &[],
        ),
        tool(
            "get_skill",
            "Read a skill before doing the kind of work it covers.",
            json!({"name": {"type": "string", "description": "Skill name, as list_skills shows it."}}),
            &["name"],
        ),
        tool(
            "search",
            "Search context, decisions, tasks and sources; all repositories unless repo is given.",
            json!({"query": {"type": "string", "description": "Search terms."}, "repo": repo_prop()}),
            &["query"],
        ),
        tool(
            "add_source",
            "Store a document, note, web page, chat or connector item as a source of the repository. Extract the text yourself (read the file, OCR, transcribe, fetch through a connector) and pass structured Markdown plus a short summary; sb never parses documents. Read get_guide(topic: sources) first. Ask the user for the PARA group and tags when unclear. Pass original_path to copy the original file into the folder that only the user reads.",
            json!({
                "repo": repo_prop(),
                "title": {"type": "string", "description": "Short title."},
                "text": {"type": "string", "description": "Extracted text in Markdown (headings, tables as Markdown, transcripts with timestamps). At most 2 MiB."},
                "kind": {"type": "string", "description": "What the source is.", "enum": ["file", "web", "note", "chat", "connector", "media"]},
                "origin": {"type": "string", "description": "URL, connector item or path the text came from. The same origin again makes a new revision."},
                "original_path": {"type": "string", "description": "Absolute path of the original file on the machine running sb mcp; it is copied once and never opened again."},
                "para": {"type": "string", "enum": ["project", "area", "resource", "archive"], "description": "project: tied to a goal or task; area: ongoing responsibility; resource: reference; archive: inactive. Defaults to project with task_id, else resource."},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Tags for the source."},
                "summary": {"type": "string", "description": "Three to five lines on what the source holds."},
                "task_id": {"type": "integer", "description": "Task this source belongs to."},
                "allow_sensitive": {"type": "boolean", "description": "Set only after the user agreed to keep a text, title, summary or origin that looks like secrets or personal data."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["title", "text", "by"],
        ),
        tool(
            "list_sources",
            "List the repository's current sources, newest first, archive last.",
            json!({
                "repo": repo_prop(),
                "para": {"type": "string", "enum": ["project", "area", "resource", "archive"], "description": "Only sources in this PARA group."},
                "tag": {"type": "string", "description": "Only sources with this one tag."},
                "task_id": {"type": "integer", "description": "Only sources of this task."}
            }),
            &[],
        ),
        tool(
            "get_source",
            "Read one source with its summary and chunks. Pass chunk to read a single chunk or budget (tokens) to keep the answer small.",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Source number."},
                "chunk": {"type": "integer", "minimum": 1, "description": "Read only this chunk (1-based)."},
                "budget": {"type": "integer", "minimum": 1, "description": "Approximate token limit for the answer."}
            }),
            &["id"],
        ),
        tool(
            "search_sources",
            "Search the repository's sources (ranked, with snippets); archived sources rank lower.",
            json!({
                "repo": repo_prop(),
                "query": {"type": "string", "description": "Search terms."},
                "para": {"type": "string", "enum": ["project", "area", "resource", "archive"], "description": "Only sources in this PARA group."},
                "limit": {"type": "integer", "minimum": 1, "description": "Show at most this many sources (default 20)."}
            }),
            &["query"],
        ),
        tool(
            "update_source",
            "Reorganize a source: change its PARA group, title, summary, tags or task. The text and the original stay as they are.",
            json!({
                "repo": repo_prop(),
                "id": {"type": "integer", "description": "Source number."},
                "title": {"type": "string", "description": "New title."},
                "para": {"type": "string", "enum": ["project", "area", "resource", "archive"], "description": "New PARA group."},
                "summary": {"type": "string", "description": "New summary."},
                "add_tags": {"type": "array", "items": {"type": "string"}, "description": "Tags to add."},
                "remove_tags": {"type": "array", "items": {"type": "string"}, "description": "Tags to remove."},
                "task_id": {"type": "integer", "description": "Task this source belongs to; 0 clears the link."},
                "allow_sensitive": {"type": "boolean", "description": "Set only after the user agreed to keep a title or summary that looks like secrets or personal data."},
                "by": {"type": "string", "description": BY_DESC}
            }),
            &["id", "by"],
        ),
    ]
}

/// The task numbers in the argument `name`.
/// The task ids of an array, each one once, as `task::parse_ids` reads them for the CLI.
fn id_list(value: &Value, name: &str) -> Result<Vec<u32>> {
    let ids = value
        .as_array()
        .ok_or_else(|| anyhow!("{name} must be an array of task ids"))?;
    let mut out = Vec::new();
    for id in ids {
        let id = id
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| anyhow!("invalid task id in {name}"))?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// JSON arguments shown in the MCP tools table of COMMANDS.md, keyed by `tool` or
/// `tool.parameter`. A parameter without its own entry uses the tool's example when that
/// example already passes it. Descriptions come from `tools()`; only examples are kept here.
const EXAMPLES: &[(&str, &str)] = &[
    ("list_repos", "{}"),
    ("link_repo", r#"{"path": "/work/sample-project"}"#),
    (
        "link_repo.link_agent_files",
        r#"{"path": "/work/sample-project", "link_agent_files": true}"#,
    ),
    ("get_context", r#"{"repo": "sample-project"}"#),
    (
        "get_context.budget",
        r#"{"repo": "sample-project", "budget": 500}"#,
    ),
    ("list_tasks", r#"{"repo": "sample-project"}"#),
    (
        "list_tasks.status",
        r#"{"repo": "sample-project", "status": "open"}"#,
    ),
    ("get_task", r#"{"id": 7, "repo": "sample-project"}"#),
    (
        "add_task",
        r#"{"title": "Fix the login redirect", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_task.body",
        r#"{"title": "Fix the login redirect", "body": "Preserve the requested return URL", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_task.priority",
        r#"{"title": "Fix the login redirect", "priority": 2, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_task.needs_user",
        r#"{"title": "Fix the login redirect", "needs_user": true, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_finding",
        r#"{"title": "The login page logs a warning", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_finding.body",
        r#"{"title": "The login page logs a warning", "body": "Seen in the console after a redirect", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_finding.found_in",
        r#"{"title": "The login page logs a warning", "found_in": 7, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_finding.stops",
        r#"{"title": "The build fails on Linux", "stops": "build", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    ("list_findings", r#"{"repo": "sample-project"}"#),
    ("list_findings.all", r#"{"all": true}"#),
    ("get_finding", r#"{"id": 9, "repo": "sample-project"}"#),
    (
        "promote_finding",
        r#"{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "promote_finding.stops",
        r#"{"id": 9, "stops": "build", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "drop_finding",
        r#"{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "start_round",
        r#"{"goal": "Publish the release", "repo": "sample-project"}"#,
    ),
    (
        "start_round.tasks",
        r#"{"goal": "Publish the release", "tasks": [3, 5]}"#,
    ),
    ("close_round", r#"{"repo": "sample-project"}"#),
    ("ready_tasks", r#"{"repo": "sample-project"}"#),
    (
        "claim_task",
        r#"{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "repo": "sample-project"}"#,
    ),
    (
        "claim_task.minutes",
        r#"{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "minutes": 15}"#,
    ),
    (
        "release_task",
        r#"{"id": 7, "repo": "sample-project", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "release_task.by",
        r#"{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task",
        r#"{"id": 7, "repo": "sample-project", "status": "done", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.by",
        r#"{"id": 7, "status": "done", "by": "docs-agent", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.title",
        r#"{"id": 7, "title": "Fix the login redirect", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.priority",
        r#"{"id": 7, "priority": 2, "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.needs_user",
        r#"{"id": 7, "needs_user": true, "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.body",
        r#"{"id": 7, "body": "Preserve the requested return URL", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.blocked_by",
        r#"{"id": 7, "blocked_by": [3, 5], "author": "anthropic -> sonnet 5.6"}"#,
    ),
    ("prepare_queue", r#"{"repo": "sample-project"}"#),
    (
        "prepare_task",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.repo",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.checks",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "checks": "cargo test", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.commands",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "commands": "cargo, git", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.inputs",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "inputs": "staging token missing", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.decisions",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "decisions": "keep the public API", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.authorizations",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "authorizations": "push approved", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.confirmed",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "checks": "cargo test", "commands": "cargo", "inputs": "none missing", "decisions": "keep the public API", "authorizations": "none needed", "decision": "ready", "confirmed": true, "allow_commit": false, "revision": "v1-0123456789abcdef", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.allow_commit",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "checks": "cargo test", "commands": "cargo", "inputs": "none missing", "decisions": "keep the public API", "authorizations": "none needed", "decision": "ready", "confirmed": true, "allow_commit": true, "revision": "v1-0123456789abcdef", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.revision",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "checks": "cargo test", "commands": "cargo", "inputs": "none missing", "decisions": "keep the public API", "authorizations": "none needed", "decision": "ready", "confirmed": true, "allow_commit": false, "revision": "v1-0123456789abcdef", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_decision",
        r#"{"text": "Use SQLite for a local index.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "set_context",
        r#"{"text": "The API starts in src/main.rs.", "repo": "sample-project", "if_empty": true, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    ("get_guide", r#"{"topic": "chat"}"#),
    ("get_rules", r#"{"repo": "sample-project"}"#),
    (
        "set_repo_rules",
        r#"{"text": "Run cargo test before committing.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_task.by",
        r#"{"title": "Fix the login redirect", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_finding.by",
        r#"{"title": "The login page logs a warning", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "promote_finding.by",
        r#"{"id": 9, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "drop_finding.by",
        r#"{"id": 9, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "claim_task.author",
        r#"{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "release_task.author",
        r#"{"id": 7, "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_task.author",
        r#"{"id": 7, "status": "done", "author": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "prepare_task.by",
        r#"{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_decision.by",
        r#"{"text": "Use SQLite for a local index.", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "set_context.by",
        r#"{"text": "The API starts in src/main.rs.", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "set_repo_rules.by",
        r#"{"text": "Run cargo test before committing.", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "set_greenfield.by",
        r#"{"enabled": true, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.by",
        r#"{"title": "Contract", "text": "x", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.by",
        r#"{"id": 7, "para": "archive", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "set_greenfield",
        r#"{"enabled": true, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    ("list_skills", "{}"),
    ("get_skill", r#"{"name": "review-checklist"}"#),
    (
        "search",
        r#"{"query": "login redirect", "repo": "sample-project"}"#,
    ),
    (
        "add_source",
        r##"{"title": "Supplier contract 2026", "text": "# Contract\n\nRenewal is due in March.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"##,
    ),
    (
        "add_source.kind",
        r#"{"title": "Contract", "text": "x", "kind": "file", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.origin",
        r#"{"title": "Pricing", "text": "x", "origin": "https://example.invalid/pricing", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.original_path",
        r#"{"title": "Contract", "text": "x", "original_path": "/home/user/contract.pdf", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.para",
        r#"{"title": "Contract", "text": "x", "para": "area", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.tags",
        r#"{"title": "Contract", "text": "x", "tags": ["contract", "2026"], "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.summary",
        r#"{"title": "Contract", "text": "x", "summary": "Renewal due in March", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.task_id",
        r#"{"title": "Contract", "text": "x", "task_id": 7, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "add_source.allow_sensitive",
        r#"{"title": "Contract", "text": "x", "allow_sensitive": true, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "list_sources",
        r#"{"para": "archive", "repo": "sample-project"}"#,
    ),
    ("list_sources.tag", r#"{"tag": "contract"}"#),
    ("list_sources.task_id", r#"{"task_id": 7}"#),
    (
        "get_source",
        r#"{"id": 7, "chunk": 2, "repo": "sample-project"}"#,
    ),
    ("get_source.budget", r#"{"id": 7, "budget": 500}"#),
    (
        "search_sources",
        r#"{"query": "renewal", "repo": "sample-project"}"#,
    ),
    (
        "search_sources.para",
        r#"{"query": "renewal", "para": "area"}"#,
    ),
    (
        "search_sources.limit",
        r#"{"query": "renewal", "limit": 5}"#,
    ),
    (
        "update_source",
        r#"{"id": 7, "para": "archive", "add_tags": ["done"], "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.title",
        r#"{"id": 7, "title": "Supplier contract 2026 (signed)", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.summary",
        r#"{"id": 7, "summary": "Renewal due in March", "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.remove_tags",
        r#"{"id": 7, "remove_tags": ["draft"], "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.task_id",
        r#"{"id": 7, "task_id": 0, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.allow_sensitive",
        r#"{"id": 7, "summary": "Contact: the supplier", "allow_sensitive": true, "by": "anthropic -> sonnet 5.6"}"#,
    ),
    (
        "update_source.repo",
        r#"{"id": 7, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}"#,
    ),
];

/// The names of the tools the server offers.
pub fn tool_names() -> Vec<String> {
    tools()
        .iter()
        .filter_map(|t| t["name"].as_str().map(String::from))
        .collect()
}

/// The rows of the MCP tools table in COMMANDS.md, built from `tools()` and `EXAMPLES`.
/// Fails when a tool or parameter has no description or no example, or when an example
/// is not a JSON object of the tool's own parameters with every required one.
pub fn reference_table() -> Result<String> {
    let cell = |text: &str| text.replace('|', "\\|").replace('\n', " ");
    let mut out = String::from("| Tool or parameter | Description | Example |\n|---|---|---|\n");
    let known: Vec<&str> = EXAMPLES.iter().map(|(key, _)| *key).collect();
    let mut used = Vec::new();
    for tool in tools() {
        let name = tool["name"].as_str().unwrap_or_default();
        let props = tool["inputSchema"]["properties"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let required: Vec<&str> = tool["inputSchema"]["required"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let example = |key: &str, param: Option<&str>| -> Result<String> {
            let text = EXAMPLES
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, text)| *text);
            let text = match (text, param) {
                (Some(text), _) => text,
                (None, Some(param)) => {
                    let own = EXAMPLES
                        .iter()
                        .find(|(k, _)| *k == name)
                        .map(|(_, text)| *text)
                        .ok_or_else(|| anyhow!("no example for MCP tool {name}"))?;
                    let parsed: Value = serde_json::from_str(own)?;
                    if parsed.get(param).is_none() {
                        bail!("no example for MCP parameter {key}");
                    }
                    own
                }
                (None, None) => bail!("no example for MCP tool {key}"),
            };
            let parsed: Value = serde_json::from_str(text)
                .with_context(|| format!("example for {key} is not JSON"))?;
            let object = parsed
                .as_object()
                .ok_or_else(|| anyhow!("example for {key} is not a JSON object"))?;
            if let Some(unknown) = object.keys().find(|k| !props.contains_key(*k)) {
                bail!("example for {key} passes unknown parameter {unknown}");
            }
            if let Some(missing) = required.iter().find(|r| !object.contains_key(**r)) {
                bail!("example for {key} lacks required parameter {missing}");
            }
            if let Some(param) = param
                && !object.contains_key(param)
            {
                bail!("example for {key} does not pass {param}");
            }
            Ok(text.to_string())
        };
        let description = tool["description"].as_str().unwrap_or_default();
        if description.trim().is_empty() {
            bail!("MCP tool {name} has no description");
        }
        out.push_str(&format!(
            "| `{name}` | {} | `{}` |\n",
            cell(description.trim_end_matches('.')),
            cell(&example(name, None)?)
        ));
        used.push(name.to_string());
        for (param, schema) in &props {
            let key = format!("{name}.{param}");
            let mut text = schema["description"]
                .as_str()
                .unwrap_or_default()
                .trim_end_matches('.')
                .to_string();
            if text.trim().is_empty() {
                bail!("MCP parameter {key} has no description");
            }
            if let Some(values) = schema["enum"].as_array() {
                let values: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
                text.push_str(&format!(" ({})", values.join(", ")));
            }
            if required.contains(&param.as_str()) {
                text.push_str(" (required)");
            }
            out.push_str(&format!(
                "| ↳ `{param}` | {} | `{}` |\n",
                cell(&text),
                cell(&example(&key, Some(param))?)
            ));
            used.push(key);
        }
    }
    if let Some(stale) = known.iter().find(|k| !used.iter().any(|u| u == *k)) {
        bail!("example for {stale}, which is not an MCP tool or parameter");
    }
    Ok(out)
}

fn call(home: &Home, cwd: &Path, name: &str, args: &Value, session: &Session) -> Result<String> {
    let Some(given) = args.as_object() else {
        bail!("arguments must be a JSON object");
    };
    // An ignored argument would let a mistyped one pass as if it had taken effect.
    if let Some(tool) = tools().into_iter().find(|tool| tool["name"] == name)
        && let Some(known) = tool["inputSchema"]["properties"].as_object()
        && let Some(unknown) = given.keys().find(|key| !known.contains_key(*key))
    {
        let names: Vec<&str> = known.keys().map(String::as_str).collect();
        let names = if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        };
        bail!("unknown argument '{unknown}' for {name}; it takes: {names}");
    }
    // A mistyped repository must not fall back to the checkout the server runs in.
    let repo = match &args["repo"] {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => bail!("repo must be a string"),
    };
    let str_arg = |k: &str| -> Result<String> {
        args[k]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("missing '{k}'"))
    };
    let id_arg = || -> Result<u32> {
        args["id"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| anyhow!("missing or invalid 'id'"))
    };
    let priority_arg = || -> Result<Option<u8>> {
        match &args["priority"] {
            Value::Null => Ok(None),
            v => Ok(Some(parse_priority(v.to_string().trim_matches('"'))?)),
        }
    };
    let holder_arg = || match args.get("by") {
        None => Ok(None),
        Some(Value::String(holder)) if !holder.trim().is_empty() => Ok(Some(holder.as_str())),
        Some(_) => bail!("by must be a non-empty string"),
    };
    let source_id = || -> Result<i64> {
        args["id"]
            .as_i64()
            .ok_or_else(|| anyhow!("missing or invalid 'id'"))
    };
    let opt_str = |k: &str| -> Result<Option<String>> {
        match &args[k] {
            Value::Null => Ok(None),
            Value::String(s) => Ok(Some(s.clone())),
            _ => bail!("{k} must be a string"),
        }
    };
    let opt_bool = |k: &str| -> Result<Option<bool>> {
        match &args[k] {
            Value::Null => Ok(None),
            Value::Bool(b) => Ok(Some(*b)),
            _ => bail!("{k} must be a boolean"),
        }
    };
    let str_list = |k: &str| -> Result<Vec<String>> {
        match &args[k] {
            Value::Null => Ok(Vec::new()),
            Value::Array(items) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| anyhow!("{k} must be a list of strings"))
                })
                .collect(),
            _ => bail!("{k} must be a list of strings"),
        }
    };
    let opt_u32 = |k: &str| -> Result<Option<u32>> {
        match &args[k] {
            Value::Null => Ok(None),
            v => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| anyhow!("{k} must be a non-negative integer")),
        }
    };
    match name {
        "add_source" => {
            let d = home.resolve_repo(repo, cwd)?;
            let title = str_arg("title")?;
            let text = str_arg("text")?;
            let kind = opt_str("kind")?;
            let origin = opt_str("origin")?;
            let para = opt_str("para")?;
            let summary = opt_str("summary")?;
            let original = match opt_str("original_path")? {
                Some(p) => {
                    let p = PathBuf::from(p);
                    if !p.is_absolute() {
                        bail!("pass an absolute original_path");
                    }
                    Some(p)
                }
                None => None,
            };
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            let added = kb::add(
                home,
                &d,
                kb::NewSource {
                    title: &title,
                    text: &text,
                    kind: kind.as_deref(),
                    origin: origin.as_deref(),
                    original: original.as_deref(),
                    para: para.as_deref(),
                    tags: kb::parse_tags(&str_list("tags")?)?,
                    summary: summary.as_deref(),
                    task: opt_u32("task_id")?,
                    by: Some(&actor),
                    allow_sensitive: opt_bool("allow_sensitive")?.unwrap_or(false),
                },
            )?;
            Ok(added.text(&title))
        }
        "list_sources" => {
            let d = home.resolve_repo(repo, cwd)?;
            let para = opt_str("para")?;
            let tag = opt_str("tag")?;
            Ok(kb::list_text(&kb::list(
                &d,
                &kb::Filter {
                    para: para.as_deref(),
                    tag: tag.as_deref(),
                    task: opt_u32("task_id")?,
                },
            )?))
        }
        "get_source" => {
            let d = home.resolve_repo(repo, cwd)?;
            kb::show(
                &d,
                source_id()?,
                opt_u32("chunk")?.map(|c| c as usize).filter(|c| *c > 0),
                opt_u32("budget")?.map(|b| b as usize).filter(|b| *b > 0),
            )
        }
        "search_sources" => {
            let d = home.resolve_repo(repo, cwd)?;
            let para = opt_str("para")?;
            kb::search_text(
                &d,
                &str_arg("query")?,
                para.as_deref(),
                match opt_u32("limit")? {
                    Some(0) => bail!("limit must be 1 or more"),
                    limit => limit.map_or(20, |l| l as usize),
                },
            )
        }
        "update_source" => {
            let d = home.resolve_repo(repo, cwd)?;
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            let s = kb::update(
                &d,
                source_id()?,
                &kb::Update {
                    title: opt_str("title")?,
                    para: opt_str("para")?,
                    summary: opt_str("summary")?,
                    add_tags: str_list("add_tags")?,
                    remove_tags: str_list("remove_tags")?,
                    task: opt_u32("task_id")?,
                    by: Some(actor),
                    allow_sensitive: opt_bool("allow_sensitive")?.unwrap_or(false),
                },
            )?;
            Ok(format!("Updated {}\n", kb::line(&s)))
        }
        "list_repos" => {
            home.require()?;
            ops::repos_text(home)
        }
        "link_repo" => {
            let path = PathBuf::from(str_arg("path")?);
            if !path.is_absolute() {
                bail!("pass an absolute path to the local Git checkout");
            }
            let files = match args.get("link_agent_files") {
                None | Some(Value::Bool(false)) => Vec::new(),
                Some(Value::Bool(true)) => vec!["agents".into(), "claude".into(), "gemini".into()],
                Some(_) => bail!("link_agent_files must be a boolean"),
            };
            ops::link_checkout(home, &path, &files, true, false, None)
        }
        "get_context" => ops::context_at(
            home,
            &home.resolve_repo(repo, cwd)?,
            opt_u32("budget")?.map(|b| b as usize).filter(|b| *b > 0),
            false,
            crate::checkpoint::location(cwd, repo),
        ),
        "list_tasks" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let filter = opt_str("status")?;
            let all = d.tasks()?;
            let mut tasks = all.clone();
            match filter.as_deref().unwrap_or("open") {
                "open" => {
                    tasks.retain(|t| t.is_open());
                    ops::sort_open(&mut tasks);
                }
                "all" => {}
                s => {
                    let s = Status::parse(s)?;
                    tasks.retain(|t| t.status == s);
                }
            }
            Ok(ops::task_list_text(&tasks, &all))
        }
        "prepare_queue" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let tasks = crate::prepare::queue(&d)?;
            if tasks.is_empty() {
                return Ok("No task is waiting for input.
"
                .into());
            }
            Ok(ops::task_list_text(&tasks, &d.tasks()?))
        }
        "prepare_task" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let ready = match args["decision"].as_str() {
                Some("ready") => true,
                Some("hold") => false,
                _ => bail!("decision must be ready or hold"),
            };
            let revision = opt_str("revision")?;
            let commit = opt_bool("allow_commit")?;
            if ready
                && (opt_bool("confirmed")? != Some(true)
                    || revision
                        .as_deref()
                        .is_none_or(|value| value.trim().is_empty()))
            {
                bail!(
                    "ready requires explicit owner confirmation and the interview revision from get_task"
                );
            }
            if ready && commit.is_none() {
                bail!("ready requires an explicit allow_commit decision from the owner");
            }
            let text = |name: &str| -> Result<String> {
                Ok(opt_str(name)?.unwrap_or_default().to_string())
            };
            let answers = crate::prepare::Answers {
                scope: text("scope")?,
                acceptance: text("acceptance")?,
                checks: text("checks")?,
                commands: text("commands")?,
                inputs: text("inputs")?,
                decisions: text("decisions")?,
                authorizations: text("authorizations")?,
                allow_commit: commit.unwrap_or(false),
                accept: String::new(),
            };
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            crate::prepare::save_by(&d, id_arg()?, &answers, ready, revision.as_deref(), &actor)
        }
        "get_task" => Ok(ops::task_text(
            &home.resolve_task_repo(repo, cwd)?.task(id_arg()?)?,
        )),
        "add_task" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let body = opt_str("body")?.unwrap_or_default();
            let priority = priority_arg()?;
            let needs_user = opt_bool("needs_user")?.unwrap_or(false);
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            let (t, stored) = d.create_task(&str_arg("title")?, |task| {
                task.body = body.trim().to_string();
                task.priority = priority;
                task.needs_user = needs_user;
                task.created_by = Some(actor.clone());
                task.updated_by = Some(actor);
                Ok(())
            })?;
            Ok(findings::created_text(&t, stored))
        }
        "add_finding" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            let finding = d.add_finding(
                &str_arg("title")?,
                &findings::Details {
                    body: opt_str("body")?.unwrap_or_default().to_string(),
                    found_in: opt_u32("found_in")?,
                    stops: opt_str("stops")?.map(|s| s.to_string()),
                    by: Some(actor),
                },
            )?;
            Ok(format!("Stored {}\n", findings::summary(&finding)))
        }
        "list_findings" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let all = opt_bool("all")?.unwrap_or(false);
            Ok(findings::list_text(&findings::list(&d, all)?))
        }
        "get_finding" => Ok(findings::text(
            &home.resolve_task_repo(repo, cwd)?.finding(id_arg()?)?,
        )),
        "promote_finding" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            let (t, joined) =
                d.promote_finding_by(id_arg()?, opt_str("stops")?.as_deref(), &actor)?;
            Ok(findings::promoted_text(&t, joined, d.round()?.is_some()))
        }
        "drop_finding" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            Ok(format!(
                "Dropped {}\n",
                findings::summary(&d.drop_finding_by(id_arg()?, &actor)?)
            ))
        }
        "start_round" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let ids = if args["tasks"].is_null() {
                None
            } else {
                Some(id_list(&args["tasks"], "tasks")?)
            };
            Ok(crate::round::started_text(
                &d.start_round(&str_arg("goal")?, ids.as_deref())?,
            ))
        }
        "close_round" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            d.close_round()?;
            crate::round::closed_text(&d)
        }
        "update_task" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let holder = holder_arg()?;
            let author = opt_str("author")?;
            let actor =
                crate::actor::require_mcp(author.as_deref(), "author", session.client.as_deref())?;
            let text_arg = |name| {
                if args[name].is_null() {
                    Ok(None)
                } else {
                    args[name]
                        .as_str()
                        .map(Some)
                        .ok_or_else(|| anyhow!("{name} must be a string"))
                }
            };
            let t = d.update_task(id_arg()?, |t| {
                if let Some(holder) = holder {
                    t.require_claim_by(holder)?;
                }
                t.updated_by = Some(actor);
            let mut changed = false;
            if let Some(s) = text_arg("status")? {
                t.status = Status::parse(s)?;
                changed = true;
            }
            if let Some(s) = text_arg("title")? {
                if s.trim().is_empty() {
                    bail!("the title is empty");
                }
                t.title = one_line(s);
                changed = true;
            }
            if let Some(p) = priority_arg()? {
                t.priority = Some(p);
                changed = true;
            }
            if let Some(b) = opt_bool("needs_user")? {
                t.needs_user = b;
                changed = true;
            }
            if let Some(b) = text_arg("body")? {
                t.body = b.trim().to_string();
                changed = true;
            }
            if !args["blocked_by"].is_null() {
                t.blocked_by = id_list(&args["blocked_by"], "blocked_by")?;
                t.blocker_keys.clear();
                changed = true;
            }
            if !changed {
                bail!(
                    "nothing to change: pass status, title, priority, needs_user, body or blocked_by"
                );
            }
                Ok(())
            })?;
            let mut out = format!("Updated {}\n", t.summary());
            if !args["status"].is_null() {
                crate::checkpoint::after_task(
                    &d,
                    crate::checkpoint::location(cwd, repo),
                    &t,
                    &mut out,
                );
            }
            Ok(out)
        }
        "ready_tasks" => {
            let tasks = home.resolve_task_repo(repo, cwd)?.ready_tasks()?;
            Ok(ops::task_list_text(&tasks, &tasks))
        }
        "claim_task" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let minutes = u64::from(opt_u32("minutes")?.unwrap_or(30).max(1));
            let actor = crate::actor::require_mcp(
                opt_str("author")?.as_deref(),
                "author",
                session.client.as_deref(),
            )?;
            let t = d.claim_task_with_actor(id_arg()?, &str_arg("by")?, &actor, minutes)?;
            let mut out = format!("Claimed {} for {minutes} min\n", t.summary());
            crate::checkpoint::after_task(&d, crate::checkpoint::location(cwd, repo), &t, &mut out);
            Ok(out)
        }
        "release_task" => {
            let d = home.resolve_task_repo(repo, cwd)?;
            let holder = holder_arg()?;
            let author = opt_str("author")?;
            let actor =
                crate::actor::require_mcp(author.as_deref(), "author", session.client.as_deref())?;
            let t = d.release_task_with_actor(id_arg()?, holder, &actor)?;
            let mut out = format!("Released {}\n", t.summary());
            crate::checkpoint::after_task(&d, crate::checkpoint::location(cwd, repo), &t, &mut out);
            Ok(out)
        }
        "add_decision" => {
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            Ok(format!(
                "Recorded {}\n",
                home.resolve_repo(repo, cwd)?
                    .add_decision_by(&str_arg("text")?, &actor)?
            ))
        }
        "set_context" => {
            let dossier = home.resolve_repo(repo, cwd)?;
            let text = str_arg("text")?;
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            match args.get("if_empty") {
                None | Some(Value::Bool(false)) => {
                    dossier.set_context_by(&text, &actor)?;
                    Ok("Context replaced.\n".into())
                }
                Some(Value::Bool(true)) => {
                    dossier.set_initial_context_by(&text, &actor)?;
                    Ok("Initial context saved.\n".into())
                }
                Some(_) => bail!("if_empty must be a boolean"),
            }
        }
        "get_guide" => crate::guide::text(opt_str("topic")?.as_deref()).map_err(|e| anyhow!(e)),
        "get_rules" => {
            home.require()?;
            // Without repo, a folder that is not a linked checkout gets the general rules only;
            // a repo that was named but does not resolve is an error.
            let d = match repo {
                Some(_) => Some(home.resolve_repo(repo, cwd)?),
                None => home.checkout_dossier(cwd)?,
            };
            ops::rules_text(home, d.as_ref())
        }
        "set_repo_rules" => {
            let d = home.resolve_repo(repo, cwd)?;
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            d.set_rules_by(&str_arg("text")?, &actor)?;
            Ok(format!("Rules of {} replaced.\n", d.meta.identity))
        }
        "set_greenfield" => {
            let d = home.resolve_repo(repo, cwd)?;
            let enabled = match args.get("enabled") {
                Some(Value::Bool(v)) => *v,
                _ => bail!("enabled must be a boolean"),
            };
            let actor = crate::actor::require_mcp(
                opt_str("by")?.as_deref(),
                "by",
                session.client.as_deref(),
            )?;
            ops::set_greenfield_by(&d, enabled, &actor)
        }
        "list_skills" => {
            home.require()?;
            crate::skills::list_text(home)
        }
        "get_skill" => {
            home.require()?;
            crate::skills::show(home, &str_arg("name")?)
        }
        "search" => {
            home.require()?;
            let query = str_arg("query")?;
            match repo {
                Some(_) => ops::search(home, &[home.resolve_repo(repo, cwd)?], &query),
                None => ops::search(home, &home.dossiers()?, &query),
            }
        }
        other => bail!("unknown tool '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_task_id_counts_once() {
        assert_eq!(id_list(&json!([2, 3, 2]), "tasks").unwrap(), [2, 3]);
        assert!(id_list(&json!([2, "3"]), "tasks").is_err());
    }
}
