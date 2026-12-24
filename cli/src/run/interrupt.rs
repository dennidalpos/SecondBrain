//! Ctrl+C and stop signals during `sb run`. The handler only notes the request: the step that
//! waits for a child sees it, stops the child with everything it started, and the run gives its
//! task back before it ends.

use anyhow::Result;
use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// The first request, 0 while there is none.
static REQUESTED: AtomicI32 = AtomicI32::new(0);
/// Only the `sb` program handles signals; code that calls [`super::run`] keeps its own handling.
static ENABLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SHIELDED: Cell<bool> = const { Cell::new(false) };
}

/// Lets the next run of this process handle Ctrl+C and stop signals.
pub(super) fn enable() {
    ENABLED.store(true, Ordering::SeqCst);
}

/// What asked the run to stop, None while nothing did.
pub(super) fn requested() -> Option<&'static str> {
    match REQUESTED.load(Ordering::SeqCst) {
        0 => None,
        request => Some(system::name(request)),
    }
}

/// The exit code of a run that was asked to stop, as shells report it.
pub(super) fn exit_code() -> i32 {
    128 + system::signal_of(REQUESTED.load(Ordering::SeqCst))
}

/// Whether a child process must stop now.
pub(super) fn must_stop() -> bool {
    !SHIELDED.get() && requested().is_some()
}

/// While alive, children started by this thread are not stopped by a request: for the short
/// Git steps that put things in order.
pub(super) struct Shield(bool);

pub(super) fn shield() -> Shield {
    Shield(SHIELDED.replace(true))
}

impl Drop for Shield {
    fn drop(&mut self) {
        SHIELDED.set(self.0);
    }
}

/// The error of a step that was stopped, or not started, because of a request.
#[derive(Debug)]
pub(super) struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "interrupted by {}", requested().unwrap_or("a request"))
    }
}

impl std::error::Error for Interrupted {}

/// Handles the requests while the result is alive. Started after the last question to the
/// user, so that Ctrl+C at a question ends `sb` at once.
pub(super) fn watch() -> Result<Option<system::Handlers>> {
    if !ENABLED.load(Ordering::SeqCst) {
        return Ok(None);
    }
    system::Handlers::install().map(Some)
}

fn request(value: i32) {
    let _ = REQUESTED.compare_exchange(0, value, Ordering::SeqCst, Ordering::SeqCst);
}

#[cfg(unix)]
mod system {
    use anyhow::{Context as _, Result};

    // The same numbers on Linux and macOS.
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    const SIG_IGN: usize = 1;
    const SIG_ERR: usize = usize::MAX;

    unsafe extern "C" {
        /// Installs a handler that stays and restarts interrupted calls (glibc, musl, macOS);
        /// returns the previous one.
        fn signal(signal: i32, handler: usize) -> usize;
    }

    /// Runs in a signal handler: only an atomic operation is allowed here.
    extern "C" fn note(signal: i32) {
        super::request(signal);
    }

    pub(super) fn name(request: i32) -> &'static str {
        match request {
            SIGHUP => "SIGHUP (the terminal closed)",
            SIGINT => "Ctrl+C (SIGINT)",
            _ => "SIGTERM",
        }
    }

    pub(super) fn signal_of(request: i32) -> i32 {
        request
    }

    /// The replaced handlers.
    pub(in crate::run) struct Handlers(Vec<(i32, usize)>);

    impl Handlers {
        pub(super) fn install() -> Result<Self> {
            let mut handlers = Self(Vec::new());
            for number in [SIGHUP, SIGINT, SIGTERM] {
                let previous = unsafe { signal(number, note as extern "C" fn(i32) as usize) };
                if previous == SIG_ERR {
                    return Err(std::io::Error::last_os_error()).context("handling stop signals");
                }
                if previous == SIG_IGN {
                    // Started with `nohup` or in the background of a script: keep ignoring it.
                    unsafe { signal(number, SIG_IGN) };
                } else {
                    handlers.0.push((number, previous));
                }
            }
            Ok(handlers)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            for (number, previous) in &self.0 {
                unsafe { signal(*number, *previous) };
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use anyhow::{Context as _, Result};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    // Console events, kept one higher because 0 means no request.
    const CTRL_C: i32 = 1;
    const CTRL_BREAK: i32 = 2;

    static FINISHED: AtomicBool = AtomicBool::new(false);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    /// Windows calls this on a thread of its own.
    unsafe extern "system" fn note(event: u32) -> i32 {
        let request = i32::try_from(event).unwrap_or(i32::MAX - 1) + 1;
        super::request(request);
        if !matches!(request, CTRL_C | CTRL_BREAK) {
            // The window closes or the user signs out: Windows ends the process when this
            // returns, and after about five seconds in any case.
            let started = Instant::now();
            while !FINISHED.load(Ordering::SeqCst)
                && started.elapsed() < Duration::from_millis(4_500)
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        1
    }

    pub(super) fn name(request: i32) -> &'static str {
        match request {
            CTRL_C => "Ctrl+C",
            CTRL_BREAK => "Ctrl+Break",
            _ => "the end of the terminal or session",
        }
    }

    pub(super) fn signal_of(_request: i32) -> i32 {
        2
    }

    pub(in crate::run) struct Handlers;

    impl Handlers {
        pub(super) fn install() -> Result<Self> {
            FINISHED.store(false, Ordering::SeqCst);
            if unsafe { SetConsoleCtrlHandler(Some(note), 1) } == 0 {
                return Err(std::io::Error::last_os_error()).context("handling Ctrl+C");
            }
            Ok(Self)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            // First, because the handler may be waiting for it.
            FINISHED.store(true, Ordering::SeqCst);
            unsafe { SetConsoleCtrlHandler(Some(note), 0) };
        }
    }
}
