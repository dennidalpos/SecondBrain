//! `sb kb compact`: drops superseded revisions, duplicates, repeated lines and blobs.

use super::database::{connect, db_path};
use super::text::fnv64;
use super::{reindex, tokens};
use crate::store::Dossier;
use anyhow::Result;
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;

/// Chunks already kept by `compact`, grouped by a fast hash of their normalized text. The hash
/// only picks the group: a chunk is an exact duplicate when its text equals one in the group, so
/// a hash collision never drops a different chunk.
#[derive(Default)]
struct ExactSeen(HashMap<u64, Vec<String>>);

impl ExactSeen {
    fn contains(&self, hash: u64, text: &str) -> bool {
        self.0
            .get(&hash)
            .is_some_and(|kept| kept.iter().any(|k| k == text))
    }

    fn insert(&mut self, hash: u64, text: String) {
        let kept = self.0.entry(hash).or_default();
        if !kept.contains(&text) {
            kept.push(text);
        }
    }
}

/// Chunks with fewer words than this are only compared for exact duplicates.
const NEAR_MIN_WORDS: usize = 12;

/// Largest Hamming distance between two simhashes that counts as a near duplicate.
const NEAR_DISTANCE: u32 = 3;

const BLOB_MIN: usize = 120;

fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// 64-bit simhash over three-word shingles; None for text too short to compare.
fn simhash(text: &str) -> Option<u64> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    if words.len() < NEAR_MIN_WORDS {
        return None;
    }
    let mut votes = [0_i32; 64];
    for shingle in words.windows(3) {
        let h = mix(fnv64(&shingle.join(" ")));
        for (bit, vote) in votes.iter_mut().enumerate() {
            *vote += if (h >> bit) & 1 == 1 { 1 } else { -1 };
        }
    }
    Some(
        votes
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > 0)
            .fold(0, |acc, (bit, _)| acc | (1_u64 << bit)),
    )
}

fn is_blob_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')
}

/// Drops a line that is one base64 blob and cuts blobs that follow `base64,`; returns the
/// cleaned line and how many blobs went.
fn strip_blobs(line: &str) -> (String, usize) {
    let trimmed = line.trim();
    if trimmed.len() >= BLOB_MIN && trimmed.chars().all(is_blob_char) {
        return (String::new(), 1);
    }
    let mut out = String::new();
    let mut rest = line;
    let mut blobs = 0;
    while let Some(i) = rest.find("base64,") {
        let start = i + "base64,".len();
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let run = tail.find(|c: char| !is_blob_char(c)).unwrap_or(tail.len());
        if run >= BLOB_MIN {
            blobs += 1;
            out.push_str("[blob removed]");
        } else {
            out.push_str(&tail[..run]);
        }
        rest = &tail[run..];
    }
    out.push_str(rest);
    (out, blobs)
}

fn repeatable(line: &str) -> bool {
    let n = line.chars().count();
    (8..=100).contains(&n)
        && !line.starts_with(['#', '-', '*', '|', '>'])
        && line.chars().any(char::is_alphanumeric)
}

struct ChunkRow {
    id: i64,
    source: i64,
    text: String,
    cleaned: String,
}

/// Short lines that open or close pages: present in at least three chunks of one source.
fn repeated_lines(group: &[ChunkRow]) -> HashSet<String> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for row in group {
        let unique: HashSet<&str> = row
            .text
            .lines()
            .map(str::trim)
            .filter(|l| repeatable(l))
            .collect();
        for line in unique {
            *seen.entry(line).or_default() += 1;
        }
    }
    seen.into_iter()
        .filter(|(_, n)| *n >= 3)
        .map(|(l, _)| l.to_string())
        .collect()
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Compaction {
    pub dry_run: bool,
    pub superseded: usize,
    pub exact: usize,
    pub near: usize,
    pub emptied: usize,
    pub header_lines: usize,
    pub blobs: usize,
    pub chunks_before: i64,
    pub chunks_after: i64,
    pub tokens_before: i64,
    pub tokens_after: i64,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl Compaction {
    pub fn text(&self) -> String {
        let mut s = if self.dry_run {
            String::from("Dry run: nothing was changed. A real run would remove:\n")
        } else {
            String::from("Compacted the sources:\n")
        };
        s.push_str(&format!(
            "- superseded revisions: {}\n- exact duplicate chunks: {}\n- near-duplicate chunks: {}\n- chunks left empty by cleaning: {}\n- repeated header/footer lines: {}\n- base64 blobs: {}\n",
            self.superseded, self.exact, self.near, self.emptied, self.header_lines, self.blobs
        ));
        s.push_str(&format!(
            "- chunks {} -> {}, ~{} -> ~{} tokens\n",
            self.chunks_before, self.chunks_after, self.tokens_before, self.tokens_after
        ));
        if !self.dry_run {
            s.push_str(&format!(
                "- database {} KiB -> {} KiB (vacuumed, search index optimized)\n",
                self.bytes_before.div_ceil(1024),
                self.bytes_after.div_ceil(1024)
            ));
        }
        s
    }
}

fn totals(conn: &Connection) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT count(*), coalesce(sum(tokens), 0) FROM chunks",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Mechanical compaction: superseded revisions, repeated headers and footers, base64 blobs,
/// exact duplicate chunks and near-duplicate chunks (simhash). The first copy is kept, and
/// a source never loses its last chunk. With `dry_run` the work is rolled back.
pub fn compact(d: &Dossier, dry_run: bool) -> Result<Compaction> {
    let mut report = Compaction {
        dry_run,
        ..Default::default()
    };
    let Some(mut conn) = connect(d, false)? else {
        return Ok(report);
    };
    let size = || fs::metadata(db_path(d)).map_or(0, |m| m.len());
    report.bytes_before = size();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    (report.chunks_before, report.tokens_before) = totals(&tx)?;

    let old: Vec<i64> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM sources WHERE id IN (SELECT supersedes FROM sources WHERE supersedes IS NOT NULL)",
        )?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for id in &old {
        tx.execute(
            "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE source_id = ?1)",
            params![id],
        )?;
        tx.execute("DELETE FROM sources WHERE id = ?1", params![id])?;
    }
    tx.execute(
        "UPDATE sources SET supersedes = NULL
         WHERE supersedes IS NOT NULL AND supersedes NOT IN (SELECT id FROM sources)",
        [],
    )?;
    report.superseded = old.len();

    let mut rows: Vec<ChunkRow> = {
        let mut stmt =
            tx.prepare("SELECT id, source_id, text FROM chunks ORDER BY source_id, ord")?;
        stmt.query_map([], |r| {
            let text: String = r.get(2)?;
            Ok(ChunkRow {
                id: r.get(0)?,
                source: r.get(1)?,
                cleaned: text.clone(),
                text,
            })
        })?
        .collect::<rusqlite::Result<_>>()?
    };

    for group in rows.chunk_by_mut(|a, b| a.source == b.source) {
        let repeated = if group.len() >= 3 {
            repeated_lines(group)
        } else {
            HashSet::new()
        };
        for row in group.iter_mut() {
            let mut lines: Vec<String> = Vec::new();
            let mut changed = false;
            for line in row.text.lines() {
                if repeated.contains(line.trim()) {
                    report.header_lines += 1;
                    changed = true;
                    continue;
                }
                let (clean, blobs) = strip_blobs(line);
                if blobs > 0 {
                    report.blobs += blobs;
                    changed = true;
                    if clean.trim().is_empty() {
                        continue;
                    }
                }
                lines.push(clean);
            }
            if changed {
                row.cleaned = lines.join("\n").trim().to_string();
            }
        }
    }

    let mut remaining: HashMap<i64, usize> = HashMap::new();
    for row in &rows {
        *remaining.entry(row.source).or_default() += 1;
    }
    let mut seen_exact = ExactSeen::default();
    let mut seen_near: Vec<u64> = Vec::new();
    let mut removed: Vec<i64> = Vec::new();
    let mut rewritten: Vec<(i64, String, i64)> = Vec::new();
    let mut touched: BTreeSet<i64> = BTreeSet::new();
    for row in &mut rows {
        let normalized = row.cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        let exact = fnv64(&normalized);
        let near = simhash(&normalized);
        let reason = if normalized.is_empty() {
            Some(0)
        } else if seen_exact.contains(exact, &normalized) {
            Some(1)
        } else if near.is_some_and(|h| {
            seen_near
                .iter()
                .any(|s| (s ^ h).count_ones() <= NEAR_DISTANCE)
        }) {
            Some(2)
        } else {
            None
        };
        let left = remaining.entry(row.source).or_default();
        if let Some(reason) = reason.filter(|_| *left > 1) {
            *left -= 1;
            removed.push(row.id);
            touched.insert(row.source);
            match reason {
                0 => report.emptied += 1,
                1 => report.exact += 1,
                _ => report.near += 1,
            }
            continue;
        }
        if normalized.is_empty() {
            // The last chunk of a source stays as it was.
            row.cleaned = row.text.clone();
        } else {
            seen_near.extend(near);
            seen_exact.insert(exact, normalized);
        }
        if row.cleaned != row.text {
            let cost = tokens(&row.cleaned) as i64;
            rewritten.push((row.id, row.cleaned.clone(), cost));
            touched.insert(row.source);
        }
    }

    for id in &removed {
        tx.execute("DELETE FROM chunks_fts WHERE rowid = ?1", params![id])?;
        tx.execute("DELETE FROM chunks WHERE id = ?1", params![id])?;
    }
    for (id, text, cost) in &rewritten {
        tx.execute(
            "UPDATE chunks SET text = ?2, tokens = ?3 WHERE id = ?1",
            params![id, text, cost],
        )?;
    }
    for source in &touched {
        let ids: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT id FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
            stmt.query_map(params![source], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for (ord, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE chunks SET ord = ?2 WHERE id = ?1",
                params![id, ord as i64],
            )?;
        }
        reindex(&tx, *source)?;
    }
    (report.chunks_after, report.tokens_after) = totals(&tx)?;

    if dry_run {
        tx.rollback()?;
        report.bytes_after = report.bytes_before;
        return Ok(report);
    }
    tx.commit()?;
    conn.execute_batch("INSERT INTO chunks_fts(chunks_fts) VALUES('optimize');")?;
    conn.execute_batch("VACUUM;")?;
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    report.bytes_after = size();
    Ok(report)
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn exact_duplicates_need_equal_text_not_only_an_equal_hash() {
        let mut seen = ExactSeen::default();
        let kept = "local chunk text".to_string();
        let hash = fnv64(&kept);
        seen.insert(hash, kept.clone());
        assert!(seen.contains(hash, &kept), "identical text is a duplicate");
        assert!(
            !seen.contains(hash, "crafted text with a colliding hash"),
            "a different text under the same hash is kept"
        );
        assert!(!seen.contains(fnv64("other"), "other"));
        seen.insert(hash, "crafted text with a colliding hash".into());
        assert!(seen.contains(hash, "crafted text with a colliding hash"));
        assert!(seen.contains(hash, &kept));
    }

    fn words(prefix: &str, n: usize) -> String {
        (0..n)
            .map(|i| format!("{prefix}{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn simhash_tells_near_duplicates_from_other_text() {
        let base = words("delta", 150);
        let near = format!("{} extra", words("delta", 149));
        let (a, b) = (simhash(&base).unwrap(), simhash(&near).unwrap());
        assert!(
            (a ^ b).count_ones() <= NEAR_DISTANCE,
            "{}",
            (a ^ b).count_ones()
        );
        let other = simhash(&words("omega", 150)).unwrap();
        assert!((a ^ other).count_ones() > NEAR_DISTANCE);
        assert!(simhash("too short to compare").is_none());
    }

    #[test]
    fn blobs_and_repeated_lines_are_found() {
        let blob = "QUJD".repeat(40);
        assert_eq!(strip_blobs(&blob), (String::new(), 1));
        let (line, n) = strip_blobs(&format!("![x](data:image/png;base64,{blob}) end"));
        assert_eq!(
            (line.as_str(), n),
            ("![x](data:image/png;base64,[blob removed]) end", 1)
        );
        assert_eq!(strip_blobs("plain words"), ("plain words".to_string(), 0));
        assert!(repeatable("Acme Corp - Page footer"));
        assert!(!repeatable("- a list item here"));
    }
}
