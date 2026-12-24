//! Edits of JSON client configurations, with comments kept where the client allows them.

use super::files::split_bom;
use super::{Change, Launch, REMOTE, Registration, SERVER};
use anyhow::{Context as _, Result, anyhow, bail};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

/// Sets the server in a JSON config text to what `entry` makes of the present one; None when
/// it is already identical. A UTF-8 byte order mark is accepted and kept.
pub(super) fn json_install(
    text: &str,
    key: &str,
    entry: impl FnOnce(Option<&Value>) -> Result<Value>,
) -> Result<Option<String>> {
    let (text, bom) = split_bom(text);
    let mut root: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).context(
            "the file is not plain JSON (comments or trailing commas?); add the entry by hand",
        )?
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("the file is not a JSON object"))?;
    let servers = obj.entry(key.to_string()).or_insert_with(|| json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or_else(|| anyhow!("'{key}' is not a JSON object"))?;
    let value = entry(servers.get(SERVER))?;
    if servers.get(SERVER) == Some(&value) {
        return Ok(None);
    }
    servers.insert(SERVER.into(), value);
    Ok(Some(format!(
        "{bom}{}\n",
        serde_json::to_string_pretty(&root)?
    )))
}

/// Removes the server from a JSON config text; None when it is not there. A UTF-8 byte order
/// mark is accepted and kept.
pub fn json_uninstall(text: &str, key: &str) -> Result<Option<String>> {
    let (text, bom) = split_bom(text);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut root: Value = serde_json::from_str(text)
        .context("the file is not plain JSON; remove the entry by hand")?;
    let removed = root
        .get_mut(key)
        .and_then(Value::as_object_mut)
        .and_then(|s| s.shift_remove(SERVER))
        .is_some();
    Ok(removed
        .then(|| serde_json::to_string_pretty(&root).map(|t| format!("{bom}{t}\n")))
        .transpose()?)
}

pub(super) const VSCODE_SERVERS: &str = "servers";

pub(super) const JSONC: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

pub(super) fn jsonc_string(object: &jsonc_parser::cst::CstObject, key: &str) -> Option<String> {
    object
        .get(key)?
        .value()?
        .as_string_lit()?
        .decoded_value()
        .ok()
}

fn jsonc_strings(object: &jsonc_parser::cst::CstObject, key: &str) -> Option<Vec<String>> {
    let text = object.get(key)?.value()?.to_string();
    jsonc_parser::parse_to_serde_value(&text, &JSONC).ok()
}

pub(super) fn jsonc_set(
    object: &jsonc_parser::cst::CstObject,
    key: &str,
    value: CstInputValue,
    expected: Value,
) {
    if let Some(prop) = object.get(key) {
        let old = prop.value().and_then(|node| {
            jsonc_parser::parse_to_serde_value::<Value>(&node.to_string(), &JSONC).ok()
        });
        if old.as_ref() != Some(&expected) {
            prop.set_value(value);
        }
    } else {
        object.append(key, value);
    }
}

/// Without a `launch` the server is removed.
pub(super) fn vscode_edit(text: &str, launch: Option<(&Launch, Change)>) -> Result<Option<String>> {
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let document = CstRootNode::parse(content, &JSONC).context("parsing VS Code MCP JSONC")?;
    if let Some((launch, change)) = launch {
        let root = document
            .object_value_or_create()
            .context("the file is not a JSON object")?;
        let servers = root
            .object_value_or_create(VSCODE_SERVERS)
            .context("'servers' is not a JSON object")?;
        let server = servers
            .object_value_or_create(SERVER)
            .context("'secondbrain' is not a JSON object")?;
        if server.get("url").is_some() {
            bail!(REMOTE);
        }
        if matches!(change, Change::Install) {
            jsonc_set(&server, "type", "stdio".into(), json!("stdio"));
        }
        if change.command() {
            jsonc_set(
                &server,
                "command",
                launch.command.as_str().into(),
                json!(launch.command),
            );
        }
        let present = jsonc_strings(&server, "args");
        let present = present
            .as_ref()
            .map(|args| args.iter().map(String::as_str).collect::<Vec<_>>());
        if change.args(present.as_deref()) {
            jsonc_set(&server, "args", vec!["mcp"].into(), json!(["mcp"]));
        }
        if !change.home() {
            // The present data folder stays.
        } else if let Some(home) = &launch.sb_home {
            let env = server
                .object_value_or_create("env")
                .context("'env' is not a JSON object")?;
            jsonc_set(&env, "SB_HOME", home.as_str().into(), json!(home));
        } else if let Some(env) = server.object_value("env")
            && let Some(prop) = env.get("SB_HOME")
        {
            prop.remove();
            // Keep an object that still holds other keys or a comment of the user.
            let empty = env.to_string();
            if empty.trim_matches(['{', '}']).trim().is_empty()
                && let Some(prop) = server.get("env")
            {
                prop.remove();
            }
        }
    } else if let Some(prop) = document
        .object_value()
        .and_then(|root| root.object_value(VSCODE_SERVERS))
        .and_then(|servers| servers.get(SERVER))
    {
        prop.remove();
    }
    let edited = document.to_string();
    if edited == content {
        return Ok(None);
    }
    CstRootNode::parse(&edited, &JSONC).context("validating edited VS Code MCP JSONC")?;
    Ok(Some(format!(
        "{}{}",
        &text[..text.len() - content.len()],
        edited
    )))
}

pub(super) fn json_registration(path: &Path, key: &str) -> Option<Registration> {
    let text = fs::read_to_string(path).ok()?;
    // Gemini CLI accepts comments in its settings.
    let root: Value = jsonc_parser::parse_to_serde_value(split_bom(&text).0, &JSONC).ok()?;
    let entry = root.get(key)?.get(SERVER)?;
    let command = entry.get("command")?.as_str()?.to_string();
    let home = entry
        .get("env")
        .and_then(|env| env.get("SB_HOME"))
        .and_then(Value::as_str);
    Some(Registration {
        command,
        home: home.map(String::from),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::launch;
    use super::super::{Change, SERVER, entry};
    use super::*;

    #[test]
    fn json_keeps_other_servers_and_order() {
        let text = r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}}, "z": 1}"#;
        let new = json_install(text, "mcpServers", |_| Ok(entry(&launch(None), false)))
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"][SERVER]["command"], r"C:\Tools\sb.exe");
        assert_eq!(v["mcpServers"][SERVER]["args"], json!(["mcp"]));
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["theme", "mcpServers", "z"]);
        assert!(
            json_install(&new, "mcpServers", |_| Ok(entry(&launch(None), false)))
                .unwrap()
                .is_none()
        );
        let removed = json_uninstall(&new, "mcpServers").unwrap().unwrap();
        let v: Value = serde_json::from_str(&removed).unwrap();
        assert!(v["mcpServers"].get(SERVER).is_none() && v["mcpServers"].get("other").is_some());
        assert!(json_uninstall(&removed, "mcpServers").unwrap().is_none());
    }

    #[test]
    fn json_accepts_and_keeps_a_byte_order_mark() {
        let text = "\u{feff}{\"mcpServers\": {\"other\": {\"command\": \"x\"}}}\r\n";
        let new = json_install(text, "mcpServers", |_| Ok(entry(&launch(None), false)))
            .unwrap()
            .unwrap();
        assert!(new.starts_with('\u{feff}') && !new[3..].contains('\u{feff}'));
        let v: Value = serde_json::from_str(new.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(v["mcpServers"][SERVER]["command"], r"C:\Tools\sb.exe");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert!(
            json_install(&new, "mcpServers", |_| Ok(entry(&launch(None), false)))
                .unwrap()
                .is_none()
        );

        let path = crate::temp::folder("mcp", "bom").join("bom.json");
        fs::write(&path, &new).unwrap();
        let found = json_registration(&path, "mcpServers");
        assert_eq!(
            found.map(|f| (f.command, f.home)),
            Some((r"C:\Tools\sb.exe".to_string(), None))
        );

        let removed = json_uninstall(&new, "mcpServers").unwrap().unwrap();
        assert!(removed.starts_with('\u{feff}'));
        let v: Value = serde_json::from_str(removed.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert!(v["mcpServers"].get(SERVER).is_none() && v["mcpServers"].get("other").is_some());
        assert!(json_uninstall("\u{feff}", "mcpServers").unwrap().is_none());
        // Without a mark none is added.
        let plain = json_install("{}", "mcpServers", |_| Ok(entry(&launch(None), false)))
            .unwrap()
            .unwrap();
        assert!(plain.starts_with('{'));
    }

    #[test]
    fn json_new_file_typed_entry_and_errors() {
        let new = json_install("", "servers", |_| {
            Ok(entry(&launch(Some("D:/brain")), true))
        })
        .unwrap()
        .unwrap();
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["servers"][SERVER]["type"], "stdio");
        assert_eq!(v["servers"][SERVER]["env"]["SB_HOME"], "D:/brain");
        assert!(json_install("{ // comment\n}", "servers", |_| Ok(json!({}))).is_err());
        assert!(json_install("[]", "servers", |_| Ok(json!({}))).is_err());
    }

    #[test]
    fn vscode_edits_jsonc_and_preserves_comments() {
        let text = concat!(
            "\u{feff}{\r\n  // existing servers\r\n  \"servers\": {\r\n",
            "    \"other\": { \"command\": \"echo // literal\", }, // keep\r\n",
            "    \"secondbrain\": { \"command\": \"old\", \"env\": { \"OTHER\": \"keep\", }, },\r\n",
            "  },\r\n  \"inputs\": [], // keep inputs\r\n}\r\n",
        );
        let launch = launch(Some("D:/brain"));
        let edited = vscode_edit(text, Some((&launch, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(edited.starts_with('\u{feff}'));
        for preserved in [
            "// existing servers",
            "\"echo // literal\"",
            "// keep\r\n",
            "// keep inputs",
        ] {
            assert!(edited.contains(preserved), "{edited}");
        }
        let content = edited.strip_prefix('\u{feff}').unwrap();
        let value: Value = jsonc_parser::parse_to_serde_value(content, &JSONC).unwrap();
        let server = &value[VSCODE_SERVERS][SERVER];
        assert_eq!(server["command"], launch.command);
        assert_eq!(server["env"]["OTHER"], "keep");
        assert_eq!(server["env"]["SB_HOME"], "D:/brain");
        assert!(
            vscode_edit(&edited, Some((&launch, Change::Install)))
                .unwrap()
                .is_none()
        );
        let removed = vscode_edit(&edited, None).unwrap().unwrap();
        assert!(!removed.contains("\"secondbrain\""));
        assert!(removed.contains("// keep inputs") && removed.contains("echo // literal"));
        assert!(vscode_edit(&removed, None).unwrap().is_none());
        assert!(
            vscode_edit(
                r#"{"servers": {} "missingComma": 1}"#,
                Some((&launch, Change::Install))
            )
            .is_err()
        );
    }

    #[test]
    fn vscode_drops_only_an_env_that_sb_emptied() {
        let server = |env: &str| {
            let text = format!(
                "{{\n  \"servers\": {{\n    \"secondbrain\": {{ \"env\": {env}, \"command\": \"old\" }}\n  }}\n}}\n"
            );
            let edited = vscode_edit(&text, Some((&launch(None), Change::Install)))
                .unwrap()
                .unwrap();
            let value: Value = jsonc_parser::parse_to_serde_value(&edited, &JSONC).unwrap();
            (edited, value[VSCODE_SERVERS][SERVER].clone())
        };
        for emptied in [
            r#"{ "SB_HOME": "D:/brain" }"#,
            "{\n      \"SB_HOME\": \"D:/brain\",\n    }",
        ] {
            let (text, value) = server(emptied);
            assert!(value.get("env").is_none(), "{text}");
            assert!(
                vscode_edit(&text, Some((&launch(None), Change::Install)))
                    .unwrap()
                    .is_none()
            );
        }
        let (text, value) = server(r#"{ "SB_HOME": "D:/brain", "OTHER": "keep" }"#);
        assert_eq!(value["env"], json!({"OTHER": "keep"}), "{text}");
        let (text, value) = server("{\n      // mine\n      \"SB_HOME\": \"D:/brain\"\n    }");
        assert_eq!(value["env"], json!({}), "{text}");
        assert!(text.contains("// mine"), "{text}");
        // An object that was empty before is the user's.
        let (text, value) = server("{}");
        assert_eq!(value["env"], json!({}), "{text}");
    }
}
