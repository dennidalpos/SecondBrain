use secondbrain::store::{Dossier, Home};
use serde_json::{Value, json};

pub fn interview_answers(dossier: &Dossier, id: u32) -> Value {
    json!({
        "id": id, "repo": dossier.meta.identity,
        "revision": dossier.task(id).unwrap().interview_revision(), "confirmed": true,
        "allow_commit": true,
        "decision": "ready", "scope": "Fixture task", "acceptance": "Fixture checks pass",
        "checks": "none", "commands": "none", "inputs": "none",
        "decisions": "none", "authorizations": "none needed",
        "by": "anthropic -> sonnet 5.6"
    })
}

pub fn confirm(home: &Home, dossier: &Dossier, id: u32) {
    confirm_with_commit(home, dossier, id, true);
}

pub fn confirm_with_commit(home: &Home, dossier: &Dossier, id: u32, allow_commit: bool) {
    let mut answers = interview_answers(dossier, id);
    answers["allow_commit"] = json!(allow_commit);
    let response = secondbrain::mcp::handle(
        home,
        &home.root,
        &json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{
            "name":"prepare_task", "arguments":answers
        }}),
    )
    .unwrap();
    assert_eq!(response["result"]["isError"], false, "{response}");
}
