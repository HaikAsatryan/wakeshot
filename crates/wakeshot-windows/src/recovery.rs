//! Guard mode, restore mode and the tray's guard control (architecture section 5: "Restore routine" step 7, "Guard",
//! "Logon restore").
//!
//! The tray exe's mode files (`--guard`, `--restore`) build the real parts and call [`run_guard`] and
//! [`run_restore_mode`]; the tray's `FileNet` takes a [`TrayGuard`]. Both modes restore only through
//! `power::journal::restore_locked`.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wakeshot_core::command::Failure;
use wakeshot_core::ownership::io::{JournalRead, PlanIo, SafetyNet};
use wakeshot_core::ownership::restore::Found;
use wakeshot_core::process::{Alive, FileTime, ProcessRef};
use wakeshot_core::settings::JournalOwner;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, GetLastError,
    HANDLE, SetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Threading::{
    CREATE_EVENT_MANUAL_RESET, CreateEventExW, EVENT_ALL_ACCESS, GetExitCodeProcess, INFINITE,
    OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::HSTRING;

use crate::WinError;
use crate::handover;
use crate::log::{Level, Log, LogWriter, Proc};
use crate::package::{self, Flavor};
use crate::power::journal::{GuardControl, restore_locked};
use crate::process::{self, Liveness, ProcessHandle, Spawned, Started};
use crate::store::{AutoStart, DataDir, Names};

/// A failed restore is tried again this often (architecture section 5, restore step 7).
pub const RETRY_EVERY_MS: u64 = 10_000;

/// Tries go on this long after the first; then the tray is started.
pub const RETRY_FOR_MS: u64 = 120_000;

/// The Store build reads its package's registration twice, this far apart, before it counts the package as removed.
/// A Store reset read 0 for about 0.4 s while the package stayed registered (research "MSIX: children, named objects,
/// LocalState and reset", "Detection"). 5 s, not the plan's one second: it costs nothing at the end of a 2-minute
/// retry, and a reset mistaken for a removal would leave the values overridden until Wakeshot next starts. Change it
/// when a reset is seen reading 0 for longer.
pub const PACKAGE_RECHECK_MS: u64 = 5_000;

/// Every guard's stop event name starts with this; `<tray pid>.<n>` follows.
pub const STOP_EVENT_PREFIX: &str = r"Local\Wakeshot.GuardStop.";

/// The exit code of a mode that could not restore: it gave up, or found no data folder.
pub const EXIT_FAILED: u8 = 1;

/// The exit code of a command line the mode does not take, the same as the tray's `main` gives one no mode takes.
pub const EXIT_BAD_ARGS: u8 = 2;

const AREA: &str = "recovery";

/// How often the guard looks at a tray whose handle it could not get.
const POLL_MS: u32 = 1_000;

/// Stop event names `TrayGuard` tries before it reports the start as failed.
const NAME_TRIES: u32 = 8;

/// The build's argument on the guard's line starts with this, which no folder (a full path) does.
const BUILD_ARG: &str = "build=";

/// The tray's build, as the guard's command line names it. Every rule of the guard that depends on the build reads
/// this, never the guard's own identity: a Store guard, started under Explorer, has no package on its token, while its
/// own memory may still name one (research "The Store guard's identity, read from inside and from outside").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardBuild {
    /// The build named; a line that names none (a tray of an older version) is the GitHub build's.
    Named(Flavor),
    /// The text of a build this version does not know. The guard waits and restores all the same, and does only what
    /// is right in every build: it clears no RunOnce value (one left set costs a start that finds no journal; one
    /// cleared may be the other build's) and starts no tray (the wrong start would run a tray that does not read this
    /// journal). The journal then waits for the next tray start, as after any failed tray start.
    Unknown(String),
}

impl GuardBuild {
    /// What the guard's restore clears RunOnce under: the GitHub build's real key, or nothing.
    pub fn auto_start(&self) -> AutoStart {
        match self {
            Self::Named(flavor) => AutoStart::for_flavor(flavor),
            Self::Unknown(_) => AutoStart::off(),
        }
    }

    fn parse(text: &str) -> Self {
        Flavor::from_arg(text).map_or_else(|| Self::Unknown(text.to_owned()), Self::Named)
    }

    fn text(&self) -> String {
        match self {
            Self::Named(flavor) => flavor.to_arg(),
            Self::Unknown(text) => text.clone(),
        }
    }
}

/// The guard's command line after `--guard`: the tray's pid and start time, the guard's own stop event, the tray's
/// data and journal folders, and the tray's build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardArgs {
    pub tray: ProcessRef,
    pub stop_event: String,
    /// The tray's folders, so the guard restores the journal the tray wrote whatever its own package identity says.
    /// `None`: a tray of an older version started this guard, or its folders did not read; the guard then uses the
    /// folders of `build` ([`guard_data_dir`]).
    pub dir: Option<DataDir>,
    pub build: GuardBuild,
}

impl GuardArgs {
    /// `<pid> <start> <stop event> [<data folder> <journal folder>] [build=<build>]`, nothing more; both folders full
    /// paths. `Err` says what is wrong, for the log. A build it does not know is no error ([`GuardBuild::Unknown`]):
    /// a guard that stopped for it would leave the tray unguarded.
    pub fn parse(args: &[OsString]) -> Result<Self, String> {
        let build = args.split_last().and_then(|(last, rest)| {
            let text = last.to_string_lossy();
            Some((GuardBuild::parse(text.strip_prefix(BUILD_ARG)?), rest))
        });
        let (build, args) = build.unwrap_or((GuardBuild::Named(Flavor::Github), args));
        let (pid, start, event, dir) = match args {
            [pid, start, event] => (pid, start, event, None),
            [pid, start, event, root, journal] => {
                let full = |path: &OsString| {
                    let path = PathBuf::from(path);
                    path.is_absolute().then_some(path)
                };
                let (Some(root), Some(journal)) = (full(root), full(journal)) else {
                    return Err("the data and journal folders must be full paths".to_owned());
                };
                (pid, start, event, Some(DataDir::split(root, journal)))
            }
            _ => {
                return Err(format!(
                    "expected 3 arguments (pid, start time, stop event) or 5 (and the data and journal folders), each \
                     with or without {BUILD_ARG}<build> after them, got {}",
                    args.len()
                ));
            }
        };
        let pid = decimal(pid)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|&pid| pid != 0)
            .ok_or("the pid is not a decimal number from 1 to 4294967295")?;
        let start = decimal(start).ok_or("the start time is not a decimal FILETIME")?;
        let stop_event = event
            .to_str()
            .filter(|name| name.len() > STOP_EVENT_PREFIX.len())
            .filter(|name| name.starts_with(STOP_EVENT_PREFIX))
            .ok_or_else(|| {
                format!("the stop event is not named {STOP_EVENT_PREFIX}<tray pid>.<n>")
            })?
            .to_owned();
        Ok(Self {
            tray: ProcessRef {
                pid,
                start: FileTime(start),
            },
            stop_event,
            dir,
            build,
        })
    }

    /// The arguments that start a guard, `--guard` first; `parse` takes back what follows it.
    pub fn command(&self) -> Vec<OsString> {
        let mut line: Vec<OsString> = vec![
            "--guard".into(),
            self.tray.pid.to_string().into(),
            self.tray.start.0.to_string().into(),
            self.stop_event.clone().into(),
        ];
        if let Some(dir) = &self.dir {
            line.push(dir.root().into());
            line.push(dir.journal_dir().into());
        }
        line.push(format!("{BUILD_ARG}{}", self.build.text()).into());
        line
    }
}

/// The guard's folders: the ones the tray passed on its command line (`args` is what follows `--guard`), else those of
/// the build it named. A command line that does not parse, or names no folders and a build this version does not
/// know, falls back to this process's own [`DataDir::real`]; the log then says why.
pub fn guard_data_dir(args: &[OsString]) -> Result<DataDir, WinError> {
    match GuardArgs::parse(args) {
        Ok(GuardArgs { dir: Some(dir), .. }) => Ok(dir),
        Ok(GuardArgs {
            build: GuardBuild::Named(flavor),
            ..
        }) => DataDir::for_flavor(&flavor),
        Ok(_) | Err(_) => DataDir::real(),
    }
}

/// Digits only: `u64::from_str` also takes a leading `+`, which no writer of these arguments emits.
fn decimal(arg: &OsStr) -> Option<u64> {
    let text = arg.to_str()?;
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Why the guard's wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// The stop event is set: the tray released everything, so nothing is left to guard.
    Stopped,
    /// The tray ended, was gone before the guard looked, or its pid names another process now.
    TrayGone,
}

/// A tray the give-up step started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStarted {
    /// The GitHub build: the tray exe by its path. `outside_tree`: `false` as this process's own child, because
    /// Explorer could not be its parent.
    Exe { pid: u32, outside_tree: bool },
    /// The Store build: Explorer was asked to open the package's app ([`package::app_target`]). Explorer gives no
    /// answer, so whether a tray came shows only in that tray's own log lines.
    App(Started),
}

/// The guard's wait, the retry clock, the package check and the tray start: the parts of both modes that block, start
/// a process or ask Windows, so the unit tests run the loops with no wait.
pub trait RecoveryOs {
    /// Returns once the tray in `args` is gone or its stop event is set.
    fn wait_for_tray(&self, args: &GuardArgs, log: &dyn Log) -> Wake;
    /// Milliseconds on a clock that never goes back; only differences count.
    fn now_ms(&self) -> u64;
    fn sleep_ms(&self, ms: u64);
    /// Whether the Store build's package is still installed for this user (`package::family_registered`); `None` for
    /// the GitHub build, which has no package.
    fn package_installed(&self) -> Option<Result<bool, WinError>>;
    /// Starts the tray with no arguments, which is tray mode.
    fn start_tray(&self) -> Result<TrayStarted, WinError>;
}

/// The real waits, the real package check and the real tray start, for one build.
#[derive(Debug)]
pub struct Win32Recovery {
    build: GuardBuild,
    clock: Instant,
}

impl Win32Recovery {
    /// Restore mode's: the build this process is.
    pub fn own() -> Self {
        Self::for_build(GuardBuild::Named(Flavor::detect().clone()))
    }

    /// The guard's: the build its command line names.
    pub fn for_build(build: GuardBuild) -> Self {
        Self {
            build,
            clock: Instant::now(),
        }
    }

    /// The tray start of each build, over the two ways to start a process.
    ///
    /// GitHub: this exe by its path, under Explorer, as a start from the Start menu would be, so the tray never lives
    /// in this process's tree; both modes run as the tray exe. Store: the package's app through Explorer, never the
    /// exe by its path under Explorer, whose token has no package: such a tray may count as the GitHub build, hold the
    /// tray mutex and never read this journal.
    fn start_tray_with(
        &self,
        by_path: impl FnOnce(&Path) -> Result<Spawned, WinError>,
        outside_package: impl FnOnce(&Flavor, &Path, &OsStr) -> Result<Started, WinError>,
    ) -> Result<TrayStarted, WinError> {
        match &self.build {
            GuardBuild::Named(Flavor::Github) => {
                // Read here, so a path that does not read fails only the tray start.
                let exe =
                    std::env::current_exe().map_err(|e| io_error("GetModuleFileNameW", &e))?;
                let spawned = by_path(&exe)?;
                Ok(TrayStarted::Exe {
                    pid: spawned.handle.process().pid,
                    outside_tree: spawned.outside_tree,
                })
            }
            GuardBuild::Named(flavor @ Flavor::Store { family, .. }) => {
                let target = package::app_target(family);
                let explorer = handover::explorer_exe()?;
                outside_package(flavor, &explorer, OsStr::new(&target)).map(TrayStarted::App)
            }
            GuardBuild::Unknown(_) => Err(WinError {
                call: "the build on the guard's command line",
                code: ERROR_INVALID_PARAMETER.0,
            }),
        }
    }
}

impl RecoveryOs for Win32Recovery {
    fn wait_for_tray(&self, args: &GuardArgs, log: &dyn Log) -> Wake {
        wait_for_tray(args, log)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn package_installed(&self) -> Option<Result<bool, WinError>> {
        match &self.build {
            GuardBuild::Named(flavor) => flavor.family().map(package::family_registered),
            GuardBuild::Unknown(_) => None,
        }
    }

    fn start_tray(&self) -> Result<TrayStarted, WinError> {
        self.start_tray_with(
            |exe| process::spawn_outside_tree(exe, &[]),
            process::start_outside_package,
        )
    }
}

/// The real wait: on the tray's handle (opened with exactly `SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION`, its
/// start time checked) and on the stop event at once.
///
/// The tray comes first in the wait, so a tray that ends right after it set the event still has its journal checked.
/// A tray that cannot be opened is looked at once a second instead.
pub fn wait_for_tray(args: &GuardArgs, log: &dyn Log) -> Wake {
    let pid = args.tray.pid;
    let tray = match ProcessHandle::open(args.tray) {
        Ok(Some(handle)) => Some(handle),
        Ok(None) => {
            let text = format!(
                "tray pid {pid} is not running: it ended before the guard looked, or its pid names another process"
            );
            log.line(Level::Info, AREA, &text);
            return Wake::TrayGone;
        }
        Err(e) => {
            let text = format!(
                "tray pid {pid} cannot be opened ({}): looking at it once a second instead",
                error_text(e)
            );
            log.line(Level::Warn, AREA, &text);
            None
        }
    };
    let event = match StopEvent::open(&args.stop_event) {
        Ok(event) => Some(event),
        Err(e) => {
            // `TrayGuard` keeps the event open until this guard ends, so only a tray on its way out closes it first;
            // waiting on the tray alone still restores when it goes.
            let text = format!(
                "stop event {} cannot be opened ({}): waiting on the tray alone",
                args.stop_event,
                error_text(e)
            );
            log.line(Level::Warn, AREA, &text);
            None
        }
    };
    if let Some(tray) = &tray {
        let mut handles = vec![tray.raw()];
        handles.extend(event.as_ref().map(|event| event.0));
        // SAFETY: both handles stay open until the wait returns, and both have SYNCHRONIZE.
        let woke = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if woke == WAIT_OBJECT_0 {
            return Wake::TrayGone;
        }
        if woke.0 == WAIT_OBJECT_0.0 + 1 {
            return Wake::Stopped;
        }
        let e = thread_error("WaitForMultipleObjects");
        let text = format!(
            "wait on tray pid {pid} failed ({}): looking at it once a second instead",
            error_text(e)
        );
        log.line(Level::Warn, AREA, &text);
    }
    poll(args.tray, event.as_ref())
}

/// The fallback wait: the stop event (or a plain pause), then a liveness check, once a second. Unknown is never taken
/// for gone (architecture section 5, "Liveness").
fn poll(tray: ProcessRef, event: Option<&StopEvent>) -> Wake {
    loop {
        match event.map(|event| event.wait(POLL_MS)) {
            Some(Ok(true)) => return Wake::Stopped,
            Some(Ok(false)) => {}
            // No event, or its wait failed: a plain pause, so the loop never spins.
            None | Some(Err(_)) => std::thread::sleep(Duration::from_millis(POLL_MS.into())),
        }
        if process::liveness(tray) == Alive::Gone {
            return Wake::TrayGone;
        }
    }
}

/// A guard's stop event: manual reset, so a set made before the guard opens it still stops it. Closed on drop.
///
/// The default security is enough for the guard, which runs with Explorer's Medium token: a Medium guard opened an
/// event an elevated test made (`docs/research.md`, "Recovery guard: stop event, Explorer parent and exe modes").
/// Change it to a DACL for the user's SID when a guard logs that it cannot open its stop event.
#[derive(Debug)]
pub struct StopEvent(HANDLE);

// SAFETY: an event handle is a kernel handle that any thread of this process may use or close.
unsafe impl Send for StopEvent {}
// SAFETY: every method takes `&self` and only passes the handle to thread-safe kernel calls.
unsafe impl Sync for StopEvent {}

impl StopEvent {
    /// Creates `name`, not set, with the default security. `None`: an event with that name exists already, so it is
    /// not this caller's.
    pub fn create(name: &str) -> Result<Option<Self>, WinError> {
        let name = HSTRING::from(name);
        // SAFETY: the last error is cleared first, so the check below reads what this call set; `name` lives for the
        // call.
        let handle = unsafe {
            SetLastError(ERROR_SUCCESS);
            CreateEventExW(None, &name, CREATE_EVENT_MANUAL_RESET, EVENT_ALL_ACCESS.0)
        }
        .map_err(|e| core_error("CreateEventExW", &e))?;
        let event = Self(handle);
        // SAFETY: plain call, right after the create.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Ok(None);
        }
        Ok(Some(event))
    }

    /// Opens `name` with `SYNCHRONIZE` only: the guard waits on it and never sets it.
    pub fn open(name: &str) -> Result<Self, WinError> {
        let name = HSTRING::from(name);
        // SAFETY: `name` lives for the call; the handle is owned from here on.
        let handle = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &name) }
            .map_err(|e| core_error("OpenEventW", &e))?;
        Ok(Self(handle))
    }

    pub fn set(&self) -> Result<(), WinError> {
        // SAFETY: the handle is open; a handle from `open` lacks the right, which the call reports.
        unsafe { SetEvent(self.0) }.map_err(|e| core_error("SetEvent", &e))
    }

    pub fn is_set(&self) -> Result<bool, WinError> {
        self.wait(0)
    }

    /// `true`: set within `timeout_ms`.
    pub fn wait(&self, timeout_ms: u32) -> Result<bool, WinError> {
        // SAFETY: the handle is open and has SYNCHRONIZE.
        let waited = unsafe { WaitForSingleObject(self.0, timeout_ms) };
        if waited == WAIT_OBJECT_0 {
            Ok(true)
        } else if waited == WAIT_TIMEOUT {
            Ok(false)
        } else {
            Err(thread_error("WaitForSingleObject"))
        }
    }
}

impl Drop for StopEvent {
    fn drop(&mut self) {
        // SAFETY: the handle was opened for this value and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// One guard process the tray started, with its stop event.
#[derive(Debug)]
struct Guard {
    process: ProcessHandle,
    event: StopEvent,
}

impl Guard {
    /// Ended, or its handle cannot tell. Either way a new guard is started: two guards only restore twice, one after
    /// the other under the journal mutex.
    fn ended(&self) -> bool {
        self.process.wait(0).unwrap_or(true)
    }

    /// Set, or its state cannot be read; as above.
    fn told_to_stop(&self) -> bool {
        self.event.is_set().unwrap_or(true)
    }

    fn pid(&self) -> u32 {
        self.process.process().pid
    }

    fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        // SAFETY: the handle from CreateProcessW has every right; `code` is a local out value.
        unsafe { GetExitCodeProcess(self.process.raw(), &mut code) }.ok()?;
        Some(code)
    }
}

/// The tray's `GuardControl` (architecture section 5, "Guard"): one guard process at a time, started outside the
/// tray's process tree, each with its own stop event `Local\Wakeshot.GuardStop.<tray pid>.<n>`.
///
/// Callers may rely on: `ensure` starts a guard when none runs or the current one's event is set (it is leaving);
/// `stop` sets the current guard's event and nothing else; a drop stops no guard, so a tray that ends with a journal
/// left is still guarded. `Send`, so the tray may build it on one thread and use it on the IO thread.
pub struct TrayGuard {
    exe: PathBuf,
    tray: ProcessRef,
    /// This tray's build, for the guard's line.
    flavor: Flavor,
    log: Arc<dyn Log>,
    /// The `<n>` of the last stop event made.
    made: u64,
    current: Option<Guard>,
    /// Guards told to stop that still run. Each keeps its event open, so a guard that has not opened it yet still
    /// can, and leaves rather than wait for the tray to end.
    leaving: Vec<Guard>,
    /// Arguments before `--guard`; only the tests' child role has any.
    lead: Vec<OsString>,
}

impl TrayGuard {
    /// `exe`: the tray exe (`std::env::current_exe()` in the tray; the harness passes the built one). `tray`: the
    /// process each guard waits on, this process in the tray.
    pub fn new(exe: PathBuf, tray: ProcessRef, log: Arc<dyn Log>) -> Self {
        Self {
            exe,
            tray,
            flavor: Flavor::detect().clone(),
            log,
            made: 0,
            current: None,
            leaving: Vec::new(),
            lead: Vec::new(),
        }
    }

    /// A guard runs and is not told to stop.
    pub fn running(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|guard| !guard.ended() && !guard.told_to_stop())
    }

    /// The pid of the guard started last, for the harness and the log.
    pub fn guard_pid(&self) -> Option<u32> {
        self.current.as_ref().map(Guard::pid)
    }

    fn note(&self, level: Level, text: &str) {
        self.log.line(level, AREA, text);
    }

    fn args(&self, stop_event: String) -> GuardArgs {
        GuardArgs {
            tray: self.tray,
            stop_event,
            // Read here, not once in `new`: a test harness sets its data folder just before it asks for a guard. A
            // folder that does not read leaves the guard to find it by the build.
            dir: DataDir::for_flavor(&self.flavor).ok(),
            build: GuardBuild::Named(self.flavor.clone()),
        }
    }

    fn start(&mut self) -> Result<Guard, WinError> {
        let (event, name) = self.new_event()?;
        let args = self.args(name);
        let mut line = self.lead.clone();
        line.extend(args.command());
        let spawned = process::spawn_outside_tree(&self.exe, &line)?;
        let guard = Guard {
            process: spawned.handle,
            event,
        };
        let text = format!(
            "guard pid {} started for tray pid {}, stop event {}",
            guard.pid(),
            self.tray.pid,
            args.stop_event
        );
        self.note(Level::Info, &text);
        if !spawned.outside_tree {
            // Logged, because End task on the tray's group then ends both.
            let text = format!(
                "guard pid {} runs as the tray's own child: Explorer is missing, or its open or the start under it \
                 failed",
                guard.pid()
            );
            self.note(Level::Warn, &text);
        }
        Ok(guard)
    }

    fn new_event(&mut self) -> Result<(StopEvent, String), WinError> {
        // A taken name means a reused pid whose older tray's guard still holds its event: the next `n` is free.
        for _ in 0..NAME_TRIES {
            self.made += 1;
            let name = format!("{STOP_EVENT_PREFIX}{}.{}", self.tray.pid, self.made);
            if let Some(event) = StopEvent::create(&name)? {
                return Ok((event, name));
            }
        }
        Err(WinError {
            call: "CreateEventExW",
            code: ERROR_ALREADY_EXISTS.0,
        })
    }
}

impl GuardControl for TrayGuard {
    fn ensure(&mut self) -> Result<bool, WinError> {
        self.leaving.retain(|guard| !guard.ended());
        if self.running() {
            return Ok(false);
        }
        let new = self.start()?;
        if let Some(old) = self.current.replace(new) {
            if !old.ended() {
                self.leaving.push(old);
            } else if !old.told_to_stop() {
                // Task Manager's End task, or a crash.
                let code = old
                    .exit_code()
                    .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
                let text = format!(
                    "guard pid {} ended without being told to stop (exit code {code}); a new one took over",
                    old.pid()
                );
                self.note(Level::Warn, &text);
            }
        }
        Ok(true)
    }

    fn stop(&mut self) -> Result<(), WinError> {
        self.leaving.retain(|guard| !guard.ended());
        let Some(guard) = &self.current else {
            return Ok(());
        };
        if guard.event.is_set() == Ok(true) {
            return Ok(());
        }
        guard.event.set()?;
        let text = format!("guard pid {} told to stop", guard.pid());
        self.note(Level::Info, &text);
        Ok(())
    }
}

/// How a retry loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovered {
    /// No journal, or one with no known entry: nothing to restore.
    Nothing,
    /// The journal's entries are restored and the clean-up ran.
    Restored,
    /// The journal names another owner: not this guard's tray, or a tray that took it over during the tries.
    OtherOwner(JournalOwner),
    /// Restore mode: the journal's owner runs, so it is a tray of this sign-in and restores itself.
    OwnerAlive(JournalOwner),
    /// The journal does not parse. Restore mode moved it to `journal.json.corrupt` (`set_aside`). The guard leaves
    /// it: its owner cannot be read. The GitHub build's RunOnce value, still set, brings restore mode at the next
    /// sign-in; the Store build has none, so its next tray start does it (the startup task, or when the user opens
    /// Wakeshot).
    Corrupt { set_aside: bool },
    /// Every try failed for 2 minutes; then the give-up step.
    GaveUp(GiveUp),
}

/// What the give-up step did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GiveUp {
    /// The tray was started, to keep trying and warn.
    TrayStarted(TrayStarted),
    /// The tray start failed.
    StartFailed(WinError),
    /// The Store build's package is removed: no tray was started, since it would run a removed package. The journal
    /// stays in the profile for a reinstall.
    PackageGone,
}

impl Recovered {
    /// 0, or [`EXIT_FAILED`] when the mode gave up.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::GaveUp(_) => EXIT_FAILED,
            _ => 0,
        }
    }
}

/// How the guard ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardEnd {
    /// The stop event was set.
    Stopped,
    /// The tray is gone; what the retry loop did then.
    TrayGone(Recovered),
}

impl GuardEnd {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Stopped => 0,
            Self::TrayGone(recovered) => recovered.exit_code(),
        }
    }
}

/// How restore mode ended: the ends of the same retry loop the guard runs.
pub type RestoreModeEnd = Recovered;

/// What both modes run on: the real parts in the tray exe's mode files, fakes in the tests.
pub struct RecoveryDeps<'a, P, N> {
    pub plans: P,
    /// `FileNet::restore_only` in both modes: its clean-up clears the RunOnce value and never sets it.
    pub net: N,
    pub names: &'a Names,
    pub log: &'a dyn Log,
    /// Restore mode's owner check. The guard needs none: its wait already says the tray is gone.
    pub liveness: &'a dyn Liveness,
    pub os: &'a dyn RecoveryOs,
}

impl<P, N> RecoveryDeps<'_, P, N> {
    fn note(&self, level: Level, text: &str) {
        self.log.line(level, AREA, text);
    }
}

/// Guard mode (architecture section 5, "Guard"): waits on the tray and its stop event. When the tray is gone and the
/// journal names it as owner, restores, with the retries of restore step 7 and then the give-up step.
pub fn run_guard<P: PlanIo, N: SafetyNet>(
    args: &GuardArgs,
    deps: &mut RecoveryDeps<'_, P, N>,
) -> GuardEnd {
    let tray = args.tray;
    let text = format!(
        "guard started for tray pid {} (start {}), stop event {}, build {}",
        tray.pid,
        tray.start,
        args.stop_event,
        args.build.text()
    );
    deps.note(Level::Info, &text);
    if let GuardBuild::Unknown(build) = &args.build {
        let text = format!(
            "the build {build:?} on the command line is not one this version knows: the guard restores as always, \
             but clears no RunOnce value and starts no tray"
        );
        deps.note(Level::Error, &text);
    }
    let end = match deps.os.wait_for_tray(args, deps.log) {
        Wake::Stopped => GuardEnd::Stopped,
        Wake::TrayGone => {
            let text = format!("tray pid {} is gone; looking at the journal", tray.pid);
            deps.note(Level::Info, &text);
            GuardEnd::TrayGone(retry(deps, Wanted::Tray(tray)))
        }
    };
    let (level, what) = match end {
        GuardEnd::Stopped => (Level::Info, "stopped".to_owned()),
        GuardEnd::TrayGone(recovered) => (level_of(recovered), describe(recovered)),
    };
    let text = format!("guard for tray pid {}: {what}", tray.pid);
    deps.note(level, &text);
    end
}

/// Restore mode (architecture section 5, "Logon restore"): at sign-in, restores a journal whose owner is gone, with
/// the retries of restore step 7 and then the give-up step. It never sets the RunOnce value: Windows deleted it
/// before it ran this command, and only the clean-up of a restore touches the key.
pub fn run_restore_mode<P: PlanIo, N: SafetyNet>(
    deps: &mut RecoveryDeps<'_, P, N>,
) -> RestoreModeEnd {
    deps.note(Level::Info, "restore mode started");
    let end = retry(deps, Wanted::DeadOwner);
    let text = format!("restore mode: {}", describe(end));
    deps.note(level_of(end), &text);
    end
}

/// The give-up step, the one place both modes end a restore that keeps failing: start the tray, which retries on each
/// safety tick and shows the warning. The Store build first checks that its package is still installed: after a
/// removal it starts nothing, logs one line, leaves the journal and ends, as Store policy 10.2.7 wants of a process
/// that outlives its package (architecture section 5, "Guard").
///
/// A start that fails, or through Explorer opens nothing, leaves the journal as it is too, and the mode ends: the next
/// tray start restores it. Stronger, not built: watch for the tray's window and go on retrying without it; change to
/// that when a log shows a give-up with no tray start after it.
pub fn give_up(os: &dyn RecoveryOs, log: &dyn Log) -> GiveUp {
    if package_gone(os, log) {
        let text = format!(
            "restore still fails after {} s, and Wakeshot's package is no longer installed: no tray started; \
             journal.json stays for a reinstall to restore",
            RETRY_FOR_MS / 1000
        );
        log.line(Level::Error, AREA, &text);
        return GiveUp::PackageGone;
    }
    match os.start_tray() {
        Ok(tray) => {
            let text = format!(
                "restore still fails after {} s: {} to keep trying and warn",
                RETRY_FOR_MS / 1000,
                started_text(tray)
            );
            log.line(Level::Warn, AREA, &text);
            GiveUp::TrayStarted(tray)
        }
        Err(e) => {
            let text = format!(
                "restore still fails after {} s, and the tray did not start ({}): the values stay as they are until \
                 Wakeshot next starts",
                RETRY_FOR_MS / 1000,
                error_text(e)
            );
            log.line(Level::Error, AREA, &text);
            GiveUp::StartFailed(e)
        }
    }
}

fn started_text(tray: TrayStarted) -> String {
    match tray {
        TrayStarted::Exe {
            pid,
            outside_tree: true,
        } => format!("started the tray (pid {pid})"),
        TrayStarted::Exe {
            pid,
            outside_tree: false,
        } => format!("started the tray (pid {pid}) as this process's own child"),
        TrayStarted::App(Started::ByExplorer) => {
            "asked Explorer to open Wakeshot's package".to_owned()
        }
        TrayStarted::App(Started::Plain { pid, explorer }) => {
            let why = explorer.map_or_else(String::new, |e| format!(", {}", error_text(e)));
            format!("asked Explorer (explorer.exe pid {pid}{why}) to open Wakeshot's package")
        }
    }
}

/// `true` only when two reads [`PACKAGE_RECHECK_MS`] apart both say the package is not installed. The GitHub build
/// has no package to lose. A read that fails counts as installed: then the tray start is tried as always, and Explorer
/// finds no app of a removed package.
fn package_gone(os: &dyn RecoveryOs, log: &dyn Log) -> bool {
    let gone = || match os.package_installed() {
        None | Some(Ok(true)) => false,
        Some(Ok(false)) => true,
        Some(Err(e)) => {
            let text = format!(
                "the package check failed ({}); the tray start is tried as usual",
                error_text(e)
            );
            log.line(Level::Warn, AREA, &text);
            false
        }
    };
    if !gone() {
        return false;
    }
    os.sleep_ms(PACKAGE_RECHECK_MS);
    gone()
}

/// The log of both modes: `logs\wakeshot.log` in the data folder, or none when it cannot be opened, since a mode
/// that cannot log must still restore.
pub fn open_log(dir: &DataDir, proc: Proc) -> Arc<dyn Log> {
    match LogWriter::open(&dir.logs(), proc) {
        Ok(writer) => Arc::new(writer),
        Err(_) => Arc::new(NoLog),
    }
}

struct NoLog;

impl Log for NoLog {
    fn line(&self, _: Level, _: &'static str, _: &str) {}
}

/// Whose journal a retry loop restores.
#[derive(Clone, Copy)]
enum Wanted {
    /// The guard's: the journal must name this tray, which is known to be gone.
    Tray(ProcessRef),
    /// Restore mode's: the owner the first read names, while it is gone.
    DeadOwner,
}

/// Why one try failed; the loop tries again.
#[derive(Clone, Copy)]
enum TryFailed {
    Restore(Failure),
    /// Unknown never starts a restore (architecture section 5, "Liveness").
    OwnerUnknown(JournalOwner),
}

/// Restore step 7: a try at once, then one every 10 s while 2 minutes are not over, then the give-up step. Each try
/// reloads the journal and goes on only while its owner is the one the loop started for.
fn retry<P: PlanIo, N: SafetyNet>(deps: &mut RecoveryDeps<'_, P, N>, wanted: Wanted) -> Recovered {
    let deadline = deps.os.now_ms().saturating_add(RETRY_FOR_MS);
    let mut owner = None;
    let mut tries = 0u32;
    loop {
        tries = tries.saturating_add(1);
        let failed = match try_once(deps, wanted, &mut owner) {
            Ok(end) => return end,
            Err(failed) => failed,
        };
        let why = match failed {
            TryFailed::Restore(f) => {
                format!("the restore failed: {} failed with {}", f.call, f.code)
            }
            TryFailed::OwnerUnknown(o) => format!(
                "the journal owner's state (pid {} start {}) is unknown",
                o.pid, o.proc_start.0
            ),
        };
        if deps.os.now_ms().saturating_add(RETRY_EVERY_MS) > deadline {
            let text = format!("try {tries} failed, the last: {why}");
            deps.note(Level::Warn, &text);
            return Recovered::GaveUp(give_up(deps.os, deps.log));
        }
        let text = format!(
            "try {tries} failed: {why}; next try in {} s",
            RETRY_EVERY_MS / 1000
        );
        deps.note(Level::Warn, &text);
        deps.os.sleep_ms(RETRY_EVERY_MS);
    }
}

/// One try. `owner`: the owner the loop started for, set by the first read that names one.
fn try_once<P: PlanIo, N: SafetyNet>(
    deps: &mut RecoveryDeps<'_, P, N>,
    wanted: Wanted,
    owner: &mut Option<JournalOwner>,
) -> Result<Recovered, TryFailed> {
    // A look without the lock, to learn the owner: every write of the journal is atomic, so the file read is whole.
    // The routine reads it again under the lock and checks the owner once more.
    let file = match deps.net.load_journal() {
        JournalRead::Missing => return Ok(Recovered::Nothing),
        JournalRead::Failed(f) => return Err(TryFailed::Restore(f)),
        JournalRead::Corrupt => {
            return match wanted {
                Wanted::Tray(_) => Ok(Recovered::Corrupt { set_aside: false }),
                // Windows already deleted the RunOnce value, so no later sign-in would set it aside.
                Wanted::DeadOwner => restore(deps, None),
            };
        }
        JournalRead::Read(file) => file,
    };
    let found = file.owner;
    if let Wanted::Tray(tray) = wanted
        && (found.pid, found.proc_start) != (tray.pid, tray.start)
    {
        return Ok(Recovered::OtherOwner(found));
    }
    if owner.is_some_and(|first| first != found) {
        return Ok(Recovered::OtherOwner(found));
    }
    *owner = Some(found);
    if let Wanted::DeadOwner = wanted {
        let process = ProcessRef {
            pid: found.pid,
            start: found.proc_start,
        };
        match deps.liveness.check(process) {
            Alive::Yes => return Ok(Recovered::OwnerAlive(found)),
            Alive::Unknown => return Err(TryFailed::OwnerUnknown(found)),
            Alive::Gone => {}
        }
    }
    restore(deps, Some(found))
}

fn restore<P: PlanIo, N: SafetyNet>(
    deps: &mut RecoveryDeps<'_, P, N>,
    expect_owner: Option<JournalOwner>,
) -> Result<Recovered, TryFailed> {
    let done = restore_locked(
        &mut deps.plans,
        &mut deps.net,
        None,
        expect_owner,
        deps.names,
        deps.log,
    );
    match (done.found, done.result) {
        (Found::OtherOwner(other), _) => Ok(Recovered::OtherOwner(other)),
        (_, Err(f)) => Err(TryFailed::Restore(f)),
        (Found::Nothing, Ok(())) => Ok(Recovered::Nothing),
        (Found::Entries, Ok(())) => Ok(Recovered::Restored),
        (Found::SetAside, Ok(())) => Ok(Recovered::Corrupt { set_aside: true }),
    }
}

fn describe(recovered: Recovered) -> String {
    match recovered {
        Recovered::Nothing => "no journal, nothing to restore".to_owned(),
        Recovered::Restored => "restored the journal's entries".to_owned(),
        Recovered::OtherOwner(o) => format!(
            "the journal belongs to another tray (pid {} start {}), left alone",
            o.pid, o.proc_start.0
        ),
        Recovered::OwnerAlive(o) => format!(
            "the journal's owner (pid {} start {}) runs and restores it itself",
            o.pid, o.proc_start.0
        ),
        Recovered::Corrupt { set_aside: true } => {
            "the journal did not parse and was moved to journal.json.corrupt".to_owned()
        }
        Recovered::Corrupt { set_aside: false } => {
            "the journal does not parse; left for the next sign-in or tray start".to_owned()
        }
        Recovered::GaveUp(GiveUp::TrayStarted(tray)) => format!(
            "gave up after {} s and {}",
            RETRY_FOR_MS / 1000,
            started_text(tray)
        ),
        Recovered::GaveUp(GiveUp::StartFailed(e)) => format!(
            "gave up after {} s; the tray did not start ({})",
            RETRY_FOR_MS / 1000,
            error_text(e)
        ),
        Recovered::GaveUp(GiveUp::PackageGone) => format!(
            "gave up after {} s; the package is removed, so no tray was started",
            RETRY_FOR_MS / 1000
        ),
    }
}

fn level_of(recovered: Recovered) -> Level {
    match recovered {
        Recovered::GaveUp(GiveUp::TrayStarted(_)) | Recovered::Corrupt { .. } => Level::Warn,
        Recovered::GaveUp(GiveUp::StartFailed(_) | GiveUp::PackageGone) => Level::Error,
        _ => Level::Info,
    }
}

fn error_text(e: WinError) -> String {
    format!("{} failed with {}", e.call, e.code)
}

/// The Win32 code when the HRESULT wraps one, as `store` and `log` report codes.
fn core_error(call: &'static str, e: &windows::core::Error) -> WinError {
    let hresult = e.code().0 as u32;
    let code = match hresult & 0xFFFF_0000 == 0x8007_0000 {
        true => hresult & 0xFFFF,
        false => hresult,
    };
    WinError { call, code }
}

fn thread_error(call: &'static str) -> WinError {
    core_error(call, &windows::core::Error::from_thread())
}

/// A std error without an OS code gets `u32::MAX`, which no Win32 error uses.
fn io_error(call: &'static str, e: &std::io::Error) -> WinError {
    WinError {
        call,
        code: e.raw_os_error().map_or(u32::MAX, |code| code as u32),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::os::windows::ffi::OsStringExt;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use std::thread;

    use wakeshot_core::files::{JournalFile, JournalFileEntry, JournalKey};
    use wakeshot_core::ownership::fake::{Action, Call, FakeGuard, FakeJournal, FakePlans, SetBy};
    use wakeshot_core::ownership::journal::JournalParts;
    use wakeshot_core::ownership::restore::Restored;
    use wakeshot_core::settings::{Guid, Journal, JournalEntry, OwnedKey, PlanValues, SettingKey};
    use windows::Win32::System::Threading::TerminateProcess;

    use super::*;
    use crate::log::MemoryLog;
    use crate::power::journal::{FileNet, GuardCall, RUN_ONCE_NAME, RecordingGuard};
    use crate::process::FakeLiveness;
    use crate::store::{AutoStart, ScratchKey, StartKey};

    use SettingKey::{LidAc, LidDc, SleepDc};

    /// Balanced, the active plan at the start.
    const P1: Guid = Guid(0x381b4222_f694_41f0_9685_ff5bb260df2e);
    /// High performance, inactive at the start.
    const P2: Guid = Guid(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
    const KEYS: [SettingKey; 3] = [LidAc, LidDc, SleepDc];
    const TRAY: JournalOwner = JournalOwner {
        pid: 9120,
        proc_start: FileTime(5),
        session: 1,
    };
    const NEW_TRAY: JournalOwner = JournalOwner {
        pid: 4242,
        proc_start: FileTime(7),
        session: 1,
    };
    /// The code a scripted failure returns.
    const FAILED: u32 = 31;
    const STARTED: TrayStarted = TrayStarted::Exe {
        pid: 4321,
        outside_tree: true,
    };
    /// The Store package's full name, as a Store tray's guard line carries it.
    const STORE_FULL: &str = "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0";
    /// A full name whose family no PC has.
    const GONE_FULL: &str = "Wakeshot.NoSuchPackage_1.0.0.0_x64__0000000000000";

    fn user_values(plan: Guid) -> PlanValues {
        PlanValues {
            active: plan,
            lid_ac: 1,
            lid_dc: 1,
            sleep_ac: 10_800,
            sleep_dc: 600,
            saver_threshold_dc: 20,
        }
    }

    fn original(key: SettingKey) -> u32 {
        if key == SleepDc { 600 } else { 1 }
    }

    fn entry(plan: Guid, key: SettingKey, restored: bool) -> JournalEntry {
        JournalEntry {
            plan,
            key,
            original: original(key),
            written: 0,
            restored,
        }
    }

    /// How an entry's value stands when the run starts.
    #[derive(Clone, Copy)]
    enum Live {
        /// Our value, stored and (on the active plan) in force: an apply finished.
        Ours,
        /// `original` stored again, ours still in force: a restore stopped or failed before `set_active`.
        Unapplied,
    }

    type Rows = Vec<(JournalEntry, Live)>;

    fn all_ours() -> Rows {
        [
            entry(P1, LidAc, false),
            entry(P1, LidDc, false),
            entry(P1, SleepDc, false),
            entry(P2, LidDc, false),
            entry(P2, SleepDc, false),
        ]
        .map(|e| (e, Live::Ours))
        .into()
    }

    /// As earlier failed runs leave them.
    fn mixed() -> Rows {
        vec![
            (entry(P1, LidAc, true), Live::Unapplied),
            (entry(P1, LidDc, true), Live::Ours),
            (entry(P1, SleepDc, false), Live::Ours),
            (entry(P2, LidDc, false), Live::Ours),
            (entry(P2, SleepDc, true), Live::Unapplied),
        ]
    }

    /// An entry a newer version wrote, with a key this version does not know: it stays in the file untouched.
    fn sleep_ac() -> JournalFileEntry {
        JournalFileEntry {
            plan: P1,
            key: JournalKey::Other("hibernateAc".into()),
            original: 10_800,
            written: 0,
            restored: false,
        }
    }

    fn file(
        owner: JournalOwner,
        entries: Vec<JournalEntry>,
        other: Vec<JournalFileEntry>,
    ) -> JournalFile {
        JournalParts {
            known: Journal { owner, entries },
            other,
        }
        .merge()
    }

    /// Two plans with user values, P1 active, and what an apply by `owner` left: the values in `rows` and a journal
    /// with their entries and `other`; the RunOnce value and the guard as given.
    fn world(
        owner: JournalOwner,
        rows: &[(JournalEntry, Live)],
        other: Vec<JournalFileEntry>,
        run_once: bool,
        guard: FakeGuard,
    ) -> FakePlans {
        let fake = FakePlans::new(user_values(P1));
        fake.add_plan(user_values(P2));
        let mut s = fake.state();
        for &(e, live) in rows {
            let active = e.plan == s.active;
            match live {
                Live::Ours => {
                    s.set_stored(e.plan, e.key, e.written, SetBy::Override);
                    if active {
                        s.set_in_force(e.plan, e.key, e.written, SetBy::Override);
                    }
                }
                Live::Unapplied => {
                    s.set_stored(e.plan, e.key, e.original, SetBy::Restore);
                    if active {
                        s.set_in_force(e.plan, e.key, e.written, SetBy::Override);
                    }
                }
            }
        }
        s.journal = FakeJournal::File(file(owner, rows.iter().map(|r| r.0).collect(), other));
        s.run_once = run_once;
        s.guard = guard;
        drop(s);
        fake
    }

    /// What a tray that died during a hold leaves for its guard: its RunOnce value, and this guard running.
    fn guard_world(
        owner: JournalOwner,
        rows: &[(JournalEntry, Live)],
        other: Vec<JournalFileEntry>,
    ) -> FakePlans {
        world(owner, rows, other, true, FakeGuard::Running)
    }

    /// What restore mode finds at sign-in: Windows deleted the RunOnce value before it ran, and no guard runs.
    fn sign_in_world(
        owner: JournalOwner,
        rows: &[(JournalEntry, Live)],
        other: Vec<JournalFileEntry>,
    ) -> FakePlans {
        world(owner, rows, other, false, FakeGuard::None)
    }

    fn tray_of(owner: JournalOwner) -> ProcessRef {
        ProcessRef {
            pid: owner.pid,
            start: owner.proc_start,
        }
    }

    fn github() -> GuardBuild {
        GuardBuild::Named(Flavor::Github)
    }

    /// The Store build, as its tray's line names it.
    fn store(full_name: &str) -> GuardBuild {
        let build = GuardBuild::parse(&format!("store:{full_name}"));
        assert!(
            matches!(&build, GuardBuild::Named(flavor) if flavor.is_store()),
            "{build:?}"
        );
        build
    }

    fn guard_args(tray: ProcessRef) -> GuardArgs {
        GuardArgs {
            tray,
            stop_event: format!("{STOP_EVENT_PREFIX}{}.1", tray.pid),
            dir: None,
            build: github(),
        }
    }

    fn guard_args_of(tray: ProcessRef, build: GuardBuild) -> GuardArgs {
        GuardArgs {
            build,
            ..guard_args(tray)
        }
    }

    /// A stop event name no `TrayGuard` of this test exe makes.
    fn test_event_name() -> String {
        static N: AtomicU64 = AtomicU64::new(1_000_000);
        let n = N.fetch_add(1, Ordering::Relaxed);
        format!("{STOP_EVENT_PREFIX}{}.{n}", std::process::id())
    }

    fn calls(fake: &FakePlans) -> Vec<Call> {
        fake.state().calls.clone()
    }

    fn count(calls: &[Call], call: &Call) -> usize {
        calls.iter().filter(|c| *c == call).count()
    }

    /// What every stop and failure keeps: each value we still hold has a known entry, and while one exists the
    /// RunOnce value is set and the guard runs.
    fn assert_reachable(fake: &FakePlans, case: &str) {
        let s = fake.state();
        assert_eq!(s.held_without_entry(), Vec::<OwnedKey>::new(), "{case}");
        if !s.known_entries().is_empty() {
            assert!(s.run_once, "{case}: a known entry without RunOnce");
            assert_eq!(s.guard, FakeGuard::Running, "{case}");
        }
    }

    /// Restore mode's form of the same: Windows deleted the RunOnce value before it ran, so only the journal keeps the
    /// values reachable, and restore mode never sets the value again.
    fn assert_reachable_at_sign_in(fake: &FakePlans, case: &str) {
        let s = fake.state();
        assert_eq!(s.held_without_entry(), Vec::<OwnedKey>::new(), "{case}");
        assert!(!s.run_once, "{case}: restore mode set RunOnce");
        assert!(!s.calls.contains(&Call::SetRunOnce), "{case}");
    }

    /// The user's values are back on every plan, stored and in force, and no known entry is left.
    fn assert_values_back(fake: &FakePlans, case: &str) {
        let s = fake.state();
        for &plan in s.plans.keys() {
            for key in KEYS {
                assert_eq!(
                    s.stored(plan, key),
                    Some(original(key)),
                    "{case}: {plan:?} {key:?}"
                );
                if plan == s.active {
                    let in_force = s.in_force(plan, key);
                    assert_eq!(in_force, Some(original(key)), "{case}: {key:?} in force");
                }
            }
        }
        assert_eq!(s.held(), Vec::<OwnedKey>::new(), "{case}");
        let left = s.known_entries();
        assert!(left.is_empty(), "{case}: {left:?}");
    }

    /// As `assert_values_back`, and the safety net is released: no file, no RunOnce value, the guard told to stop.
    fn assert_restored(fake: &FakePlans) {
        assert_values_back(fake, "restored");
        let s = fake.state();
        assert_eq!(s.journal, FakeJournal::Missing);
        assert!(!s.run_once);
        assert_eq!(s.guard, FakeGuard::Stopping);
    }

    /// The tests' `RecoveryOs`: a scripted or the real wait, a clock that moves only when slept on, scripted package
    /// reads, a tray start that only counts.
    #[derive(Default)]
    struct TestOs {
        /// `None`: the real wait.
        wake: Option<Wake>,
        now: AtomicU64,
        sleeps: AtomicU32,
        starts: AtomicU32,
        start_error: Option<WinError>,
        /// The package reads' answers, in order; once they run out, `None`: the GitHub build.
        package: Mutex<VecDeque<Option<Result<bool, WinError>>>>,
        package_reads: AtomicU32,
        /// Runs after each sleep with the number of sleeps so far: a change between two tries.
        on_sleep: Option<Box<dyn Fn(u32) + Send + Sync>>,
    }

    impl TestOs {
        fn waking(wake: Wake) -> Self {
            Self {
                wake: Some(wake),
                ..Self::default()
            }
        }

        fn sleeps(&self) -> u32 {
            self.sleeps.load(Ordering::Relaxed)
        }

        fn starts(&self) -> u32 {
            self.starts.load(Ordering::Relaxed)
        }

        /// The Store build: its package reads answer `reads`, in order.
        fn store(reads: &[Result<bool, WinError>]) -> Self {
            Self {
                wake: Some(Wake::TrayGone),
                package: Mutex::new(reads.iter().map(|&read| Some(read)).collect()),
                ..Self::default()
            }
        }

        fn package_reads(&self) -> u32 {
            self.package_reads.load(Ordering::Relaxed)
        }
    }

    impl RecoveryOs for TestOs {
        fn wait_for_tray(&self, args: &GuardArgs, log: &dyn Log) -> Wake {
            self.wake.unwrap_or_else(|| wait_for_tray(args, log))
        }

        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::Relaxed)
        }

        fn sleep_ms(&self, ms: u64) {
            self.now.fetch_add(ms, Ordering::Relaxed);
            let n = self.sleeps.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some(change) = &self.on_sleep {
                change(n);
            }
        }

        fn package_installed(&self) -> Option<Result<bool, WinError>> {
            self.package_reads.fetch_add(1, Ordering::Relaxed);
            self.package.lock().unwrap().pop_front().flatten()
        }

        fn start_tray(&self) -> Result<TrayStarted, WinError> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            match self.start_error {
                Some(e) => Err(e),
                None => Ok(STARTED),
            }
        }
    }

    /// `FakePlans` whose `active_plan` fails, logging no call, while `fails` is above zero. Every try of the routine
    /// on a journal with known entries reads the active plan first, so `fails` = n fails the first n tries.
    struct Flaky {
        inner: FakePlans,
        fails: u32,
    }

    impl PlanIo for Flaky {
        fn active_plan(&mut self) -> Result<Guid, Failure> {
            if self.fails > 0 {
                self.fails -= 1;
                return Err(Failure {
                    call: "Flaky::active_plan",
                    code: FAILED,
                });
            }
            self.inner.active_plan()
        }

        fn plans(&mut self) -> Result<Vec<Guid>, Failure> {
            self.inner.plans()
        }

        fn can_write(&mut self, key: SettingKey) -> Result<(), Failure> {
            self.inner.can_write(key)
        }

        fn read(&mut self, plan: Guid, key: SettingKey) -> Result<u32, Failure> {
            self.inner.read(plan, key)
        }

        fn write(&mut self, plan: Guid, key: SettingKey, value: u32) -> Result<(), Failure> {
            self.inner.write(plan, key, value)
        }

        fn set_active(&mut self, plan: Guid) -> Result<(), Failure> {
            self.inner.set_active(plan)
        }

        fn values(&mut self) -> Result<PlanValues, Failure> {
            self.inner.values()
        }
    }

    /// One run of either mode, with its log, liveness answers and `TestOs`.
    struct Run {
        names: Names,
        log: MemoryLog,
        liveness: Arc<FakeLiveness>,
        os: TestOs,
    }

    impl Run {
        fn new(os: TestOs) -> Self {
            Self::with(os, Arc::default())
        }

        fn with(os: TestOs, liveness: Arc<FakeLiveness>) -> Self {
            Self {
                names: Names::test("recovery"),
                log: MemoryLog::default(),
                liveness,
                os,
            }
        }

        fn deps<P, N>(&self, plans: P, net: N) -> RecoveryDeps<'_, P, N> {
            RecoveryDeps {
                plans,
                net,
                names: &self.names,
                log: &self.log,
                liveness: &*self.liveness,
                os: &self.os,
            }
        }

        fn guard(&self, fake: &FakePlans, args: &GuardArgs) -> GuardEnd {
            run_guard(args, &mut self.deps(fake.clone(), fake.clone()))
        }

        fn guard_flaky(&self, fake: &FakePlans, fails: u32, args: &GuardArgs) -> GuardEnd {
            let plans = Flaky {
                inner: fake.clone(),
                fails,
            };
            run_guard(args, &mut self.deps(plans, fake.clone()))
        }

        fn restore_mode(&self, fake: &FakePlans) -> Recovered {
            run_restore_mode(&mut self.deps(fake.clone(), fake.clone()))
        }

        fn restore_mode_flaky(&self, fake: &FakePlans, fails: u32) -> Recovered {
            let plans = Flaky {
                inner: fake.clone(),
                fails,
            };
            run_restore_mode(&mut self.deps(plans, fake.clone()))
        }

        fn has_line(&self, level: Level, part: &str) -> bool {
            let lines = self.log.lines.lock().unwrap();
            lines
                .iter()
                .any(|(l, _, text)| *l == level && text.contains(part))
        }
    }

    /// The next start's restore: the tray's, at startup, for a journal whose owner is gone.
    fn next_start(fake: &FakePlans) -> Restored {
        let names = Names::test("next-start");
        restore_locked(
            &mut fake.clone(),
            &mut fake.clone(),
            None,
            None,
            &names,
            &MemoryLog::default(),
        )
    }

    #[test]
    fn guard_args_parse() {
        let os = |list: &[&str]| -> Vec<OsString> { list.iter().map(OsString::from).collect() };
        let event = r"Local\Wakeshot.GuardStop.9120.3";
        let good = GuardArgs::parse(&os(&["9120", "134381211391959336", event])).unwrap();
        let want = GuardArgs {
            tray: ProcessRef {
                pid: 9120,
                start: FileTime(134_381_211_391_959_336),
            },
            stop_event: event.to_owned(),
            dir: None,
            build: github(),
        };
        assert_eq!(good, want);
        let command = good.command();
        assert_eq!(command[0], "--guard");
        assert_eq!(command[4], "build=github");
        assert_eq!(command.len(), 5);
        assert_eq!(GuardArgs::parse(&command[1..]), Ok(want.clone()));

        // A tray of this version passes its folders; the Store layout has two.
        let root = r"C:\Users\A B\AppData\Local\Packages\Haik.Wakeshot_ys8fx5e73rvh0\LocalState";
        let journal = r"C:\Users\A B\.wakeshot";
        let with =
            GuardArgs::parse(&os(&["9120", "134381211391959336", event, root, journal])).unwrap();
        let split = DataDir::split(PathBuf::from(root), PathBuf::from(journal));
        assert_eq!(
            with,
            GuardArgs {
                dir: Some(split.clone()),
                ..want.clone()
            }
        );
        let command = with.command();
        assert_eq!(command.len(), 7);
        assert_eq!(GuardArgs::parse(&command[1..]), Ok(with.clone()));
        assert_eq!(guard_data_dir(&command[1..]), Ok(split));

        let bad: [&[&str]; 24] = [
            &[],
            // The build part comes last, once, and replaces no other argument.
            &["build=github"],
            &["1", "2", "build=github"],
            &["1", "2", event, "build=github", "x"],
            &["1", "2", event, "build=github", "build=github"],
            &["1", "2", event, root, "build=github"],
            &["1", "2"],
            &["1", "2", event, "x"],
            &["1", "2", event, root],
            &["1", "2", event, "relative", journal],
            &["1", "2", event, root, ""],
            &["1", "2", event, root, journal, "x"],
            &["", "2", event],
            &["+1", "2", event],
            &["-1", "2", event],
            &["0", "2", event],
            &["4294967296", "2", event],
            &["1 ", "2", event],
            &["1", "", event],
            &["1", "2.5", event],
            &["1", "18446744073709551616", event],
            &["1", "2", r"Local\Other.1.1"],
            &["1", "2", STOP_EVENT_PREFIX],
            &["1", "2", r"Global\Wakeshot.GuardStop.1.1"],
        ];
        for args in bad {
            assert!(GuardArgs::parse(&os(args)).is_err(), "{args:?}");
        }
        // Not Unicode: a lone surrogate.
        let odd = OsString::from_wide(&[0x4C, 0xD800]);
        assert!(GuardArgs::parse(&["1".into(), "2".into(), odd]).is_err());
    }

    /// The line of a tray that names its build, with and without folders, and the lines of older trays, which name
    /// none and count as the GitHub build's.
    #[test]
    fn guard_args_carry_the_build() {
        let os = |list: &[&str]| -> Vec<OsString> { list.iter().map(OsString::from).collect() };
        let event = r"Local\Wakeshot.GuardStop.9120.3";
        let root = r"C:\Users\A B\AppData\Local\Packages\Haik.Wakeshot_ys8fx5e73rvh0\LocalState";
        let journal = r"C:\Users\A B\.wakeshot";
        let build = |list: &[&str]| GuardArgs::parse(&os(list)).unwrap().build;
        let store_part = format!("build=store:{STORE_FULL}");
        let store_flavor = Flavor::Store {
            family: package::STORE_FAMILY.to_owned(),
            full_name: STORE_FULL.to_owned(),
        };

        // Older trays.
        assert_eq!(build(&["1", "2", event]), github());
        assert_eq!(build(&["1", "2", event, root, journal]), github());

        assert_eq!(build(&["1", "2", event, "build=github"]), github());
        assert_eq!(
            build(&["1", "2", event, root, journal, "build=github"]),
            github()
        );
        for line in [
            &["1", "2", event, &store_part][..],
            &["1", "2", event, root, journal, &store_part],
        ] {
            let args = GuardArgs::parse(&os(line)).unwrap();
            assert_eq!(args.build, GuardBuild::Named(store_flavor.clone()));
            assert_eq!(args.dir.is_some(), line.len() == 6);
            let command = args.command();
            assert_eq!(command.last().unwrap(), store_part.as_str());
            assert_eq!(GuardArgs::parse(&command[1..]), Ok(args));
        }

        // Folders on the line win; without them they are the named build's, whatever this process's identity is
        // (none, so the GitHub build).
        let dir = |list: &[&str]| guard_data_dir(&os(list)).unwrap();
        let split = DataDir::split(PathBuf::from(root), PathBuf::from(journal));
        for part in ["build=github", &store_part, "build=other"] {
            assert_eq!(dir(&["1", "2", event, root, journal, part]), split);
        }
        let of = |flavor| DataDir::for_flavor(flavor).unwrap();
        assert_eq!(dir(&["1", "2", event]), of(&Flavor::Github));
        assert_eq!(dir(&["1", "2", event, &store_part]), of(&store_flavor));
        if std::env::var_os("WAKESHOT_DATA_DIR").is_none() {
            assert_ne!(of(&store_flavor), of(&Flavor::Github));
        }

        // A line that does not parse, or a build this version does not know with no folders: the own ones, as before.
        let own = DataDir::real().unwrap();
        assert_eq!(dir(&["1", "2"]), own);
        assert_eq!(dir(&["1", "2", event, "build=other"]), own);
    }

    /// A build this version does not know never stops the guard: the line parses, the restore runs, and what depends
    /// on the build does the least.
    #[test]
    fn an_unknown_build_still_guards_and_does_the_least() {
        let event = r"Local\Wakeshot.GuardStop.9120.3";
        let unknown = |text: &str| GuardBuild::Unknown(text.to_owned());
        for (part, want) in [
            ("build=", unknown("")),
            ("build=winget", unknown("winget")),
            ("build=GitHub", unknown("GitHub")),
            ("build=store", unknown("store")),
            ("build=store:", unknown("store:")),
            (
                "build=store:Haik.Wakeshot_ys8fx5e73rvh0",
                unknown("store:Haik.Wakeshot_ys8fx5e73rvh0"),
            ),
        ] {
            let line = ["9120", "5", event, part].map(OsString::from);
            let args = GuardArgs::parse(&line).unwrap();
            assert_eq!(args.build, want);
            // The same text goes out again, so the log and a second parse agree.
            assert_eq!(args.command()[4], part);
        }
        // Not Unicode: still a build part, and an unknown one.
        let odd: Vec<u16> = "build=".encode_utf16().chain([0xD800]).collect();
        let line = [
            "9120".into(),
            "5".into(),
            event.into(),
            OsString::from_wide(&odd),
        ];
        let args = GuardArgs::parse(&line).unwrap();
        assert_eq!(args.build, unknown("\u{FFFD}"));

        assert_eq!(args.build.auto_start(), AutoStart::off());
        let os = Win32Recovery::for_build(args.build.clone());
        assert_eq!(os.package_installed(), None);
        let started = os.start_tray_with(
            |exe| panic!("{} started", exe.display()),
            |_, exe, target| panic!("{} {target:?} started", exe.display()),
        );
        assert_eq!(started.map_err(|e| e.code), Err(ERROR_INVALID_PARAMETER.0));

        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let end = run.guard(&fake, &guard_args_of(tray_of(TRAY), unknown("winget")));
        assert_eq!(end, GuardEnd::TrayGone(Recovered::Restored));
        assert_restored(&fake);
        assert!(run.has_line(Level::Error, r#"the build "winget" on the command line"#));

        // A known build says nothing at Error.
        for build in [github(), store(STORE_FULL)] {
            let fake = guard_world(TRAY, &all_ours(), vec![]);
            let run = Run::new(TestOs::waking(Wake::TrayGone));
            run.guard(&fake, &guard_args_of(tray_of(TRAY), build.clone()));
            assert!(!run.has_line(Level::Error, "build"));
            assert!(run.has_line(Level::Info, &format!(", build {}", build.text())));
        }
    }

    /// The restore's clean-up clears the RunOnce value of the GitHub build only: a Store guard's restore must leave
    /// the one a GitHub leftover needs, and an unknown build's guard leaves it too.
    #[test]
    fn a_store_guards_restore_leaves_run_once_alone() {
        assert_eq!(
            github().auto_start(),
            AutoStart::for_flavor(&Flavor::Github)
        );
        assert!(!github().auto_start().is_off());
        let build = store(STORE_FULL);
        // Before any restore runs: with another answer the one below would clear the real value.
        assert_eq!(build.auto_start(), AutoStart::off());

        // A whole restore in the Store layout, as `guard.rs` wires it.
        let dir = TempDir::new("store-run-once");
        let data = DataDir::split(dir.0.join("LocalState"), dir.0.join(".wakeshot"));
        let journal = data.file(crate::store::DataFile::Journal);
        let entries = vec![entry(P1, LidDc, false), entry(P1, SleepDc, false)];
        let fake = applied(&entries);
        let log = Arc::new(MemoryLog::default());
        let mut net = FileNet::restore_only(data, build.auto_start(), log.clone());
        net.save_journal(&file(TRAY, entries, vec![])).unwrap();
        assert!(journal.exists());
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let args = guard_args_of(tray_of(TRAY), build);
        let end = run_guard(&args, &mut run.deps(fake.clone(), net));
        assert_eq!(end, GuardEnd::TrayGone(Recovered::Restored));
        assert_originals(&fake, "store guard");
        assert!(!journal.exists());
        assert!(!dir.0.join(".wakeshot").exists(), "the folder goes with it");
        assert_eq!(lines_with(&log, RUN_ONCE_NAME), 0);
    }

    /// The tray start of each build, asked of a `Win32Recovery`, with what it would start.
    fn start_of(build: GuardBuild) -> (Result<TrayStarted, WinError>, Vec<String>) {
        let started = Mutex::new(Vec::new());
        let note = |text: String| started.lock().unwrap().push(text);
        let result = Win32Recovery::for_build(build).start_tray_with(
            |exe| {
                note(format!("path {}", exe.display()));
                Err(WinError {
                    call: "CreateProcessW",
                    code: FAILED,
                })
            },
            |flavor, exe, args| {
                note(format!("{} {}", exe.display(), args.display()));
                assert!(flavor.is_store());
                Ok(Started::ByExplorer)
            },
        );
        (result, started.into_inner().unwrap())
    }

    /// The Store build's tray is the package's app, opened by Explorer; by its path it would run without the package
    /// identity. The GitHub build's is this exe.
    #[test]
    fn the_give_up_start_follows_the_build() {
        let explorer = handover::explorer_exe().unwrap();
        let (result, started) = start_of(store(STORE_FULL));
        assert_eq!(result, Ok(TrayStarted::App(Started::ByExplorer)));
        assert_eq!(
            started,
            [format!(
                r"{} shell:AppsFolder\Haik.Wakeshot_ys8fx5e73rvh0!App",
                explorer.display()
            )]
        );
        // A sideloaded test package opens its own app.
        let (_, started) = start_of(store(GONE_FULL));
        assert!(
            started[0].ends_with(r"shell:AppsFolder\Wakeshot.NoSuchPackage_0000000000000!App"),
            "{started:?}"
        );

        let (result, started) = start_of(github());
        assert_eq!(result.map_err(|e| e.code), Err(FAILED));
        assert_eq!(started, [format!("path {}", this_exe().display())]);

        // Restore mode follows this process's identity, which the test process does not have.
        assert_eq!(Win32Recovery::own().build, github());
    }

    /// `TestOs` with the package reads and the tray start of the build the guard's line names.
    struct BuildOs {
        os: TestOs,
        build: Win32Recovery,
        started: Mutex<Vec<String>>,
        start: Result<Started, WinError>,
    }

    impl BuildOs {
        /// As `guard.rs` builds it: from the parsed line.
        fn new(args: &GuardArgs, os: TestOs, start: Result<Started, WinError>) -> Self {
            Self {
                os,
                build: Win32Recovery::for_build(args.build.clone()),
                started: Mutex::default(),
                start,
            }
        }
    }

    impl RecoveryOs for BuildOs {
        fn wait_for_tray(&self, args: &GuardArgs, log: &dyn Log) -> Wake {
            self.os.wait_for_tray(args, log)
        }

        fn now_ms(&self) -> u64 {
            self.os.now_ms()
        }

        fn sleep_ms(&self, ms: u64) {
            self.os.sleep_ms(ms);
        }

        /// The scripted reads, if any; then the real one, for the line's family.
        fn package_installed(&self) -> Option<Result<bool, WinError>> {
            let scripted = self.os.package_installed();
            scripted.or_else(|| self.build.package_installed())
        }

        fn start_tray(&self) -> Result<TrayStarted, WinError> {
            self.build.start_tray_with(
                |exe| panic!("{} started by its path", exe.display()),
                |_, _, target| {
                    let mut started = self.started.lock().unwrap();
                    started.push(target.to_string_lossy().into_owned());
                    self.start
                },
            )
        }
    }

    /// Guard mode from the line on, for the Store build, with every restore failing: the end, the starts it asked for
    /// and its log.
    fn store_give_up(
        fake: &FakePlans,
        full_name: &str,
        reads: &[Result<bool, WinError>],
        start: Result<Started, WinError>,
    ) -> (GuardEnd, BuildOs, MemoryLog) {
        let line = guard_args_of(tray_of(TRAY), store(full_name)).command();
        let args = GuardArgs::parse(&line[1..]).unwrap();
        let os = BuildOs::new(&args, TestOs::store(reads), start);
        let run = Run::new(TestOs::default());
        let plans = Flaky {
            inner: fake.clone(),
            fails: u32::MAX,
        };
        let mut deps = RecoveryDeps {
            plans,
            net: fake.clone(),
            names: &run.names,
            log: &run.log,
            liveness: &*run.liveness,
            os: &os,
        };
        let end = run_guard(&args, &mut deps);
        (end, os, run.log)
    }

    /// What a give-up of any kind leaves: the journal with every entry, never deleted, saved or moved, so the next
    /// tray start restores it.
    fn assert_journal_kept(fake: &FakePlans) {
        assert_reachable(fake, "gave up");
        assert_eq!(fake.state().known_entries().len(), 5);
        let c = calls(fake);
        assert_eq!(count(&c, &Call::LoadJournal), c.len(), "{c:?}");
    }

    /// The line's family is what is asked for, not this process's own identity, which here is none: with both reads
    /// saying gone, no tray starts.
    #[test]
    fn store_guard_reads_its_lines_package_and_starts_no_tray_once_it_is_gone() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let (end, os, log) = store_give_up(&fake, GONE_FULL, &[], Ok(Started::ByExplorer));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::PackageGone))
        );
        assert_eq!(end.exit_code(), EXIT_FAILED);
        assert!(os.started.into_inner().unwrap().is_empty());
        // The 12 pauses of the retry, then the one between the two reads.
        assert_eq!(os.os.sleeps(), 13);
        assert_eq!(os.os.package_reads(), 2);
        assert_eq!(lines_with(&log, "no longer installed: no tray started"), 1);
        assert_journal_kept(&fake);
    }

    /// A Store reset reads 0 for a moment: the second read finds the package, and Explorer is asked for its app. The
    /// journal stays, whatever comes of the start.
    #[test]
    fn store_guard_asks_explorer_for_the_app_once_a_read_finds_the_package() {
        const APP: &str = r"shell:AppsFolder\Haik.Wakeshot_ys8fx5e73rvh0!App";
        let plain = Started::Plain {
            pid: 77,
            explorer: Some(WinError {
                call: "FindWindowSW",
                code: 5,
            }),
        };
        let asked = "asked Explorer to open Wakeshot's package";
        let plainly = "asked Explorer (explorer.exe pid 77, FindWindowSW failed with 5) to open Wakeshot's package";
        for (reads, sleeps, how, says) in [
            (&[Ok(false), Ok(true)][..], 13, Started::ByExplorer, asked),
            (&[Ok(true)], 12, Started::ByExplorer, asked),
            (&[Ok(true)], 12, plain, plainly),
        ] {
            let fake = guard_world(TRAY, &all_ours(), vec![]);
            let (end, os, log) = store_give_up(&fake, STORE_FULL, reads, Ok(how));
            let started = GiveUp::TrayStarted(TrayStarted::App(how));
            assert_eq!(end, GuardEnd::TrayGone(Recovered::GaveUp(started)));
            assert_eq!(end.exit_code(), EXIT_FAILED);
            assert_eq!(os.started.into_inner().unwrap(), [APP]);
            assert_eq!(os.os.sleeps(), sleeps);
            assert_eq!(os.os.package_reads() as usize, reads.len());
            let line = format!("restore still fails after 120 s: {says} to keep trying and warn");
            assert_eq!(lines_with(&log, &line), 1);
            assert_eq!(
                lines_with(&log, &format!("gave up after 120 s and {says}")),
                1
            );
            assert_journal_kept(&fake);
        }

        // Explorer does not answer: no second way is tried, and never the exe's path.
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let timeout = WinError {
            call: "ShellExecute",
            code: 1460,
        };
        let (end, os, log) = store_give_up(&fake, STORE_FULL, &[Ok(true)], Err(timeout));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::StartFailed(timeout)))
        );
        assert_eq!(end.exit_code(), EXIT_FAILED);
        assert_eq!(os.started.into_inner().unwrap(), [APP]);
        assert_eq!(
            lines_with(
                &log,
                "the tray did not start (ShellExecute failed with 1460): the values stay as they are until Wakeshot \
                 next starts"
            ),
            1
        );
        assert_journal_kept(&fake);
    }

    /// Whose package is read: the line's, never this process's own.
    #[test]
    fn the_package_check_follows_the_build() {
        let installed = |build| Win32Recovery::for_build(build).package_installed();
        assert_eq!(installed(github()), None);
        assert_eq!(installed(store(GONE_FULL)), Some(Ok(false)));
        assert!(installed(store(STORE_FULL)).is_some());
        assert_eq!(Win32Recovery::own().package_installed(), None);
    }

    #[test]
    fn guard_exits_on_stop_event() {
        let me = process::current().unwrap();
        let owner = JournalOwner {
            pid: me.pid,
            proc_start: me.start,
            session: 1,
        };
        // A journal this "tray" owns: a guard that took the stop for a tray end would restore it.
        let fake = guard_world(owner, &all_ours(), vec![]);
        let name = test_event_name();
        let event = StopEvent::create(&name).unwrap().expect("a new name");
        let args = GuardArgs {
            tray: me,
            stop_event: name,
            dir: None,
            build: github(),
        };
        let run = Run::new(TestOs::default());
        let setter = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            event.set().unwrap();
            event
        });
        let started = Instant::now();
        assert_eq!(run.guard(&fake, &args), GuardEnd::Stopped);
        let waited = started.elapsed();
        let event = setter.join().unwrap();
        assert!(waited >= Duration::from_millis(150), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        assert!(calls(&fake).is_empty());
        assert!(run.has_line(Level::Info, "stopped"));

        // Manual reset: an event set before the guard opens it stops it too.
        assert_eq!(event.is_set(), Ok(true));
        let run = Run::new(TestOs::default());
        assert_eq!(run.guard(&fake, &args), GuardEnd::Stopped);
        assert!(calls(&fake).is_empty());
        assert_eq!(fake.state().known_entries().len(), 5);
    }

    #[test]
    fn guard_restores_when_tray_dies() {
        let mut kid = Kid::sleeping();
        let tray = kid.process();
        let owner = JournalOwner {
            pid: tray.pid,
            proc_start: tray.start,
            session: 1,
        };
        let fake = guard_world(owner, &all_ours(), vec![]);
        let name = test_event_name();
        let _event = StopEvent::create(&name).unwrap().expect("a new name");
        let args = GuardArgs {
            tray,
            stop_event: name,
            dir: None,
            build: github(),
        };
        let run = Run::new(TestOs::default());
        let ender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            kid.end();
        });
        let end = run.guard(&fake, &args);
        ender.join().unwrap();
        assert_eq!(end, GuardEnd::TrayGone(Recovered::Restored));
        assert_eq!(end.exit_code(), 0);
        assert_restored(&fake);
        assert_eq!((run.os.sleeps(), run.os.starts()), (0, 0));

        // A tray already gone when the guard looks: the same restore, at once.
        let fake = guard_world(owner, &mixed(), vec![sleep_ac()]);
        let run = Run::new(TestOs::default());
        assert_eq!(
            run.guard(&fake, &args),
            GuardEnd::TrayGone(Recovered::Restored)
        );
        assert_values_back(&fake, "already gone");
        assert!(run.has_line(Level::Info, "is not running"));
    }

    #[test]
    fn guard_leaves_journal_of_another_owner() {
        let fake = guard_world(NEW_TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let end = run.guard(&fake, &guard_args(tray_of(TRAY)));
        assert_eq!(end, GuardEnd::TrayGone(Recovered::OtherOwner(NEW_TRAY)));
        assert_eq!(calls(&fake), [Call::LoadJournal]);
        let s = fake.state();
        assert_eq!(s.known_entries().len(), 5);
        assert_eq!(s.held().len(), 5);
        assert!(s.run_once);
        assert_eq!(s.guard, FakeGuard::Running);
        drop(s);
        assert!(run.has_line(Level::Info, "another tray"));
    }

    #[test]
    fn guard_stops_retrying_when_another_tray_takes_over() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let journal = fake.clone();
        let os = TestOs {
            wake: Some(Wake::TrayGone),
            on_sleep: Some(Box::new(move |_| {
                if let FakeJournal::File(file) = &mut journal.state().journal {
                    file.owner = NEW_TRAY;
                }
            })),
            ..TestOs::default()
        };
        let run = Run::new(os);
        let end = run.guard_flaky(&fake, 1, &guard_args(tray_of(TRAY)));
        assert_eq!(end, GuardEnd::TrayGone(Recovered::OtherOwner(NEW_TRAY)));
        assert_eq!((run.os.sleeps(), run.os.starts()), (1, 0));
        assert_eq!(fake.state().known_entries().len(), 5);
    }

    #[test]
    fn guard_retries_then_gives_up_and_starts_tray() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::TrayStarted(STARTED)))
        );
        assert_eq!(end.exit_code(), EXIT_FAILED);
        // A try at 0 s and one every 10 s up to 120 s: 13 tries, 12 pauses, then the tray start.
        assert_eq!(run.os.sleeps(), 12);
        assert_eq!(run.os.now_ms(), RETRY_FOR_MS);
        assert_eq!(run.os.starts(), 1);
        let c = calls(&fake);
        assert_eq!((c.len(), count(&c, &Call::LoadJournal)), (26, 26));
        assert_reachable(&fake, "gave up");
        assert_eq!(fake.state().known_entries().len(), 5);
        assert!(run.has_line(Level::Warn, "try 12 failed"));
        assert!(run.has_line(Level::Warn, "try 13 failed, the last"));
        assert!(run.has_line(Level::Warn, "started the tray (pid 4321)"));
        // The GitHub build: one read, which says there is no package, and no second read or pause for it.
        assert_eq!(run.os.package_reads(), 1);

        // The tray start fails too: the end says so, at Error.
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let error = WinError {
            call: "CreateProcessW",
            code: 2,
        };
        let os = TestOs {
            wake: Some(Wake::TrayGone),
            start_error: Some(error),
            ..TestOs::default()
        };
        let run = Run::new(os);
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::StartFailed(error)))
        );
        assert_eq!(end.exit_code(), EXIT_FAILED);
        assert!(run.has_line(Level::Error, "the tray did not start"));
    }

    /// The Store build after removal: two reads 5 s apart both say the package is gone, so no tray starts, one line
    /// says why, the journal stays, and the guard ends as a give-up.
    #[test]
    fn store_guard_gives_up_without_a_tray_once_the_package_is_gone() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::store(&[Ok(false), Ok(false)]));
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::PackageGone))
        );
        assert_eq!(end.exit_code(), EXIT_FAILED);
        assert_eq!(run.os.starts(), 0);
        assert_eq!(run.os.package_reads(), 2);
        // The 12 pauses of the retry, then the one between the two package reads.
        assert_eq!(run.os.sleeps(), 13);
        assert_eq!(run.os.now_ms(), RETRY_FOR_MS + PACKAGE_RECHECK_MS);
        let s = fake.state();
        assert_eq!(s.known_entries().len(), 5);
        assert!(s.run_once);
        drop(s);
        assert!(run.has_line(Level::Error, "no longer installed: no tray started"));
        assert!(run.has_line(
            Level::Error,
            "the package is removed, so no tray was started"
        ));
        assert!(!run.has_line(Level::Warn, "started the tray"));
    }

    /// The Store build while its package is installed: the give-up starts the tray, as the GitHub build does.
    #[test]
    fn store_guard_starts_the_tray_while_the_package_is_there() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::store(&[Ok(true)]));
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::TrayStarted(STARTED)))
        );
        assert_eq!((run.os.starts(), run.os.package_reads()), (1, 1));
        assert_eq!(run.os.sleeps(), 12);

        // A Store reset reads 0 for a moment while the package stays: the second read finds it, so the tray starts.
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::store(&[Ok(false), Ok(true)]));
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::TrayStarted(STARTED)))
        );
        assert_eq!((run.os.starts(), run.os.package_reads()), (1, 2));
        assert_eq!(run.os.sleeps(), 13);

        // A read that fails counts as installed, and says so.
        let error = WinError {
            call: "GetPackagesByPackageFamily",
            code: 87,
        };
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::store(&[Err(error)]));
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::TrayStarted(STARTED)))
        );
        assert_eq!((run.os.starts(), run.os.package_reads()), (1, 1));
        assert!(run.has_line(
            Level::Warn,
            "the package check failed (GetPackagesByPackageFamily failed with 87)"
        ));
        // A gone first read and a failed second read: the tray starts too.
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::store(&[Ok(false), Err(error)]));
        let end = run.guard_flaky(&fake, u32::MAX, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::GaveUp(GiveUp::TrayStarted(STARTED)))
        );
        assert_eq!((run.os.starts(), run.os.package_reads()), (1, 2));
    }

    #[test]
    fn guard_retry_finishes_a_failed_try() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let end = run.guard_flaky(&fake, 2, &guard_args(tray_of(TRAY)));
        assert_eq!(end, GuardEnd::TrayGone(Recovered::Restored));
        assert_eq!((run.os.sleeps(), run.os.starts()), (2, 0));
        assert_restored(&fake);
    }

    #[test]
    fn guard_leaves_a_corrupt_journal() {
        let fake = guard_world(TRAY, &all_ours(), vec![]);
        fake.state().journal = FakeJournal::Corrupt;
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let end = run.guard(&fake, &guard_args(tray_of(TRAY)));
        assert_eq!(
            end,
            GuardEnd::TrayGone(Recovered::Corrupt { set_aside: false })
        );
        assert_eq!(calls(&fake), [Call::LoadJournal]);
        assert_eq!(fake.state().set_aside, 0);
    }

    #[test]
    fn guard_with_no_journal_does_nothing() {
        let fake = FakePlans::new(user_values(P1));
        let run = Run::new(TestOs::waking(Wake::TrayGone));
        let end = run.guard(&fake, &guard_args(tray_of(TRAY)));
        assert_eq!(end, GuardEnd::TrayGone(Recovered::Nothing));
        assert_eq!(calls(&fake), [Call::LoadJournal]);
        assert!(run.has_line(Level::Info, "no journal"));
    }

    #[test]
    fn restore_mode_missing_journal() {
        let fake = FakePlans::new(user_values(P1));
        let run = Run::new(TestOs::default());
        let end = run.restore_mode(&fake);
        assert_eq!(end, Recovered::Nothing);
        assert_eq!(end.exit_code(), 0);
        assert_eq!(calls(&fake), [Call::LoadJournal]);
        assert!(run.liveness.checked.lock().unwrap().is_empty());
        assert_eq!((run.os.sleeps(), run.os.starts()), (0, 0));
        assert!(run.has_line(Level::Info, "restore mode: no journal"));
    }

    #[test]
    fn restore_mode_live_owner_exits() {
        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::default());
        run.liveness
            .alive
            .lock()
            .unwrap()
            .push((tray_of(TRAY), Alive::Yes));
        assert_eq!(run.restore_mode(&fake), Recovered::OwnerAlive(TRAY));
        assert_eq!(calls(&fake), [Call::LoadJournal]);
        assert_eq!(fake.state().held().len(), 5);
        assert_eq!((run.os.sleeps(), run.os.starts()), (0, 0));
    }

    #[test]
    fn restore_mode_unknown_owner_retries() {
        // Unknown at the first try, Gone from the second.
        let liveness = Arc::new(FakeLiveness::default());
        liveness
            .alive
            .lock()
            .unwrap()
            .push((tray_of(TRAY), Alive::Unknown));
        let changed = liveness.clone();
        let os = TestOs {
            on_sleep: Some(Box::new(move |_| changed.alive.lock().unwrap().clear())),
            ..TestOs::default()
        };
        let run = Run::with(os, liveness);
        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        assert_eq!(run.restore_mode(&fake), Recovered::Restored);
        assert_eq!(run.os.sleeps(), 1);
        // The first try only looked: Unknown starts no restore.
        let c = calls(&fake);
        assert_eq!(
            c[..3],
            [Call::LoadJournal, Call::LoadJournal, Call::LoadJournal]
        );
        assert_eq!(run.liveness.checked.lock().unwrap().len(), 2);
        assert_values_back(&fake, "after Unknown");
        assert!(run.has_line(Level::Warn, "is unknown"));

        // Unknown for the whole 2 minutes: no plan call at all, then the tray starts and keeps trying.
        let liveness = Arc::new(FakeLiveness::default());
        liveness
            .alive
            .lock()
            .unwrap()
            .push((tray_of(TRAY), Alive::Unknown));
        let run = Run::with(TestOs::default(), liveness);
        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        assert_eq!(
            run.restore_mode(&fake),
            Recovered::GaveUp(GiveUp::TrayStarted(STARTED))
        );
        let c = calls(&fake);
        assert_eq!((c.len(), count(&c, &Call::LoadJournal)), (13, 13));
        assert_eq!(fake.state().held().len(), 5);
        assert_eq!(run.os.starts(), 1);
    }

    #[test]
    fn restore_mode_never_writes_run_once() {
        let check = |fake: &FakePlans, case: &str| {
            let s = fake.state();
            assert!(
                !s.calls.contains(&Call::SetRunOnce),
                "{case}: {:?}",
                s.calls
            );
            assert!(!s.run_once, "{case}");
        };

        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        assert_eq!(
            Run::new(TestOs::default()).restore_mode(&fake),
            Recovered::Restored
        );
        check(&fake, "restored");

        let fake = sign_in_world(TRAY, &mixed(), vec![sleep_ac()]);
        assert_eq!(
            Run::new(TestOs::default()).restore_mode(&fake),
            Recovered::Restored
        );
        check(&fake, "restored, an unknown entry kept");
        assert!(fake.state().known_entries().is_empty());

        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::default());
        assert_eq!(run.restore_mode_flaky(&fake, 3), Recovered::Restored);
        check(&fake, "restored after retries");

        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        let run = Run::new(TestOs::default());
        assert_eq!(
            run.restore_mode_flaky(&fake, u32::MAX),
            Recovered::GaveUp(GiveUp::TrayStarted(STARTED))
        );
        check(&fake, "gave up");

        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        let journal = fake.clone();
        let os = TestOs {
            on_sleep: Some(Box::new(move |_| {
                if let FakeJournal::File(file) = &mut journal.state().journal {
                    file.owner = NEW_TRAY;
                }
            })),
            ..TestOs::default()
        };
        let run = Run::new(os);
        assert_eq!(
            run.restore_mode_flaky(&fake, 1),
            Recovered::OtherOwner(NEW_TRAY)
        );
        check(&fake, "taken over");

        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        fake.state().journal = FakeJournal::Corrupt;
        assert_eq!(
            Run::new(TestOs::default()).restore_mode(&fake),
            Recovered::Corrupt { set_aside: true }
        );
        check(&fake, "set aside");
        assert_eq!(fake.state().set_aside, 1);
    }

    #[test]
    fn restore_mode_sets_a_corrupt_journal_aside() {
        let fake = sign_in_world(TRAY, &all_ours(), vec![]);
        fake.state().journal = FakeJournal::Corrupt;
        let run = Run::new(TestOs::default());
        assert_eq!(
            run.restore_mode(&fake),
            Recovered::Corrupt { set_aside: true }
        );
        assert_eq!(
            calls(&fake),
            [Call::LoadJournal, Call::LoadJournal, Call::SetAsideJournal]
        );
        assert!(run.liveness.checked.lock().unwrap().is_empty());
        assert!(run.has_line(Level::Warn, "journal.json.corrupt"));
    }

    /// The stop-point walk for one run: a stop at each of its calls, then the next start's restore, first with one of
    /// that restore's calls failing (each in turn), then whole. `fresh` builds the world with the run's own scripted
    /// failures; `after_stop` checks what every stop must leave.
    fn walk_stops(
        case: &str,
        fresh: &dyn Fn() -> FakePlans,
        run: &dyn Fn(&FakePlans),
        after_stop: &dyn Fn(&FakePlans, &str),
    ) {
        let clean = fresh();
        run(&clean);
        let left = clean.state().known_entries();
        assert!(left.is_empty(), "{case}: the run did not restore: {left:?}");
        let clean_calls = calls(&clean);
        let deleted_at = clean_calls.iter().position(|c| *c == Call::DeleteJournal);
        for (stop, call) in clean_calls.iter().enumerate() {
            let case = format!("{case}, stop at call {stop} ({call:?})");
            let stopped = || {
                let fake = fresh();
                fake.script(stop, Action::Stop);
                let ran = catch_unwind(AssertUnwindSafe(|| run(&fake)));
                assert!(ran.is_err(), "{case}: the run did not reach the call");
                // The run's own scripted failures died with it; the next start meets only its own.
                fake.state().script.clear();
                fake
            };
            let fake = stopped();
            after_stop(&fake, &case);
            let base = calls(&fake).len();

            let next = next_start(&fake);
            assert_eq!(next.result, Ok(()), "{case}");
            assert!(next.journal.is_empty(), "{case}: {:?}", next.journal);
            assert_values_back(&fake, &case);
            let s = fake.state();
            if deleted_at.is_none_or(|d| stop <= d) {
                assert!(!s.run_once, "{case}: RunOnce left");
                assert_ne!(
                    s.guard,
                    FakeGuard::Running,
                    "{case}: guard not told to stop"
                );
            } else {
                // A stop after the file is gone: RunOnce or the guard may be left, and both find no journal, so they
                // do nothing.
                assert_eq!(s.journal, FakeJournal::Missing, "{case}");
            }
            let next_calls = s.calls.len() - base;
            drop(s);

            for fail in 0..next_calls {
                let fake = stopped();
                fake.script(base + fail, Action::Fail(FAILED));
                next_start(&fake);
                after_stop(
                    &fake,
                    &format!("{case}, the next restore failing at its call {fail}"),
                );
            }
        }
    }

    /// The index of the first plan write in a clean run of `run` on `fresh`'s world, for a try that fails halfway.
    fn first_write(fresh: &dyn Fn() -> FakePlans, run: &dyn Fn(&FakePlans)) -> usize {
        let clean = fresh();
        run(&clean);
        calls(&clean)
            .iter()
            .position(|c| matches!(c, Call::Write(..)))
            .expect("a write")
    }

    #[test]
    fn guard_stop_points() {
        let run = |fake: &FakePlans| {
            let run = Run::new(TestOs::waking(Wake::TrayGone));
            run.guard(fake, &guard_args(tray_of(TRAY)));
        };
        let starts: [(&str, Rows, Vec<JournalFileEntry>); 2] = [
            ("all ours", all_ours(), vec![]),
            ("mixed, an unknown entry", mixed(), vec![sleep_ac()]),
        ];
        for (name, rows, other) in starts {
            let fresh = || guard_world(TRAY, &rows, other.clone());
            walk_stops(name, &fresh, &run, &assert_reachable);

            // The first try fails at its first write, so the stops also fall in the retry.
            let fail_at = first_write(&fresh, &run);
            let failing = || {
                let fake = fresh();
                fake.script(fail_at, Action::Fail(FAILED));
                fake
            };
            walk_stops(
                &format!("{name}, a retry"),
                &failing,
                &run,
                &assert_reachable,
            );
        }
    }

    #[test]
    fn restore_mode_stop_points() {
        let run = |fake: &FakePlans| {
            Run::new(TestOs::default()).restore_mode(fake);
        };
        let starts: [(&str, Rows, Vec<JournalFileEntry>); 2] = [
            ("all ours", all_ours(), vec![]),
            ("mixed, an unknown entry", mixed(), vec![sleep_ac()]),
        ];
        for (name, rows, other) in starts {
            let fresh = || sign_in_world(TRAY, &rows, other.clone());
            walk_stops(name, &fresh, &run, &assert_reachable_at_sign_in);

            let fail_at = first_write(&fresh, &run);
            let failing = || {
                let fake = fresh();
                fake.script(fail_at, Action::Fail(FAILED));
                fake
            };
            let case = format!("{name}, a retry");
            walk_stops(&case, &failing, &run, &assert_reachable_at_sign_in);
        }
    }

    /// A fresh folder under `%TEMP%`, removed with everything in it when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "wakeshot-recovery-{tag}-{}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn data(&self) -> DataDir {
            DataDir::at(self.0.clone())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// One active plan with our values for `entries` stored and in force. The fake's own journal stays missing: the
    /// journal is `FileNet`'s here.
    fn applied(entries: &[JournalEntry]) -> FakePlans {
        let fake = FakePlans::new(user_values(P1));
        let mut s = fake.state();
        for e in entries {
            s.set_stored(e.plan, e.key, e.written, SetBy::Override);
            s.set_in_force(e.plan, e.key, e.written, SetBy::Override);
        }
        drop(s);
        fake
    }

    /// Stored and in force equal the originals; `held()` cannot tell here, since the fake has no journal to label the
    /// writes by.
    fn assert_originals(fake: &FakePlans, case: &str) {
        let s = fake.state();
        for key in KEYS {
            assert_eq!(s.stored(P1, key), Some(original(key)), "{case}: {key:?}");
            assert_eq!(
                s.in_force(P1, key),
                Some(original(key)),
                "{case}: {key:?} in force"
            );
        }
    }

    #[test]
    fn restore_locked_round_trip() {
        let dir = TempDir::new("round-trip");
        let journal = dir.data().file(crate::store::DataFile::Journal);
        let key = ScratchKey::new("recovery::tests::restore_locked_round_trip");
        let auto = AutoStart::at(key.path());
        let log = Arc::new(MemoryLog::default());
        let names = Names::test("round-trip");
        let entries = vec![entry(P1, LidDc, false), entry(P1, SleepDc, false)];

        // The tray's form: the RunOnce value and the journal as an apply leaves them.
        let fake = applied(&entries);
        let exe = Path::new(
            r"C:\Users\Test User\AppData\Local\HaikAsatryan.Wakeshot\current\wakeshot-tray.exe",
        );
        let mut net = FileNet::tray(
            dir.data(),
            auto.clone(),
            exe,
            RecordingGuard::default(),
            log.clone(),
        );
        assert_eq!(net.set_run_once(), Ok(true));
        net.save_journal(&file(TRAY, entries.clone(), vec![]))
            .unwrap();
        assert!(journal.exists());
        let done = restore_locked(&mut fake.clone(), &mut net, None, None, &names, &*log);
        let restored = Restored {
            found: Found::Entries,
            result: Ok(()),
            journal: vec![],
        };
        assert_eq!(done, restored);
        assert!(!journal.exists());
        assert_eq!(auto.get(StartKey::RunOnce, RUN_ONCE_NAME), Ok(None));
        assert_eq!(net.guard().calls, [GuardCall::Stop]);
        assert_originals(&fake, "tray form");

        // The guard's and restore mode's form: the value the tray set is cleared, and never set by this form.
        let fake = applied(&entries);
        auto.set(StartKey::RunOnce, RUN_ONCE_NAME, r#""x.exe" --restore"#)
            .unwrap();
        let mut net = FileNet::restore_only(dir.data(), auto.clone(), log.clone());
        net.save_journal(&file(TRAY, entries, vec![])).unwrap();
        let done = restore_locked(&mut fake.clone(), &mut net, None, Some(TRAY), &names, &*log);
        assert_eq!(done, restored);
        assert!(!journal.exists());
        assert_eq!(auto.get(StartKey::RunOnce, RUN_ONCE_NAME), Ok(None));
        assert_originals(&fake, "restore-only form");
    }

    /// In the Store build the log is in LocalState, which a removal deletes while a guard may still run. A file held
    /// open without delete sharing would keep the file and its folder (research "MSIX: children, named objects,
    /// LocalState and reset", "Removal and a file held open"). The guard's log opens its file only for each line, with
    /// delete sharing, so a guard that still logs lets the whole folder go.
    #[test]
    fn an_open_guard_log_never_keeps_its_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let dir = TempDir::new("log-share");
        let local_state = dir.0.join("LocalState");
        let data = DataDir::at(local_state.clone());
        let log = open_log(&data, Proc::Guard);
        log.line(Level::Info, AREA, "a guard line");
        assert!(data.logs().join("wakeshot.log").is_file());
        fs::remove_dir_all(&local_state).expect("the folder goes while the log is open");
        assert!(!local_state.exists());
        // The log still takes lines; they go nowhere.
        log.line(Level::Info, AREA, "after the folder went");

        // The check above is not empty: a file held without delete sharing keeps the folder.
        let held_dir = dir.0.join("Held");
        fs::create_dir_all(&held_dir).unwrap();
        let held = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(held_dir.join("held.txt"))
            .unwrap();
        assert!(fs::remove_dir_all(&held_dir).is_err());
        assert!(held_dir.join("held.txt").exists());
        drop(held);
    }

    #[test]
    fn open_log_without_a_folder_still_logs_nowhere() {
        let dir = TempDir::new("no-log");
        // A file where the logs folder should be: the writer cannot open, and the mode must still run.
        fs::write(dir.0.join("logs"), b"not a folder").unwrap();
        let log = open_log(&dir.data(), Proc::Guard);
        log.line(Level::Info, AREA, "dropped");
        assert!(dir.0.join("logs").is_file());
    }

    #[test]
    fn stop_event_create_open_set() {
        let name = test_event_name();
        let made = StopEvent::create(&name).unwrap().expect("a new name");
        assert_eq!(StopEvent::create(&name).unwrap().map(|_| ()), None);
        let opened = StopEvent::open(&name).unwrap();
        assert_eq!(opened.is_set(), Ok(false));
        // The guard's handle has SYNCHRONIZE only: it cannot set its own stop.
        assert_eq!(opened.set().map_err(|e| e.code), Err(5));
        made.set().unwrap();
        assert_eq!(opened.wait(1_000), Ok(true));
        drop((made, opened));
        // Gone with its last handle.
        assert_eq!(
            StopEvent::open(&name).map(|_| ()).map_err(|e| e.code),
            Err(2)
        );
    }

    #[test]
    fn tray_guard_is_send() {
        fn send<T: Send>() {}
        send::<TrayGuard>();
        send::<FileNet<TrayGuard>>();
    }

    const ROLE: &str = "recovery::tests::child_role";
    const SLEEP_ARG: &str = "wakeshot-recovery-sleep-ms=";
    /// A sleeping child that outlives its test (a crashed run) ends on its own after this.
    const SLEEP_MAX_MS: u64 = 120_000;
    const ROLE_STOPPED: u32 = 10;
    const ROLE_TRAY_GONE: u32 = 11;
    const ROLE_BAD_ARGS: u32 = 12;
    const ROLE_NO_EVENT: u32 = 13;
    const ROLE_NO_FOLDERS: u32 = 14;
    const ROLE_OTHER_BUILD: u32 = 15;
    /// How long the guard role lingers after its stop, so a test sees it leaving.
    const ROLE_LINGER_MS: u64 = 500;

    /// The child role. Started with `role_lead()` and then `wakeshot-recovery-sleep-ms=<ms>`, it sleeps; with
    /// `--guard <pid> <start> <event> <data folder> <journal folder> build=<build>`, it is a guard that waits as the
    /// real one does and exits with its wake as the code. Started any other way it ends at once.
    #[test]
    #[ignore = "a child role for the other tests of this module"]
    fn child_role() {
        let args: Vec<OsString> = std::env::args_os().collect();
        let sleep = args
            .iter()
            .find_map(|a| a.to_str()?.strip_prefix(SLEEP_ARG)?.parse::<u64>().ok());
        if let Some(ms) = sleep {
            thread::sleep(Duration::from_millis(ms.min(SLEEP_MAX_MS)));
            return;
        }
        let Some(at) = args.iter().position(|a| a == "--guard") else {
            return;
        };
        let Ok(guard) = GuardArgs::parse(&args[at + 1..]) else {
            std::process::exit(ROLE_BAD_ARGS as i32);
        };
        // The tray passes its own folders, which this process, with the same environment, reads the same.
        if guard.dir.is_none() || guard.dir != DataDir::real().ok().as_ref().map(of_line) {
            std::process::exit(ROLE_NO_FOLDERS as i32);
        }
        if args.last() != Some(&OsString::from("build=github")) {
            std::process::exit(ROLE_OTHER_BUILD as i32);
        }
        if StopEvent::open(&guard.stop_event).is_err() {
            std::process::exit(ROLE_NO_EVENT as i32);
        }
        let code = match wait_for_tray(&guard, &NoLog) {
            Wake::Stopped => {
                thread::sleep(Duration::from_millis(ROLE_LINGER_MS));
                ROLE_STOPPED
            }
            Wake::TrayGone => ROLE_TRAY_GONE,
        };
        std::process::exit(code as i32);
    }

    /// libtest options, then `--`: every argument after it is a filter, so the role's own arguments reach it whatever
    /// they look like, and only `ROLE` names a test.
    fn role_lead() -> Vec<OsString> {
        [
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--quiet",
            "--",
            ROLE,
        ]
        .map(OsString::from)
        .into()
    }

    fn this_exe() -> PathBuf {
        std::env::current_exe().expect("test exe path")
    }

    /// A sleeping child of this test exe, ended and reaped on drop, so a failed assert leaves no process.
    struct Kid(Child);

    impl Kid {
        fn sleeping() -> Self {
            let mut args = role_lead();
            args.push(format!("{SLEEP_ARG}{SLEEP_MAX_MS}").into());
            let child = Command::new(this_exe())
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start child");
            println!("sleeping child pid {}", child.id());
            Self(child)
        }

        fn process(&self) -> ProcessRef {
            ProcessRef {
                pid: self.0.id(),
                start: process::start_of(&self.0).expect("child start"),
            }
        }

        fn end(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Drop for Kid {
        fn drop(&mut self) {
            self.end();
        }
    }

    /// A `TrayGuard` that starts this test exe's guard role for this process. The drop tells the current guard to
    /// stop; each guard also ends with this process, since it waits on it.
    struct TestGuards(TrayGuard);

    impl TestGuards {
        fn new(log: Arc<dyn Log>) -> Self {
            let mut guard = TrayGuard::new(this_exe(), process::current().unwrap(), log);
            guard.lead = role_lead();
            Self(guard)
        }

        fn current(&self) -> &Guard {
            self.0.current.as_ref().expect("a guard")
        }
    }

    impl Drop for TestGuards {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }

    fn lines_with(log: &MemoryLog, part: &str) -> usize {
        let lines = log.lines.lock().unwrap();
        lines
            .iter()
            .filter(|(_, _, text)| text.contains(part))
            .count()
    }

    /// `dir` as a guard's line carries it: a guard resets nothing, so it needs no other build's journal.
    fn of_line(dir: &DataDir) -> DataDir {
        DataDir::split(dir.root().to_path_buf(), dir.journal_dir().to_path_buf())
    }

    /// A tray passes its own build and that build's folders to its guard.
    #[test]
    fn tray_guard_names_its_build() {
        let me = process::current().unwrap();
        let mut guard = TrayGuard::new(this_exe(), me, Arc::new(MemoryLog::default()));
        let event = format!("{STOP_EVENT_PREFIX}{}.1", me.pid);
        // This test process is the GitHub build, and so is a tray in it.
        let args = guard.args(event.clone());
        assert_eq!(args.build, github());
        assert_eq!(args.dir, DataDir::for_flavor(&Flavor::Github).ok());
        assert!(args.dir.is_some());

        let GuardBuild::Named(flavor) = store(STORE_FULL) else {
            unreachable!("a named build");
        };
        guard.flavor = flavor.clone();
        let args = guard.args(event);
        assert_eq!(args.build, GuardBuild::Named(flavor.clone()));
        assert_eq!(args.dir, DataDir::for_flavor(&flavor).ok());
        let line = args.command();
        assert_eq!(
            line.last().unwrap().to_str(),
            Some("build=store:Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0")
        );
        let args = GuardArgs {
            dir: args.dir.as_ref().map(of_line),
            ..args
        };
        assert_eq!(GuardArgs::parse(&line[1..]), Ok(args));
    }

    #[test]
    fn tray_guard_stop_sets_event() {
        let log = Arc::new(MemoryLog::default());
        let mut guards = TestGuards::new(log.clone());
        assert_eq!(guards.0.stop(), Ok(()), "no guard yet: nothing to stop");
        assert_eq!(guards.0.ensure(), Ok(true));
        let guard = guards.current();
        let pid = guard.pid();
        println!("guard pid {pid}");
        assert_eq!(guards.0.guard_pid(), Some(pid));
        assert!(guards.0.running());
        // The child opened the tray and its event and waits: still running a moment later.
        assert_eq!(
            guard.process.wait(300),
            Ok(false),
            "exit {:?}",
            guard.exit_code()
        );

        guards.0.stop().unwrap();
        let guard = guards.current();
        assert_eq!(guard.event.is_set(), Ok(true));
        assert!(!guards.0.running());
        assert_eq!(
            guard.process.wait(5_000),
            Ok(true),
            "the guard did not leave"
        );
        assert_eq!(guard.exit_code(), Some(ROLE_STOPPED));
        assert_eq!(guards.0.stop(), Ok(()));
        assert_eq!(lines_with(&log, "told to stop"), 1);
        let outside = lines_with(&log, "runs as the tray's own child") == 0;
        println!("guard started outside the tree: {outside}");
    }

    #[test]
    fn tray_guard_starts_new_when_old_is_leaving() {
        let log = Arc::new(MemoryLog::default());
        let mut guards = TestGuards::new(log.clone());
        assert_eq!(guards.0.ensure(), Ok(true));
        let first = guards.current().pid();
        assert_eq!(guards.0.ensure(), Ok(false), "one runs: no second guard");
        assert_eq!(guards.0.guard_pid(), Some(first));

        guards.0.stop().unwrap();
        assert!(!guards.0.running());
        assert_eq!(
            guards.0.ensure(),
            Ok(true),
            "the old one is leaving: a new one"
        );
        let second = guards.current().pid();
        println!("guard pids {first} then {second}");
        assert_ne!(first, second);
        assert!(guards.0.running());
        assert_eq!(guards.current().event.is_set(), Ok(false));
        // The old one lingers after its stop, so it is still on the leaving list, with its event open.
        assert_eq!(guards.0.leaving.len(), 1);
        let old = &guards.0.leaving[0];
        assert_eq!(old.pid(), first);
        assert_eq!(old.event.is_set(), Ok(true));
        assert_eq!(old.process.wait(5_000), Ok(true));
        assert_eq!(old.exit_code(), Some(ROLE_STOPPED));
        assert_eq!(guards.0.ensure(), Ok(false));
        assert!(
            guards.0.leaving.is_empty(),
            "an ended guard leaves the list"
        );

        guards.0.stop().unwrap();
        let new = guards.current();
        assert_eq!(new.process.wait(5_000), Ok(true));
        assert_eq!(new.exit_code(), Some(ROLE_STOPPED));
    }

    #[test]
    fn tray_guard_replaces_a_guard_that_ended() {
        let log = Arc::new(MemoryLog::default());
        let mut guards = TestGuards::new(log.clone());
        assert_eq!(guards.0.ensure(), Ok(true));
        let first = guards.current();
        let pid = first.pid();
        // As Task Manager's End task would: the guard ends without its stop.
        // SAFETY: the handle from CreateProcessW has every right; the process is this test's own child.
        unsafe { TerminateProcess(first.process.raw(), 1) }.unwrap();
        assert_eq!(first.process.wait(5_000), Ok(true));
        assert!(!guards.0.running());
        assert_eq!(guards.0.ensure(), Ok(true));
        assert_ne!(guards.current().pid(), pid);
        assert_eq!(
            lines_with(
                &log,
                &format!("guard pid {pid} ended without being told to stop (exit code 1)")
            ),
            1
        );
        assert!(guards.0.leaving.is_empty());
    }
}
