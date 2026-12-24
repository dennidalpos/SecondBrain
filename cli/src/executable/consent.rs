//! Per-account consent, keyed by the canonical installation path.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const LIMIT: usize = 128 * 1024;

/// Builds that started a failed dashboard are remembered so they are not tried again; the
/// oldest are dropped past this count.
const REJECTED: usize = 32;

#[derive(Serialize, Deserialize)]
struct Consent {
    executable: PathBuf,
    checkout: PathBuf,
    /// Identities of builds rolled back after a failed start, oldest first. Trusting the
    /// checkout again (`sb start --update-from`) clears them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rejected: Vec<String>,
}

fn key(exe: &Path) -> String {
    // This is a stable storage key, not an authenticity check. The record
    // itself must contain the same canonical executable path.
    let hash = exe
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    format!("{hash:016x}")
}

fn read(exe: &Path) -> Result<Option<Consent>> {
    let Some(bytes) = platform::get(&key(exe))? else {
        return Ok(None);
    };
    let consent: Consent =
        serde_json::from_slice(&bytes).context("reading local update consent")?;
    ensure!(
        consent.executable == exe && consent.checkout.is_absolute(),
        "update consent does not match the installation"
    );
    Ok(Some(consent))
}

fn write(exe: &Path, consent: &Consent) -> Result<()> {
    let bytes = serde_json::to_vec(consent)?;
    ensure!(
        bytes.len() <= LIMIT,
        "update consent exceeds its size limit"
    );
    platform::set(&key(exe), &bytes)
}

pub(super) fn get(exe: &Path) -> Result<Option<PathBuf>> {
    Ok(read(exe)?.map(|consent| consent.checkout))
}

/// Trusts `checkout` for `exe`. Builds rejected under an earlier consent may be tried again.
pub(super) fn set(exe: &Path, checkout: &Path) -> Result<()> {
    write(
        exe,
        &Consent {
            executable: exe.into(),
            checkout: checkout.into(),
            rejected: Vec::new(),
        },
    )
}

/// Builds rolled back after a failed start under the current consent.
pub(super) fn rejected(exe: &Path) -> Result<Vec<String>> {
    Ok(read(exe)?
        .map(|consent| consent.rejected)
        .unwrap_or_default())
}

/// Remembers that `build` failed to start, so later starts skip it.
pub(super) fn reject(exe: &Path, build: &str) -> Result<()> {
    let Some(mut consent) = read(exe)? else {
        return Ok(());
    };
    if !consent.rejected.iter().any(|known| known == build) {
        consent.rejected.push(build.to_owned());
        let excess = consent.rejected.len().saturating_sub(REJECTED);
        consent.rejected.drain(..excess);
    }
    write(exe, &consent)
}

pub(super) fn forget(exe: &Path) -> Result<()> {
    platform::forget(&key(exe))
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::fs::{self, DirBuilder, File, Metadata};
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    fn owner(metadata: &Metadata) -> bool {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // geteuid takes no arguments and returns the effective user ID.
        metadata.uid() == unsafe { geteuid() }
    }

    fn location(key: &str, create: bool) -> Result<Option<PathBuf>> {
        let home =
            std::env::home_dir().context("cannot find the user profile for update consent")?;
        ensure!(
            home.is_absolute(),
            "the update consent profile must be absolute"
        );
        private_file(&home, key, create)
    }

    /// The consent file of `key` in the profile `home`. Without the folder there is no consent,
    /// whatever the profile is like: it is checked only for a file to read or write.
    fn private_file(home: &Path, key: &str, create: bool) -> Result<Option<PathBuf>> {
        let absent = |error: &std::io::Error| !create && error.kind() == ErrorKind::NotFound;
        let home = match home.canonicalize() {
            Err(error) if absent(&error) => return Ok(None),
            home => home?,
        };
        let dir = home.join(".secondbrain-updates");
        if dir.symlink_metadata().is_err_and(|error| absent(&error)) {
            return Ok(None);
        }
        let profile = home.metadata()?;
        ensure!(
            profile.is_dir() && owner(&profile) && profile.mode() & 0o022 == 0,
            "update consent requires an owner-controlled user profile"
        );
        if create {
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        match dir.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.is_dir() && owner(&meta) && meta.mode() & 0o077 == 0,
                "update consent requires a private profile directory"
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        Ok(Some(dir.join(format!("{key}.json"))))
    }

    pub(super) fn get(key: &str) -> Result<Option<Vec<u8>>> {
        let Some(path) = location(key, false)? else {
            return Ok(None);
        };
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && owner(&meta) && meta.mode() & 0o022 == 0,
            "update consent is not controlled by the current user"
        );
        let mut bytes = Vec::new();
        file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= LIMIT,
            "update consent exceeds its size limit"
        );
        Ok(Some(bytes))
    }

    pub(super) fn set(key: &str, bytes: &[u8]) -> Result<()> {
        let path = location(key, true)?.context("missing update consent directory")?;
        write_private(&path, bytes)
    }

    /// Replaces `path` atomically with a file only the owner can read or write, whatever the
    /// umask: `get` rejects a consent file that others can write.
    fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".{}.tmp", crate::store::unique_token()));
        let tmp = PathBuf::from(tmp);
        if let Err(error) = create_private(&tmp, bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(error).with_context(|| format!("writing {}", tmp.display()));
        }
        if let Err(error) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(error).with_context(|| format!("replacing {}", path.display()));
        }
        Ok(())
    }

    fn create_private(tmp: &Path, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp)?;
        // The creation mode is masked by the umask; set it exactly.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    #[cfg(test)]
    #[test]
    fn consent_file_is_private_under_a_permissive_umask() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::temp::folder("consent", "private").join("d");
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("key.json");
        // Group-writable to begin with, as a permissive umask would leave a plain write.
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
        write_private(&path, b"{}").unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[cfg(test)]
    #[test]
    fn a_profile_others_can_write_matters_only_for_a_consent() {
        use std::os::unix::fs::PermissionsExt;
        let home = crate::temp::folder("consent", "shared").join("home");
        assert!(private_file(&home, "key", false).unwrap().is_none());
        assert!(private_file(&home, "key", true).is_err());
        fs::create_dir(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(private_file(&home, "key", false).unwrap().is_none());
        assert!(private_file(&home, "key", true).is_err());
        assert!(!home.join(".secondbrain-updates").exists());
        // A folder that is there is not trusted in such a profile.
        DirBuilder::new()
            .mode(0o700)
            .create(home.join(".secondbrain-updates"))
            .unwrap();
        assert!(private_file(&home, "key", false).is_err());
        fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_file(&home, "key", false).unwrap().is_some());
    }

    pub(super) fn forget(key: &str) -> Result<()> {
        if let Some(path) = location(key, false)? {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const CURRENT_USER: isize = -2_147_483_647; // HKEY_CURRENT_USER
    const BINARY: u32 = 3; // REG_BINARY
    const BINARY_ONLY: u32 = 8; // RRF_RT_REG_BINARY
    const NOT_FOUND: i32 = 2; // ERROR_FILE_NOT_FOUND

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: isize,
            subkey: *const u16,
            name: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn RegSetKeyValueW(
            key: isize,
            subkey: *const u16,
            name: *const u16,
            kind: u32,
            data: *const c_void,
            size: u32,
        ) -> i32;
        fn RegDeleteKeyValueW(key: isize, subkey: *const u16, name: *const u16) -> i32;
    }

    fn names(key: &str) -> (Vec<u16>, Vec<u16>) {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect();
        (wide(r"Software\SecondBrain\LocalUpdates"), wide(key))
    }

    pub(super) fn get(key: &str) -> Result<Option<Vec<u8>>> {
        let (subkey, name) = names(key);
        let mut data = vec![0_u8; LIMIT];
        let mut size = data.len() as u32;
        // The UTF-16 names and output buffer live for the call, with the
        // buffer capacity passed in bytes. The unneeded type output is null.
        let result = unsafe {
            RegGetValueW(
                CURRENT_USER,
                subkey.as_ptr(),
                name.as_ptr(),
                BINARY_ONLY,
                null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match result {
            0 => {
                data.truncate(size as usize);
                Ok(Some(data))
            }
            NOT_FOUND => Ok(None),
            code => Err(std::io::Error::from_raw_os_error(code))
                .context("reading current-user update consent"),
        }
    }

    pub(super) fn set(key: &str, data: &[u8]) -> Result<()> {
        let (subkey, name) = names(key);
        // The UTF-16 names and byte slice are valid for the duration of the call.
        let result = unsafe {
            RegSetKeyValueW(
                CURRENT_USER,
                subkey.as_ptr(),
                name.as_ptr(),
                BINARY,
                data.as_ptr().cast(),
                data.len() as u32,
            )
        };
        match result {
            0 => Ok(()),
            code => Err(std::io::Error::from_raw_os_error(code))
                .context("saving current-user update consent"),
        }
    }

    pub(super) fn forget(key: &str) -> Result<()> {
        let (subkey, name) = names(key);
        // Both UTF-16 names are NUL-terminated and live for the call.
        let result = unsafe { RegDeleteKeyValueW(CURRENT_USER, subkey.as_ptr(), name.as_ptr()) };
        match result {
            0 | NOT_FOUND => Ok(()),
            code => Err(std::io::Error::from_raw_os_error(code))
                .context("removing current-user update consent"),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Removes the record of `0` even when an assertion fails.
    struct Record(PathBuf);

    impl Drop for Record {
        fn drop(&mut self) {
            let _ = forget(&self.0);
        }
    }

    /// Runs the calling test again in a process whose home is a new folder, so no record is
    /// written to the user's own profile. `test` is its full path. Returns whether this is that
    /// process.
    #[cfg(unix)]
    pub(crate) fn in_own_home(test: &str) -> bool {
        use std::os::unix::fs::DirBuilderExt;
        const MARK: &str = "SB_TEST_OWN_HOME";
        if std::env::var_os(MARK).is_some() {
            return true;
        }
        let home = crate::temp::folder("consent", "home").join("home");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .unwrap();
        // A test that compiles a fixture still needs the toolchains of the real home.
        let rustup = std::env::var_os("RUSTUP_HOME")
            .map_or_else(|| std::env::home_dir().unwrap().join(".rustup"), Into::into);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env("RUSTUP_HOME", rustup)
            .env("HOME", &home)
            .env(MARK, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[test]
    fn a_consent_is_kept_per_installation_until_forgotten() {
        #[cfg(unix)]
        if !in_own_home(
            "executable::consent::tests::a_consent_is_kept_per_installation_until_forgotten",
        ) {
            return;
        }
        // On Windows the record is a registry value of the current user, named after this path.
        let dir = std::env::temp_dir().join(format!("sb-consent-{}", crate::store::unique_token()));
        let record = Record(dir.join("sb"));
        let exe = &record.0;
        let checkout = dir.join("checkout");

        assert!(get(exe).unwrap().is_none());
        assert!(rejected(exe).unwrap().is_empty());
        // Without a consent there is nothing to remember a failed build in.
        reject(exe, "early").unwrap();
        assert!(get(exe).unwrap().is_none());
        forget(exe).unwrap();

        set(exe, &checkout).unwrap();
        assert_eq!(get(exe).unwrap().as_ref(), Some(&checkout));
        assert!(get(&dir.join("other")).unwrap().is_none());

        for n in 0..REJECTED + 2 {
            reject(exe, &format!("build-{n}")).unwrap();
        }
        reject(exe, "build-5").unwrap();
        let known = rejected(exe).unwrap();
        assert_eq!(known.len(), REJECTED);
        assert_eq!(known.first().map(String::as_str), Some("build-2"));
        assert_eq!(get(exe).unwrap().as_ref(), Some(&checkout));

        // Trusting the checkout again clears the failed builds.
        set(exe, &checkout).unwrap();
        assert!(rejected(exe).unwrap().is_empty());

        // A record that names another executable, or a relative checkout, is refused.
        for (executable, checkout) in [
            (dir.join("other"), checkout.clone()),
            (exe.clone(), "checkout".into()),
        ] {
            let record = Consent {
                executable,
                checkout,
                rejected: Vec::new(),
            };
            write(exe, &record).unwrap();
            let error = get(exe).unwrap_err().to_string();
            assert!(error.contains("does not match the installation"), "{error}");
        }

        let error = reject_oversized(exe, &checkout).to_string();
        assert!(error.contains("size limit"), "{error}");

        forget(exe).unwrap();
        assert!(get(exe).unwrap().is_none());
    }

    fn reject_oversized(exe: &Path, checkout: &Path) -> anyhow::Error {
        let consent = Consent {
            executable: exe.into(),
            checkout: checkout.into(),
            rejected: vec!["x".repeat(LIMIT)],
        };
        write(exe, &consent).unwrap_err()
    }
}
