//! Temporary folders for the tests: the integration suites include this module, and the unit
//! tests use it as `crate::temp`. A test that passes removes the folders it made; a test that
//! fails keeps them for inspection.
//!
//! Each folder is recorded on the thread that made it and removed when that thread ends,
//! and libtest runs every test on a thread of its own. A helper thread inside a test
//! removes its folders when it ends itself, so it must not hand them on, and the test must
//! join it so that the removal is over before the process exits. Where libtest runs a
//! test on the main thread instead, the folders go when the process exits or stay behind:
//! nothing is removed while another test still runs.

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Folders(RefCell<Vec<PathBuf>>);

impl Drop for Folders {
    fn drop(&mut self) {
        // `std::thread::panicking()` is already false here: libtest has caught the panic.
        if FAILED.get() {
            return;
        }
        for folder in self.0.get_mut().drain(..) {
            remove(&folder);
        }
    }
}

thread_local! {
    /// Set by the panic hook. It has no destructor, so it can still be read while the
    /// other thread locals are destroyed.
    static FAILED: Cell<bool> = const { Cell::new(false) };
    static FOLDERS: Folders = const { Folders(RefCell::new(Vec::new())) };
}

/// A new, empty folder `sb-<suite>-<name>-...` per call. The counter keeps parallel tests
/// apart where the clock is coarse (macOS reports microseconds).
pub fn folder(suite: &str, name: &str) -> PathBuf {
    static HOOK: Once = Once::new();
    static NEXT: AtomicU32 = AtomicU32::new(0);
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            FAILED.set(true);
            previous(info);
        }));
    });
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "sb-{suite}-{name}-{}-{nanos}-{n}",
        std::process::id()
    ));
    assert!(
        !p.exists(),
        "temporary folder already exists: {}",
        p.display()
    );
    fs::create_dir_all(&p).unwrap();
    FOLDERS.with(|folders| folders.0.borrow_mut().push(p.clone()));
    p
}

/// Removes one recorded folder. It never panics: a folder that stays is only reported.
fn remove(folder: &Path) {
    let mut attempts = 0;
    loop {
        let Err(error) = fs::remove_dir_all(folder) else {
            return;
        };
        if fs::symlink_metadata(folder).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            return;
        }
        attempts += 1;
        if attempts == 5 {
            // Not `eprintln!`, which libtest captures and drops for a passing test.
            let _ = writeln!(
                std::io::stderr(),
                "could not remove the test folder {}: {error}",
                folder.display()
            );
            return;
        }
        make_writable(folder);
        // A child process or a virus scanner can hold a file for a moment on Windows.
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Git objects are read-only, and a Unix test may leave a folder without write permission.
/// Links are left alone, so nothing outside `path` changes.
fn make_writable(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.is_symlink() {
        return;
    }
    let mut permissions = metadata.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o700);
    }
    #[cfg(not(unix))]
    // The lint is about Unix, where this would let everyone write.
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    let _ = fs::set_permissions(path, permissions);
    if metadata.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            make_writable(&entry.path());
        }
    }
}
