//! Packs: export and import of a whole dossier as one SQLite file, and the Markdown export.

use super::database::{SCHEMA_VERSION, connect, db_path};
use super::journal::{PackFileChange, apply_pack_files, begin_import_journal};
use super::originals::safe_name;
use super::text::{chunks_hash, sensitive, stored_chunk_hashes};
use super::{
    CURRENT, Filter, check_kind, check_para, list, parse_tags, reindex, tags_column, tags_from,
    tokens,
};
use crate::store::{Dossier, Home, read_optional};
use crate::task::{Task, one_line};
use anyhow::{Context as _, Result, anyhow, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Format of a repository pack (`.sbkb`): the kb tables plus `dossier_files`.
const PACK_FORMAT: &str = "1";

/// Paths a pack may carry: the dossier files and task files, nothing else.
fn pack_path_ok(path: &str) -> bool {
    match path.strip_prefix("tasks/") {
        Some(name) => {
            name.ends_with(".md")
                && !name.starts_with('.')
                && !name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        }
        None => matches!(path, "context.md" | "decisions.md" | "rules.md"),
    }
}

/// context, decisions, rules and task files of a dossier, as `(pack path, text)`.
fn dossier_files(d: &Dossier) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for name in ["context.md", "decisions.md", "rules.md"] {
        if let Some(text) = read_optional(&d.dir.join(name))? {
            out.push((name.to_string(), text));
        }
    }
    for (path, _) in d.task_files()? {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("task file name is not text: {}", path.display()))?;
        let rel = format!("tasks/{name}");
        if !pack_path_ok(&rel) {
            bail!("task file {name} has a name a pack cannot carry");
        }
        let text = fs::read_to_string(&path)?;
        out.push((rel, text));
    }
    Ok(out)
}

/// Writes the sources of `d` and its context, decisions, rules and tasks to a new SQLite file.
/// No original files and no checkout paths are included, and an origin that is a path in a home
/// folder is left out, as `import_pack_into` would refuse the pack for it.
pub fn export_pack(d: &Dossier, out: &Path) -> Result<String> {
    // Reserve the name with an empty file (VACUUM INTO accepts one), so the cleanup below can
    // only ever remove a file this export created, never one that appeared after a check.
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)
    {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => bail!(
            "{} exists already; choose a file that does not exist",
            out.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("creating {}", out.display())),
    }
    let build = || -> Result<(i64, usize, usize, Vec<String>)> {
        let conn = connect(d, true)?.expect("created");
        conn.execute("VACUUM INTO ?1", params![out.to_string_lossy()])?;
        drop(conn);
        let mut pack = Connection::open(out)?;
        // secure_delete zeroes the space the original names leave behind, and the final VACUUM
        // rewrites the file, so no name survives in a free page.
        pack.execute_batch(
            "PRAGMA journal_mode = DELETE;
             PRAGMA secure_delete = ON;
             UPDATE sources SET original_name = NULL, original_rel = NULL;
             CREATE TABLE dossier_files (path TEXT PRIMARY KEY, content TEXT NOT NULL);",
        )?;
        let origins = drop_home_origins(&pack)?;
        let files = dossier_files(d)?;
        let tx = pack.transaction()?;
        for (key, value) in [
            ("pack_format", PACK_FORMAT),
            ("pack_identity", d.meta.identity.as_str()),
        ] {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![key, value],
            )?;
        }
        if d.meta.greenfield {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('pack_greenfield', 'true')",
                [],
            )?;
        }
        for (key, value) in [
            ("pack_context_updated_by", &d.meta.context_updated_by),
            ("pack_rules_updated_by", &d.meta.rules_updated_by),
            ("pack_greenfield_updated_by", &d.meta.greenfield_updated_by),
        ] {
            if let Some(by) = value {
                tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![key, by],
                )?;
            }
        }
        for (path, content) in &files {
            tx.execute(
                "INSERT INTO dossier_files (path, content) VALUES (?1, ?2)",
                params![path, content],
            )?;
        }
        tx.commit()?;
        pack.execute_batch("VACUUM;")?;
        let sources = pack.query_row(
            &format!("SELECT count(*) FROM sources s WHERE {CURRENT}"),
            [],
            |r| r.get(0),
        )?;
        // What `import_pack_into` will say about this pack.
        let refused = pack_findings(&pack, &files)?;
        Ok((sources, files.len(), origins, refused))
    };
    match build() {
        Ok((sources, files, origins, refused)) => {
            let mut message = format!(
                "Wrote {} ({sources} source(s), {files} dossier file(s); no originals, no checkout folders)\n",
                out.display()
            );
            if origins > 0 {
                message.push_str(&format!(
                    "Left out {origins} origin(s) that are paths in a home folder.\n"
                ));
            }
            if !refused.is_empty() {
                message.push_str(&format!(
                    "`sb import` will refuse this pack, because it looks like it holds secrets or personal data. Change these and export again:\n- {}\n",
                    refused.join("\n- ")
                ));
            }
            Ok(message)
        }
        Err(e) => {
            let _ = fs::remove_file(out);
            Err(e)
        }
    }
}

/// Clears, in every revision, the origins that `pack_findings` would report as a home folder
/// path. Returns how many different origins that was.
fn drop_home_origins(pack: &Connection) -> Result<usize> {
    let mut stmt = pack.prepare("SELECT id, origin FROM sources WHERE origin IS NOT NULL")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut dropped = BTreeSet::new();
    for (id, origin) in rows {
        if sensitive(&origin)
            .iter()
            .any(|hit| hit.starts_with("home-path "))
        {
            pack.execute(
                "UPDATE sources SET origin = NULL WHERE id = ?1",
                params![id],
            )?;
            dropped.insert(origin);
        }
    }
    Ok(dropped.len())
}

struct PackMeta {
    identity: String,
    greenfield: bool,
    context_updated_by: Option<String>,
    rules_updated_by: Option<String>,
    greenfield_updated_by: Option<String>,
}

/// Opens a pack read-only and checks its format and schema; returns it with its metadata.
fn open_pack(pack: &Path) -> Result<(Connection, PackMeta)> {
    if !pack.is_file() {
        bail!("{} is not a file", pack.display());
    }
    let conn = Connection::open_with_flags(pack, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", pack.display()))?;
    let meta = |key: &str| -> Result<Option<String>> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|_| anyhow!("{} is not a SecondBrain pack", pack.display()))
    };
    let (Some(format), Some(schema), Some(identity)) = (
        meta("pack_format")?,
        meta("schema_version")?,
        meta("pack_identity")?,
    ) else {
        bail!("{} is not a SecondBrain pack", pack.display());
    };
    if format != PACK_FORMAT || schema.parse::<i64>().unwrap_or(i64::MAX) > SCHEMA_VERSION {
        bail!(
            "{} was written by a newer SecondBrain (pack format {format}, schema {schema})",
            pack.display()
        );
    }
    let greenfield = match meta("pack_greenfield")?.as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => bail!("invalid pack_greenfield value '{other}' in pack"),
    };
    let context_updated_by =
        meta("pack_context_updated_by")?.and_then(|v| crate::actor::normalize(&v));
    let rules_updated_by = meta("pack_rules_updated_by")?.and_then(|v| crate::actor::normalize(&v));
    let greenfield_updated_by =
        meta("pack_greenfield_updated_by")?.and_then(|v| crate::actor::normalize(&v));
    conn.query_row("SELECT count(*) FROM dossier_files", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(|_| anyhow!("{} is not a SecondBrain pack", pack.display()))?;
    Ok((
        conn,
        PackMeta {
            identity,
            greenfield,
            context_updated_by,
            rules_updated_by,
            greenfield_updated_by,
        },
    ))
}

/// The repository identity a pack was exported from (after the format and schema checks).
pub fn pack_identity(pack: &Path) -> Result<String> {
    Ok(open_pack(pack)?.1.identity)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PackMode {
    Merge,
    Replace,
}

struct PackSource {
    id: i64,
    kind: String,
    title: String,
    origin: Option<String>,
    mime: Option<String>,
    bytes: i64,
    text_hash: String,
    para: String,
    tags: String,
    summary: String,
    task_id: Option<i64>,
    rev: i64,
    supersedes: Option<i64>,
    added_at: String,
    added_by: Option<String>,
    updated_by: Option<String>,
}

fn source_columns(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("PRAGMA table_info(sources)")?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(cols)
}

/// Secrets and personal data anywhere in the pack, as `where: rule xN`.
fn pack_findings(conn: &Connection, files: &[(String, String)]) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for (path, content) in files {
        let hits = sensitive(content);
        if !hits.is_empty() {
            found.push(format!("{path}: {}", hits.join(", ")));
        }
    }
    let cols = source_columns(conn)?;
    let added_by = if cols.contains("added_by") {
        "coalesce(added_by, '')"
    } else {
        "''"
    };
    let updated_by = if cols.contains("updated_by") {
        "coalesce(updated_by, '')"
    } else {
        "''"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT id, title || char(10) || summary || char(10) || coalesce(origin, '') || char(10) || {added_by} || char(10) || {updated_by} FROM sources"
    ))?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, text) = row?;
        let hits = sensitive(&text);
        if !hits.is_empty() {
            found.push(format!("source #{id} details: {}", hits.join(", ")));
        }
    }
    let mut stmt = conn.prepare(
        "SELECT key, value FROM meta WHERE key IN ('pack_context_updated_by', 'pack_rules_updated_by', 'pack_greenfield_updated_by')",
    )?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (key, value) = row?;
        let hits = sensitive(&value);
        if !hits.is_empty() {
            found.push(format!("{key}: {}", hits.join(", ")));
        }
    }
    let mut stmt = conn.prepare("SELECT source_id, text FROM chunks")?;
    let mut by_source: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, text) = row?;
        by_source.entry(id).or_default().extend(sensitive(&text));
    }
    for (id, hits) in by_source.into_iter().filter(|(_, h)| !h.is_empty()) {
        found.push(format!("source #{id} text: {}", hits.join(", ")));
    }
    Ok(found)
}

/// Copies what `replace` is about to overwrite to `<home>/backups/<dossier>-<time>/`.
fn backup_dossier(home: &Home, d: &Dossier, had_database: bool) -> Result<PathBuf> {
    let name = d
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("the dossier folder has no name"))?;
    let dest = home.root.join("backups").join(format!(
        "{name}-{}-{}",
        crate::date::now_secs(),
        crate::store::unique_token()
    ));
    fs::create_dir_all(dest.join("tasks"))?;
    for name in [
        "repo.json",
        "context.md",
        "decisions.md",
        "decisions-archive.md",
        "rules.md",
    ] {
        if d.dir.join(name).is_file() {
            fs::copy(d.dir.join(name), dest.join(name))?;
        }
    }
    for (path, _) in d.task_files()? {
        if let Some(name) = path.file_name() {
            fs::copy(&path, dest.join("tasks").join(name))?;
        }
    }
    for (path, _) in d.archived_task_files()? {
        if let Some(name) = path.file_name() {
            let archive = dest.join("tasks-archive");
            fs::create_dir_all(&archive)?;
            fs::copy(&path, archive.join(name))?;
        }
    }
    for (path, _) in d.finding_files()? {
        if let Some(name) = path.file_name() {
            let findings = dest.join("findings");
            fs::create_dir_all(&findings)?;
            fs::copy(&path, findings.join(name))?;
        }
    }
    if had_database {
        let conn = Connection::open_with_flags(db_path(d), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute(
            "VACUUM INTO ?1",
            params![dest.join("kb.db").to_string_lossy()],
        )?;
    }
    Ok(dest)
}

fn task_path_key(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) {
        name.to_lowercase()
    } else {
        name.into_owned()
    }
}

/// Plan identity and display-number mappings before copying tasks, dependencies or sources.
fn plan_pack_tasks(
    d: &Dossier,
    pack_tasks: Vec<(PathBuf, Task)>,
    replace: bool,
    changes: &mut Vec<PackFileChange>,
    notes: &mut Vec<String>,
) -> Result<HashMap<u32, u32>> {
    // Checks that the local tasks can be read and carry stable keys.
    d.tasks()?;
    let local = d.task_files()?;
    let mut paths: HashMap<_, _> = local
        .iter()
        .map(|(path, _)| (task_path_key(path), path))
        .collect();
    let mut final_tasks: Vec<_> = if replace {
        Vec::new()
    } else {
        local.iter().map(|(_, task)| task.clone()).collect()
    };
    let local_keys = crate::store::task_keys(&final_tasks)?;
    let mut pack_keys = HashMap::new();
    let mut pack_ids = HashSet::new();
    let mut pack_paths = HashSet::new();
    for (path, task) in &pack_tasks {
        if !pack_ids.insert(task.id) || !pack_paths.insert(task_path_key(path)) {
            bail!(
                "the pack has a duplicate task number or file at {}",
                path.display()
            );
        }
        if let Some(key) = &task.key
            && pack_keys.insert(key.clone(), task.id).is_some()
        {
            bail!("the pack has duplicate task identities");
        }
    }
    let mut local_ids: HashSet<_> = final_tasks.iter().map(|task| task.id).collect();
    if local_ids.len() != final_tasks.len() {
        bail!("local task numbers are ambiguous; review `sb doctor` before importing");
    }
    // A task that is only in the archive is present too. A replace takes the one of the pack and
    // drops the archived copy, so that no task is there twice.
    let archived = d.archived_task_files()?;
    let mut archived_keys = HashMap::new();
    // A finding is present as well, and its number is taken.
    let findings = d.finding_files()?;
    for (path, task) in archived.iter().chain(&findings) {
        let Some(key) = &task.key else {
            local_ids.insert(task.id);
            continue;
        };
        if replace && pack_keys.contains_key(key) {
            PackFileChange::plan(path.clone(), None, changes)?;
            continue;
        }
        local_ids.insert(task.id);
        archived_keys.insert(key.clone(), task.id);
    }
    let mut next = local_ids
        .union(&pack_ids)
        .copied()
        .max()
        .unwrap_or_default();
    let mut mapped = HashMap::new();
    let mut pending = Vec::new();
    let mut pending_paths = HashSet::new();
    let mut kept = 0;
    for (path, mut task) in pack_tasks {
        let original_id = task.id;
        let present = |key| local_keys.get(key).or_else(|| archived_keys.get(key));
        if let Some(&id) = task.key.as_ref().and_then(present) {
            mapped.insert(original_id, id);
            kept += 1;
            continue;
        }
        if local_ids.contains(&task.id) {
            next = next
                .checked_add(1)
                .ok_or_else(|| anyhow!("task ids exhausted"))?;
            task.id = next;
        }
        let target = if replace {
            paths.remove(&task_path_key(&path)).cloned().unwrap_or(path)
        } else if paths.contains_key(&task_path_key(&path)) {
            d.tasks_dir().join(format!(
                "{:04}-{}.md",
                task.id,
                crate::store::unique_token()
            ))
        } else {
            path
        };
        let target_key = task_path_key(&target);
        if (!replace && paths.contains_key(&target_key)) || !pending_paths.insert(target_key) {
            bail!("task filename {} is already in use", target.display());
        }
        mapped.insert(original_id, task.id);
        pending.push((target, task));
    }

    // An archived task that a new one depends on comes back, as `Dossier::reconcile` does it.
    let mut active: Vec<_> = pending.clone();
    if !replace {
        active.extend(local.iter().cloned());
    }
    let mut restored = 0;
    for i in crate::store::needed_from_archive(&active, &archived) {
        let (path, task) = &archived[i];
        if replace && task.key.as_ref().is_some_and(|k| pack_keys.contains_key(k)) {
            continue;
        }
        let name = path.file_name().unwrap_or_default();
        let target = d.tasks_dir().join(name);
        if target.exists() || !pending_paths.insert(task_path_key(&target)) {
            bail!("task filename {} is already in use", target.display());
        }
        PackFileChange::plan(path.clone(), None, changes)?;
        PackFileChange::plan(target, Some(task.to_markdown()), changes)?;
        final_tasks.push(task.clone());
        restored += 1;
    }

    let added = pending.len();
    let removed = if replace { paths.len() } else { 0 };
    if replace {
        for (path, _) in &local {
            if paths.contains_key(&task_path_key(path)) {
                PackFileChange::plan(path.clone(), None, changes)?;
            }
        }
    }
    for (path, mut task) in pending {
        let id = task.id;
        let mut blockers = Vec::new();
        for key in &task.blocker_keys {
            let blocker = local_keys
                .get(key)
                .or_else(|| archived_keys.get(key))
                .copied()
                .or_else(|| pack_keys.get(key).and_then(|id| mapped.get(id)).copied());
            match blocker {
                Some(id) => blockers.push(id),
                None if task.is_open() => {
                    bail!("imported task #{id} has a missing blocker key")
                }
                None => {}
            }
        }
        task.blocked_by = blockers;
        PackFileChange::plan(path, Some(task.to_markdown()), changes)?;
        final_tasks.push(task);
    }
    let keys = crate::store::task_keys(&final_tasks)?;
    for task in &mut final_tasks {
        if !task.blocker_keys.is_empty()
            && let Some(ids) = crate::store::resolve_blocker_keys(task, &keys)
        {
            task.blocked_by = ids;
        }
    }
    crate::store::validate_graph(&final_tasks)?;
    notes.push(format!(
        "tasks: {added} {}, {kept} already present{}{}",
        if replace { "written" } else { "added" },
        if replace {
            format!(", {removed} removed")
        } else {
            String::new()
        },
        if restored > 0 {
            format!(", {restored} taken back from the archive")
        } else {
            String::new()
        },
    ));
    Ok(mapped)
}

fn plan_pack_notes(
    d: &Dossier,
    files: &[(String, String)],
    replace: bool,
    changes: &mut Vec<PackFileChange>,
    notes: &mut Vec<String>,
) -> Result<()> {
    for name in ["context.md", "decisions.md", "rules.md"] {
        let incoming = files
            .iter()
            .find(|(path, _)| path == name)
            .map(|(_, text)| text);
        if incoming.is_none() && !replace {
            continue;
        }
        let path = d.dir.join(name);
        let before = read_optional(&path)?;
        let local = before.as_deref().unwrap_or_default();
        let (after, note) = match incoming {
            Some(text) if replace => (Some(text.clone()), "replaced".to_owned()),
            None if before.is_some() => (None, "removed (not in the pack)".to_owned()),
            None => continue,
            Some(text) if name == "decisions.md" => {
                // A decision that was archived here is not new.
                let archived = d.archived_decisions()?;
                let have: HashSet<&str> = local
                    .lines()
                    .chain(archived.iter().map(String::as_str))
                    .collect();
                let new: Vec<_> = text
                    .lines()
                    .filter(|l| l.starts_with("- ") && !have.contains(l))
                    .collect();
                if new.is_empty() {
                    notes.push(format!("{name}: nothing new"));
                    continue;
                }
                let mut all = if local.trim().is_empty() {
                    "# Decisions\n\n".to_owned()
                } else {
                    local.to_owned()
                };
                if !all.ends_with('\n') {
                    all.push('\n');
                }
                for line in &new {
                    all.push_str(line);
                    all.push('\n');
                }
                (Some(all), format!("{} new line(s)", new.len()))
            }
            Some(text) if local.trim().is_empty() => {
                (Some(text.clone()), "taken from the pack".to_owned())
            }
            Some(_) => {
                notes.push(format!("{name}: kept the local text"));
                continue;
            }
        };
        notes.push(format!("{name}: {note}"));
        if before != after {
            changes.push(PackFileChange {
                path,
                before,
                after,
            });
        }
    }
    Ok(())
}

/// Brings a pack into the dossier `d`. `Merge` adds what is missing; `Replace` makes the dossier
/// equal to the pack after a backup. The pack is checked (format, schema, identity, secrets)
/// before anything is written; `dry_run` writes nothing.
pub fn import_pack(
    home: &Home,
    d: &Dossier,
    pack: &Path,
    mode: PackMode,
    dry_run: bool,
) -> Result<String> {
    let import = || import_pack_into(home, d, pack, mode, dry_run, false);
    if dry_run {
        import()
    } else {
        d.with_lock(import)
    }
}

pub fn import_new_pack(
    home: &Home,
    identity: &str,
    pack: &Path,
    mode: PackMode,
    dry_run: bool,
) -> Result<String> {
    let draft = home.draft_dossier(identity);
    if dry_run {
        let plan = import_pack_into(home, &draft, pack, mode, true, true)?;
        return Ok(format!(
            "Dry run: would create a dossier for {identity}\n{plan}"
        ));
    }
    draft.with_lock(|| match home.find(identity)? {
        Some(d) if d.dir == draft.dir => import_pack_into(home, &d, pack, mode, false, false),
        Some(d) => import_pack(home, &d, pack, mode, false),
        None => import_pack_into(home, &draft, pack, mode, false, true),
    })
}

/// A pack source's chunks as stored in the pack: `(ord, text, tokens)` in `ord` order.
fn pack_chunk_rows(src: &Connection, id: i64) -> Result<Vec<(i64, String, i64)>> {
    let mut stmt =
        src.prepare("SELECT ord, text, tokens FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
    let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn import_pack_into(
    home: &Home,
    d: &Dossier,
    pack: &Path,
    mode: PackMode,
    dry_run: bool,
    new_dossier: bool,
) -> Result<String> {
    let (src, pack_meta) = open_pack(pack)?;
    let identity = pack_meta.identity;
    if identity != d.meta.identity {
        bail!(
            "the pack belongs to {identity}, not to {}; pass --repo for that repository",
            d.meta.identity
        );
    }
    let replace = mode == PackMode::Replace;
    let mut files = Vec::new();
    {
        let mut stmt = src.prepare("SELECT path, content FROM dossier_files ORDER BY path")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (path, content) = row?;
            if !pack_path_ok(&path) {
                bail!("the pack carries an unexpected file '{path}'");
            }
            files.push((path, content));
        }
    }
    let mut pack_tasks = Vec::new();
    for (path, content) in &files {
        if path.starts_with("tasks/") {
            let path = d.dir.join(path);
            let task = Task::parse(content)
                .with_context(|| format!("task file {} in the pack", path.display()))?;
            if task.outdated().is_some() {
                bail!(
                    "the pack was exported by SecondBrain 1.0.0 or older, whose tasks have no stable keys; import it with SecondBrain 2.2.0 and export it again"
                );
            }
            pack_tasks.push((path, task));
        }
    }
    let found = pack_findings(&src, &files)?;
    if !found.is_empty() {
        bail!(
            "the pack looks like it holds secrets or personal data and was not imported:\n- {}",
            found.join("\n- ")
        );
    }

    let mut changes = Vec::new();
    let mut notes = Vec::new();
    plan_pack_notes(d, &files, replace, &mut changes, &mut notes)?;
    let task_ids = plan_pack_tasks(d, pack_tasks, replace, &mut changes, &mut notes)?;
    if new_dossier {
        let mut meta = d.meta.clone();
        meta.greenfield = pack_meta.greenfield;
        meta.context_updated_by = pack_meta.context_updated_by;
        meta.rules_updated_by = pack_meta.rules_updated_by;
        meta.greenfield_updated_by = pack_meta.greenfield_updated_by;
        let created = Dossier {
            dir: d.dir.clone(),
            meta,
        };
        for (path, text) in created.meta_files()?.into_iter().rev() {
            PackFileChange::plan(path, Some(text), &mut changes)?;
        }
    } else if replace {
        let meta_changed = d.meta.greenfield != pack_meta.greenfield
            || d.meta.context_updated_by != pack_meta.context_updated_by
            || d.meta.rules_updated_by != pack_meta.rules_updated_by
            || d.meta.greenfield_updated_by != pack_meta.greenfield_updated_by;
        if meta_changed {
            let mut meta = d.meta.clone();
            let greenfield_changed = meta.greenfield != pack_meta.greenfield;
            meta.greenfield = pack_meta.greenfield;
            meta.context_updated_by = pack_meta.context_updated_by;
            meta.rules_updated_by = pack_meta.rules_updated_by;
            meta.greenfield_updated_by = pack_meta.greenfield_updated_by;
            let text = serde_json::to_string_pretty(&meta)? + "\n";
            PackFileChange::plan(d.dir.join("repo.json"), Some(text), &mut changes)?;
            if greenfield_changed {
                notes.push(format!(
                    "repo.json: greenfield {}",
                    if meta.greenfield {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ));
            }
        }
    }

    // Sources to bring in.
    let mut picks: Vec<PackSource> = Vec::new();
    {
        let cols = source_columns(&src)?;
        let added_by_expr = if cols.contains("added_by") {
            "added_by"
        } else {
            "NULL"
        };
        let updated_by_expr = if cols.contains("updated_by") {
            "updated_by"
        } else {
            "NULL"
        };
        let mut stmt = src.prepare(&format!(
            "SELECT id, kind, title, origin, mime, bytes, text_hash, para, tags, summary, task_id,
                    rev, supersedes, added_at, {added_by_expr}, {updated_by_expr} FROM sources ORDER BY id"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok(PackSource {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                origin: r.get(3)?,
                mime: r.get(4)?,
                bytes: r.get(5)?,
                text_hash: r.get(6)?,
                para: r.get(7)?,
                tags: r.get(8)?,
                summary: r.get(9)?,
                task_id: r.get(10)?,
                rev: r.get(11)?,
                supersedes: r.get(12)?,
                added_at: r.get(13)?,
                added_by: r.get(14)?,
                updated_by: r.get(15)?,
            })
        })?;
        for row in rows {
            picks.push(row?);
        }
    }
    // The hash the pack claims is not trusted: a damaged or crafted one could skip a different
    // local source as a duplicate, or later refuse unrelated text in `kb add`. It is derived
    // from the pack's own chunks before deduplication and storage.
    for s in &mut picks {
        let texts: Vec<String> = pack_chunk_rows(&src, s.id)?
            .into_iter()
            .map(|(_, text, _)| text)
            .collect();
        s.text_hash = chunks_hash(&texts);
    }
    let replaced: HashSet<i64> = picks.iter().filter_map(|s| s.supersedes).collect();
    let database = db_path(d);
    let had_database = database.try_exists()?;
    let mut conn = if !dry_run {
        connect(d, true)?
    } else if had_database {
        Some(Connection::open_with_flags(
            &database,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    } else {
        None
    };
    let tx;
    let view = if dry_run {
        tx = None;
        conn.as_ref()
    } else {
        tx = conn
            .as_mut()
            .map(|conn| conn.transaction_with_behavior(TransactionBehavior::Immediate))
            .transpose()?;
        tx.as_deref()
    };
    let existing: HashSet<String> = match view {
        Some(c) if !replace => {
            // A local source added with `kb add` is stored under the hash of its full text, so
            // its chunk-derived hash is compared too.
            let mut stmt = c.prepare("SELECT text_hash FROM sources")?;
            let mut known: HashSet<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            known.extend(stored_chunk_hashes(c)?);
            known
        }
        _ => HashSet::new(),
    };
    let total_picks = picks.len();
    if !replace {
        picks.retain(|s| !replaced.contains(&s.id) && !existing.contains(&s.text_hash));
    }
    for s in &picks {
        check_kind(&s.kind)?;
        check_para(&s.para)?;
        parse_tags(&tags_from(&s.tags))?;
    }
    let skipped_sources = if replace {
        0
    } else {
        total_picks - picks.len()
    };
    // A merged source whose origin is already here becomes the current revision and the local
    // one drops out of lists and searches. That is intended, but a pack could use it to hide a
    // local source, so each one is named in the report.
    let mut hidden_locals: Vec<(i64, String, String)> = Vec::new();
    if !replace && let Some(c) = view {
        let mut stmt = c.prepare(
            "SELECT id, title FROM sources WHERE origin = ?1
             ORDER BY rev DESC, id DESC LIMIT 1",
        )?;
        let mut seen = HashSet::new();
        for origin in picks.iter().filter_map(|s| s.origin.as_deref()) {
            if !seen.insert(origin) {
                continue;
            }
            let local: Option<(i64, String)> = stmt
                .query_row(params![origin], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((id, title)) = local {
                hidden_locals.push((id, one_line(&title), one_line(origin)));
            }
        }
    }

    let mut out = String::new();
    out.push_str(&format!(
        "{} {} from {}\n",
        if dry_run { "Dry run:" } else { "Imported" },
        d.meta.identity,
        pack.display()
    ));

    let backup = if replace && !dry_run && !new_dossier {
        Some(backup_dossier(home, d, had_database)?)
    } else {
        None
    };
    if let Some(tx) = tx {
        let pack_chunks = |id: i64| pack_chunk_rows(&src, id);
        if replace {
            tx.execute_batch("DELETE FROM chunks_fts; DELETE FROM chunks; DELETE FROM sources;")?;
        }
        for s in &picks {
            let task_id = s
                .task_id
                .and_then(|id| u32::try_from(id).ok())
                .and_then(|id| task_ids.get(&id).copied());
            let tags = tags_column(&parse_tags(&tags_from(&s.tags))?);
            let added_by = s.added_by.as_deref().and_then(crate::actor::normalize);
            let updated_by = s.updated_by.as_deref().and_then(crate::actor::normalize);
            // The pack has no originals, so its ids name no file. `AUTOINCREMENT` keeps the
            // sequence above every id used before the replace, so a later `kb add` never takes
            // the id (and the original's name) of a source that was removed here.
            let id = if replace {
                tx.execute(
                        "INSERT INTO sources (id, kind, title, origin, mime, bytes, text_hash, para,
                                              tags, summary, task_id, rev, supersedes, added_at, added_by, updated_by)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                        params![
                            s.id, s.kind, s.title, s.origin, s.mime, s.bytes, s.text_hash, s.para,
                            tags, s.summary, task_id, s.rev, s.supersedes, s.added_at, added_by, updated_by
                        ],
                    )?;
                s.id
            } else {
                // A source whose origin is already here becomes the next revision of the local
                // latest one, so each origin keeps a single current source.
                let previous: Option<(i64, i64)> = match &s.origin {
                    Some(origin) => tx
                        .query_row(
                            "SELECT id, rev FROM sources WHERE origin = ?1
                             ORDER BY rev DESC, id DESC LIMIT 1",
                            params![origin],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?,
                    None => None,
                };
                let rev = previous.map_or(1, |(_, rev)| rev + 1);
                tx.execute(
                        "INSERT INTO sources (kind, title, origin, mime, bytes, text_hash, para,
                                              tags, summary, task_id, rev, supersedes, added_at, added_by, updated_by)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                        params![
                            s.kind, s.title, s.origin, s.mime, s.bytes, s.text_hash, s.para, tags,
                            s.summary, task_id, rev, previous.map(|(id, _)| id), s.added_at,
                            added_by, updated_by
                        ],
                    )?;
                tx.last_insert_rowid()
            };
            // Order and token counts are derived here, not trusted from the pack: a damaged
            // pack with negative values would otherwise break budgets and chunk numbers.
            for (ord, (_, text, _)) in pack_chunks(s.id)?.into_iter().enumerate() {
                let ord = i64::try_from(ord)?;
                let cost = i64::try_from(tokens(&text))?;
                tx.execute(
                    "INSERT INTO chunks (source_id, ord, text, tokens) VALUES (?1, ?2, ?3, ?4)",
                    params![id, ord, text, cost],
                )?;
            }
            reindex(&tx, id)?;
        }
        let journal = begin_import_journal(&d.dir, &changes, &tx)?;
        apply_pack_files(&changes, tx, journal.as_deref())?;
    }
    out.push_str(&format!(
        "- sources: {} {}{}\n",
        picks.len(),
        if dry_run { "to import" } else { "imported" },
        if skipped_sources > 0 {
            format!(", {skipped_sources} already present or superseded")
        } else {
            String::new()
        }
    ));
    if !hidden_locals.is_empty() {
        out.push_str(&format!(
            "- local sources {} by a pack source with the same origin; an older revision is no longer listed or searched, `sb kb show <id>` still shows it and `sb kb compact` drops it:\n",
            if dry_run {
                "that would be replaced"
            } else {
                "replaced"
            }
        ));
        for (id, title, origin) in &hidden_locals {
            out.push_str(&format!("  - #{id} {title} ({origin})\n"));
        }
    }

    for note in notes {
        out.push_str(&format!("- {note}\n"));
    }
    if let Some(b) = backup {
        out.push_str(&format!(
            "Backup of the previous dossier: {}\n",
            b.display()
        ));
    }
    Ok(out)
}

/// One Markdown file per current source in `dir` (front matter, then the text).
pub fn export_md(d: &Dossier, dir: &Path) -> Result<String> {
    if dir.is_file() {
        bail!("{} is a file", dir.display());
    }
    if dir.is_dir() && fs::read_dir(dir)?.next().is_some() {
        bail!(
            "{} is not empty; choose an empty or new folder",
            dir.display()
        );
    }
    let sources = list(d, &Filter::default())?;
    let conn = connect(d, false)?;
    fs::create_dir_all(dir)?;
    let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    for s in &sources {
        let mut text = String::new();
        if let Some(conn) = &conn {
            let mut stmt =
                conn.prepare("SELECT text FROM chunks WHERE source_id = ?1 ORDER BY ord")?;
            let parts: Vec<String> = stmt
                .query_map(params![s.id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            text = parts.join("\n\n");
        }
        let mut md = format!(
            "---\nid: {}\ntitle: {}\nkind: {}\n",
            s.id,
            q(&s.title),
            s.kind
        );
        if let Some(o) = &s.origin {
            md.push_str(&format!("origin: {}\n", q(o)));
        }
        md.push_str(&format!("para: {}\n", s.para));
        let tags: Vec<String> = s.tags.iter().map(|t| q(t)).collect();
        md.push_str(&format!("tags: [{}]\n", tags.join(", ")));
        if !s.summary.is_empty() {
            md.push_str(&format!("summary: {}\n", q(&s.summary)));
        }
        if let Some(t) = s.task_id {
            md.push_str(&format!("task: {t}\n"));
        }
        md.push_str(&format!("rev: {}\nadded: {}\n", s.rev, s.added_at));
        if let Some(by) = &s.added_by {
            md.push_str(&format!("added_by: {}\n", q(by)));
        }
        if let Some(by) = &s.updated_by {
            md.push_str(&format!("updated_by: {}\n", q(by)));
        }
        md.push_str(&format!("---\n\n{}\n", text));
        let slug: String = safe_name(&s.title)
            .trim_matches('_')
            .chars()
            .take(50)
            .collect::<String>()
            .to_lowercase();
        let slug = if slug.is_empty() {
            "source".into()
        } else {
            slug
        };
        crate::store::write_atomic(&dir.join(format!("{:04}-{slug}.md", s.id)), &md)?;
    }
    Ok(format!(
        "Wrote {} source(s) as Markdown to {}\n",
        sources.len(),
        dir.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_paths_are_limited_to_dossier_files() {
        assert!(pack_path_ok("context.md") && pack_path_ok("tasks/0001-x.md"));
        for bad in [
            "paths.json",
            "../x.md",
            "tasks/../x.md",
            "tasks/a/b.md",
            "tasks/.md.md",
            "kb.db",
            "tasks/x.txt",
        ] {
            assert!(!pack_path_ok(bad), "{bad}");
        }
    }
}
