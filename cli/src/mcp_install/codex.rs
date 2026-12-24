//! Edits of the TOML configuration of Codex.

use super::files::split_bom;
use super::{Change, Launch, REMOTE, SERVER};
use anyhow::{Context as _, Result, anyhow, bail};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike};

pub(super) const CODEX_SERVERS: &str = "mcp_servers";

fn toml_table<'a>(parent: &'a mut dyn TableLike, key: &str) -> Result<&'a mut dyn TableLike> {
    if !parent.contains_key(key) {
        let mut table = Table::new();
        table.set_implicit(true);
        parent.insert(key, Item::Table(table));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| anyhow!("'{key}' is not a TOML table"))
}

pub(super) fn toml_set(table: &mut dyn TableLike, key: &str, mut value: toml_edit::Value) {
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *value.decor_mut() = old.decor().clone();
    }
    if let Some(old) = table.get_mut(key) {
        *old = Item::Value(value);
    } else {
        table.insert(key, Item::Value(value));
    }
}

pub(super) fn codex_block(launch: &Launch) -> String {
    let mut document = DocumentMut::new();
    let mut servers = Table::new();
    servers.set_implicit(true);
    let mut server = Table::new();
    configure_codex(&mut server, launch, Change::Install).expect("new Codex table");
    servers.insert(SERVER, Item::Table(server));
    document.insert(CODEX_SERVERS, Item::Table(servers));
    document.to_string()
}

fn configure_codex(server: &mut dyn TableLike, launch: &Launch, change: Change) -> Result<()> {
    if server.contains_key("url") {
        bail!(REMOTE);
    }
    if change.command()
        && server.get("command").and_then(Item::as_str) != Some(launch.command.as_str())
    {
        toml_set(server, "command", launch.command.as_str().into());
    }
    let present = server
        .get("args")
        .and_then(Item::as_array)
        .and_then(|args| {
            args.iter()
                .map(toml_edit::Value::as_str)
                .collect::<Option<Vec<_>>>()
        });
    if change.args(present.as_deref()) {
        let mut args = Array::new();
        args.push("mcp");
        toml_set(server, "args", args.into());
    }
    if !change.home() {
        return Ok(());
    }
    if let Some(home) = &launch.sb_home {
        if !server.contains_key("env") {
            toml_set(server, "env", InlineTable::new().into());
        }
        let env = toml_table(server, "env")?;
        if env.get("SB_HOME").and_then(Item::as_str) != Some(home.as_str()) {
            toml_set(env, "SB_HOME", home.as_str().into());
        }
    } else if let Some(env) = server.get_mut("env").and_then(Item::as_table_like_mut)
        && env.remove("SB_HOME").is_some()
        && env.is_empty()
    {
        server.remove("env");
    }
    Ok(())
}

/// Without a `launch` the server is removed.
pub(super) fn codex_edit(text: &str, launch: Option<(&Launch, Change)>) -> Result<Option<String>> {
    let mut document = codex_document(text)?;
    let original = document.to_string();
    if let Some((launch, change)) = launch {
        let servers = toml_table(document.as_table_mut(), CODEX_SERVERS)?;
        let server = toml_table(servers, SERVER)?;
        configure_codex(server, launch, change)?;
    } else if let Some(servers) = document
        .get_mut(CODEX_SERVERS)
        .and_then(Item::as_table_like_mut)
    {
        servers.remove(SERVER);
    }
    let edited = document.to_string();
    if edited == original {
        return Ok(None);
    }
    codex_text(text, &edited).map(Some)
}

/// The document of a Codex configuration, whose text form has `\n` line endings and no byte
/// order mark: toml_edit does not keep them. [`codex_text`] puts them back.
pub(super) fn codex_document(text: &str) -> Result<DocumentMut> {
    // First as it is, so that an error names the place in the file.
    parse_codex(text)?;
    parse_codex(&split_bom(text).0.replace("\r\n", "\n"))
}

/// The `edited` text of [`codex_document`] with the byte order mark and the line endings of
/// `old`. Lines before and after the change stay as they are; the changed part gets the ending
/// that most lines have.
pub(super) fn codex_text(old: &str, edited: &str) -> Result<String> {
    let (content, bom) = split_bom(old);
    // toml_edit ends the last line, which would make it a changed one.
    let edited = match edited.strip_suffix('\n') {
        Some(rest) if !content.ends_with('\n') => rest,
        _ => edited,
    };
    let old_lines: Vec<&str> = content.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = edited.split_inclusive('\n').collect();
    let same = |(old, new): &(&&str, &&str)| old.replace("\r\n", "\n") == ***new;
    let start = old_lines.iter().zip(&new_lines).take_while(same).count();
    let end = old_lines[start..]
        .iter()
        .rev()
        .zip(new_lines[start..].iter().rev())
        .take_while(same)
        .count();
    let crlf = old_lines.iter().filter(|l| l.ends_with("\r\n")).count() * 2 > old_lines.len();
    let mut text = format!("{bom}{}", old_lines[..start].concat());
    let changed = new_lines[start..new_lines.len() - end].concat();
    text.push_str(&if crlf {
        changed.replace('\n', "\r\n")
    } else {
        changed
    });
    text.push_str(&old_lines[old_lines.len() - end..].concat());
    parse_codex(&text).context("validating edited Codex MCP TOML")?;
    Ok(text)
}

/// Whether the Codex entry has `enabled = false`: Codex keeps it and does not start it.
pub(super) fn codex_disabled(text: &str) -> bool {
    text.parse::<DocumentMut>().is_ok_and(|document| {
        document
            .get(CODEX_SERVERS)
            .and_then(|servers| servers.get(SERVER))
            .and_then(|server| server.get("enabled"))
            .and_then(Item::as_bool)
            == Some(false)
    })
}

fn parse_codex(text: &str) -> Result<DocumentMut> {
    text.parse::<DocumentMut>().map_err(|error| {
        // The parser's full diagnostic echoes the line, which may contain credentials.
        if let Some(span) = error.span() {
            anyhow!(
                "invalid Codex MCP TOML at byte {}: {}",
                span.start,
                error.message()
            )
        } else {
            anyhow!("invalid Codex MCP TOML: {}", error.message())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::launch;
    use super::super::{Change, Format, SERVER, align_text};
    use super::*;

    #[test]
    fn codex_edits_a_commented_header_and_preserves_other_settings() {
        let text = concat!(
            "model = 'example'\n\n",
            "[mcp_servers.'secondbrain'] # keep this header\n",
            "command = 'sb' # keep this comment\nargs = ['old']\nenabled = false\n\n",
            "[mcp_servers.secondbrain.env]\nOTHER = 'keep'\n\n",
            "[mcp_servers.other]\ncommand = 'x'\n",
        );
        let launch = launch(Some("D:/brain"));
        let edited = codex_edit(text, Some((&launch, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(edited.contains("[mcp_servers.'secondbrain'] # keep this header"));
        assert!(edited.contains("# keep this comment"));
        let doc: DocumentMut = edited.parse().unwrap();
        let server = &doc[CODEX_SERVERS][SERVER];
        assert_eq!(server["command"].as_str(), Some(launch.command.as_str()));
        assert_eq!(server["enabled"].as_bool(), Some(false));
        assert_eq!(server["env"]["OTHER"].as_str(), Some("keep"));
        assert_eq!(server["env"]["SB_HOME"].as_str(), Some("D:/brain"));
        assert!(
            codex_edit(&edited, Some((&launch, Change::Install)))
                .unwrap()
                .is_none()
        );

        let removed = codex_edit(&edited, None).unwrap().unwrap();
        let doc: DocumentMut = removed.parse().unwrap();
        assert!(doc[CODEX_SERVERS].get(SERVER).is_none());
        assert_eq!(doc[CODEX_SERVERS]["other"]["command"].as_str(), Some("x"));
        assert!(codex_edit(&removed, None).unwrap().is_none());
    }

    #[test]
    fn codex_keeps_line_endings_and_a_byte_order_mark() {
        let lf = concat!(
            "model = 'x'\nnotes = \"\"\"one\ntwo\"\"\"\n\n",
            "[mcp_servers.secondbrain]\ncommand = 'old' # mine\nargs = ['mcp']\n\n",
            "[other]\ntext = \"\"\"three\nfour\"\"\"\nlast = 1",
        );
        let crlf = lf.replace('\n', "\r\n");
        // A file with both endings keeps each.
        let mixed = crlf.replacen("\r\n", "\n", 2);
        for text in [lf.to_string(), format!("\u{feff}{crlf}"), crlf, mixed] {
            let new = r"C:\Tools\sb.exe";
            let expected = text.replace("'old'", &format!("'{new}'"));
            let aligned = align_text(&text, Format::CodexToml, new).unwrap();
            assert_eq!(aligned, expected);
            assert_eq!(
                align_text(&text, Format::CodexToml, "old").unwrap(),
                text,
                "an aligned file is not changed"
            );
            let without = launch(None);
            let installed = codex_edit(&text, Some((&without, Change::Install))).unwrap();
            assert_eq!(installed.as_deref(), Some(expected.as_str()));
            assert!(
                codex_edit(&expected, Some((&without, Change::Install)))
                    .unwrap()
                    .is_none()
            );

            // A new line takes the ending of the others; the rest stays.
            let with = launch(Some("D:/brain"));
            let installed = codex_edit(&expected, Some((&with, Change::Install)))
                .unwrap()
                .unwrap();
            let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let env = format!("env = {{ SB_HOME = \"D:/brain\" }}{ending}");
            assert_eq!(installed.replacen(&env, "", 1), expected);

            let removed = codex_edit(&text, None).unwrap().unwrap();
            assert_eq!(
                removed.starts_with('\u{feff}'),
                text.starts_with('\u{feff}')
            );
            let ends = |text: &str| text.matches("\r\n").count();
            let gone = if text.contains("\r\n") { 4 } else { 0 };
            assert_eq!(ends(&removed), ends(&text) - gone, "{removed:?}");
        }
        // The place of an error is the one in the file.
        let error = codex_document("a = 1\r\nb = 2\r\nc = [").unwrap_err();
        let plain = parse_codex("a = 1\r\nb = 2\r\nc = [").unwrap_err();
        assert_eq!(error.to_string(), plain.to_string());
    }

    #[test]
    fn codex_creates_updates_and_validates_an_entry() {
        let with_home = launch(Some("D:/brain"));
        let without_home = launch(None);
        let created = codex_edit("", Some((&with_home, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(created.contains("[mcp_servers.secondbrain]\n"));
        assert!(created.contains("SB_HOME"));
        let updated = codex_edit(&created, Some((&without_home, Change::Install)))
            .unwrap()
            .unwrap();
        assert!(!updated.contains("SB_HOME"));
        assert_eq!(codex_edit(&updated, None).unwrap().as_deref(), Some(""));
        let malformed = format!("{created}\n[mcp_servers.secondbrain]\n");
        assert!(codex_edit(&malformed, Some((&with_home, Change::Install))).is_err());
        assert!(codex_edit(&malformed, None).is_err());
        assert!(
            codex_edit("[mcp_servers] # keep\n", None)
                .unwrap()
                .is_none()
        );
        let inline = "mcp_servers = { other = { command = 'x' } }\n";
        let edited = codex_edit(inline, Some((&with_home, Change::Install)))
            .unwrap()
            .unwrap();
        let doc: DocumentMut = edited.parse().unwrap();
        assert_eq!(
            doc[CODEX_SERVERS][SERVER]["command"].as_str(),
            Some(with_home.command.as_str())
        );
        assert_eq!(doc[CODEX_SERVERS]["other"]["command"].as_str(), Some("x"));
    }
}
