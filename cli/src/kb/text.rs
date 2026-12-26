//! The text of a source: chunks, hashes and the check for secrets and personal data.

use crate::check::{self, Kind, Scope};
use anyhow::{Result, bail};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashSet};

/// About 800 tokens (four characters each).
const CHUNK_CHARS: usize = 3200;

pub(super) fn fnv64(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Hex SHA-256 of `text`: the text hash that source deduplication compares. A collision-resistant
/// hash keeps crafted text from matching a different source.
pub(crate) fn text_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Length of a `text_hash` value.
pub(super) const TEXT_HASH_LEN: i64 = 64;

/// A source's hash derived from its chunks. A pack carries chunks, not the original text, so
/// an imported source is stored under this hash instead of the one the pack claims; `kb add`
/// and imports compare both forms, so the same text is still found once.
pub(super) fn chunks_hash<S: AsRef<str>>(chunks: &[S]) -> String {
    let joined: Vec<&str> = chunks.iter().map(AsRef::as_ref).collect();
    text_hash(&format!("chunks\u{0}{}", joined.join("\u{0}")))
}

/// The chunk-derived hash of every stored source.
pub(super) fn stored_chunk_hashes(c: &Connection) -> Result<HashSet<String>> {
    let mut stmt = c.prepare("SELECT source_id, text FROM chunks ORDER BY source_id, ord")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut by_source: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for row in rows {
        let (id, text) = row?;
        by_source.entry(id).or_default().push(text);
    }
    Ok(by_source.values().map(|c| chunks_hash(c)).collect())
}

/// Splits one long block at line boundaries (and inside a line only when it must).
fn hard_split(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for line in block.lines() {
        let mut rest = line;
        while rest.chars().count() > CHUNK_CHARS {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            let cut = rest
                .char_indices()
                .nth(CHUNK_CHARS)
                .map_or(rest.len(), |(i, _)| i);
            out.push(rest[..cut].to_string());
            rest = &rest[cut..];
        }
        if !buf.is_empty() && buf.chars().count() + rest.chars().count() + 1 > CHUNK_CHARS {
            out.push(std::mem::take(&mut buf));
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(rest);
    }
    if !buf.trim().is_empty() {
        out.push(buf);
    }
    out
}

/// Mechanical chunking: sections start at Markdown headings, paragraphs are packed up to
/// about 800 tokens, and small neighbouring sections share a chunk.
pub fn chunk_text(text: &str) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if line.starts_with('#') && !current.trim().is_empty() {
            sections.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        sections.push(current);
    }
    let mut out: Vec<String> = Vec::new();
    let mut buf = String::new();
    for section in sections {
        if buf.chars().count() > CHUNK_CHARS / 4 {
            out.push(std::mem::take(&mut buf).trim().to_string());
        }
        for paragraph in section
            .split("\n\n")
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let pieces = if paragraph.chars().count() > CHUNK_CHARS {
                hard_split(paragraph)
            } else {
                vec![paragraph.to_string()]
            };
            for piece in pieces {
                let piece = piece.trim().to_string();
                if piece.is_empty() {
                    continue;
                }
                if !buf.is_empty() && buf.chars().count() + piece.chars().count() + 2 > CHUNK_CHARS
                {
                    out.push(std::mem::take(&mut buf).trim().to_string());
                }
                if !buf.is_empty() {
                    buf.push_str("\n\n");
                }
                buf.push_str(&piece);
            }
        }
    }
    if !buf.trim().is_empty() {
        out.push(buf.trim().to_string());
    }
    out
}

/// Secret and personal-data rules that match the text, as `rule xN`.
pub(super) fn sensitive(text: &str) -> Vec<String> {
    sensitive_except(text, None)
}

fn sensitive_except(text: &str, allowed: Option<&str>) -> Vec<String> {
    let scope = Scope::default();
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        for f in check::scan_line("source.md", i + 1, line, "source", &scope) {
            if matches!(f.kind, Kind::Secret | Kind::Personal) && allowed != Some(f.rule) {
                *counts.entry(f.rule).or_default() += 1;
            }
        }
    }
    counts
        .into_iter()
        .map(|(rule, n)| format!("{rule} x{n}"))
        .collect()
}

/// Refuses named fields that look like they hold secrets or personal data. An origin may be a
/// path in the user's home folder: that is where most files come from.
pub(super) fn refuse_sensitive(fields: &[(&str, &str)]) -> Result<()> {
    let found: Vec<String> = fields
        .iter()
        .filter_map(|(name, value)| {
            let hits = sensitive_except(value, (*name == "origin").then_some("home-path"));
            (!hits.is_empty()).then(|| format!("{name}: {}", hits.join(", ")))
        })
        .collect();
    if !found.is_empty() {
        bail!(
            "the source looks like it holds secrets or personal data ({}). Ask the user whether to keep it, then repeat with allow_sensitive (--allow-sensitive)",
            found.join("; ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_follow_headings_and_stay_within_the_limit() {
        let text = "# One\n\nfirst paragraph\n\n## Two\n\nsecond paragraph\n";
        assert_eq!(chunk_text(text).len(), 1, "small sections share a chunk");
        let long = format!("# Big\n\n{}\n", "word ".repeat(2000));
        let chunks = chunk_text(&long);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS));
        let one_line = "x".repeat(CHUNK_CHARS * 2 + 5);
        let chunks = chunk_text(&one_line);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS));
        assert!(chunk_text("   \n").is_empty());
    }
}
