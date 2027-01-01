//! Inspect alternate SecondBrain builds without executing commands found on PATH.

mod consent;
pub(crate) mod update;
#[cfg(windows)]
mod windows_acl;
#[cfg(windows)]
mod windows_stage;

#[cfg(all(test, unix))]
pub(crate) use consent::tests::in_own_home;
use regex::bytes::Regex;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MARKER: &str = env!("SB_BUILD_MARKER");
/// Largest executable read to find its build marker. A Linux debug build keeps its debug
/// information inside the file and passed 64 MiB, so leave room for it.
const LIMIT: u64 = 256 * 1024 * 1024;
static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"SB_BUILD_V1\|([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)(?:\+[0-9A-Za-z.-]+)?\|([0-9]{1,39})\|([a-f0-9]{16})\|END_SB_BUILD(?:\|(release|debug)\|)?")
        .expect("valid build marker pattern")
});

#[derive(Clone, Debug, Eq, PartialEq)]
struct Build {
    version: String,
    stamp: u128,
    source: String,
    /// `None` for builds up to 2.0.8, whose marker does not name the profile.
    profile: Option<Profile>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Profile {
    Release,
    Debug,
}

impl Build {
    fn in_bytes(bytes: &[u8]) -> Option<Self> {
        let mut found = SIGNATURE.captures_iter(bytes);
        let parts = found.next()?;
        if found.any(|other| other[0] != parts[0]) {
            return None;
        }
        let text = |index| std::str::from_utf8(parts.get(index)?.as_bytes()).ok();
        Some(Self {
            version: text(1)?.into(),
            stamp: text(2)?.parse().ok()?,
            source: text(3)?.into(),
            profile: text(4).map(|name| match name {
                "release" => Profile::Release,
                _ => Profile::Debug,
            }),
        })
    }

    fn compare(&self, other: &Self) -> Ordering {
        compare_versions(&self.version, &other.version).then_with(|| self.stamp.cmp(&other.stamp))
    }

    fn newer_than(&self, other: &Self) -> bool {
        (self.version != other.version || self.source != other.source)
            && self.compare(other).is_gt()
    }

    fn is_release(&self) -> bool {
        self.profile == Some(Profile::Release)
    }

    /// Whether the trusted updater may install this build over `installed`: a newer build, or
    /// the release build of the source `installed` is a debug build of, whenever it was made.
    fn replaces(&self, installed: &Self) -> bool {
        self.newer_than(installed)
            || (self.version == installed.version
                && self.source == installed.source
                && self.is_release()
                && installed.profile == Some(Profile::Debug))
    }

    /// Version, build time and source together name one artifact.
    fn id(&self) -> String {
        format!("{}|{}|{}", self.version, self.stamp, self.source)
    }

    fn label(&self) -> String {
        format!("{} (source {})", self.version, self.source)
    }

    fn tag(&self) -> String {
        let short = &self.source[..8];
        match self.profile {
            Some(Profile::Release) => format!("build {short}, release"),
            Some(Profile::Debug) => format!("build {short}, debug"),
            None => format!("build {short}"),
        }
    }

    fn detail(&self) -> String {
        let time = build_time(self.stamp);
        match self.profile {
            Some(profile) => {
                let name = match profile {
                    Profile::Release => "release",
                    Profile::Debug => "debug",
                };
                format!("{time}, {name}, source {}", self.source)
            }
            None => format!("{time}, source {}", self.source),
        }
    }
}

/// UTC date and time of a build stamp (nanoseconds since the Unix epoch).
fn build_time(stamp: u128) -> String {
    let seconds = stamp / 1_000_000_000;
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        day_seconds / 3600,
        day_seconds % 3600 / 60
    )
}

/// Days since 1970-01-01 as a civil date, after Howard Hinnant's civil_from_days.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn compare_versions(left: &str, right: &str) -> Ordering {
    fn parts(version: &str) -> (impl Iterator<Item = usize> + '_, Option<&str>) {
        // The first stable release reset the version sequence after this prerelease.
        let version = match version {
            "5.0.0-alpha.1" => "1.0.0-alpha.1",
            _ => version,
        };
        let (core, pre) = version
            .split_once('-')
            .map_or((version, None), |(c, p)| (c, Some(p)));
        (core.split('.').map(|part| part.parse().unwrap_or(0)), pre)
    }
    let (left_core, left_pre) = parts(left);
    let (right_core, right_pre) = parts(right);
    left_core
        .cmp(right_core)
        .then_with(|| match (left_pre, right_pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => {
                for (a, b) in left.split('.').zip(right.split('.')) {
                    let order = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(a), Ok(b)) => a.cmp(&b),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => a.cmp(b),
                    };
                    if order != Ordering::Equal {
                        return order;
                    }
                }
                left.split('.').count().cmp(&right.split('.').count())
            }
        })
}

fn file_build(path: &Path) -> Option<Build> {
    Build::in_bytes(&executable_bytes(path)?)
}

fn executable_bytes(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    Some(bytes)
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(crate) struct Status {
    running: PathBuf,
    build: Build,
    first_on_path: Option<(PathBuf, Option<Build>)>,
    newer: Option<(PathBuf, Build)>,
    /// A newer build that this installation rolled back because it did not start.
    failed: Option<(PathBuf, Build)>,
}

impl Status {
    pub fn inspect(running: &str, source_checkouts: &[PathBuf]) -> Self {
        let running = PathBuf::from(running);
        let build = Build::in_bytes(MARKER.as_bytes()).expect("valid embedded build marker");
        let name = format!("sb{}", env::consts::EXE_SUFFIX);
        let path = env::var_os("PATH").unwrap_or_default();
        let on_path = env::split_paths(&path).map(|dir| dir.join(&name));
        let cargo_home = env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|home| PathBuf::from(home).join(".cargo"))
        });
        let cargo = cargo_home.map(|home| home.join("bin").join(&name));
        let local = source_checkouts.iter().flat_map(|root| {
            ["release", "debug"].map(|profile| root.join("cli/target").join(profile).join(&name))
        });
        let resolved_running = fs::canonicalize(&running).ok();
        let mut seen = HashSet::new();
        let mut winner = build.clone();
        let mut newer = None;
        let mut failed = None;
        let mut held = None;
        let mut first_on_path = None;
        for (path, from_path) in on_path
            .map(|p| (p, true))
            .chain(cargo.into_iter().chain(local).map(|p| (p, false)))
        {
            if !is_executable(&path) {
                continue;
            }
            let Ok(resolved) = fs::canonicalize(&path) else {
                continue;
            };
            if !seen.insert(resolved.clone()) {
                continue;
            }
            let installed = if Some(&resolved) == resolved_running.as_ref() {
                file_build(&resolved)
                    .filter(|installed| installed != &build)
                    .or_else(|| Some(build.clone()))
            } else {
                file_build(&resolved)
            };
            if from_path && first_on_path.is_none() {
                first_on_path = Some((path.clone(), installed.clone()));
            }
            if let Some(candidate) = installed
                && candidate.newer_than(&build)
                && candidate.compare(&winner).is_gt()
            {
                // A build the trusted updater does not install is no reason to wait for it.
                let held =
                    held.get_or_insert_with(|| update::Held::of(resolved_running.as_deref()));
                if held.failed(&candidate) {
                    failed = Some((path, candidate));
                    continue;
                }
                if held.waits(&resolved, &candidate) {
                    continue;
                }
                winner = candidate.clone();
                newer = Some((path, candidate));
            }
        }
        Self {
            running,
            build,
            first_on_path,
            newer,
            failed,
        }
    }

    pub fn may_repair(&self) -> bool {
        self.newer.is_none()
    }

    pub(crate) fn build_tag(&self) -> String {
        self.build.tag()
    }

    pub(crate) fn newer_path(&self) -> Option<&Path> {
        self.newer.as_ref().map(|(path, _)| path.as_path())
    }

    pub(crate) fn path_warning(&self) -> Option<&'static str> {
        match &self.first_on_path {
            None => Some("No native sb found on PATH."),
            Some((_, None)) => Some("First native sb on PATH has no build marker."),
            Some((_, Some(build))) if self.build.newer_than(build) => {
                Some("The first native sb on PATH is an older build.")
            }
            _ => None,
        }
    }

    pub fn older_registration(&self, path: &Path) -> bool {
        path.is_absolute()
            && is_executable(path)
            && file_build(path).is_some_and(|build| {
                self.newer
                    .as_ref()
                    .map_or(&self.build, |(_, build)| build)
                    .newer_than(&build)
            })
    }

    pub fn text(&self) -> String {
        let mut text = format!(
            "- Executable  {} [{}]\n- Build       {}\n",
            self.running.display(),
            self.build.label(),
            self.build.detail()
        );
        if let Some((path, build)) = &self.first_on_path {
            let label = build
                .as_ref()
                .map_or_else(|| "no SecondBrain build marker".to_string(), Build::label);
            text.push_str(&format!("- PATH        {} [{label}]\n", path.display()));
            if build
                .as_ref()
                .is_none_or(|build| self.build.newer_than(build))
            {
                text.push_str("  To run this build by name, update the earlier sb on PATH or invoke this executable by its full path.\n");
            }
        }
        if let Some((path, build)) = &self.failed {
            text.push_str(&format!("- Not used    {} [{}]\n  This newer build did not start and was rolled back. Build again, or run `sb start --update-from <checkout>` to try it once more.\n", path.display(), build.label()));
        }
        if let Some((path, build)) = &self.newer {
            text.push_str(&format!("- Newer build  {} [{}]\n  Run the newer executable by full path with the `start` argument. Managed file repairs are paused.\n", path.display(), build.label()));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::compare_versions;

    #[test]
    fn the_build_marker_names_the_source_the_updater_computes() {
        // build.rs and the updater share source_id, so a fresh build matches its own tree.
        let build = super::Build::in_bytes(super::MARKER.as_bytes()).unwrap();
        let tree =
            crate::source_id::source_id(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert_eq!(build.source, tree);
    }

    fn build(marker: &str) -> super::Build {
        super::Build::in_bytes(marker.as_bytes()).unwrap()
    }

    #[test]
    fn the_build_marker_names_the_profile_after_its_original_end() {
        let own = build(super::MARKER);
        assert!(own.profile.is_some());
        // Updaters up to 2.0.8 match the marker up to END_SB_BUILD.
        let (old, _) = super::MARKER.split_once("|END_SB_BUILD").unwrap();
        let old = build(&format!("{old}|END_SB_BUILD"));
        assert_eq!(old.profile, None);
        assert_eq!(old.id(), own.id());
    }

    #[test]
    fn only_a_release_build_replaces_a_debug_build_of_the_same_source() {
        let marker = |stamp: u8, source: &str, profile: &str| {
            build(&format!(
                "SB_BUILD_V1|1.0.0|{stamp}|{}|END_SB_BUILD{profile}",
                source.repeat(16)
            ))
        };
        let debug = marker(5, "a", "|debug|");
        let release = marker(3, "a", "|release|");
        assert!(release.replaces(&debug));
        assert!(marker(7, "a", "|release|").replaces(&debug));
        assert!(!release.newer_than(&debug));
        assert!(!debug.replaces(&release));
        assert!(!marker(7, "a", "|release|").replaces(&release));
        assert!(!marker(7, "a", "|debug|").replaces(&debug));
        assert!(!marker(7, "a", "").replaces(&debug));
        assert!(!release.replaces(&marker(5, "a", "")));
        // Other source: only a newer build counts, whatever its profile.
        assert!(!marker(3, "b", "|release|").replaces(&debug));
        assert!(marker(7, "b", "|debug|").replaces(&release));
    }

    #[test]
    fn build_time_shows_utc_dates_across_leap_years() {
        let at = |seconds: u128| super::build_time(seconds * 1_000_000_000);
        assert_eq!(at(0), "1970-01-01 00:00 UTC");
        assert_eq!(at(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(at(4_107_456_000), "2100-02-28 00:00 UTC");
        assert_eq!(at(4_107_542_400), "2100-03-01 00:00 UTC");
        assert_eq!(at(1_798_824_660), "2027-01-01 17:31 UTC");
    }

    #[test]
    fn build_tag_and_detail_name_source_profile_and_time() {
        // Updater tests run this test binary as a stand-in build: a whole literal marker in it
        // would give it two different markers, so keep the stamp behind a placeholder.
        let marker = |stamp: &str, profile: &str| {
            format!("SB_BUILD_V1|3.4.0|{stamp}|0123456789abcdef|END_SB_BUILD{profile}")
        };
        let release = build(&marker("1798824660000000000", "|release|"));
        assert_eq!(release.tag(), "build 01234567, release");
        assert_eq!(
            release.detail(),
            "2027-01-01 17:31 UTC, release, source 0123456789abcdef"
        );
        let old = build(&marker("0", ""));
        assert_eq!(old.tag(), "build 01234567");
        assert_eq!(
            old.detail(),
            "1970-01-01 00:00 UTC, source 0123456789abcdef"
        );
    }

    #[test]
    fn first_stable_release_supersedes_the_original_prerelease() {
        assert!(compare_versions("1.0.0", "5.0.0-alpha.1").is_gt());
        assert!(compare_versions("5.0.0-alpha.1", "1.0.0").is_lt());
        assert!(compare_versions("5.0.0", "1.0.0").is_gt());
    }
}
