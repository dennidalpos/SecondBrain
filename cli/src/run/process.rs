use super::interrupt;
use anyhow::{Context as _, Result};
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct Capture {
    /// None when the child was stopped at the deadline or because the run must stop.
    pub status: Option<ExitStatus>,
    /// The last [`OUTPUT_LIMIT`] bytes of standard output.
    pub stdout: Vec<u8>,
    /// The last [`OUTPUT_LIMIT`] bytes of standard error.
    pub stderr: Vec<u8>,
    /// Bytes dropped from the start of standard output and standard error.
    pub dropped: [u64; 2],
}

/// Most output kept per stream: a process that keeps printing (a test in a loop) cannot grow
/// sb's memory for the whole timeout. The end of the output, where agents put their result
/// line and failing checks their error, is what is kept.
pub(super) const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;

/// Appends `bytes` and keeps at most the last `limit` bytes, counting what is dropped. The
/// buffer may reach twice the limit before it is cut, so each byte is moved only a few times.
fn keep_tail(buffer: &mut Vec<u8>, dropped: &mut u64, bytes: &[u8], limit: usize) {
    buffer.extend_from_slice(bytes);
    if buffer.len() > limit.saturating_mul(2) {
        let cut = buffer.len() - limit;
        buffer.drain(..cut);
        *dropped += cut as u64;
    }
}

/// Cuts a buffer left above the limit by [`keep_tail`] down to it.
fn trim_tail(buffer: &mut Vec<u8>, dropped: &mut u64, limit: usize) {
    if buffer.len() > limit {
        let cut = buffer.len() - limit;
        buffer.drain(..cut);
        *dropped += cut as u64;
    }
}

enum Event {
    Output(usize, Vec<u8>),
    Closed,
}

fn drain(mut pipe: impl Read, stream: usize, events: Sender<Event>) {
    let mut buffer = [0; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if events
                    .send(Event::Output(stream, buffer[..n].to_vec()))
                    .is_err()
                {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = events.send(Event::Closed);
}

/// How long output may still arrive after the direct child exited. A descendant left running
/// in the background can hold the pipes open for much longer; it is stopped after this.
const DRAIN_GRACE: Duration = Duration::from_secs(3);

/// How long an interrupted child has to end by itself, so that Git can remove its lock files.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Drain both pipes concurrently. Completion includes EOF, which can outlive the direct child:
/// once the child has exited, output is drained for a short grace period, then whatever still
/// holds the pipes is stopped and the child's own status is returned. Nothing the child started
/// in its process tree outlives this call. When the run must stop, the child is stopped too.
pub(super) fn capture(command: Command, input: Option<&str>, timeout: Duration) -> Result<Capture> {
    capture_limited(command, input, timeout, OUTPUT_LIMIT, Child::try_wait)
}

/// `wait` is [`Child::try_wait`] outside tests, which replace it to reach its error branch.
fn capture_limited(
    mut command: Command,
    input: Option<&str>,
    timeout: Duration,
    limit: usize,
    mut wait: impl FnMut(&mut Child) -> std::io::Result<Option<ExitStatus>>,
) -> Result<Capture> {
    if interrupt::must_stop() {
        return Err(interrupt::Interrupted.into());
    }
    let started = Instant::now();
    let mut tree = Tree::new(&mut command)?;
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Err(error) = tree.attach(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error).context("placing the child in its process tree");
    }
    let (events, collected) = channel();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout_events = events.clone();
    let stderr_events = events.clone();
    thread::spawn(move || drain(stdout, 0, stdout_events));
    thread::spawn(move || drain(stderr, 1, stderr_events));
    let mut remaining = 2;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        let input = input.as_bytes().to_vec();
        let writer_events = events.clone();
        remaining += 1;
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
            drop(stdin);
            let _ = writer_events.send(Event::Closed);
        });
    }
    let mut output = [Vec::new(), Vec::new()];
    let mut dropped = [0u64; 2];
    let mut exited_at: Option<Instant> = None;
    let mut stopping: Option<Instant> = None;
    let status = loop {
        let status = match wait(&mut child) {
            Ok(status) => status,
            Err(error) => {
                // Nothing waits for the child after this, so do not leave its tree running.
                tree.terminate();
                let _ = child.kill();
                // Reap it in the background, as on a timeout, so no zombie is left behind.
                thread::spawn(move || {
                    let _ = child.wait();
                });
                return Err(error).context("waiting for the child process");
            }
        };
        if status.is_some() && remaining == 0 {
            break status;
        }
        if let Some(finished) = status {
            let at = *exited_at.get_or_insert_with(Instant::now);
            if at.elapsed() >= DRAIN_GRACE || started.elapsed() >= timeout {
                tree.terminate();
                // The stopped descendants close the pipes; keep what they wrote until then.
                let closing = Instant::now();
                while remaining > 0 && closing.elapsed() < Duration::from_millis(500) {
                    match collected.recv_timeout(Duration::from_millis(20)) {
                        Ok(Event::Output(stream, bytes)) => {
                            keep_tail(&mut output[stream], &mut dropped[stream], &bytes, limit)
                        }
                        Ok(Event::Closed) => remaining -= 1,
                        Err(_) => {}
                    }
                }
                break Some(finished);
            }
        }
        let mut time_left = timeout.saturating_sub(started.elapsed());
        if stopping.is_none() && interrupt::must_stop() {
            tree.ask_to_stop();
            stopping = Some(Instant::now());
        }
        if let Some(at) = stopping {
            time_left = time_left.min(STOP_GRACE.saturating_sub(at.elapsed()));
        }
        if time_left.is_zero() {
            tree.terminate();
            if status.is_none() {
                let _ = child.kill();
                // Reap the child without letting cleanup extend the caller's deadline.
                thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            break None;
        }
        let wait = time_left.min(Duration::from_millis(20));
        match collected.recv_timeout(wait) {
            Ok(Event::Output(stream, bytes)) => {
                keep_tail(&mut output[stream], &mut dropped[stream], &bytes, limit)
            }
            Ok(Event::Closed) => remaining -= 1,
            Err(_) => thread::sleep(wait.min(Duration::from_millis(1))),
        }
    };
    for (buffer, dropped) in output.iter_mut().zip(dropped.iter_mut()) {
        trim_tail(buffer, dropped, limit);
    }
    let [stdout, stderr] = output;
    Ok(Capture {
        status,
        stdout,
        stderr,
        dropped,
    })
}

#[cfg(unix)]
struct Tree {
    group: Option<i32>,
}

#[cfg(unix)]
impl Tree {
    fn new(command: &mut Command) -> Result<Self> {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        Ok(Self { group: None })
    }

    fn attach(&mut self, child: &Child) -> std::io::Result<()> {
        self.group = i32::try_from(child.id()).ok();
        Ok(())
    }

    /// Sends `signal` to the child's process group; false when the group has no process.
    fn signal(&self, signal: i32) -> bool {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // A negative PID addresses the group.
        self.group
            .is_some_and(|group| unsafe { kill(-group, signal) } == 0)
    }

    fn ask_to_stop(&self) {
        self.signal(SIGTERM);
    }

    fn terminate(&mut self) {
        self.signal(SIGKILL);
        self.group = None;
    }
}

// The same numbers on Linux and macOS.
#[cfg(unix)]
const SIGKILL: i32 = 9;
#[cfg(unix)]
const SIGTERM: i32 = 15;

#[cfg(unix)]
impl Drop for Tree {
    /// Stops what the child left running in the background. Programs that made a session of
    /// their own, such as `gpg-agent` or Git's detached maintenance, are not in the group.
    fn drop(&mut self) {
        if self.signal(SIGTERM) {
            let started = Instant::now();
            while self.signal(0) && started.elapsed() < Duration::from_millis(500) {
                thread::sleep(Duration::from_millis(5));
            }
        }
        self.terminate();
    }
}

#[cfg(windows)]
struct Tree(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
mod job {
    use std::ffi::c_void;

    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    pub(super) const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const SNAP_THREADS: u32 = 0x0000_0004;
    const SUSPEND_RESUME: u32 = 0x0002;
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION, with its nested structures written out.
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        process_user_time: i64,
        job_user_time: i64,
        flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_processes: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
        io_counters: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    #[repr(C)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        thread: u32,
        process: u32,
        base_priority: i32,
        delta_priority: i32,
        flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub(super) fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        pub(super) fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        pub(super) fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            information: *const c_void,
            size: u32,
        ) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread: u32) -> *mut c_void;
        fn ResumeThread(thread: *mut c_void) -> u32;
    }

    /// Windows ends the processes of the job when its last handle closes, also when `sb` is
    /// killed: only `sb` holds one.
    pub(super) fn kill_on_close(job: &OwnedHandle) -> std::io::Result<()> {
        let limits = ExtendedLimits {
            flags: LIMIT_KILL_ON_JOB_CLOSE,
            ..Default::default()
        };
        let set = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                EXTENDED_LIMIT_INFORMATION,
                (&raw const limits).cast(),
                size_of::<ExtendedLimits>() as u32,
            )
        };
        if set == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    // std's Child exposes the process handle but not the primary thread handle.
    // The suspended process has only its primary thread, so find it by process ID.
    pub(super) fn resume_primary_thread(process: u32) -> std::io::Result<()> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(SNAP_THREADS, 0) };
        if snapshot as isize == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry: ThreadEntry = unsafe { std::mem::zeroed() };
        entry.size = size_of::<ThreadEntry>() as u32;
        let handle = snapshot.as_raw_handle();
        let mut found = unsafe { Thread32First(handle, &mut entry) };
        while found != 0 {
            if entry.process == process {
                let thread = unsafe { OpenThread(SUSPEND_RESUME, 0, entry.thread) };
                if thread.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(std::io::Error::last_os_error());
                }
                return Ok(());
            }
            entry.size = size_of::<ThreadEntry>() as u32;
            found = unsafe { Thread32Next(handle, &mut entry) };
        }
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
impl Tree {
    fn new(command: &mut Command) -> Result<Self> {
        use std::os::windows::io::FromRawHandle as _;
        use std::os::windows::process::CommandExt as _;
        // Assign the job before the command can create children or exit.
        command.creation_flags(job::CREATE_SUSPENDED);
        // Null arguments create a new, unnamed job with a non-inheritable handle.
        let handle = unsafe { job::CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error()).context("creating a Windows job");
        }
        let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
        job::kill_on_close(&handle).context("limiting a Windows job")?;
        Ok(Self(handle))
    }

    fn attach(&mut self, child: &Child) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle as _;
        // Both handles are owned and remain valid for the duration of the call.
        if unsafe { job::AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) }
            == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        job::resume_primary_thread(child.id())
    }

    /// The console sends Ctrl+C to the child as well, so there is nothing to send.
    fn ask_to_stop(&self) {}

    fn terminate(&mut self) {
        use std::os::windows::io::AsRawHandle as _;
        unsafe {
            job::TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drains_both_streams_even_when_stderr_fills_first() {
        let mut command;
        if cfg!(windows) {
            command = Command::new("powershell.exe");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::Error.Write(('e' * 131072)); [Console]::Write('done')",
            ]);
        } else {
            command = Command::new("sh");
            command.args([
                "-c",
                "dd if=/dev/zero bs=1024 count=128 >&2 2>/dev/null; printf done",
            ]);
        }
        let result = capture(command, None, Duration::from_secs(10)).unwrap();
        assert!(result.status.is_some_and(|status| status.success()));
        assert_eq!(result.stdout, b"done");
        assert_eq!(result.stderr.len(), 131_072);
    }

    #[test]
    fn keeps_only_the_tail_of_a_long_output() {
        let mut command;
        if cfg!(windows) {
            command = Command::new("powershell.exe");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::Write(('a' * 300000)); [Console]::Write('END')",
            ]);
        } else {
            command = Command::new("sh");
            command.args(["-c", "head -c 300000 /dev/zero | tr '\\0' a; printf END"]);
        }
        let result = capture_limited(
            command,
            None,
            Duration::from_secs(20),
            1000,
            Child::try_wait,
        )
        .unwrap();
        assert!(result.status.is_some_and(|status| status.success()));
        assert_eq!(result.stdout.len(), 1000);
        assert!(result.stdout.ends_with(b"aEND"));
        assert_eq!(result.dropped, [300_003 - 1000, 0]);
        assert!(result.stderr.is_empty());
    }

    #[test]
    fn keep_tail_cuts_at_twice_the_limit_and_trim_finishes() {
        let (mut buffer, mut dropped) = (Vec::new(), 0);
        keep_tail(&mut buffer, &mut dropped, b"abcdef", 4);
        assert_eq!((buffer.as_slice(), dropped), (&b"abcdef"[..], 0));
        keep_tail(&mut buffer, &mut dropped, b"ghi", 4);
        assert_eq!((buffer.as_slice(), dropped), (&b"fghi"[..], 5));
        keep_tail(&mut buffer, &mut dropped, b"jk", 4);
        trim_tail(&mut buffer, &mut dropped, 4);
        assert_eq!((buffer.as_slice(), dropped), (&b"hijk"[..], 7));
    }

    #[test]
    fn timeout_includes_descendants_that_hold_the_pipes_open() {
        // The direct child waits for its descendant, so neither finishes in time.
        let mut command;
        if cfg!(windows) {
            command = Command::new("cmd");
            command.args(["/D", "/C", "ping -n 9 127.0.0.1"]);
        } else {
            command = Command::new("sh");
            command.args(["-c", "sleep 8 & wait"]);
        }
        let started = Instant::now();
        let result = capture(command, None, Duration::from_millis(600)).unwrap();
        assert!(result.status.is_none());
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_finished_child_returns_its_status_despite_a_lingering_descendant() {
        // The direct child exits at once; a background descendant keeps the pipes open.
        let mut command;
        if cfg!(windows) {
            command = Command::new("cmd");
            command.args([
                "/D",
                "/C",
                "start /b ping -n 30 127.0.0.1 & echo out& exit 3",
            ]);
        } else {
            command = Command::new("sh");
            command.args(["-c", "sleep 30 & printf out; exit 3"]);
        }
        let started = Instant::now();
        let result = capture(command, None, Duration::from_secs(60)).unwrap();
        assert_eq!(result.status.and_then(|status| status.code()), Some(3));
        assert!(String::from_utf8_lossy(&result.stdout).contains("out"));
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    /// Whether a process with this id still runs.
    fn running(pid: u32) -> bool {
        if cfg!(windows) {
            let output = Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
        } else {
            Command::new("sh")
                .args(["-c", &format!("kill -0 {pid} 2>/dev/null")])
                .status()
                .unwrap()
                .success()
        }
    }

    #[cfg(unix)]
    #[test]
    fn background_processes_do_not_outlive_a_finished_child() {
        // The output is redirected, so nothing holds the pipes open. The second one ignores
        // SIGTERM.
        for script in [
            "sleep 60 >/dev/null 2>&1 & echo $!",
            "(trap '' TERM; exec sleep 60) >/dev/null 2>&1 & echo $!",
        ] {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            let result = capture(command, None, Duration::from_secs(30)).unwrap();
            assert!(result.status.is_some_and(|status| status.success()));
            let pid: u32 = String::from_utf8(result.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let stopping = Instant::now();
            while running(pid) && stopping.elapsed() < Duration::from_secs(10) {
                thread::sleep(Duration::from_millis(20));
            }
            assert!(!running(pid), "{script}");
        }
    }

    #[test]
    fn a_failed_wait_stops_the_whole_tree_and_returns_the_error() {
        let dir = crate::temp::folder("process", "wait");
        let file = dir.join("descendant");
        // The direct child starts a long-running descendant, records its id and waits for it.
        let mut command;
        if cfg!(windows) {
            command = Command::new("powershell.exe");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "$p = Start-Process ping -ArgumentList '-n','60','127.0.0.1' -NoNewWindow -PassThru; \
                     Set-Content -LiteralPath '{}' -Value $p.Id; $p.WaitForExit()",
                    file.display()
                ),
            ]);
        } else {
            command = Command::new("sh");
            command.args(["-c", "sleep 60 & echo $! > \"$1\"; wait", "sh"]);
            command.arg(&file);
        }
        let read = || -> Option<u32> { std::fs::read_to_string(&file).ok()?.trim().parse().ok() };
        // Fail the wait only once the descendant runs, so the error branch has a tree to stop.
        let failing = |child: &mut Child| match read() {
            Some(_) => Err(std::io::Error::other("injected wait failure")),
            None => child.try_wait(),
        };
        let started = Instant::now();
        let error = capture_limited(command, None, Duration::from_secs(30), 1000, failing)
            .err()
            .expect("the injected failure is returned");
        assert!(
            format!("{error:#}").contains("injected wait failure"),
            "{error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(30));
        let descendant = read().unwrap();
        let stopping = Instant::now();
        while running(descendant) && stopping.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!running(descendant), "descendant {descendant} still runs");
    }
}
