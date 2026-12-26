//! Update only the running PATH installation, from an explicitly trusted local checkout.

use super::consent;
use super::{Build, MARKER, compare_versions, executable_bytes, file_build, is_executable};
use crate::store::unique_token;
#[cfg(windows)]
use crate::store::{IN_USE_WAIT, retry_in_use};
use anyhow::{Context, Result, bail, ensure};
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// How long the dashboard of a build just installed may take before it is rolled back.
const DASHBOARD_LIMIT: Duration = Duration::from_secs(120);

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

/// Whether `name` is a backup that [`prepare`] names for the executable called `exe_name`:
/// `<exe_name>.backup-<32 hex digits><EXE_SUFFIX>`.
fn is_backup_name(exe_name: &str, name: &str) -> bool {
    has_token(exe_name, name, ".backup-", env::consts::EXE_SUFFIX)
}

/// Whether `name` is `<exe_name><kind><32 hex digits><end>`.
fn has_token(exe_name: &str, name: &str, kind: &str, end: &str) -> bool {
    name.strip_prefix(exe_name)
        .and_then(|rest| rest.strip_prefix(kind))
        .and_then(|rest| rest.strip_suffix(end))
        .is_some_and(|token| token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Removes what an update that was cut short left beside `exe`: the staged copy, on Windows in
/// a folder of its own. Call it with the installation lock held, because a staged copy without
/// it belongs to nobody. Only the exact names go, and a folder only once it is empty.
fn remove_leftovers(exe: &Path) {
    let (Some(dir), Some(exe_name)) = (exe.parent(), exe.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let end = if cfg!(windows) {
        ".dir"
    } else {
        env::consts::EXE_SUFFIX
    };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let ours = name.to_str().is_some_and(|name| {
            [".stage-", ".restore-"]
                .iter()
                .any(|kind| has_token(exe_name, name, kind, end))
        });
        // The kind of the entry itself, so a link is neither.
        let Some(kind) = entry.file_type().ok().filter(|_| ours) else {
            continue;
        };
        let path = entry.path();
        if cfg!(windows) && kind.is_dir() {
            for file in ["payload.exe", "rejected.exe"] {
                let _ = fs::remove_file(path.join(file));
            }
            let _ = fs::remove_dir(&path);
        } else if !cfg!(windows) && kind.is_file() {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Deletes older backups of `exe` after a successful update. Keeps `kept` (the backup just
/// made) and the most recent other backup by modification time, which is when that build was
/// installed. A copy of `kept`, which a rollback leaves on Windows, does not count as the other
/// one. Only regular files named like a backup are touched; a file that cannot be removed
/// (for example a previous build still running) is left for the next update. Returns how many
/// were removed.
fn prune_backups(exe: &Path, kept: &Path) -> usize {
    let (Some(dir), Some(exe_name), Some(kept_name)) = (
        exe.parent(),
        exe.file_name().and_then(|n| n.to_str()),
        kept.file_name(),
    ) else {
        return 0;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut older: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            if name == kept_name || !is_backup_name(exe_name, name.to_str()?) {
                return None;
            }
            let meta = fs::symlink_metadata(entry.path()).ok()?;
            meta.is_file().then(|| {
                (
                    meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                    entry.path(),
                )
            })
        })
        .collect();
    older.sort_by(|a, b| b.cmp(a));
    let kept = executable_bytes(kept);
    let mut other = false;
    older
        .iter()
        .filter(|(_, path)| {
            let copy = kept.is_some() && executable_bytes(path) == kept;
            let keep = !copy && !other;
            other |= keep;
            !keep && fs::remove_file(path).is_ok()
        })
        .count()
}

fn installation(running: &Path) -> Option<PathBuf> {
    let name = format!("sb{}", env::consts::EXE_SUFFIX);
    let path = env::var_os("PATH")?;
    let first = env::split_paths(&path)
        .map(|dir| dir.join(&name))
        .find(|path| is_executable(path))?;
    if !first.is_absolute() || !first.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let first = first.canonicalize().ok()?;
    (first == running.canonicalize().ok()?).then_some(first)
}

/// The source a checkout holds now.
struct Source {
    id: String,
    /// The file changed last, and when, in nanoseconds since 1970.
    latest: Option<(u128, PathBuf)>,
}

impl Source {
    fn of(root: &Path) -> std::io::Result<Self> {
        let cli = root.join("cli");
        let mut latest = None;
        for file in crate::source_id::source_files(&cli)? {
            let changed = cli.join(&file).metadata()?.modified()?;
            // A time before 1970 is older than any build.
            let changed = changed.duration_since(UNIX_EPOCH).unwrap_or_default();
            latest = latest.max(Some((changed.as_nanos(), file)));
        }
        Ok(Self {
            id: crate::source_id::source_id(&cli)?,
            latest,
        })
    }

    /// The file that changed after `build` took its stamp. The compiler reads the files after
    /// that, so the build can hold other code than its identity says, even when the file was
    /// put back since. A stamp of whole seconds comes from `SOURCE_DATE_EPOCH` and does not
    /// tell when the build was made.
    fn changed_after(&self, build: &Build) -> Option<&Path> {
        let (changed, file) = self.latest.as_ref()?;
        (!build.stamp.is_multiple_of(1_000_000_000) && *changed > build.stamp)
            .then_some(file.as_path())
    }

    /// Whether `build` was made from this source.
    fn made(&self, build: &Build) -> bool {
        build.source == self.id && self.changed_after(build).is_none()
    }
}

/// The builds that the trusted updater of an installation leaves alone.
pub(super) struct Held {
    rejected: Vec<String>,
    root: Option<PathBuf>,
    /// The source of the trusted checkout, when a build of it may be installed now.
    source: std::cell::OnceCell<Option<Source>>,
}

impl Held {
    /// For the installation `exe`. One without a readable consent holds nothing back.
    pub(super) fn of(exe: Option<&Path>) -> Self {
        let consent = exe.and_then(|exe| {
            let root = consent::get(exe).ok()??;
            Some((root, consent::rejected(exe).ok()?))
        });
        let (root, rejected) = consent.unzip();
        Self {
            rejected: rejected.unwrap_or_default(),
            root,
            source: Default::default(),
        }
    }

    /// Whether `build` was rolled back because it did not start.
    pub(super) fn failed(&self, build: &Build) -> bool {
        self.rejected.contains(&build.id())
    }

    /// Whether `build`, at the canonical `path`, is one of the trusted checkout that waits for a
    /// commit or a new build.
    pub(super) fn waits(&self, path: &Path, build: &Build) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        path.starts_with(root.join("cli/target"))
            && !self
                .source
                .get_or_init(|| match uncommitted(root) {
                    None => Source::of(root).ok(),
                    Some(_) => None,
                })
                .as_ref()
                .is_some_and(|source| source.made(build))
    }
}

/// Builds in the checkout's target folders that may replace `installed`: the latest version
/// first, then a release build before a debug one, then the newest. With `source`, only builds
/// made from it.
fn candidates(
    root: &Path,
    installed: &Build,
    rejected: &[String],
    source: Option<&Source>,
) -> Vec<(Build, Vec<u8>)> {
    // A Git remote URL or a build marker alone does not grant trust.
    // Keep symlinks and junctions outside the designated build paths out of the update.
    let mut builds: Vec<_> = ["release", "debug"]
        .into_iter()
        .filter_map(|profile| {
            let path = root
                .join("cli/target")
                .join(profile)
                .join(format!("sb{}", env::consts::EXE_SUFFIX));
            if path.canonicalize().ok()? != path || !is_executable(&path) {
                return None;
            }
            let bytes = executable_bytes(&path)?;
            let build = Build::in_bytes(&bytes)?;
            // A build that already failed to start was rolled back; do not try it again.
            (build.replaces(installed)
                && !rejected.contains(&build.id())
                && source.is_none_or(|source| source.made(&build)))
            .then_some((build, bytes))
        })
        .collect();
    builds.sort_by(|(left, _), (right, _)| {
        compare_versions(&right.version, &left.version)
            .then_with(|| right.is_release().cmp(&left.is_release()))
            .then_with(|| right.compare(left))
    });
    builds
}

/// Why the trusted checkout may not supply a build now: the files a build is made from (`cli/`
/// and the bundled skills) have uncommitted changes, or Git cannot confirm that they have none,
/// as in a folder that an outer repository ignores.
/// A build from such a tree carries code nobody has committed or reviewed yet.
fn uncommitted(root: &Path) -> Option<String> {
    let output = crate::git::command()
        .arg("-C")
        .arg(root)
        .args([
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--",
            "cli",
            ".claude/skills",
            ":(exclude)cli/target",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let tracked = || {
        crate::git::command()
            .arg("-C")
            .arg(root)
            .args(["ls-files", "--error-unmatch", "--", "cli/Cargo.toml"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    match output {
        Ok(output) if output.status.success() && tracked() => {
            let changes = output
                .stdout
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .count();
            (changes > 0).then(|| {
                format!(
                    "{} has {changes} uncommitted change(s) under cli/ or .claude/skills/",
                    crate::portable::plain(root).display()
                )
            })
        }
        _ => Some(format!(
            "Git cannot confirm that {} has no uncommitted changes",
            crate::portable::plain(root).display()
        )),
    }
}

/// What the dashboard command shows after the update step.
pub(crate) enum Started {
    /// The complete screen: an updated build's dashboard, or a message about the trust setting.
    Shown(String),
    /// Show this build's dashboard, after `note` (possibly empty).
    Dashboard { note: String },
}

struct Staged {
    path: PathBuf,
    #[cfg(windows)]
    _directory: super::windows_stage::Directory,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn stage(exe: &Path, path: PathBuf, bytes: &[u8]) -> Result<Staged> {
    #[cfg(windows)]
    let directory = super::windows_stage::create(path.with_extension("dir"))?;
    #[cfg(windows)]
    let path = directory.path.join("payload.exe");
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.write(true).create_new(true).open(&path)?;
    let staged = Staged {
        path,
        #[cfg(windows)]
        _directory: directory,
    };
    let result = (|| {
        file.write_all(bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = exe.metadata()?.permissions().mode();
            file.set_permissions(fs::Permissions::from_mode(mode & 0o755))?;
        }
        #[cfg(not(unix))]
        let _ = exe;
        file.sync_all()
    })();
    drop(file);
    result?;
    Ok(staged)
}

fn check_version(staged: &Path, build: &Build) -> Result<()> {
    let mut child = Command::new(staged)
        .arg("--version")
        .current_dir(staged.parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("checking that the new build can run")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the new build did not finish its version check within 10 seconds");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output()?;
    let expected = format!("sb {}", build.version);
    let reported = String::from_utf8_lossy(&output.stdout);
    let version = reported.trim();
    ensure!(
        output.status.success()
            && (version == expected
                || version
                    .strip_prefix(&expected)
                    .is_some_and(|suffix| suffix.starts_with('+'))),
        "the new executable did not report the expected version ({expected})"
    );
    Ok(())
}

/// Stages the best build that can run. A build that fails its version check before that is
/// named in `skipped`.
fn prepare(
    exe: &Path,
    root: &Path,
    installed: &Build,
    rejected: &[String],
    source: &Source,
    skipped: &mut String,
) -> Result<Option<(Staged, Build, PathBuf)>> {
    let mut failure = None;
    for (build, bytes) in candidates(root, installed, rejected, Some(source)) {
        let token = unique_token();
        let suffix = env::consts::EXE_SUFFIX;
        let staged = stage(
            exe,
            sibling(exe, &format!(".stage-{token}{suffix}")),
            &bytes,
        )
        .context("staging the newer executable")?;
        if let Err(error) = check_version(&staged.path, &build) {
            skipped.push_str(&format!(
                "Skipped SecondBrain {} in {}: {error:#}.\n",
                build.label(),
                if build.is_release() {
                    "cli/target/release"
                } else {
                    "cli/target/debug"
                }
            ));
            failure.get_or_insert(error);
            continue;
        }
        let backup = sibling(exe, &format!(".backup-{token}{suffix}"));
        return Ok(Some((staged, build, backup)));
    }
    failure.map_or(Ok(None), Err)
}

#[cfg(not(windows))]
fn replace(exe: &Path, staged: &Path, backup: &Path) -> Result<()> {
    fs::hard_link(exe, backup).context("backing up the installed executable")?;
    fs::rename(staged, exe).context("replacing the installed executable")
}

/// The build at `exe`; None when no file is there. A file that cannot be read is an error, never
/// the same as another build.
fn installed_build(exe: &Path) -> Result<Option<Option<Build>>> {
    let open = || match fs::File::open(exe) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        opened => opened.map(|_| true),
    };
    #[cfg(windows)]
    let there = {
        let mut there = false;
        retry_in_use(IN_USE_WAIT, || {
            there = open()?;
            Ok(())
        })
        .map(|()| there)
    };
    #[cfg(not(windows))]
    let there = open();
    let there =
        there.with_context(|| format!("reading {}", crate::portable::plain(exe).display()))?;
    Ok(there.then(|| file_build(exe)))
}

fn restore(exe: &Path, backup: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        // ReplaceFileW needs a file to replace. A new one gets the permissions of its folder.
        if !exe.try_exists()? {
            return fs::copy(backup, exe)
                .map(|_| ())
                .context("restoring the previous executable");
        }
        // The current process may still be mapped to the backup. ReplaceFileW
        // opens the replacement exclusively, so restore through a fresh copy.
        let token = unique_token();
        let bytes = executable_bytes(backup).context("reading the previous executable")?;
        let staged = stage(exe, sibling(exe, &format!(".restore-{token}.exe")), &bytes)?;
        let rejected = staged._directory.path.join("rejected.exe");
        let result = replace(exe, &staged.path, &rejected);
        let _ = fs::remove_file(rejected);
        result
    }
    #[cfg(not(windows))]
    fs::rename(backup, exe).context("restoring the previous executable")
}

#[cfg(windows)]
fn replace(exe: &Path, staged: &Path, backup: &Path) -> Result<()> {
    let own_access = super::windows_acl::OwnAccess::of(exe, staged);
    swap(exe, staged, backup)?;
    // The new file still has the access list of the private staging folder. The replacement
    // is done, so a failure here only leaves the file to its owner and SYSTEM.
    if let Err(error) = own_access.and_then(|own| own.apply(exe)) {
        let exe = crate::portable::plain(exe);
        crate::style::eprint(&format!(
            "warning: {} was replaced, but only its owner and SYSTEM can use it: {error:#}. To take the permissions of its folder: icacls \"{}\" /reset\n",
            exe.display(),
            exe.display()
        ));
    }
    Ok(())
}

/// Puts `staged` in place of `exe`, with the access list of the staging folder.
#[cfg(windows)]
fn swap(exe: &Path, staged: &Path, backup: &Path) -> Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            replaced: *const u16,
            replacement: *const u16,
            backup: *const u16,
            flags: u32,
            exclude: *mut c_void,
            reserved: *mut c_void,
        ) -> i32;
    }

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let (target, replacement, prior) = (wide(exe), wide(staged), wide(backup));
    // All buffers are NUL-terminated and live for the call. The reserved arguments must be null.
    let replaced = retry_in_use(IN_USE_WAIT, || {
        let ok = unsafe {
            ReplaceFileW(
                target.as_ptr(),
                replacement.as_ptr(),
                prior.as_ptr(),
                0,
                null_mut(),
                null_mut(),
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    });
    let Err(error) = replaced else {
        return Ok(());
    };
    // ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 can leave the original under its backup name.
    if error.raw_os_error() == Some(1177) {
        fs::rename(backup, exe).with_context(|| {
            format!(
                "replacement failed ({error}); restore from {}",
                crate::portable::plain(backup).display()
            )
        })?;
    }
    Err(error).context("replacing the installed executable")
}

pub(crate) fn start(
    running: &Path,
    cwd: &Path,
    home: Option<&Path>,
    details: bool,
    requested: Option<&Path>,
    forget: bool,
) -> Result<Started> {
    let Some(exe) = installation(running) else {
        ensure!(
            requested.is_none() && !forget,
            "configure updates using the first native sb on PATH"
        );
        return Ok(Started::Dashboard {
            note: String::new(),
        });
    };
    start_installed(&exe, running, cwd, home, details, requested, forget)
}

/// [`start`] for `exe`, the canonical path of the installation that is `running`.
fn start_installed(
    exe: &Path,
    running: &Path,
    cwd: &Path,
    home: Option<&Path>,
    details: bool,
    requested: Option<&Path>,
    forget: bool,
) -> Result<Started> {
    let dashboard = || Started::Dashboard {
        note: String::new(),
    };
    if requested.is_none() && !forget && consent::get(exe)?.is_none() {
        return Ok(dashboard());
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(sibling(exe, ".sb-update-lock"))
        .context("opening the installation lock")?;
    lock.lock().context("locking the installation")?;
    remove_leftovers(exe);
    if forget {
        consent::forget(exe)?;
        return Ok(Started::Shown(format!(
            "Disabled automatic updates for {}.\n",
            running.display()
        )));
    }
    let root = if let Some(requested) = requested {
        let root = cwd
            .join(requested)
            .canonicalize()
            .context("resolving the update checkout")?;
        ensure!(
            root.join("cli/Cargo.toml").is_file(),
            "no cli/Cargo.toml under {}",
            crate::portable::plain(&root).display()
        );
        consent::set(exe, &root)?;
        root
    } else if let Some(root) = consent::get(exe)? {
        root
    } else {
        return Ok(dashboard());
    };
    let embedded = Build::in_bytes(MARKER.as_bytes()).expect("valid embedded build marker");
    let installed =
        file_build(exe).context("the installed executable has no valid build marker")?;
    let mut rejected = consent::rejected(exe)?;
    let consent_note = || {
        requested.map(|_| {
            format!(
                "Trusted local builds from {} for {}. Run sb start to check for updates.\n",
                crate::portable::plain(&root).display(),
                running.display()
            )
        })
    };
    // Install only builds of committed source: a newer build waits while the checkout has
    // uncommitted changes, and a build of other source (made before the changes were discarded,
    // or before the last checkout) is never installed.
    let newer = candidates(&root, &installed, &rejected, None);
    let mut source = None;
    let reason = if newer.is_empty() {
        None
    } else if let Some(reason) = uncommitted(&root) {
        Some(reason)
    } else {
        match Source::of(&root) {
            Ok(current) if newer.iter().any(|(build, _)| current.made(build)) => {
                source = Some(current);
                None
            }
            Ok(current) => Some(
                match newer
                    .iter()
                    .filter(|(build, _)| build.source == current.id)
                    .find_map(|(build, _)| current.changed_after(build))
                {
                    Some(file) => format!(
                        "{} changed after the newer build started, which can hold other code than was committed",
                        crate::portable::plain(&root)
                            .join("cli")
                            .join(file)
                            .display()
                    ),
                    None => format!(
                        "no newer build in {} was made from its committed source (source {})",
                        crate::portable::plain(&root).display(),
                        current.id
                    ),
                },
            ),
            Err(error) => Some(format!(
                "the source files of {} cannot be read ({error})",
                crate::portable::plain(&root).display()
            )),
        }
    };
    drop(newer);
    if let Some(reason) = reason {
        let note = format!(
            "Update skipped: {reason}. Commit or discard uncommitted changes, rebuild, and run sb start again.\n\n"
        );
        if installed != embedded {
            // The installed build shows the same note above its own dashboard.
            return Ok(Started::Shown(launch(
                exe,
                cwd,
                home,
                details,
                &lock,
                String::new(),
                None,
            )??));
        }
        return Ok(match consent_note() {
            Some(consent) => Started::Shown(format!("{consent}{note}")),
            None => Started::Dashboard { note },
        });
    }
    // Notes about builds that failed to start in this run, shown once another one starts.
    let mut skipped = String::new();
    let mut failure: Option<anyhow::Error> = None;
    loop {
        let prepared = match &source {
            None => None,
            Some(source) => {
                match prepare(exe, &root, &installed, &rejected, source, &mut skipped) {
                    Ok(prepared) => prepared,
                    Err(error) => return Err(failure.unwrap_or(error)),
                }
            }
        };
        let Some((staged, build, backup)) = prepared else {
            if let Some(failure) = failure {
                return Err(failure);
            }
            if installed == embedded {
                return Ok(consent_note().map_or_else(dashboard, Started::Shown));
            }
            return Ok(Started::Shown(launch(
                exe,
                cwd,
                home,
                details,
                &lock,
                String::new(),
                None,
            )??));
        };
        replace(exe, &staged.path, &backup)?;
        let message = format!(
            "{skipped}Updated SecondBrain at {} to {}.\nPrevious build: {}\n\n",
            running.display(),
            build.label(),
            crate::portable::plain(&backup).display()
        );
        // Until the dashboard is there, this is the only place that names the backup.
        crate::style::eprint(&format!(
            "Starting SecondBrain {}. The previous build is in {}\n",
            build.label(),
            crate::portable::plain(&backup).display()
        ));
        let rollback = Rollback {
            build: &build,
            backup: &backup,
            limit: DASHBOARD_LIMIT,
        };
        match launch(exe, cwd, home, details, &lock, message, Some(rollback))? {
            Ok(mut out) => {
                // Prune under the lock, and only while this build is still the installed one:
                // a start that replaced it meanwhile may still need its own backup to roll back.
                if lock.lock().is_ok() && file_build(exe).as_ref() == Some(&build) {
                    let removed = prune_backups(exe, &backup);
                    if removed > 0 {
                        out.push_str(&format!(
                            "\nRemoved {removed} older backup(s) of {}.\n",
                            running.display()
                        ));
                    }
                }
                return Ok(Started::Shown(out));
            }
            Err(error) => {
                // The previous build is back in place. Remember this one so neither this nor
                // a later start launches it again, and try the next eligible build.
                consent::reject(exe, &build.id())?;
                skipped.push_str(&format!(
                    "Skipped SecondBrain {}: {error:#}. The previous build was restored, and this build will not be tried again.\n",
                    build.label()
                ));
                let error = error.context(format!(
                    "{} was rolled back and will not be tried again",
                    build.label()
                ));
                // The lock was free while the dashboard ran: the trust can have been taken back
                // or given to another checkout.
                if consent::get(exe)?.as_ref() != Some(&root) {
                    return Err(error);
                }
                rejected = consent::rejected(exe)?;
                failure = Some(error);
            }
        }
    }
}

/// An update that [`launch`] undoes when the dashboard of the new build fails.
struct Rollback<'a> {
    build: &'a Build,
    /// Where the previous build is.
    backup: &'a Path,
    /// How long the dashboard may take.
    limit: Duration,
}

/// Waits until `child` ends and its output is read, for at most `limit`; then it is stopped.
fn output_within(mut child: Child, limit: Duration) -> Result<(ExitStatus, Vec<u8>)> {
    use std::io::Read;
    let deadline = Instant::now() + limit;
    let mut stdout = child.stdout.take().context("reading the new build")?;
    let (sender, output) = std::sync::mpsc::channel();
    // Not joined: a program that the child left behind can keep the pipe open.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = sender.send(stdout.read_to_end(&mut bytes).map(|_| bytes));
    });
    let late = || {
        format!(
            "the updated build did not show its dashboard within {} seconds",
            limit.as_secs()
        )
    };
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!(late());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let left = deadline.saturating_duration_since(Instant::now());
    let bytes = output.recv_timeout(left).with_context(late)??;
    Ok((status, bytes))
}

/// Starts the dashboard from `exe`. The outer error is fatal; the inner one is a dashboard that
/// failed to start or took too long, after `rollback` is undone. Without one there is no time
/// limit, because nothing would be put back.
fn launch(
    exe: &Path,
    cwd: &Path,
    home: Option<&Path>,
    details: bool,
    lock: &fs::File,
    mut message: String,
    rollback: Option<Rollback>,
) -> Result<Result<String>> {
    let mut args = Vec::<OsString>::new();
    if let Some(home) = home {
        args.extend(["--home".into(), home.as_os_str().to_owned()]);
    }
    args.push("start".into());
    if details {
        args.push("--details".into());
    }
    let child = Command::new(exe)
        .args(args)
        .current_dir(cwd)
        // This process cleans and colors the text; codes from the child would be shown as text.
        .env("SB_COLOR", "never")
        .stdout(Stdio::piped())
        .spawn();
    let child = match child {
        Ok(child) => child,
        Err(error) => {
            if let Some(Rollback { backup, .. }) = rollback {
                restore(exe, backup).with_context(|| {
                    format!(
                        "launch failed ({error}); restore from {}",
                        crate::portable::plain(backup).display()
                    )
                })?;
            }
            return Err(error).context("starting the updated executable");
        }
    };
    lock.unlock()?;
    let output = match &rollback {
        Some(rollback) => output_within(child, rollback.limit),
        None => child
            .wait_with_output()
            .map(|output| (output.status, output.stdout))
            .map_err(Into::into),
    };
    let outcome = output
        .context("waiting for the updated executable")
        .and_then(|(status, stdout)| {
            let out = String::from_utf8_lossy(&stdout);
            ensure!(
                status.success(),
                "updated build exited with {status}: {}",
                out.trim()
            );
            message.push_str(&out);
            Ok(message)
        });
    match (outcome, rollback) {
        (Err(error), Some(Rollback { build, backup, .. })) => {
            lock.lock()
                .context("locking the installation for rollback")?;
            let installed = installed_build(exe).with_context(|| {
                format!(
                    "startup failed ({error:#}), and the installation was not rolled back; restore it from {}",
                    crate::portable::plain(backup).display()
                )
            })?;
            // An antivirus can have taken the new build away: then the previous one goes back.
            if installed.is_some_and(|found| found.as_ref() != Some(build)) {
                // Another start changed the installation meanwhile: leave it, and stop here
                // rather than install another build over it.
                return Err(error);
            }
            restore(exe, backup).with_context(|| {
                format!(
                    "startup failed ({error:#}); restore from {}",
                    crate::portable::plain(backup).display()
                )
            })?;
            Ok(Err(error))
        }
        (Err(error), None) => Err(error),
        (outcome, _) => Ok(outcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn backup_names_need_the_exact_shape() {
        let suffix = env::consts::EXE_SUFFIX;
        let token = "0123456789abcdef0123456789abcdef";
        assert!(is_backup_name("sb", &format!("sb.backup-{token}{suffix}")));
        assert!(!is_backup_name(
            "sb",
            &format!("sb.backup-{}{suffix}", &token[1..])
        ));
        assert!(!is_backup_name(
            "sb",
            &format!("sb.backup-notes-0000000000000000{suffix}")
        ));
        assert!(!is_backup_name(
            "sb",
            &format!("other.backup-{token}{suffix}")
        ));
        assert!(!is_backup_name("sb", "sb.sb-update-lock"));
    }

    #[test]
    fn a_release_build_comes_first_and_replaces_a_debug_build_of_its_source() {
        let root = crate::temp::folder("update", "candidates");
        let root = root.canonicalize().unwrap();
        let source = "a".repeat(16);
        let marker = |stamp: u8, profile: &str| {
            format!("SB_BUILD_V1|1.0.0|{stamp}|{source}|END_SB_BUILD|{profile}|")
        };
        let build = |text: &str| Build::in_bytes(text.as_bytes()).unwrap();
        for (profile, stamp) in [("release", 3), ("debug", 5)] {
            let dir = root.join("cli/target").join(profile);
            fs::create_dir_all(&dir).unwrap();
            // Joined in one piece, as `candidates` compares the canonical path.
            let exe = dir.join(format!("sb{}", env::consts::EXE_SUFFIX));
            fs::write(&exe, marker(stamp, profile)).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let release = build(&marker(3, "release"));
        let debug = build(&marker(5, "debug"));
        let found = |installed: &Build, rejected: &[String]| -> Vec<Build> {
            let source = Source {
                id: source.clone(),
                latest: None,
            };
            candidates(&root, installed, rejected, Some(&source))
                .into_iter()
                .map(|(build, _)| build)
                .collect()
        };
        let older = build(&format!(
            "SB_BUILD_V1|1.0.0|1|{}|END_SB_BUILD|release|",
            "b".repeat(16)
        ));
        assert_eq!(found(&older, &[]), [release.clone(), debug.clone()]);
        assert_eq!(found(&debug, &[]), std::slice::from_ref(&release));
        assert!(found(&release, &[]).is_empty());
        // A release build that failed to start is not tried again over the debug build.
        assert!(found(&debug, &[release.id()]).is_empty());
    }

    #[test]
    fn pruning_keeps_the_new_backup_and_the_latest_older_one() {
        let dir = crate::temp::folder("update", "prune");
        let suffix = env::consts::EXE_SUFFIX;
        let exe = dir.join(format!("sb{suffix}"));
        fs::write(&exe, "current").unwrap();
        let backup = |n: u8, age_days: u64| {
            let path = dir.join(format!(
                "sb{suffix}.backup-{}{suffix}",
                format!("{n:x}").repeat(32)
            ));
            let mut file = fs::File::create(&path).unwrap();
            write!(file, "build {n}").unwrap();
            let when = SystemTime::now() - Duration::from_secs(age_days * 86_400);
            file.set_modified(when).unwrap();
            path
        };
        let oldest = backup(1, 30);
        let middle = backup(2, 20);
        let previous = backup(3, 10);
        // The backup just made holds the build installed before this update, so it can carry an
        // older time than the others; it is kept whatever its time.
        let new = backup(4, 40);
        let unrelated = dir.join(format!("sb{suffix}.backup-notes.txt"));
        fs::write(&unrelated, "keep").unwrap();

        assert_eq!(prune_backups(&exe, &new), 2);
        assert!(new.exists() && previous.exists());
        assert!(!middle.exists() && !oldest.exists());
        assert!(unrelated.exists() && exe.exists());
        assert_eq!(prune_backups(&exe, &new), 0, "nothing left to remove");

        // A rollback leaves a copy of the installed build, newer than the only older build.
        fs::write(&previous, "older").unwrap();
        fs::write(&new, "installed").unwrap();
        let copy = backup(5, 1);
        fs::write(&copy, "installed").unwrap();
        assert_eq!(prune_backups(&exe, &new), 1);
        assert!(new.exists() && previous.exists() && !copy.exists());
    }

    #[test]
    fn only_the_files_of_an_interrupted_update_are_removed() {
        let dir = crate::temp::folder("update", "leftovers");
        let suffix = env::consts::EXE_SUFFIX;
        let exe = dir.join(format!("sb{suffix}"));
        fs::write(&exe, "current").unwrap();
        let staged: Vec<_> = ["stage", "restore"]
            .into_iter()
            .map(|kind| {
                let path = sibling(&exe, &format!(".{kind}-{}{suffix}", unique_token()));
                stage(&exe, path, b"new").unwrap()
            })
            .collect();
        let token = "0123456789abcdef".repeat(2);
        let mut kept = vec![
            format!("sb{suffix}"),
            format!("sb{suffix}.backup-{token}{suffix}"),
            format!("sb{suffix}.stage-{}{suffix}", &token[1..]),
            format!("sb{suffix}.stage-{token}.txt"),
            format!("other{suffix}.stage-{token}{suffix}"),
        ];
        for name in &kept[1..] {
            fs::write(dir.join(name), "keep").unwrap();
        }
        // A folder with a file of someone else stays, with that file.
        let end = if cfg!(windows) { ".dir" } else { suffix };
        let folder = format!("sb{suffix}.stage-{token}{end}");
        fs::create_dir(dir.join(&folder)).unwrap();
        fs::write(dir.join(&folder).join("notes.txt"), "keep").unwrap();
        kept.push(folder.clone());

        assert_eq!(fs::read_dir(&dir).unwrap().count(), kept.len() + 2);
        remove_leftovers(&exe);
        #[cfg(windows)]
        {
            // The folders are still open here, as in a process that is updating.
            assert_eq!(fs::read_dir(&dir).unwrap().count(), kept.len() + 2);
            let closed = sibling(&exe, &format!(".stage-{}.dir", unique_token()));
            fs::create_dir(&closed).unwrap();
            fs::write(closed.join("payload.exe"), "new").unwrap();
            fs::write(closed.join("rejected.exe"), "new").unwrap();
            remove_leftovers(&exe);
            assert!(!closed.exists());
        }
        #[cfg(not(windows))]
        assert_eq!(fs::read_dir(&dir).unwrap().count(), kept.len());
        drop(staged);
        assert!(kept.iter().all(|name| dir.join(name).exists()));
        assert!(dir.join(folder).join("notes.txt").exists());
    }

    #[test]
    fn a_source_file_changed_after_the_stamp_is_named() {
        let root = crate::temp::folder("update", "changed");
        fs::create_dir_all(root.join("cli")).unwrap();
        fs::write(root.join("cli/Cargo.toml"), "").unwrap();
        commit_source(&root);
        let at = |file: &str, seconds: u64| {
            let file = OpenOptions::new()
                .write(true)
                .open(root.join(file))
                .unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
                .unwrap();
        };
        for file in crate::source_id::source_files(&root.join("cli")).unwrap() {
            at(&Path::new("cli").join(file).display().to_string(), 1000);
        }
        at("cli/src/main.rs", 2000);
        let source = Source::of(&root).unwrap();
        let build = |stamp: u128| {
            let marker = format!(
                "SB_BUILD_V1|1.0.0|{stamp}|{}|END_SB_BUILD|debug|",
                source.id
            );
            Build::in_bytes(marker.as_bytes()).unwrap()
        };
        let main = Path::new("src").join("main.rs");
        for (stamp, changed) in [
            (1_999_999_999_999, Some(main.as_path())),
            (2_000_000_000_001, None),
            // From SOURCE_DATE_EPOCH.
            (1_500_000_000_000, None),
        ] {
            assert_eq!(source.changed_after(&build(stamp)), changed, "{stamp}");
            assert_eq!(source.made(&build(stamp)), changed.is_none(), "{stamp}");
        }
    }

    /// A new folder with an installed `sb` (content `old`) and a staged build (content `new`).
    fn installed_and_staged() -> (PathBuf, PathBuf, Staged, PathBuf) {
        installed_in(crate::temp::folder("update", "replace"))
    }

    fn installed_in(dir: PathBuf) -> (PathBuf, PathBuf, Staged, PathBuf) {
        let suffix = env::consts::EXE_SUFFIX;
        let exe = dir.join(format!("sb{suffix}"));
        fs::write(&exe, "old").unwrap();
        let staged = stage(&exe, sibling(&exe, &format!(".stage-1{suffix}")), b"new").unwrap();
        let backup = sibling(&exe, &format!(".backup-1{suffix}"));
        (dir, exe, staged, backup)
    }

    #[test]
    fn a_replaced_executable_can_be_restored_from_its_backup() {
        let (dir, exe, staged, backup) = installed_and_staged();
        assert_eq!(fs::read(&staged.path).unwrap(), b"new");
        replace(&exe, &staged.path, &backup).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        drop(staged);
        restore(&exe, &backup).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        // Nothing staged stays behind; on Windows the backup does, as it can still be running.
        let left = fs::read_dir(&dir).unwrap().count();
        assert_eq!(left, if cfg!(windows) { 2 } else { 1 });
    }

    #[test]
    fn a_dropped_stage_leaves_nothing_behind() {
        let (dir, exe, staged, _) = installed_and_staged();
        drop(staged);
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    /// Runs `icacls` on `path` and gives the access list it prints, without the file name.
    #[cfg(windows)]
    fn icacls(path: &Path, args: &[&str]) -> Vec<String> {
        let output = Command::new("icacls").arg(path).args(args).output();
        assert!(output.unwrap().status.success(), "{args:?}");
        let output = Command::new("icacls").arg(path).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.replacen(&path.display().to_string(), "", 1)
            .lines()
            .map(|line| line.trim().to_string())
            .take_while(|line| !line.is_empty())
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn a_replacement_and_a_restore_keep_the_permissions_of_the_installation() {
        type Prepare = fn(&Path, &Path);
        let cases: [(&str, Prepare); 5] = [
            ("inherited", |_, _| {}),
            ("own entry", |exe, fresh| {
                for path in [exe, fresh] {
                    icacls(path, &["/grant", "*S-1-5-32-546:(R)"]);
                }
            }),
            ("protected", |exe, fresh| {
                for path in [exe, fresh] {
                    icacls(path, &["/inheritance:d"]);
                }
            }),
            // An entry of the folder, listed for the file as well: on some versions of Windows
            // a replacement leaves this in an older folder.
            ("doubled", |exe, _| {
                icacls(exe, &["/grant", "*S-1-5-18:(F)"]);
            }),
            // What an update by an earlier version left behind.
            ("damaged", |exe, _| {
                let staged = stage(exe, exe.with_extension("earlier"), b"old").unwrap();
                let backup = exe.with_extension("earlier-backup");
                swap(exe, &staged.path, &backup).unwrap();
            }),
        ];
        for older in [false, true] {
            for (case, prepare) in cases {
                let mut dir = crate::temp::folder("update", "permissions");
                // The files of a folder made this way have inherited entries without a mark, as
                // on volumes and in folders set up by older programs.
                let _older = older.then(|| {
                    dir = dir.join("older");
                    crate::executable::windows_stage::create_with(
                        dir.clone(),
                        "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;0x1301bf;;;AU)(A;OICI;0x1200a9;;;BU)",
                    )
                    .unwrap()
                });
                let (dir, exe, staged, backup) = installed_in(dir);
                // A file made in the folder has the permissions the installation should have.
                let fresh = dir.join("fresh.exe");
                fs::write(&fresh, "").unwrap();
                // The mark of an inherited entry is left out: a new file in an older folder has
                // none, a replaced one always has it. An entry listed twice still shows.
                let access = |path: &Path| {
                    let mut lines = icacls(path, &[]);
                    lines.iter_mut().for_each(|l| *l = l.replace("(I)", ""));
                    lines.sort();
                    lines
                };
                let plain = access(&fresh);
                prepare(&exe, &fresh);
                let mut expected = access(&fresh);
                let case = format!("{case}, older folder: {older}");
                if case.starts_with("own") {
                    assert_ne!(expected, plain, "{case}");
                }
                if case.starts_with("damaged") {
                    assert_ne!(access(&exe), expected, "{case}");
                } else if !case.starts_with("doubled") {
                    assert_eq!(access(&exe), expected, "{case}");
                }

                // Windows Server 2025 lists the entries of the folder twice when icacls changes a
                // file whose entries have no mark. Only a protected list is kept as it is.
                if !case.starts_with("protected") {
                    expected.dedup();
                }
                replace(&exe, &staged.path, &backup).unwrap();
                assert_eq!(fs::read(&exe).unwrap(), b"new");
                assert_eq!(access(&exe), expected, "{case}, replaced");
                drop(staged);
                restore(&exe, &backup).unwrap();
                assert_eq!(fs::read(&exe).unwrap(), b"old");
                assert_eq!(access(&exe), expected, "{case}, restored");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_replacement_waits_for_a_file_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_, exe, staged, backup) = installed_and_staged();
        // Sharing only reads blocks the replacement, as a scan of a new executable does.
        let held = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&exe)
            .unwrap();
        // Released only once the replacement has failed on it; it gives up by itself.
        crate::store::blocked::then(move || drop(held));
        replace(&exe, &staged.path, &backup).unwrap();
        assert!(
            !crate::store::blocked::pending(),
            "the replacement never met the held file"
        );
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        drop(staged);
    }

    #[test]
    fn a_build_that_reports_no_version_is_refused() {
        // The test runner knows no `--version`, so it stands in for a broken build.
        let build = Build::in_bytes(MARKER.as_bytes()).unwrap();
        let error = check_version(&env::current_exe().unwrap(), &build).unwrap_err();
        assert!(
            format!("{error:#}").contains("did not report the expected version"),
            "{error:#}"
        );
    }

    #[test]
    fn uncommitted_changes_are_counted_only_where_builds_come_from() {
        let root = crate::temp::folder("update", "uncommitted");
        fs::create_dir_all(root.join("cli/target")).unwrap();
        let outside = uncommitted(&root).unwrap();
        assert!(outside.contains("Git cannot confirm"), "{outside}");
        let status = crate::git::command()
            .arg("-C")
            .arg(&root)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success());
        // Git reports no change in files that it does not know, as in a folder an outer
        // repository ignores.
        fs::write(root.join("cli/Cargo.toml"), "").unwrap();
        fs::write(root.join(".gitignore"), "cli/\n").unwrap();
        let unknown = uncommitted(&root).unwrap();
        assert!(unknown.contains("Git cannot confirm"), "{unknown}");
        commit_source(&root);
        fs::write(root.join("notes.txt"), "").unwrap();
        fs::write(root.join("cli/target/sb"), "").unwrap();
        assert_eq!(uncommitted(&root), None);
        fs::write(root.join("cli/main.rs"), "").unwrap();
        let changed = uncommitted(&root).unwrap();
        assert!(changed.contains("has 1 uncommitted change"), "{changed}");
    }

    /// Removes the consent of `0` even when an assertion fails.
    struct Consented(PathBuf);

    impl Drop for Consented {
        fn drop(&mut self) {
            let _ = consent::forget(&self.0);
        }
    }

    /// Runs the calling test in a process of its own on Unix: the consent stays out of the
    /// user's profile, and no other test forks while an executable is being written, which
    /// would make running it fail with "text file busy".
    fn alone(test: &str) -> bool {
        #[cfg(unix)]
        return consent::tests::in_own_home(&format!("executable::update::tests::{test}"));
        #[cfg(not(unix))]
        {
            let _ = test;
            true
        }
    }

    /// A new folder with an installed `sb` that only carries this build's marker, and a
    /// checkout next to it. Returns the folder, the installation and the checkout.
    fn installation_and_checkout() -> (PathBuf, Consented, PathBuf) {
        let dir = crate::temp::folder("update", "checkout");
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("checkout/cli/src")).unwrap();
        fs::write(dir.join("checkout/cli/Cargo.toml"), "").unwrap();
        let dir = dir.canonicalize().unwrap();
        let exe = dir
            .join("bin")
            .join(format!("sb{}", env::consts::EXE_SUFFIX));
        fs::write(&exe, MARKER).unwrap();
        let checkout = dir.join("checkout");
        (dir, Consented(exe), checkout)
    }

    /// Commits the files a source identity covers and returns that identity.
    fn commit_source(checkout: &Path) -> String {
        for (file, text) in [
            (".gitignore", "cli/target/\n"),
            ("cli/build.rs", "fn main() {}\n"),
            ("cli/Cargo.lock", ""),
            ("cli/src/main.rs", "fn main() {}\n"),
            (".claude/skills/demo/SKILL.md", "demo\n"),
        ] {
            let path = checkout.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &["commit", "-q", "-m", "checkout"],
        ] {
            let status = crate::git::command()
                .arg("-C")
                .arg(checkout)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        crate::source_id::source_id(&checkout.join("cli")).unwrap()
    }

    /// Where the checkout keeps its debug build.
    fn debug_build(checkout: &Path) -> PathBuf {
        let target = checkout.join("cli/target/debug");
        fs::create_dir_all(&target).unwrap();
        target
            .canonicalize()
            .unwrap()
            .join(format!("sb{}", env::consts::EXE_SUFFIX))
    }

    fn write_executable(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn shown(started: Result<Started>) -> String {
        match started.unwrap() {
            Started::Shown(out) => out,
            Started::Dashboard { note } => panic!("expected output, got the dashboard: {note}"),
        }
    }

    fn note(started: Result<Started>) -> String {
        match started.unwrap() {
            Started::Dashboard { note } => note,
            Started::Shown(out) => panic!("expected the dashboard, got: {out}"),
        }
    }

    fn failure(started: Result<Started>) -> String {
        match started {
            Err(error) => format!("{error:#}"),
            Ok(Started::Shown(out)) => panic!("expected an error, got: {out}"),
            Ok(Started::Dashboard { note }) => panic!("expected an error, got: {note}"),
        }
    }

    #[test]
    fn a_checkout_is_trusted_until_it_is_forgotten() {
        if !alone("a_checkout_is_trusted_until_it_is_forgotten") {
            return;
        }
        let (dir, installed, checkout) = installation_and_checkout();
        let exe = &installed.0;
        let run = |requested: Option<&str>, forget| {
            start_installed(
                exe,
                exe,
                &dir,
                None,
                false,
                requested.map(Path::new),
                forget,
            )
        };

        assert_eq!(note(run(None, false)), "");
        assert!(
            !sibling(exe, ".sb-update-lock").exists(),
            "nothing is written without a consent"
        );
        let error = failure(run(Some("missing"), false));
        assert!(error.contains("resolving the update checkout"), "{error}");
        let error = failure(run(Some("bin"), false));
        assert!(error.contains("no cli/Cargo.toml under"), "{error}");
        assert!(consent::get(exe).unwrap().is_none());

        let screen = shown(run(Some("checkout"), false));
        assert!(screen.starts_with("Trusted local builds from"), "{screen}");
        assert_eq!(consent::get(exe).unwrap().as_ref(), Some(&checkout));
        assert_eq!(note(run(None, false)), "", "no build to install");

        fs::write(exe, "no marker").unwrap();
        let error = failure(run(None, false));
        assert!(error.contains("no valid build marker"), "{error}");
        // Another build was installed under the running one, and it cannot run.
        fs::write(exe, marker("1.0.0", 1, &"a".repeat(16))).unwrap();
        let error = failure(run(None, false));
        assert!(error.contains("starting the updated executable"), "{error}");

        let screen = shown(run(None, true));
        assert!(
            screen.starts_with("Disabled automatic updates for"),
            "{screen}"
        );
        assert!(consent::get(exe).unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn messages_show_paths_without_the_verbatim_prefix() {
        use std::os::windows::fs::OpenOptionsExt;

        let (dir, installed, checkout) = installation_and_checkout();
        let exe = &installed.0;
        // The canonical paths carry the prefix; the running one is given without it, as
        // Windows reports it.
        assert!(checkout.to_str().unwrap().starts_with(r"\\?\"));
        let running = crate::portable::plain(exe);
        let run = |requested: Option<&str>| {
            start_installed(
                exe,
                &running,
                &dir,
                None,
                false,
                requested.map(Path::new),
                false,
            )
        };
        let plain = |text: String, part: &str| {
            assert!(
                text.contains(part) && !text.contains(r"\\?\"),
                "{part}: {text}"
            );
        };
        plain(failure(run(Some("bin"))), "no cli/Cargo.toml under");
        write_executable(
            &debug_build(&checkout),
            &marker("99.0.0", 1, &"b".repeat(16)),
        );
        let screen = shown(run(Some("checkout")));
        assert!(screen.starts_with("Trusted local builds from"), "{screen}");
        plain(screen, "Git cannot confirm that");
        commit_source(&checkout);
        plain(note(run(None)), "no newer build in");
        let changed = checkout.join("cli/new.rs");
        fs::write(&changed, "").unwrap();
        plain(note(run(None)), "has 1 uncommitted change(s)");
        fs::remove_file(changed).unwrap();
        // Git no longer looks at this file, so the checkout counts as clean without it.
        let skill = ".claude/skills/demo/SKILL.md";
        let status = crate::git::command()
            .arg("-C")
            .arg(&checkout)
            .args(["update-index", "--assume-unchanged", skill])
            .status()
            .unwrap();
        assert!(status.success());
        fs::remove_dir_all(checkout.join(".claude")).unwrap();
        plain(note(run(None)), "cannot be read");
        let _held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(exe)
            .unwrap();
        let error = format!("{:#}", installed_build(exe).err().unwrap());
        plain(error, "reading ");
    }

    /// The stamp is one of `SOURCE_DATE_EPOCH`, so the age of the source files does not matter.
    fn marker(version: &str, stamp: u8, source: &str) -> String {
        format!("SB_BUILD_V1|{version}|{stamp}000000000|{source}|END_SB_BUILD|debug|")
    }

    #[test]
    fn a_newer_build_waits_for_committed_source_and_a_version_check() {
        if !alone("a_newer_build_waits_for_committed_source_and_a_version_check") {
            return;
        }
        let (dir, installed, checkout) = installation_and_checkout();
        let exe = &installed.0;
        // A staged build takes the permissions of the installation.
        write_executable(exe, MARKER);
        let run = |requested: Option<&Path>| {
            start_installed(exe, exe, &dir, None, false, requested, false)
        };
        let candidate = debug_build(&checkout);
        write_executable(&candidate, &marker("99.0.0", 1, &"b".repeat(16)));

        let screen = shown(run(Some(&checkout)));
        assert!(
            screen.starts_with("Trusted local builds from")
                && screen.contains("Update skipped: ")
                && screen.contains("Git cannot confirm"),
            "{screen}"
        );
        assert!(note(run(None)).starts_with("Update skipped: "));

        let id = commit_source(&checkout);
        let skipped = note(run(None));
        assert!(
            skipped.contains("no newer build in") && skipped.contains(&id),
            "{skipped}"
        );

        // The right source, but not a program: it never replaces the installed build.
        write_executable(&candidate, &marker("99.0.0", 1, &id));
        // What an interrupted update left is removed on the way.
        let end = if cfg!(windows) { ".dir" } else { "" };
        let left = sibling(exe, &format!(".stage-{}{end}", unique_token()));
        if cfg!(windows) {
            fs::create_dir(&left).unwrap();
        } else {
            fs::write(&left, "").unwrap();
        }
        failure(run(None));
        assert_eq!(fs::read_to_string(exe).unwrap(), MARKER);
        assert!(consent::rejected(exe).unwrap().is_empty());
        let left = fs::read_dir(dir.join("bin")).unwrap().count();
        assert_eq!(left, 2, "only the installation and its lock stay");

        // The start screen treats the same builds as the updater does.
        let build = |source: &str| Build::in_bytes(marker("99.0.0", 1, source).as_bytes()).unwrap();
        let held = Held::of(Some(exe));
        let other = dir.join("elsewhere");
        assert!(!held.waits(&candidate, &build(&id)));
        assert!(held.waits(&candidate, &build(&"b".repeat(16))));
        assert!(!held.waits(&other, &build(&"b".repeat(16))));
        assert!(!Held::of(None).waits(&candidate, &build(&"b".repeat(16))));
        consent::reject(exe, &build(&id).id()).unwrap();
        assert!(!held.failed(&build(&id)) && Held::of(Some(exe)).failed(&build(&id)));
        fs::write(checkout.join("cli/src/main.rs"), "changed").unwrap();
        assert!(Held::of(Some(exe)).waits(&candidate, &build(&id)));
    }

    #[test]
    fn a_build_with_a_failing_dashboard_is_rolled_back_once() {
        if !alone("a_build_with_a_failing_dashboard_is_rolled_back_once") {
            return;
        }
        let (dir, installed, checkout) = installation_and_checkout();
        let exe = &installed.0;
        // A staged build takes the permissions of the installation.
        write_executable(exe, MARKER);
        let id = commit_source(&checkout);
        let candidate = debug_build(&checkout);
        let code = r#"fn main() {
            std::hint::black_box("MARKER");
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--version"] {
                println!("sb 99.0.0");
            } else if std::path::Path::new("hang").exists() {
                std::thread::sleep(std::time::Duration::from_secs(60));
            } else if std::path::Path::new("fail").exists() {
                if std::path::Path::new("revoke").exists() {
                    std::fs::write("ready", "").unwrap();
                } else if std::path::Path::new("ready").exists() {
                    std::fs::write("second", "").unwrap();
                }
                if std::path::Path::new("revoke").exists() {
                    while std::path::Path::new("revoke").exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
                println!("broken dashboard");
                std::process::exit(9);
            } else {
                let color = std::env::var("SB_COLOR").unwrap_or_default();
                println!("dashboard {} color={color}", args.join(" "));
            }
        }"#;
        let source = dir.join("candidate.rs");
        let compile = |stamp, exe: &Path| {
            let code = code.replace("MARKER", &marker("99.0.0", stamp, &id));
            fs::write(&source, code).unwrap();
            let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .arg(crate::portable::plain(&source))
                .arg("-o")
                .arg(crate::portable::plain(exe))
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        compile(1, &candidate);
        let home = dir.join("home");
        let run = |requested: Option<&Path>| {
            start_installed(exe, exe, &dir, Some(&home), true, requested, false)
        };

        fs::write(dir.join("fail"), "").unwrap();
        let error = failure(run(Some(&checkout)));
        assert!(
            error.contains("was rolled back and will not be tried again")
                && error.contains("broken dashboard"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(exe).unwrap(), MARKER);
        assert_eq!(consent::rejected(exe).unwrap().len(), 1);

        // It stays skipped once it could work, until the checkout is trusted again.
        fs::remove_file(dir.join("fail")).unwrap();
        assert_eq!(note(run(None)), "");
        let screen = shown(run(Some(&checkout)));
        assert!(
            screen.starts_with("Updated SecondBrain at") && screen.contains("dashboard --home"),
            "{screen}"
        );
        assert!(screen.contains("start --details color=never"), "{screen}");
        assert_eq!(fs::read(exe).unwrap(), fs::read(&candidate).unwrap());
        // The process that installed it is still the previous build: it shows the new one's.
        let screen = shown(run(None));
        assert!(screen.starts_with("dashboard --home"), "{screen}");

        // A dashboard that does not end is stopped, and the previous build comes back.
        fs::write(dir.join("hang"), "").unwrap();
        let backup = sibling(exe, ".kept");
        write_executable(&backup, MARKER);
        let lock = fs::File::create(dir.join("lock")).unwrap();
        lock.lock().unwrap();
        let build = file_build(exe).unwrap();
        let rollback = Rollback {
            build: &build,
            backup: &backup,
            limit: Duration::from_millis(300),
        };
        let started = Instant::now();
        let error = launch(exe, &dir, None, false, &lock, String::new(), Some(rollback))
            .unwrap()
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("did not show its dashboard within"),
            "{error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(fs::read_to_string(exe).unwrap(), MARKER);
        fs::remove_file(dir.join("hang")).unwrap();

        // The trust is taken back while the new build starts: no other build is tried.
        fs::write(dir.join("fail"), "").unwrap();
        fs::write(dir.join("revoke"), "").unwrap();
        let release = checkout.join("cli/target/release");
        fs::create_dir(&release).unwrap();
        compile(2, &release.join(candidate.file_name().unwrap()));
        consent::set(exe, &checkout).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(20);
                while !dir.join("ready").exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                consent::forget(exe).unwrap();
                fs::remove_file(dir.join("revoke")).unwrap();
            });
            let error = failure(run(None));
            assert!(error.contains("was rolled back"), "{error}");
        });
        assert!(dir.join("ready").exists() && !dir.join("second").exists());
        assert_eq!(fs::read_to_string(exe).unwrap(), MARKER);
        assert!(consent::get(exe).unwrap().is_none());
    }

    #[test]
    fn a_failed_launch_restores_the_backup_only_over_its_own_build() {
        if !alone("a_failed_launch_restores_the_backup_only_over_its_own_build") {
            return;
        }
        let (dir, installed, _) = installation_and_checkout();
        let exe = &installed.0;
        let backup = sibling(exe, ".backup");
        let own = Build::in_bytes(MARKER.as_bytes()).unwrap();
        let other = Build::in_bytes(marker("99.0.0", 1, &"c".repeat(16)).as_bytes()).unwrap();
        let run = |rollback: Option<(&Build, &Path)>| {
            let rollback = rollback.map(|(build, backup)| Rollback {
                build,
                backup,
                limit: DASHBOARD_LIMIT,
            });
            // A failure can leave the lock held, so each launch gets a handle of its own.
            let lock = fs::File::create(dir.join("lock")).unwrap();
            lock.lock().unwrap();
            launch(exe, &dir, Some(&dir), false, &lock, String::new(), rollback)
        };

        // Not a program at all: the error is fatal, and the previous build is back.
        fs::write(&backup, "previous").unwrap();
        let error = run(Some((&own, &backup))).unwrap_err();
        assert!(
            format!("{error:#}").contains("starting the updated executable"),
            "{error:#}"
        );
        assert_eq!(fs::read_to_string(exe).unwrap(), "previous");

        // The test runner knows no `--home`, so it stands in for a dashboard that fails.
        let install = || {
            fs::remove_file(exe).unwrap();
            fs::copy(env::current_exe().unwrap(), exe).unwrap();
            fs::write(&backup, "previous").unwrap();
        };
        install();
        let error = run(None).unwrap_err();
        assert!(
            format!("{error:#}").contains("updated build exited"),
            "{error:#}"
        );
        // Another build was installed meanwhile: it stays.
        let error = run(Some((&other, &backup))).unwrap_err();
        assert!(
            format!("{error:#}").contains("updated build exited"),
            "{error:#}"
        );
        assert_ne!(fs::read(exe).unwrap(), b"previous");

        // What the installation holds is unknown when it cannot be read, and missing is not
        // another build.
        assert!(installed_build(exe).unwrap().is_some());
        assert!(installed_build(&dir.join("gone")).unwrap().is_none());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(exe)
                .unwrap();
            assert!(installed_build(exe).is_err());
            drop(held);
        }
        let gone = dir.join(format!("gone{}", env::consts::EXE_SUFFIX));
        fs::write(&backup, "previous").unwrap();
        restore(&gone, &backup).unwrap();
        assert_eq!(fs::read_to_string(&gone).unwrap(), "previous");
        fs::write(&backup, "previous").unwrap();

        let error = run(Some((&own, &backup))).unwrap().unwrap_err();
        assert!(
            format!("{error:#}").contains("updated build exited"),
            "{error:#}"
        );
        assert_eq!(fs::read_to_string(exe).unwrap(), "previous");
    }
}
