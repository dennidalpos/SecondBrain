//! The SecondBrain home (`repo_data` next to `sb`, or `SB_HOME`) and one dossier per repository:
//!
//! ```text
//! <data folder>/
//!   rules.md                      shared rules copied into every linked AGENTS.md
//!   profiles/profiles.json        client profiles on this machine (never synced)
//!   repos/<repository folder>/
//!     repo.json                   identity (synced)
//!     paths.json                  checkout folders on this machine (never synced)
//!     context.md                  current state, replaced as it changes
//!     decisions.md                one dated line per durable decision
//!     tasks/0012-fix-login.md     one file per task
//!     tasks-archive/              done tasks moved by `sb task archive`
//!     findings/                   problems seen along the way, numbered like tasks
//!     decisions-archive.md        old decisions moved by `sb task archive`
//! ```

use crate::date;
use crate::git;
use crate::task::{Status, Task, one_line};
use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const RULES_TEMPLATE: &str = "# Shared rules\n\n<!-- Rules written here are copied into the SecondBrain block of every linked repository's AGENTS.md when you run `sb rules sync`. Keep them short. HTML comments like this one are not copied. -->\n";
const ATTRIBUTES_TEMPLATE: &str =
    "* text eol=lf\ndecisions.md merge=union\ndecisions-archive.md merge=union\n";
const DATA_FOLDER: &str = "repo_data";

pub(crate) fn unique_token() -> String {
    use std::hash::{BuildHasher, RandomState};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let key = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let high = RandomState::new().hash_one(key);
    let low = RandomState::new().hash_one((high, key));
    format!("{high:016x}{low:016x}")
}

/// Lets a test act at the moment the code meets a held file or lock, instead of after a fixed
/// time. It belongs to the thread, so tests that run side by side do not see each other's.
#[cfg(test)]
pub(crate) mod blocked {
    use std::cell::RefCell;

    type Act = Box<dyn FnOnce()>;

    thread_local! {
        static NEXT: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    /// Runs `act` once, after the next attempt of this thread that will be repeated.
    pub(crate) fn then(act: impl FnOnce() + 'static) {
        NEXT.set(Some(Box::new(act)));
    }

    /// True while no attempt has run what `then` was given.
    pub(crate) fn pending() -> bool {
        NEXT.with_borrow(Option::is_some)
    }

    pub(crate) fn met() {
        if let Some(act) = NEXT.take() {
            act();
        }
    }
}

/// How long a replacement or a deletion waits for a file that another process still has open.
#[cfg(windows)]
pub(crate) const IN_USE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Repeats `operation` for up to `wait` while it fails because a file is in use. Windows, or an
/// antivirus scan, can hold an executable for a moment after it was written or its process
/// ended, and a search can have the database of a dossier open. The operation must be safe to
/// repeat after such a failure: both files of a replacement keep their names, and a deletion of
/// a folder that stopped halfway removes what is left.
#[cfg(windows)]
pub(crate) fn retry_in_use(
    wait: std::time::Duration,
    mut operation: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let deadline = std::time::Instant::now() + wait;
    loop {
        match operation() {
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(SHARING_VIOLATION | LOCK_VIOLATION)
                ) && std::time::Instant::now() < deadline =>
            {
                #[cfg(test)]
                blocked::met();
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes through a temporary file and a rename, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, content: &str) -> Result<()> {
    write_atomic_bytes(path, content.as_bytes())
}

pub(crate) fn write_atomic_bytes(path: &Path, content: &[u8]) -> Result<()> {
    write_atomic_inner(path, content, false)
}

/// Writes a file that must not exist yet. The name is reserved with `create_new` first, so a
/// file that appears at the path after the caller's checks is never replaced; the content
/// then goes through [`write_atomic`]. On failure only the reserved file is removed.
pub fn write_new(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => bail!(
            "{} exists already; choose a file that does not exist",
            path.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
    }
    write_atomic(path, content).inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}

fn write_atomic_inner(path: &Path, content: &[u8], _private: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", unique_token()));
    let tmp = PathBuf::from(tmp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    // Set permissions before writing. A context backup must stay private even
    // on first creation or when replacing a previously permissive backup.
    #[cfg(unix)]
    let existing = if _private {
        use std::os::unix::fs::PermissionsExt;
        Some(fs::Permissions::from_mode(0o600))
    } else {
        fs::metadata(path).ok().map(|m| m.permissions())
    };
    #[cfg(unix)]
    if existing.is_some() {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    #[cfg(unix)]
    if let Some(existing) = existing
        && let Err(error) = file.set_permissions(existing)
    {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("setting permissions on {}", tmp.display()));
    }
    // Flush the data to disk before the rename, so a power loss cannot leave an empty file
    // under the final name.
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("writing {}", tmp.display()));
    }
    // A reader holding the target open (or a scanner) can make the rename fail for a moment on
    // Windows; retry briefly before giving up.
    let mut last = None;
    for _ in 0..40 {
        match fs::rename(&tmp, path) {
            Ok(()) => {
                sync_parent(path);
                return Ok(());
            }
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(last.unwrap()).with_context(|| format!("replacing {}", path.display()))
}

/// Makes a rename durable on Unix by syncing the parent directory. Best effort: some file
/// systems refuse to sync a directory, and the file itself is already on disk. Windows has
/// no equivalent for directories, so this does nothing there.
fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Data of SecondBrain 2.0.0 or older that this version no longer converts. It stays unchanged.
#[derive(Debug)]
pub(crate) struct Outdated(String);

impl Outdated {
    pub(crate) fn new(what: String) -> Outdated {
        Outdated(what)
    }
}

impl std::fmt::Display for Outdated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}, which this version does not convert; run `sb doctor --fix` once with SecondBrain 2.2.0 (https://github.com/dennidalpos/SecondBrain/releases/tag/v2.2.0), then use this version again",
            self.0
        )
    }
}

impl std::error::Error for Outdated {}

pub const PATHS_FILE: &str = "paths.json";

/// The longest file name that Windows, macOS and Linux accept.
const MAX_NAME: usize = 255;

/// A directory name for `identity`, reversible unless it had to be shortened. The `~` in front
/// tells it from the names 1.0.0 gave.
pub fn slug(identity: &str) -> String {
    use std::fmt::Write as _;

    let mut name = String::from("~");
    for byte in identity.bytes() {
        match byte {
            b'/' => name.push('!'),
            b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' => name.push(char::from(byte)),
            b'.' => name.push('.'),
            _ => write!(name, "%{byte:02x}").expect("writing to a String"),
        }
    }
    // Windows removes trailing dots from ordinary directory names.
    name.push('~');
    if name.len() > MAX_NAME {
        // File systems refuse a longer name. A `~` inside cannot come from an identity, where it
        // is written `%7e`, so a shortened name never equals the name of another repository.
        let hash = crate::kb::text_hash(identity);
        name.truncate(180);
        name = format!("{name}~{}~", &hash[..32]);
    }
    name
}

/// The folder that holds all the data, next to `sb` itself and never in a user profile folder:
/// `repo_data` in the SecondBrain checkout the executable lives in (ignored by Git, so a fresh
/// clone starts empty), or beside the executable when it runs outside a checkout.
pub(crate) fn data_dir(executable: &Path) -> PathBuf {
    let beside = executable.parent().unwrap_or_else(|| Path::new("."));
    executable
        .ancestors()
        .skip(1)
        .find(|folder| is_checkout(folder))
        .unwrap_or(beside)
        .join(DATA_FOLDER)
}

fn is_checkout(folder: &Path) -> bool {
    fs::read_to_string(folder.join("cli").join("Cargo.toml"))
        .is_ok_and(|text| text.lines().any(|line| line == "name = \"secondbrain\""))
}

pub struct Home {
    pub root: PathBuf,
}

impl Home {
    /// `--home`, then `SB_HOME`, then `repo_data` next to `sb` (see `data_dir`).
    pub fn resolve(explicit: Option<&Path>) -> Result<Home> {
        if let Some(p) = explicit {
            return Ok(Home {
                root: p.to_path_buf(),
            });
        }
        if let Some(p) = env::var_os("SB_HOME").filter(|v| !v.is_empty()) {
            return Ok(Home {
                root: PathBuf::from(p),
            });
        }
        let executable =
            env::current_exe().context("cannot find the sb executable; set SB_HOME")?;
        Ok(Home {
            root: data_dir(&executable),
        })
    }

    pub fn repos_dir(&self) -> PathBuf {
        self.root.join("repos")
    }

    pub fn rules_path(&self) -> PathBuf {
        self.root.join("rules.md")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    /// Replaces the general rules (`rules.md`).
    pub fn set_rules(&self, text: &str) -> Result<()> {
        let text = text.replace("\r\n", "\n");
        write_atomic(&self.rules_path(), &format!("{}\n", text.trim_end()))
    }

    pub fn is_initialized(&self) -> bool {
        self.repos_dir().is_dir()
    }

    pub fn require(&self) -> Result<()> {
        if !self.is_initialized() {
            bail!(
                "SecondBrain is not set up at {}; run `sb init`",
                self.root.display()
            );
        }
        Ok(())
    }

    pub(crate) fn can_adopt_remote(&self) -> Result<bool> {
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            match entry.file_name().to_str() {
                Some(".git") => continue,
                Some("repos")
                    if kind.is_dir() && fs::read_dir(&path)?.next().transpose()?.is_none() =>
                {
                    continue;
                }
                Some(".lock" | "index.db" | "index.db-wal" | "index.db-shm") if kind.is_file() => {
                    continue;
                }
                // Client profiles of this machine, which are never synced.
                Some(crate::profiles::FOLDER) if kind.is_dir() => continue,
                Some("skills") if kind.is_dir() && crate::skills::only_bundled_defaults(&path)? => {
                    continue;
                }
                Some("rules.md")
                    if kind.is_file()
                        && fs::read_to_string(&path)?.replace("\r\n", "\n") == RULES_TEMPLATE =>
                {
                    continue;
                }
                Some(".gitattributes")
                    if kind.is_file()
                        && fs::read_to_string(&path)?
                            .lines()
                            .all(|line| ATTRIBUTES_TEMPLATE.lines().any(|l| l == line)) =>
                {
                    continue;
                }
                Some(".gitignore")
                    if kind.is_file()
                        && fs::read_to_string(&path)?
                            .lines()
                            .all(|line| crate::sync::IGNORE_LINES.contains(&line)) =>
                {
                    continue;
                }
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Creates the folders and the rules template; makes the home a Git repository when Git is installed.
    pub fn init(&self) -> Result<Vec<String>> {
        let mut done = Vec::new();
        if !self.repos_dir().is_dir() {
            fs::create_dir_all(self.repos_dir())?;
            done.push(format!("created {}", self.root.display()));
        }
        if !self.rules_path().exists() {
            write_atomic(&self.rules_path(), RULES_TEMPLATE)?;
            done.push("created rules.md".into());
        }
        let ignore = self.root.join(".gitignore");
        if !ignore.exists() {
            write_atomic(&ignore, &(crate::sync::IGNORE_LINES.join("\n") + "\n"))?;
        }
        let attrs = self.root.join(".gitattributes");
        if !attrs.exists() {
            write_atomic(&attrs, ATTRIBUTES_TEMPLATE)?;
            done.push("created .gitattributes (keeps LF with core.autocrlf=true)".into());
        }
        if !self.root.join(".git").exists() && git::available() {
            let ok = crate::git::command()
                .arg("-C")
                .arg(&self.root)
                .args(["init", "-q"])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                done.push(
                    "made it a private Git repository (push it only to a private remote)".into(),
                );
            }
        }
        Ok(done)
    }

    /// The general rules; empty when `rules.md` does not exist. A file that cannot be read is an
    /// error: treated as empty, it would remove the rules from every managed block.
    pub fn rules(&self) -> Result<String> {
        Ok(read_optional(&self.rules_path())?.unwrap_or_default())
    }

    pub fn dossiers(&self) -> Result<Vec<Dossier>> {
        let mut out = Vec::new();
        let dir = self.repos_dir();
        if !dir.is_dir() {
            return Ok(out);
        }
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.join("repo.json").is_file() {
                out.push(Dossier::load(&path)?);
            }
        }
        out.sort_by(|a, b| a.meta.identity.cmp(&b.meta.identity));
        Ok(out)
    }

    pub fn find(&self, identity: &str) -> Result<Option<Dossier>> {
        let modern = self.repos_dir().join(slug(identity));
        if modern.join("repo.json").is_file() {
            let dossier = Dossier::load(&modern)?;
            if dossier.meta.identity != identity {
                bail!(
                    "dossier at {} belongs to a different repository",
                    modern.display()
                );
            }
            return Ok(Some(dossier));
        }
        self.refuse_outdated_folder(identity)?;
        Ok(None)
    }

    /// Refuses when the dossier of `identity` is in a folder named by SecondBrain 1.0.0, so that
    /// no second dossier is made beside it. Those names never start with the `~` of `slug`.
    fn refuse_outdated_folder(&self, identity: &str) -> Result<()> {
        let folders = match fs::read_dir(self.repos_dir()) {
            Ok(folders) => folders,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("reading {}", self.repos_dir().display()));
            }
        };
        for folder in folders {
            let folder = folder?;
            if folder.file_name().to_string_lossy().starts_with('~') {
                continue;
            }
            let folder = folder.path();
            if folder.join("repo.json").is_file()
                && Dossier::load(&folder)?.meta.identity == identity
            {
                return Err(Outdated::new(format!(
                    "the dossier of {identity} is in a folder with an old name ({})",
                    folder.display()
                ))
                .into());
            }
        }
        Ok(())
    }

    pub(crate) fn draft_dossier(&self, identity: &str) -> Dossier {
        Dossier {
            dir: self.repos_dir().join(slug(identity)),
            meta: RepoMeta {
                identity: identity.to_string(),
                paths: Vec::new(),
                created: date::today(),
                root: None,
                greenfield: false,
                context_updated_by: None,
                rules_updated_by: None,
                greenfield_updated_by: None,
            },
        }
    }

    pub fn create(&self, identity: &str) -> Result<Dossier> {
        let d = self.draft_dossier(identity);
        fs::create_dir_all(d.tasks_dir())?;
        d.save_meta()?;
        Ok(d)
    }

    pub fn find_or_create(&self, identity: &str) -> Result<(Dossier, bool)> {
        if let Some(dossier) = self.find(identity)? {
            return Ok((dossier, false));
        }
        let tasks = self.repos_dir().join(slug(identity)).join("tasks");
        with_dossier_lock(&tasks, || match self.find(identity)? {
            Some(dossier) => Ok((dossier, false)),
            None => Ok((self.create(identity)?, true)),
        })
    }

    pub(crate) fn find_checkout(&self, identity: &str, root: &Path) -> Result<Option<Dossier>> {
        if let Some(dossier) = self.find(identity)? {
            // A relink can leave the old dossier on disk with its checkout reassigned.
            if identity.starts_with("local/") && !dossier.has_path(&root.to_string_lossy()) {
                return Ok(self.find_by_path(root)?.or(Some(dossier)));
            }
            return Ok(Some(dossier));
        }
        self.find_by_path(root)
    }

    /// A local dossier (no GitHub remote) that records this folder: how a moved or renamed
    /// checkout keeps its dossier after `sb relink`, since its identity follows the folder.
    pub(crate) fn find_by_path(&self, root: &Path) -> Result<Option<Dossier>> {
        Ok(self.dossiers()?.into_iter().find(|d| {
            d.meta.identity.starts_with("local/")
                && d.has_path(&root.to_string_lossy())
                && d.same_history(root)
        }))
    }

    /// The dossier of the checkout that `cwd` is in: None outside a repository and in one that
    /// was not added. A dossier or a repository that cannot be read is an error.
    pub fn checkout_dossier(&self, cwd: &Path) -> Result<Option<Dossier>> {
        self.require()?;
        let Some(root) = git::work_tree(cwd).with_context(|| crate::ops::unreadable(cwd))? else {
            return Ok(None);
        };
        self.find_checkout(&git::identity(&root), &root)
    }

    /// A dossier from `spec` (a folder, an identity, or the last part of one), or from `cwd`.
    pub fn resolve_repo(&self, spec: Option<&str>, cwd: &Path) -> Result<Dossier> {
        self.require()?;
        let spec = spec.map(str::trim).filter(|s| !s.is_empty());
        let folder = match spec {
            None => Some(cwd.to_path_buf()),
            Some(s) if Path::new(s).is_dir() => Some(PathBuf::from(s)),
            Some(_) => None,
        };
        if let Some(folder) = folder {
            let root = git::work_tree(&folder)
                .with_context(|| crate::ops::unreadable(&folder))?
                .ok_or_else(|| {
                    anyhow!(
                        "{} is not inside a Git repository; pass a repository ({})",
                        folder.display(),
                        self.known()
                    )
                })?;
            let id = git::identity(&root);
            return self.find_checkout(&id, &root)?.ok_or_else(|| {
                anyhow!(
                    "{id} is not added yet; run `sb add` inside it, or pass a repository ({})",
                    self.known()
                )
            });
        }
        let s = spec.unwrap_or_default().to_lowercase();
        if let Some(d) = self.find(&s)? {
            return Ok(d);
        }
        let mut hits: Vec<Dossier> = self
            .dossiers()?
            .into_iter()
            .filter(|d| {
                // A local identity ends in `@<fingerprint>`; its name is the part before it.
                let id = d.meta.identity.as_str();
                let id = if id.starts_with("local/") {
                    id.rsplit_once('@').map_or(id, |(name, _)| name)
                } else {
                    id
                };
                id.rsplit('/').next() == Some(s.as_str())
            })
            .collect();
        match hits.len() {
            1 => Ok(hits.remove(0)),
            0 => bail!("unknown repository '{s}'; known: {}", self.known()),
            _ => bail!(
                "'{s}' matches several repositories: {}",
                hits.iter()
                    .map(|d| d.meta.identity.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// The dossier whose tasks a command may read or change. Inside an added checkout that is
    /// only the checkout's own dossier: naming another repository is refused, so an agent at
    /// work in one repository cannot file, claim or close tasks of another. Outside any added
    /// checkout (a client that starts the MCP server elsewhere) `spec` chooses as usual. When
    /// Git cannot say whether `cwd` is in a checkout, the command is refused.
    pub fn resolve_task_repo(&self, spec: Option<&str>, cwd: &Path) -> Result<Dossier> {
        let target = self.resolve_repo(spec, cwd)?;
        let Some(root) = git::work_tree(cwd).context(
            "could not determine the checkout of the current folder, so tasks are not touched",
        )?
        else {
            return Ok(target);
        };
        let Some(own) = self.find_checkout(&git::identity(&root), &root)? else {
            return Ok(target);
        };
        if own.dir != target.dir {
            bail!(
                "tasks of {} cannot be changed from the checkout of {}; run the command inside a checkout of {} instead",
                target.meta.identity,
                own.meta.identity,
                target.meta.identity
            );
        }
        Ok(target)
    }

    fn known(&self) -> String {
        let ids: Vec<String> = self
            .dossiers()
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.meta.identity)
            .collect();
        if ids.is_empty() {
            "none yet".into()
        } else {
            ids.join(", ")
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoMeta {
    pub identity: String,
    /// Checkout folders on this machine. Kept in `paths.json`, which is never synced.
    #[serde(skip)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub created: String,
    /// Root commit id of the checkout recorded by `sb relink`, so a folder that was deleted
    /// and recreated as another repository does not attach to this dossier by path alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// When true, the project is in greenfield mode: agents edit the base schema directly
    /// instead of creating or running new database migrations, leaving existing ones untouched.
    #[serde(default, skip_serializing_if = "is_false")]
    pub greenfield: bool,
    /// Last author signature that replaced `context.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_updated_by: Option<String>,
    /// Last author signature that replaced `rules.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_updated_by: Option<String>,
    /// Last author signature that changed `greenfield`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greenfield_updated_by: Option<String>,
}

pub struct Dossier {
    pub dir: PathBuf,
    pub meta: RepoMeta,
}

/// A folder path as it is compared: without a trailing slash and, on Windows and macOS, whose
/// file systems usually ignore case, in lower case. On Linux `Demo` and `demo` are two folders.
pub(crate) fn path_key(path: &str) -> String {
    let path = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    let path = path.trim_end_matches('/');
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

impl Dossier {
    /// False only when both the dossier and the folder have a root commit and they differ;
    /// repositories without commits fall back to matching by path.
    pub(crate) fn same_history(&self, root: &Path) -> bool {
        match (&self.meta.root, git::root_commit(root)) {
            (Some(recorded), Some(actual)) => *recorded == actual,
            _ => true,
        }
    }

    pub(crate) fn matches_checkout(&self, identity: &str, root: &Path) -> bool {
        self.meta.identity == identity
            // A relinked local repository: both have no GitHub remote and the folder is recorded.
            || (self.meta.identity.starts_with("local/")
                && identity.starts_with("local/")
                && self.has_path(&root.to_string_lossy())
                && self.same_history(root))
    }
    pub fn load(dir: &Path) -> Result<Dossier> {
        // An interrupted pack import is finished before anything reads the dossier. When the
        // lock is busy (its holder may be this process), whoever holds it recovers instead.
        if crate::kb::import_journal_path(dir).is_file() {
            try_with_dossier_lock(&dir.join("tasks"), || crate::kb::recover_import(dir))?;
        }
        let file = dir.join("repo.json");
        let text =
            fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        let mut meta: RepoMeta =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
        // Folders of this machine in `repo.json`, as before 1.0.0, would be published by a sync.
        if serde_json::from_str::<serde_json::Value>(&text)?
            .get("paths")
            .is_some()
        {
            bail!(
                "{} lists checkout folders, as builds before 1.0.0 wrote it; move its `paths` list to {PATHS_FILE} in the same folder",
                file.display()
            );
        }
        if let Some(local) = read_optional(&dir.join(PATHS_FILE))? {
            meta.paths = serde_json::from_str(&local)
                .with_context(|| format!("parsing {}", dir.join(PATHS_FILE).display()))?;
        }
        Ok(Dossier {
            dir: dir.to_path_buf(),
            meta,
        })
    }

    /// False once the dossier has been deleted, for example by `sb forget` in another process.
    pub(crate) fn is_stored(&self) -> bool {
        self.dir.join("repo.json").is_file()
    }

    pub(crate) fn meta_files(&self) -> Result<[(PathBuf, String); 2]> {
        Ok([
            (
                self.dir.join("repo.json"),
                serde_json::to_string_pretty(&self.meta)? + "\n",
            ),
            (
                self.dir.join(PATHS_FILE),
                serde_json::to_string_pretty(&self.meta.paths)? + "\n",
            ),
        ])
    }

    pub fn save_meta(&self) -> Result<()> {
        for (path, text) in self.meta_files()? {
            write_atomic(&path, &text)?;
        }
        Ok(())
    }

    /// Remembers a checkout folder; true when it was new.
    pub fn add_path(&mut self, path: &str) -> bool {
        if self.has_path(path) {
            return false;
        }
        self.meta.paths.push(path.to_string());
        true
    }

    pub fn has_path(&self, path: &str) -> bool {
        let key = path_key(path);
        self.meta.paths.iter().any(|p| path_key(p) == key)
    }

    pub fn remove_path(&mut self, path: &str) {
        let key = path_key(path);
        self.meta.paths.retain(|p| path_key(p) != key);
    }

    /// Removes a checkout folder from the dossier as stored now, under its lock. `self` may be
    /// older than the file: a checkout another command recorded since it was read is kept.
    pub(crate) fn forget_checkout(&self, path: &str) -> Result<()> {
        self.with_lock(|| {
            let mut stored = Dossier::load(&self.dir)?;
            stored.remove_path(path);
            stored.save_meta()
        })
    }

    /// Enables or disables greenfield mode under the dossier lock; returns true when the stored
    /// value changed.
    pub fn set_greenfield(&self, enabled: bool) -> Result<bool> {
        self.set_greenfield_by(enabled, crate::actor::DEFAULT)
    }

    pub fn set_greenfield_by(&self, enabled: bool, by: &str) -> Result<bool> {
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let mut stored = Dossier::load(&self.dir)?;
            let changed = stored.meta.greenfield != enabled;
            if changed {
                stored.meta.greenfield = enabled;
                stored.meta.greenfield_updated_by = Some(actor);
                stored.save_meta()?;
            }
            Ok(changed)
        })
    }

    pub fn tasks_dir(&self) -> PathBuf {
        self.dir.join("tasks")
    }

    pub fn context(&self) -> Result<String> {
        Ok(read_optional(&self.dir.join("context.md"))?.unwrap_or_default())
    }

    /// The rules of this repository only (`rules.md` in its dossier).
    pub fn rules(&self) -> Result<String> {
        Ok(read_optional(&self.dir.join("rules.md"))?.unwrap_or_default())
    }

    pub fn set_rules(&self, text: &str) -> Result<()> {
        self.set_rules_by(text, crate::actor::DEFAULT)
    }

    pub fn set_rules_by(&self, text: &str, by: &str) -> Result<()> {
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let mut stored = Dossier::load(&self.dir)?;
            self.write_rules(text)?;
            stored.meta.rules_updated_by = Some(actor);
            stored.save_meta()
        })
    }

    pub(crate) fn write_rules(&self, text: &str) -> Result<()> {
        let text = text.replace("\r\n", "\n");
        write_atomic(
            &self.dir.join("rules.md"),
            &format!("{}\n", text.trim_end()),
        )
    }

    pub fn set_context(&self, text: &str) -> Result<()> {
        self.set_context_by(text, crate::actor::DEFAULT)
    }

    pub fn set_context_by(&self, text: &str, by: &str) -> Result<()> {
        if text.trim().is_empty() {
            bail!("replacement context must contain non-whitespace text");
        }
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let mut stored = Dossier::load(&self.dir)?;
            if let Some(previous) = read_optional(&self.dir.join("context.md"))? {
                write_atomic_inner(&self.dir.join("context.md.bak"), previous.as_bytes(), true)
                    .context("backing up context.md before replacement")?;
            }
            self.write_context(text)?;
            stored.meta.context_updated_by = Some(actor);
            stored.save_meta()
        })
    }

    pub fn set_initial_context(&self, text: &str) -> Result<()> {
        self.set_initial_context_by(text, crate::actor::DEFAULT)
    }

    pub fn set_initial_context_by(&self, text: &str, by: &str) -> Result<()> {
        if text.trim().is_empty() {
            bail!("initial context must contain repository findings");
        }
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let mut stored = Dossier::load(&self.dir)?;
            let current = read_optional(&self.dir.join("context.md"))?.unwrap_or_default();
            if !current.trim().is_empty() {
                bail!("this dossier already has context; read it before updating it");
            }
            self.write_context(text)?;
            stored.meta.context_updated_by = Some(actor);
            stored.save_meta()
        })
    }

    fn write_context(&self, text: &str) -> Result<()> {
        let text = text.replace("\r\n", "\n");
        write_atomic(
            &self.dir.join("context.md"),
            &format!("{}\n", text.trim_end()),
        )
    }

    /// Decision lines, oldest first.
    pub fn decisions(&self) -> Result<Vec<String>> {
        Ok(read_optional(&self.dir.join("decisions.md"))?
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("- "))
            .map(str::to_string)
            .collect())
    }

    /// Appends a decision under today's UTC date and returns its line. A date the caller
    /// already wrote at the start is dropped when it is that date or one day away from it.
    pub fn add_decision(&self, text: &str) -> Result<String> {
        self.add_decision_by(text, crate::actor::DEFAULT)
    }

    pub fn add_decision_by(&self, text: &str, by: &str) -> Result<String> {
        self.add_decision_on_by(text, date::today_days(), by)
    }

    #[cfg(test)]
    fn add_decision_on(&self, text: &str, day: i64) -> Result<String> {
        self.add_decision_on_by(text, day, crate::actor::DEFAULT)
    }

    fn add_decision_on_by(&self, text: &str, day: i64, by: &str) -> Result<String> {
        let text = crate::task::one_line(text);
        let text = date::without_leading_date(&text, day);
        if text.is_empty() {
            bail!("the decision text is empty");
        }
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let file = self.dir.join("decisions.md");
            let mut all = read_optional(&file)?.unwrap_or_else(|| "# Decisions\n\n".into());
            if !all.ends_with('\n') {
                all.push('\n');
            }
            let line = format!("- {}: {} [by: {actor}]", date::from_days(day), text);
            all.push_str(&line);
            all.push('\n');
            write_atomic(&file, &all)?;
            Ok(line)
        })
    }

    pub fn archive_dir(&self) -> PathBuf {
        self.dir.join("tasks-archive")
    }

    /// Decision lines moved out by `sb task archive`, oldest first.
    pub fn archived_decisions(&self) -> Result<Vec<String>> {
        Ok(read_optional(&self.dir.join("decisions-archive.md"))?
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("- "))
            .map(str::to_string)
            .collect())
    }

    /// Done tasks moved out by `sb task archive`, sorted by id.
    pub fn archived_tasks(&self) -> Result<Vec<Task>> {
        Ok(self
            .archived_task_files()?
            .into_iter()
            .map(|(_, task)| task)
            .collect())
    }

    /// Archived tasks with their files, sorted by id.
    pub fn archived_task_files(&self) -> Result<Vec<(PathBuf, Task)>> {
        task_files_in(&self.archive_dir())
    }

    /// Every task with its file, sorted by id. A task written before stable task keys has no
    /// `key` here; `sb doctor --fix` gives it one.
    pub fn task_files(&self) -> Result<Vec<(PathBuf, Task)>> {
        task_files_in(&self.tasks_dir())
    }

    /// Moves done tasks and decisions last touched more than `days` days ago into
    /// `tasks-archive/` and `decisions-archive.md`. A done task a remaining task still depends
    /// on stays. Returns (tasks moved, decisions moved, tasks kept for a dependency).
    pub fn archive_old(&self, days: u64) -> Result<(Vec<Task>, usize, usize)> {
        let today = (date::now_secs() / 86_400) as i64;
        let cutoff = date::from_days(today.saturating_sub(i64::try_from(days).unwrap_or(i64::MAX)));
        self.with_lock(|| {
            let files = self.task_files()?;
            let mut moving: Vec<bool> = files
                .iter()
                .map(|(_, t)| !t.is_open() && t.updated.as_str() < cutoff.as_str())
                .collect();
            let candidates = moving.iter().filter(|m| **m).count();
            loop {
                let needed: Vec<usize> = (0..files.len())
                    .filter(|&i| {
                        let t = &files[i].1;
                        moving[i]
                            && files.iter().enumerate().any(|(j, (_, other))| {
                                !moving[j]
                                    && (other.blocked_by.contains(&t.id)
                                        || t.key
                                            .as_ref()
                                            .is_some_and(|k| other.blocker_keys.contains(k)))
                            })
                    })
                    .collect();
                if needed.is_empty() {
                    break;
                }
                for i in needed {
                    moving[i] = false;
                }
            }
            let kept = candidates - moving.iter().filter(|m| **m).count();

            // Check every destination before the first move, so a name collision never leaves
            // the archive half done.
            let archive = self.archive_dir();
            let mut plan = Vec::new();
            for (flag, (path, task)) in moving.iter().zip(files) {
                if !*flag {
                    continue;
                }
                let name = path
                    .file_name()
                    .ok_or_else(|| anyhow!("task file has no name: {}", path.display()))?;
                let dest = archive.join(name);
                if dest.exists() {
                    bail!(
                        "{} already exists; resolve it before archiving (nothing was moved)",
                        dest.display()
                    );
                }
                plan.push((path, dest, task));
            }
            if !plan.is_empty() {
                fs::create_dir_all(&archive)
                    .with_context(|| format!("creating {}", archive.display()))?;
            }
            let mut moved = Vec::new();
            for (path, dest, task) in plan {
                fs::rename(&path, &dest)
                    .with_context(|| format!("moving {} to the archive", path.display()))?;
                moved.push(task);
            }

            let decisions = self.archive_decisions(&cutoff)?;
            Ok((moved, decisions, kept))
        })
    }

    /// Moves decision lines dated before `cutoff` to `decisions-archive.md` and leaves one
    /// pointer line in `decisions.md`. The archive is written first, so a crash duplicates
    /// lines instead of losing them.
    fn archive_decisions(&self, cutoff: &str) -> Result<usize> {
        const POINTER: &str = "Archived decisions: ";
        let file = self.dir.join("decisions.md");
        let text = read_optional(&file)?.unwrap_or_default();
        let (mut head, mut keep, mut old) = (Vec::new(), Vec::new(), Vec::new());
        // Lines that continue an entry, as someone may write them by hand, go where it goes.
        let mut entry: Option<bool> = None;
        let mut blank = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                blank.push(line);
                continue;
            }
            let indented = line.starts_with([' ', '\t']);
            let (moves, continues) = if line.starts_with("- ") {
                let moves = line
                    .get(2..12)
                    .is_some_and(|day| date::is_date(day) && day < cutoff);
                (Some(moves), false)
            } else if indented || (blank.is_empty() && !line.starts_with(['#', '<'])) {
                (entry, true)
            } else {
                (None, false)
            };
            let moves = if line.starts_with(POINTER) {
                None
            } else {
                moves
            };
            let target = match moves {
                Some(true) => &mut old,
                Some(false) => &mut keep,
                None => &mut head,
            };
            if continues || moves.is_none() {
                target.append(&mut blank);
            }
            blank.clear();
            if !line.starts_with(POINTER) {
                target.push(line);
            }
            entry = moves;
        }
        if old.is_empty() {
            return Ok(0);
        }
        let archive = self.dir.join("decisions-archive.md");
        let mut all = read_optional(&archive)?.unwrap_or_else(|| "# Decisions archive\n\n".into());
        if !all.ends_with('\n') {
            all.push('\n');
        }
        for line in &old {
            all.push_str(line);
            all.push('\n');
        }
        write_atomic(&archive, &all)?;
        let total = all.lines().filter(|l| l.starts_with("- ")).count();
        let newest = all
            .lines()
            .filter(|l| l.starts_with("- "))
            .filter_map(|l| l.get(2..12))
            .max()
            .unwrap_or(cutoff);
        let mut out = head.join("\n").trim_end().to_string();
        out.push_str(&format!(
            "\n\n{POINTER}{total} in decisions-archive.md (up to {newest}); `sb search` still finds them.\n"
        ));
        if !keep.is_empty() {
            out.push('\n');
            out.push_str(&keep.join("\n"));
            out.push('\n');
        }
        write_atomic(&file, &out)?;
        Ok(old.iter().filter(|line| line.starts_with("- ")).count())
    }

    pub fn tasks(&self) -> Result<Vec<Task>> {
        let mut tasks: Vec<_> = self
            .task_files()?
            .into_iter()
            .map(|(_, task)| task)
            .collect();
        let mut ids = std::collections::HashSet::new();
        for task in &tasks {
            if let Some(reason) = task.outdated() {
                return Err(Outdated::new(format!("task #{} {reason}", task.id)).into());
            }
            if !ids.insert(task.id) {
                bail!(
                    "task #{} is ambiguous; review `sb doctor` before using its number",
                    task.id
                );
            }
        }
        let keys = task_keys(&tasks)?;
        for task in &mut tasks {
            if !task.blocker_keys.is_empty()
                && let Some(ids) = resolve_blocker_keys(task, &keys)
            {
                task.blocked_by = ids;
            }
        }
        Ok(tasks)
    }

    pub fn task(&self, id: u32) -> Result<Task> {
        self.tasks()?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| self.no_task(id))
    }

    pub fn next_id(&self) -> Result<u32> {
        let archived = self.archived_tasks()?;
        let findings = self.findings()?;
        self.tasks()?
            .iter()
            .chain(&archived)
            .chain(&findings)
            .map(|t| t.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| anyhow!("task ids exhausted"))
    }

    /// Holds an OS lock across the whole read-modify-write. The OS also releases it on exit.
    pub fn with_lock<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        with_dossier_lock(&self.tasks_dir(), || {
            crate::kb::recover_import(&self.dir)?;
            f()
        })
    }

    /// The lock of `with_lock`, held until the result is dropped. Inside it only functions that
    /// do not ask for the lock again may run.
    pub(crate) fn lock(&self) -> Result<fs::File> {
        let lock = lock_dossier(&self.tasks_dir())?;
        crate::kb::recover_import(&self.dir)?;
        Ok(lock)
    }

    /// Writes a task to its existing file, or to a new `0012-title.md`.
    pub fn save_task(&self, task: &Task) -> Result<PathBuf> {
        self.with_lock(|| self.save_task_locked(task))
    }

    pub(crate) fn save_task_locked(&self, task: &Task) -> Result<PathBuf> {
        let existing = self
            .task_files()?
            .into_iter()
            .find(|(_, t)| {
                task.key
                    .as_ref()
                    .map_or(t.id == task.id, |key| t.key.as_ref() == Some(key))
            })
            .map(|(p, _)| p);
        let path = existing.unwrap_or_else(|| self.tasks_dir().join(file_name(task)));
        write_atomic(&path, &task.to_markdown())?;
        Ok(path)
    }

    /// Repairs what a sync of two machines can leave: an archived task that is needed again goes
    /// back to `tasks/`, and tasks that share a number get their own.
    pub fn reconcile(&self) -> Result<Reconciled> {
        self.with_lock(|| self.reconcile_locked())
    }

    pub(crate) fn reconcile_locked(&self) -> Result<Reconciled> {
        let restored = self.restore_needed_tasks()?;
        let renumbered = self.renumber_duplicates()?;
        Ok(Reconciled {
            restored,
            renumbered,
        })
    }

    /// Moves archived tasks back that `needed_from_archive` names. Returns (number, title).
    fn restore_needed_tasks(&self) -> Result<Vec<(u32, String)>> {
        let archived = self.archived_task_files()?;
        let mut plan = Vec::new();
        for i in needed_from_archive(&self.task_files()?, &archived) {
            let (path, task) = &archived[i];
            let name = path
                .file_name()
                .ok_or_else(|| anyhow!("task file has no name: {}", path.display()))?;
            let dest = self.tasks_dir().join(name);
            if dest.exists() {
                bail!(
                    "task #{} is needed again, but {} already exists; compare it with {}",
                    task.id,
                    dest.display(),
                    path.display()
                );
            }
            plan.push((path, dest, task));
        }
        let mut restored = Vec::new();
        for (path, dest, task) in plan {
            fs::rename(path, &dest)
                .with_context(|| format!("moving {} out of the archive", path.display()))?;
            restored.push((task.id, task.title.clone()));
        }
        // One machine can make a task a finding while the other one uses it as a blocker.
        while let Some((path, task)) =
            needed_findings(&self.task_files()?, self.finding_files()?).pop()
        {
            self.renamed(&path, self.tasks_dir())?;
            restored.push((task.id, task.title));
        }
        Ok(restored)
    }

    /// Reassigns duplicate display numbers without moving files or guessing which task a
    /// dependency recorded only by number referred to. An archived task keeps its number.
    /// Returns (old, new, title).
    fn renumber_duplicates(&self) -> Result<Vec<(u32, u32, String)>> {
        let mut files = self.task_files()?;
        files.sort_by(|(pa, a), (pb, b)| (a.id, &a.created, pa).cmp(&(b.id, &b.created, pb)));
        // After the tasks, so that a task keeps its number and the finding gets a new one.
        files.extend(self.finding_files()?);
        let archived = self.archived_tasks()?;
        let duplicates = duplicate_numbers(&files, &archived);
        if duplicates.is_empty() {
            return Ok(Vec::new());
        }
        let mut next = files
            .iter()
            .map(|(_, t)| t.id)
            .chain(archived.iter().map(|t| t.id))
            .max()
            .unwrap_or(0);
        for (_, task) in &files {
            if task.blocker_keys.is_empty()
                && task.blocked_by.iter().any(|id| duplicates.contains(id))
            {
                bail!(
                    "task #{} has an ambiguous blocker; resolve the dependency in its task file before renumbering",
                    task.id
                );
            }
        }
        let mut seen: HashSet<u32> = archived.iter().map(|t| t.id).collect();
        let mut moved = Vec::new();
        let mut changed = HashSet::new();
        for (path, task) in &mut files {
            if seen.insert(task.id) {
                continue;
            }
            let old = task.id;
            next = next
                .checked_add(1)
                .ok_or_else(|| anyhow!("task ids exhausted"))?;
            task.id = next;
            task.updated = date::today();
            changed.insert(path.clone());
            moved.push((old, task.id, task.title.clone()));
        }
        let tasks: Vec<_> = files.iter().map(|(_, task)| task.clone()).collect();
        let keys = task_keys(&tasks)?;
        for (path, task) in &mut files {
            // A key without a task is reported by `validate_graph`, for an open task only; it
            // does not keep the other tasks from getting their numbers.
            if !task.blocker_keys.is_empty()
                && let Some(ids) = resolve_blocker_keys(task, &keys)
                && task.blocked_by != ids
            {
                task.blocked_by = ids;
                changed.insert(path.clone());
            }
        }
        for (path, task) in files {
            if changed.contains(&path) {
                write_atomic(&path, &task.to_markdown())?;
            }
        }
        Ok(moved)
    }

    pub fn add_task(
        &self,
        title: &str,
        body: &str,
        priority: Option<u8>,
        needs_user: bool,
    ) -> Result<Task> {
        self.add_task_with(title, |task| {
            task.body = body.trim().to_string();
            task.priority = priority;
            task.needs_user = needs_user;
            Ok(())
        })
    }

    pub fn add_task_with(
        &self,
        title: &str,
        configure: impl FnOnce(&mut Task) -> Result<()>,
    ) -> Result<Task> {
        Ok(self.create_task(title, configure)?.0)
    }

    /// Creates a task, or stores it as a finding while a round is open: the list of a round is
    /// closed for everyone, because sb cannot tell its owner from an agent in a terminal. True
    /// when it was stored as a finding.
    pub fn create_task(
        &self,
        title: &str,
        configure: impl FnOnce(&mut Task) -> Result<()>,
    ) -> Result<(Task, bool)> {
        if title.trim().is_empty() {
            bail!("the task title is empty");
        }
        self.with_lock(|| {
            let tasks = self.tasks()?;
            // Archived tasks keep their numbers, so a new task never reuses one.
            let id = self.next_id()?;
            let mut task = Task::new(id, title, &date::today());
            task.key = Some(unique_token());
            configure(&mut task)?;
            validate_blockers(&tasks, id, &task.blocked_by)?;
            bind_blockers(&mut task, &tasks)?;
            let stored = self.round()?.is_some();
            if stored {
                self.store_finding_locked(&task)?;
            } else {
                self.save_task_locked(&task)?;
            }
            Ok((task, stored))
        })
    }

    pub fn update_task(
        &self,
        id: u32,
        update: impl FnOnce(&mut Task) -> Result<()>,
    ) -> Result<Task> {
        self.with_lock(|| {
            let tasks = self.tasks()?;
            let original = tasks
                .iter()
                .find(|task| task.id == id)
                .ok_or_else(|| self.no_task(id))?;
            let mut task = original.clone();
            update(&mut task)?;
            if task.status == Status::Doing
                && original.status != Status::Doing
                && (task.needs_user || !task.interview_ready())
            {
                bail!("task #{id} needs a confirmed owner interview before starting; run `sb task prepare {id}`");
            }
            if task.blocked_by != original.blocked_by || task.blocker_keys != original.blocker_keys
            {
                validate_blockers(&tasks, id, &task.blocked_by)?;
                bind_blockers(&mut task, &tasks)?;
            }
            // A claim lives only while its task is in progress.
            if task.status != Status::Doing {
                task.claimed_by = None;
                task.claimed_until = None;
            }
            task.updated = date::today();
            self.save_task_locked(&task)?;
            Ok(task)
        })
    }

    /// Replaces the blockers of a task; every id must exist and the graph must stay acyclic.
    pub fn set_blocked_by(&self, id: u32, blockers: &[u32]) -> Result<Task> {
        self.update_task(id, |task| {
            task.blocked_by = blockers.to_vec();
            Ok(())
        })
    }

    /// Open `todo` tasks (or `doing` ones whose lease ran out) with resolved dependencies.
    pub fn ready_tasks(&self) -> Result<Vec<Task>> {
        let tasks = self.tasks()?;
        validate_graph(&tasks)?;
        let now = date::now_secs();
        let mut ready: Vec<Task> = tasks
            .iter()
            .filter(|t| is_ready(t, &tasks, now))
            .cloned()
            .collect();
        ready.sort_by_key(|t| (t.priority.unwrap_or(9), t.id));
        Ok(ready)
    }

    /// Takes a ready task for `by` until the lease runs out; the check and the write happen under
    /// the lock, so two claimers never get the same task.
    pub fn claim_task(&self, id: u32, by: &str, minutes: u64) -> Result<Task> {
        self.claim_task_with_actor(id, by, by, minutes)
    }

    /// Like [`claim_task`], keeping `holder` as `claimed_by` and recording `actor` as `updated_by`.
    pub fn claim_task_with_actor(
        &self,
        id: u32,
        holder: &str,
        actor: &str,
        minutes: u64,
    ) -> Result<Task> {
        self.claim(id, None, holder, actor, minutes)
    }

    pub(crate) fn claim_selected_task_with_actor(
        &self,
        task: &Task,
        holder: &str,
        actor: &str,
        minutes: u64,
    ) -> Result<Task> {
        self.claim(task.id, task.key.as_deref(), holder, actor, minutes)
    }

    fn claim(
        &self,
        id: u32,
        key: Option<&str>,
        holder: &str,
        actor: &str,
        minutes: u64,
    ) -> Result<Task> {
        if holder.trim().is_empty() {
            bail!("say who claims the task (--by)");
        }
        let actor = crate::actor::normalize(actor).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let tasks = self.tasks()?;
            validate_graph(&tasks)?;
            let now = date::now_secs();
            let mut t = tasks
                .iter()
                .find(|task| key.map_or(task.id == id, |key| task.key.as_deref() == Some(key)))
                .cloned()
                .ok_or_else(|| self.no_task(id))?;
            if !is_ready(&t, &tasks, now) {
                let why = if t.is_claimed(now) {
                    format!("held by {}", t.claimed_by.as_deref().unwrap_or("someone"))
                } else if t.is_open() && !t.interview_ready() {
                    format!("owner interview required; run `sb task prepare {id}`")
                } else if t.needs_user {
                    "waiting on a person".to_string()
                } else if t.status != Status::Todo && t.status != Status::Doing {
                    format!("{}", t.status)
                } else if t.status == Status::Doing && t.claimed_until.is_none() {
                    STARTED_BY_HAND.to_string()
                } else {
                    "waiting for its blockers".to_string()
                };
                bail!("task #{id} is not ready: {why}");
            }
            t.status = Status::Doing;
            t.claimed_by = Some(one_line(holder));
            t.claimed_until = Some(now.saturating_add(minutes.max(1).saturating_mul(60)));
            t.updated = date::today();
            t.updated_by = Some(actor);
            self.save_task_locked(&t)?;
            Ok(t)
        })
    }

    /// Gives a claimed task back: `todo` again, no holder.
    pub fn release_task(&self, id: u32) -> Result<Task> {
        self.release_task_by(id, None)
    }

    pub(crate) fn release_task_by(&self, id: u32, by: Option<&str>) -> Result<Task> {
        self.release_task_with_actor(id, by, by.unwrap_or(crate::actor::DEFAULT))
    }

    pub(crate) fn release_task_with_actor(
        &self,
        id: u32,
        holder: Option<&str>,
        actor: &str,
    ) -> Result<Task> {
        let actor = crate::actor::normalize(actor).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let mut t = self
                .tasks()?
                .into_iter()
                .find(|t| t.id == id)
                .ok_or_else(|| self.no_task(id))?;
            if let Some(holder) = holder {
                t.require_claim_by(holder)?;
            }
            t.claimed_by = None;
            t.claimed_until = None;
            if t.status == Status::Doing {
                t.status = Status::Todo;
            }
            t.updated = date::today();
            t.updated_by = Some(actor);
            self.save_task_locked(&t)?;
            Ok(t)
        })
    }

    pub(crate) fn finish_owned_claim<T>(
        &self,
        claim: &Task,
        finish: impl FnOnce(&mut Task) -> Result<T>,
    ) -> Result<T> {
        self.with_lock(|| {
            let mut task = self
                .tasks()?
                .into_iter()
                .find(|task| task.key == claim.key)
                .ok_or_else(|| anyhow!("claimed task #{} disappeared", claim.id))?;
            if task.status != Status::Doing
                || !task.is_claimed(date::now_secs())
                || task.claimed_by != claim.claimed_by
                || task.claimed_until != claim.claimed_until
            {
                bail!(
                    "task #{} is no longer owned by this run; its changes are left in the worktree",
                    task.id
                );
            }
            let result = finish(&mut task)?;
            task.claimed_by = None;
            task.claimed_until = None;
            task.updated = date::today();
            self.save_task_locked(&task)?;
            Ok(result)
        })
    }

    pub fn set_status(&self, id: u32, status: Status) -> Result<Task> {
        self.set_status_by(id, status, crate::actor::DEFAULT)
    }

    pub fn set_status_by(&self, id: u32, status: Status, by: &str) -> Result<Task> {
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.update_task(id, |task| {
            task.status = status;
            task.updated_by = Some(actor);
            Ok(())
        })
    }
}

/// Why a `doing` task without a claim is not taken: it can be the work of a person.
pub(crate) const STARTED_BY_HAND: &str = "it is in progress without a claim, so someone may be working on it; give it back with `sb task release`";

/// Whether two paths name the same file or folder, also when one goes through a link.
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    path_key(a) == path_key(b)
        || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// What `Dossier::reconcile` changed.
#[derive(Debug, Default)]
pub struct Reconciled {
    /// (number, title)
    pub restored: Vec<(u32, String)>,
    /// (old number, new number, title)
    pub renumbered: Vec<(u32, u32, String)>,
}

/// The archived tasks that belong in `tasks/`: one that a task there still depends on, and one
/// that is open. `sb task archive` leaves neither behind, but a sync can bring them together
/// when one machine archives a task that the other one reopens or uses as a blocker.
pub(crate) fn needed_from_archive(
    files: &[(PathBuf, Task)],
    archived: &[(PathBuf, Task)],
) -> Vec<usize> {
    let present: HashSet<&str> = files.iter().filter_map(|(_, t)| t.key.as_deref()).collect();
    let mut wanted: Vec<&str> = files
        .iter()
        .flat_map(|(_, t)| t.blocker_keys.iter().map(String::as_str))
        .collect();
    let mut needed: Vec<usize> = Vec::new();
    for (i, (_, task)) in archived.iter().enumerate() {
        if task.is_open() && task.key.as_deref().is_some_and(|k| !present.contains(k)) {
            needed.push(i);
            wanted.extend(task.blocker_keys.iter().map(String::as_str));
        }
    }
    while let Some(key) = wanted.pop() {
        if present.contains(key) {
            continue;
        }
        if let Some(i) = archived
            .iter()
            .position(|(_, t)| t.key.as_deref() == Some(key))
            && !needed.contains(&i)
        {
            needed.push(i);
            wanted.extend(archived[i].1.blocker_keys.iter().map(String::as_str));
        }
    }
    needed.sort_unstable();
    needed
}

/// The findings that an open task depends on, which belong in `tasks/`.
pub(crate) fn needed_findings(
    files: &[(PathBuf, Task)],
    findings: Vec<(PathBuf, Task)>,
) -> Vec<(PathBuf, Task)> {
    findings
        .into_iter()
        .filter(|(_, finding)| {
            finding.key.as_ref().is_some_and(|key| {
                files
                    .iter()
                    .any(|(_, t)| t.is_open() && t.blocker_keys.contains(key))
            })
        })
        .collect()
}

/// The numbers that more than one task has, archived ones included.
pub(crate) fn duplicate_numbers(files: &[(PathBuf, Task)], archived: &[Task]) -> HashSet<u32> {
    let mut seen: HashSet<u32> = archived.iter().map(|t| t.id).collect();
    files
        .iter()
        .map(|(_, t)| t.id)
        .filter(|id| !seen.insert(*id))
        .collect()
}

/// Runs `f` under the dossier lock if it is free right now; None when another holder has it.
fn try_with_dossier_lock<T>(tasks_dir: &Path, f: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
    fs::create_dir_all(tasks_dir)?;
    let lock = tasks_dir.join(".lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .with_context(|| format!("opening dossier lock {}", lock.display()))?;
    match file.try_lock() {
        Ok(()) => f().map(Some),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("locking {}", lock.display()))
        }
    }
}

pub(crate) fn with_dossier_lock<T>(tasks_dir: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let _lock = lock_dossier(tasks_dir)?;
    f()
}

/// Waits for the dossier lock; it is free again once the returned file is closed.
fn lock_dossier(tasks_dir: &Path) -> Result<fs::File> {
    use std::fs::TryLockError;
    use std::time::{Duration, Instant};

    fs::create_dir_all(tasks_dir)?;
    let lock = tasks_dir.join(".lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .with_context(|| format!("opening dossier lock {}", lock.display()))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::WouldBlock) => {
                bail!(
                    "another process holds the dossier lock ({})",
                    lock.display()
                );
            }
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("locking {}", lock.display()));
            }
        }
    }
}

/// The task files in `dir`, sorted by id; a missing folder has none.
pub(crate) fn task_files_in(dir: &Path) -> Result<Vec<(PathBuf, Task)>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let text = fs::read_to_string(&path)?;
        let task = Task::parse(&text).with_context(|| format!("task file {}", path.display()))?;
        out.push((path, task));
    }
    out.sort_by_key(|(_, t)| t.id);
    Ok(out)
}

/// True when `t` can start now: free, not waiting on a person, every blocker done.
pub fn is_ready(t: &Task, all: &[Task], now: u64) -> bool {
    let startable = match t.status {
        Status::Todo => true,
        Status::Doing => t.claimed_until.is_some() && !t.is_claimed(now),
        _ => false,
    };
    startable
        && t.interview_ready()
        && !t.needs_user
        && !t.is_claimed(now)
        && t.blocked_by.iter().all(|b| {
            all.iter()
                .find(|x| x.id == *b)
                .is_some_and(|x| !x.is_open())
        })
        && t.blocker_keys.iter().all(|key| {
            all.iter()
                .any(|task| task.key.as_ref() == Some(key) && !task.is_open())
        })
}

pub(crate) fn task_keys(tasks: &[Task]) -> Result<std::collections::HashMap<String, u32>> {
    let mut keys = std::collections::HashMap::new();
    for task in tasks {
        if let Some(key) = &task.key
            && keys.insert(key.clone(), task.id).is_some()
        {
            bail!(
                "tasks share a stable identity; resolve the duplicate task files before continuing"
            );
        }
    }
    Ok(keys)
}

pub(crate) fn resolve_blocker_keys(
    task: &Task,
    keys: &std::collections::HashMap<String, u32>,
) -> Option<Vec<u32>> {
    task.blocker_keys
        .iter()
        .map(|key| keys.get(key).copied())
        .collect()
}

pub(crate) fn bind_blockers(task: &mut Task, tasks: &[Task]) -> Result<()> {
    task.blocker_keys = task
        .blocked_by
        .iter()
        .map(|id| {
            tasks
                .iter()
                .find(|task| task.id == *id)
                .and_then(|task| task.key.clone())
                .ok_or_else(|| anyhow!("missing identity for blocker #{id}"))
        })
        .collect::<Result<_>>()?;
    Ok(())
}

pub(crate) fn validate_graph(tasks: &[Task]) -> Result<()> {
    let keys = task_keys(tasks)?;
    for task in tasks.iter().filter(|task| task.is_open()) {
        if !task.blocker_keys.is_empty() && resolve_blocker_keys(task, &keys).is_none() {
            bail!(
                "task #{} has a missing blocker key; correct its dependencies",
                task.id
            );
        }
        validate_blockers(tasks, task.id, &task.blocked_by)?;
    }
    Ok(())
}

/// The id at which giving `id` the blockers `blockers` would close a loop, if any.
pub(crate) fn validate_blockers(tasks: &[Task], id: u32, blockers: &[u32]) -> Result<()> {
    for blocker in blockers {
        if *blocker != id && !tasks.iter().any(|task| task.id == *blocker) {
            bail!("blocked-by: no task #{blocker}");
        }
    }
    if let Some(cycle) = would_cycle(tasks, id, blockers) {
        bail!("blocked-by would make a cycle through #{cycle}");
    }
    Ok(())
}

fn would_cycle(all: &[Task], id: u32, blockers: &[u32]) -> Option<u32> {
    let mut stack: Vec<u32> = blockers.to_vec();
    let mut seen = Vec::new();
    while let Some(n) = stack.pop() {
        if n == id {
            return Some(n);
        }
        if seen.contains(&n) {
            continue;
        }
        seen.push(n);
        if let Some(t) = all.iter().find(|t| t.id == n) {
            stack.extend(t.blocked_by.iter().copied());
        }
    }
    None
}

pub(crate) fn file_name(task: &Task) -> String {
    let mut slug = String::new();
    for c in task.title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    let mut name = format!("{:04}", task.id);
    if !slug.is_empty() {
        name.push('-');
        name.push_str(slug);
    }
    if let Some(key) = &task.key {
        name.push('-');
        name.push_str(key);
    }
    name.push_str(".md");
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_a_file_in_use_is_tried_again() {
        use std::time::Duration;
        let attempts = |code: i32, wait: Duration| {
            let mut count = 0;
            let result = retry_in_use(wait, || {
                count += 1;
                Err(std::io::Error::from_raw_os_error(code))
            });
            assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
            count
        };
        assert!(attempts(32, Duration::from_millis(200)) > 1);
        assert_eq!(attempts(32, Duration::ZERO), 1);
        for code in [2, 5, 1177] {
            assert_eq!(attempts(code, Duration::from_secs(5)), 1, "{code}");
        }
    }

    #[test]
    fn folder_paths_follow_the_case_rules_of_the_platform() {
        assert_eq!(path_key("/work/Demo/"), path_key("/work/Demo"));
        assert_eq!(
            path_key("/work/Demo") == path_key("/work/demo"),
            cfg!(any(windows, target_os = "macos"))
        );
        assert_eq!(path_key("C:\\Work") == path_key("C:/Work"), cfg!(windows));
    }

    #[test]
    fn forgetting_a_checkout_keeps_one_recorded_meanwhile() {
        let root = crate::temp::folder("store", "forget");
        let home = Home { root: root.clone() };
        home.init().unwrap();
        let mut earlier = home.create("local/forget-checkout").unwrap();
        earlier.add_path("/work/first");
        earlier.save_meta().unwrap();
        let mut other = Dossier::load(&earlier.dir).unwrap();
        other.add_path("/work/second");
        other.save_meta().unwrap();

        earlier.forget_checkout("/work/first").unwrap();

        let stored = Dossier::load(&earlier.dir).unwrap();
        assert_eq!(stored.meta.paths, ["/work/second"]);
    }

    #[test]
    fn a_long_identity_gets_a_short_folder_name_of_its_own() {
        let long = |end: char| format!("local/{}{end}@0123456789abcdef", "\u{e9}".repeat(120));
        let (a, b) = (slug(&long('a')), slug(&long('b')));
        assert!(a.len() <= MAX_NAME && a.starts_with("~local!%c3%a9") && a.ends_with('~'));
        assert_ne!(a, b);
        assert_eq!(a, slug(&long('a')));
        // A name that fits stays as it was, up to the limit.
        let fits = "x".repeat(MAX_NAME - 2);
        assert_eq!(slug(&fits), format!("~{fits}~"));
    }

    #[test]
    fn archived_decisions_keep_the_lines_that_continue_them() {
        let dir = crate::temp::folder("store", "decisions");
        let d = Dossier {
            dir: dir.to_path_buf(),
            meta: RepoMeta {
                identity: "example.invalid/a/b".into(),
                paths: Vec::new(),
                created: String::new(),
                root: None,
                greenfield: false,
                context_updated_by: None,
                rules_updated_by: None,
                greenfield_updated_by: None,
            },
        };
        fs::write(
            dir.join("decisions.md"),
            "# Decisions\n\nIntro text.\n\n- 2020-01-01: old\n  - its detail\n\n  its second paragraph\n- 2030-01-01: new\n  new detail\n\n## Notes\n\nA closing note.\n",
        )
        .unwrap();
        assert_eq!(d.archive_decisions("2025-01-01").unwrap(), 1);
        assert_eq!(
            fs::read_to_string(dir.join("decisions-archive.md")).unwrap(),
            "# Decisions archive\n\n- 2020-01-01: old\n  - its detail\n\n  its second paragraph\n"
        );
        let text = fs::read_to_string(dir.join("decisions.md")).unwrap();
        assert!(
            text.starts_with("# Decisions\n\nIntro text.\n\n## Notes\n\nA closing note.\n"),
            "{text}"
        );
        assert!(
            text.ends_with("\n- 2030-01-01: new\n  new detail\n"),
            "{text}"
        );
        // Nothing else is old, so a second run leaves both files alone.
        assert_eq!(d.archive_decisions("2025-01-01").unwrap(), 0);
        assert_eq!(fs::read_to_string(dir.join("decisions.md")).unwrap(), text);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("github.com/owner/name"), "~github.com!owner!name~");
        assert_ne!(slug("local/my repo"), slug("local/my_repo"));
        assert_ne!(slug("host/team--one/repo"), slug("host/team/one--repo"));
        assert_ne!(slug("local/a!b"), slug("local/a/b"));
        let t = Task::new(12, "Fix: the *login* redirect (Chrome)!", "2026-11-25");
        assert_eq!(file_name(&t), "0012-fix-the-login-redirect-chrome.md");
        assert_eq!(file_name(&Task::new(3, "###", "x")), "0003.md");
    }

    #[test]
    fn a_decision_gets_one_date() {
        let root = crate::temp::folder("store", "decision");
        let home = Home { root: root.clone() };
        home.init().unwrap();
        let d = home.create("local/decision-dates").unwrap();
        // 2024-02-29
        let day = 19_782;
        for (text, line) in [
            ("Plain", "- 2024-02-29: Plain [by: user]"),
            ("2024-02-29: Same day", "- 2024-02-29: Same day [by: user]"),
            (
                "  2024-02-28:\nDay before",
                "- 2024-02-29: Day before [by: user]",
            ),
            (
                "2024-03-01: Day after",
                "- 2024-02-29: Day after [by: user]",
            ),
            (
                "2024-01-15: Older",
                "- 2024-02-29: 2024-01-15: Older [by: user]",
            ),
        ] {
            assert_eq!(d.add_decision_on(text, day).unwrap(), line);
        }
        for text in ["", "2024-02-29:", " 2024-03-01: \n"] {
            let error = d.add_decision_on(text, day).unwrap_err().to_string();
            assert_eq!(error, "the decision text is empty");
        }
        assert_eq!(d.decisions().unwrap().len(), 5);
    }

    #[test]
    fn write_atomic_replaces_content() {
        let dir = crate::temp::folder("store", "atomic").join("d");
        let file = dir.join("a.txt");
        write_atomic(&file, "one\n").unwrap();
        write_atomic(&file, "two\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "two\n");
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "no temporary file left"
        );
    }

    #[test]
    fn write_new_never_replaces_a_file() {
        let dir = crate::temp::folder("store", "new").join("d");
        // A missing parent folder is created, as write_atomic does.
        let file = dir.join("sub").join("out.md");
        write_new(&file, "first\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");
        // The second write finds the name taken (as a file created after a check would) and
        // leaves the content alone.
        let e = format!("{:#}", write_new(&file, "second\n").unwrap_err());
        assert!(e.contains("exists already"), "{e}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "first\n");
        assert_eq!(
            fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1,
            "no temporary file left"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_new_does_not_follow_a_dangling_link() {
        let dir = crate::temp::folder("store", "link");
        let target = dir.join("elsewhere.md");
        let link = dir.join("out.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let e = format!("{:#}", write_new(&link, "x\n").unwrap_err());
        assert!(e.contains("exists already"), "{e}");
        assert!(!target.exists(), "the link target is not created");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_the_mode_of_a_replaced_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::temp::folder("store", "mode").join("d");
        let file = dir.join("config.json");
        write_atomic(&file, "{}\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&file, "{\"a\":1}\n").unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn data_folder_stays_next_to_sb() {
        let root = crate::temp::folder("store", "data");
        let installed = root.join("bin").join("sb");
        assert_eq!(data_dir(&installed), root.join("bin").join(DATA_FOLDER));

        write_atomic(
            &root.join("cli").join("Cargo.toml"),
            "[package]\nname = \"secondbrain\"\n",
        )
        .unwrap();
        assert_eq!(data_dir(&installed), root.join(DATA_FOLDER));
    }

    #[test]
    fn repo_meta_greenfield_defaults_false_and_skips_when_false() {
        let dir = crate::temp::folder("store", "greenfield");
        write_atomic(
            &dir.join("repo.json"),
            r#"{"identity":"example.invalid/a/b","created":"2026-01-01"}"#,
        )
        .unwrap();
        let d = Dossier::load(&dir).unwrap();
        assert!(!d.meta.greenfield);
        d.save_meta().unwrap();
        let saved = fs::read_to_string(dir.join("repo.json")).unwrap();
        assert!(!saved.contains("greenfield"), "{saved}");

        assert!(d.set_greenfield(true).unwrap());
        assert!(!d.set_greenfield(true).unwrap());
        let saved = fs::read_to_string(dir.join("repo.json")).unwrap();
        assert!(saved.contains("\"greenfield\": true"), "{saved}");
        assert!(Dossier::load(&dir).unwrap().meta.greenfield);

        assert!(d.set_greenfield(false).unwrap());
        let saved = fs::read_to_string(dir.join("repo.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(parsed.get("greenfield").is_none(), "{saved}");
        assert_eq!(parsed["greenfield_updated_by"], "user", "{saved}");
        assert!(!Dossier::load(&dir).unwrap().meta.greenfield);
    }
}
