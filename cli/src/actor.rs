//! Author attribution for every write to a SecondBrain dossier.
//!
//! Resolution is always non-blocking and privacy-safe: explicit input comes first, then
//! `SB_ACTOR`, then the MCP client name (when known), and finally the neutral default `"user"`.
//! OS usernames and `git config user.name` are never read.

use crate::task::one_line;
use std::env;
use std::path::Path;

pub const ENV: &str = "SB_ACTOR";
pub const DEFAULT: &str = "user";
const MAX_CHARS: usize = 120;

/// Normalizes an author signature to a single bounded line without control or bidi characters,
/// or `None` when blank.
pub fn normalize(raw: &str) -> Option<String> {
    let stripped: String = raw
        .chars()
        .filter(|c| {
            (!c.is_control() || c.is_whitespace())
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let cleaned = one_line(&stripped);
    if cleaned.is_empty() {
        return None;
    }
    let clipped: String = cleaned.chars().take(MAX_CHARS).collect();
    let clipped = clipped.trim();
    (!clipped.is_empty()).then(|| clipped.to_string())
}

fn from_env() -> Option<String> {
    env::var(ENV).ok().and_then(|v| normalize(&v))
}

/// Resolves the author for a CLI write: `--by` -> `SB_ACTOR` -> `"user"`.
pub fn from_cli(explicit: Option<&str>) -> String {
    explicit
        .and_then(normalize)
        .or_else(from_env)
        .unwrap_or_else(|| DEFAULT.to_string())
}

/// Resolves the author for an MCP write: `by`/`author` -> `SB_ACTOR` -> `clientInfo.name` -> `"user"`.
pub fn from_mcp(explicit: Option<&str>, client: Option<&str>) -> String {
    explicit
        .and_then(normalize)
        .or_else(from_env)
        .or_else(|| client.and_then(normalize))
        .unwrap_or_else(|| DEFAULT.to_string())
}

/// Resolves a required author signature for an MCP write: explicit `by`/`author` -> `SB_ACTOR`.
/// Never falls back silently to `clientInfo.name` or `"user"`.
pub fn require_mcp(
    explicit: Option<&str>,
    field: &str,
    client: Option<&str>,
) -> anyhow::Result<String> {
    explicit
        .and_then(normalize)
        .or_else(from_env)
        .ok_or_else(|| match client.and_then(normalize) {
            Some(c) => anyhow::anyhow!(
                "missing or blank '{field}' (MCP client '{c}' does not identify the model): pass your author signature as '<provider> -> <model>' (e.g. 'anthropic -> sonnet 5.6') or set {ENV}"
            ),
            None => anyhow::anyhow!(
                "missing or blank '{field}': pass your author signature as '<provider> -> <model>' (e.g. 'anthropic -> sonnet 5.6') or set {ENV}"
            ),
        })
}

/// Formats the author signature for an unattended `sb run` agent invocation.
pub fn from_run(agent: &str, model: Option<&str>) -> String {
    let provider = match agent.trim().to_ascii_lowercase().as_str() {
        "claude" => "anthropic".to_string(),
        "codex" => "openai".to_string(),
        "gemini" => "google".to_string(),
        other => {
            let stem = Path::new(other)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(other);
            normalize(stem).unwrap_or_else(|| DEFAULT.to_string())
        }
    };
    match model
        .and_then(normalize)
        .filter(|m| !m.eq_ignore_ascii_case("default"))
    {
        Some(model) => format!("{provider} -> {model}"),
        None => provider,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_keeps_single_bounded_line() {
        assert_eq!(normalize("   \n\t  "), None);
        assert_eq!(
            normalize("  anthropic ->\n  sonnet 5.6  "),
            Some("anthropic -> sonnet 5.6".into())
        );
        assert_eq!(
            normalize("\x1b[31mred\u{202e}spoof\u{2066}x"),
            Some("[31mredspoofx".into())
        );
        let long = "a".repeat(200);
        assert_eq!(normalize(&long).unwrap().chars().count(), MAX_CHARS);
    }

    #[test]
    fn fallback_chain_prefers_explicit_then_client_then_user() {
        // Explicit overrides client and default.
        assert_eq!(
            from_mcp(Some("anthropic -> sonnet 5.6"), Some("claude-code")),
            "anthropic -> sonnet 5.6"
        );
        // Blank explicit falls through to client.
        if from_env().is_none() {
            assert_eq!(from_mcp(Some("  "), Some("claude-code")), "claude-code");
            assert_eq!(from_mcp(None, None), DEFAULT);
            assert_eq!(from_cli(None), DEFAULT);
        }
        assert_eq!(from_cli(Some("reviewer")), "reviewer");
    }

    #[test]
    fn run_signatures_map_known_providers_and_models() {
        assert_eq!(
            from_run("claude", Some("sonnet-5.6")),
            "anthropic -> sonnet-5.6"
        );
        assert_eq!(
            from_run("codex", Some("gpt-6.2-sol")),
            "openai -> gpt-6.2-sol"
        );
        assert_eq!(from_run("gemini", Some("default")), "google");
        assert_eq!(from_run("gemini", None), "google");
        assert_eq!(from_run("./my-agent.exe", None), "my-agent");
    }

    #[test]
    fn require_mcp_rejects_missing_or_blank_signature() {
        assert_eq!(
            require_mcp(Some("google -> Gemini Pro"), "by", Some("antigravity")).unwrap(),
            "google -> Gemini Pro"
        );
        if from_env().is_none() {
            let err = require_mcp(Some("   "), "by", Some("claude-desktop"))
                .unwrap_err()
                .to_string();
            assert!(err.contains("missing or blank 'by'"), "{err}");
            assert!(err.contains("claude-desktop"), "{err}");
            assert!(err.contains("<provider> -> <model>"), "{err}");
            let err_none = require_mcp(None, "author", None).unwrap_err().to_string();
            assert!(err_none.contains("missing or blank 'author'"), "{err_none}");
            assert!(err_none.contains("<provider> -> <model>"), "{err_none}");
        }
    }
}
