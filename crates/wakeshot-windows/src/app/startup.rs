//! Tray startup steps 3 to 7, `Started`, the corrupt journal left by others and the panic hook.
//!
//! `tray_mode::run` calls these on the loop (main) thread, in this order: `Boot::new`, `take_tray` (in the Store build,
//! `take_from_github_tray` when it is taken), `open_log`, `install_panic_hook`, `startup_restore`, `try_settings`,
//! `read_config`, `remove_stale_temps`; after the window and the other threads are up, `started`, then
//! `locked_at_start`. `add_agent_hooks` goes once the window's sink exists;
//! its call in `tray_mode` comes with the source's registration. The mutex locks are not `Send` (only the thread that
//! took a mutex can release it), so the loop thread takes them and keeps them until the tray exits.
//!
//! A corrupt journal left by restore mode, a hook or an earlier tray needs no function here: the executor's `startup`
//! finds `journal.json.corrupt` and says so in `Startup::corrupt`, so the tray posts `JournalCorrupt` after `Started`
//! (and after `Session(Locked)`) when that is `true`.

use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use wakeshot_core::event::Event;
use wakeshot_core::files::{self, Config, Read};
use wakeshot_core::ownership::io::PlanIo;
use wakeshot_core::process::{FileTime, Lookup, ProcessRef};
use wakeshot_core::settings::JournalOwner;

use super::window;
use crate::WinError;
use crate::agent_hooks;
use crate::handover::{self, Handed, QuitOs, Role, TrayWindow, Watched};
use crate::log::{Level, Log, LogWriter, Proc};
use crate::package::{self, Flavor};
use crate::power::executor::{PowerExecutor, Startup};
use crate::power::journal::{FileNet, GuardControl};
use crate::process::{self, Liveness};
use crate::session;
use crate::sink::EventSink;
use crate::store::{self, DataDir, DataFile, HeldMutex, NamedMutex, Names};

const AREA: &str = "startup";

/// How long the startup restore waits before it reads a journal that did not read once more. Long enough for what
/// makes a read fail for a moment (a pending delete, an antivirus scan); short, because the tray shows no icon yet.
const JOURNAL_RETRY_MS: u64 = 500;

/// The most of a panic message that is logged. A library's error text can quote the input it failed on, and the log
/// never holds file content (architecture section 8); the start of the message says what failed.
const PANIC_TEXT_MAX: usize = 200;

/// What the later startup steps need: the data folder, the mutex names, this tray's identity and its build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Boot {
    pub dir: DataDir,
    pub names: Names,
    pub dry_run: bool,
    /// This process, read once, so the journal owner and `Started.tray` always name the same process.
    pub tray: ProcessRef,
    /// This process's session id, for the journal owner.
    pub session: u32,
    /// The build that runs, from the package identity (`package::Flavor::detect`).
    pub flavor: Flavor,
    /// The GitHub build's `config.json`, which a Store tray's first run copies Automatic from; `None` in the GitHub
    /// build and in a dry run.
    pub github_config: Option<PathBuf>,
}

impl Boot {
    /// Step 3. `--dry-run` gets its own folder (`dry-run` under the real one) and mutex names ending in `.DryRun`, so
    /// it never meets the real journal or a real tray. In debug builds `WAKESHOT_DATA_DIR` moves the real folder
    /// (`DataDir::real`). An `Err` (the folder or this process cannot be read) leaves the tray nothing to run on.
    pub fn new(dry_run: bool) -> Result<Self, WinError> {
        let (dir, names) = if dry_run {
            (DataDir::dry_run()?, Names::dry_run())
        } else {
            (DataDir::real()?, Names::real())
        };
        let flavor = Flavor::detect().clone();
        // The GitHub build's real folder, never its debug override: a packaged process reads it through when it has
        // no private copy (research "MSIX: children, named objects, LocalState and reset"; architecture section 6).
        let github_config = match Role::of(&flavor, dry_run) {
            Role::Store => Some(store::local_app_data()?.join(r"Wakeshot\config.json")),
            Role::Github | Role::None => None,
        };
        Ok(Self {
            flavor,
            github_config,
            ..Self::at(dir, names, dry_run)?
        })
    }

    /// Any folder and names, as the GitHub build: tests use a temp folder and `Names::test`, and set `flavor` and
    /// `github_config` to try the Store build.
    pub fn at(dir: DataDir, names: Names, dry_run: bool) -> Result<Self, WinError> {
        Ok(Self {
            dir,
            names,
            dry_run,
            tray: process::current()?,
            session: process::current_session()?,
            flavor: Flavor::Github,
            github_config: None,
        })
    }

    /// What the handover does in this tray.
    pub fn role(&self) -> Role {
        Role::of(&self.flavor, self.dry_run)
    }

    /// The executor's `me`: every apply writes it as the journal's owner.
    pub fn journal_owner(&self) -> JournalOwner {
        JournalOwner {
            pid: self.tray.pid,
            proc_start: self.tray.start,
            session: self.session,
        }
    }
}

/// `Local\Wakeshot.Tray` (or its dry-run name), held: the one tray of this session.
#[derive(Debug)]
pub struct TrayLock(HeldMutex);

impl TrayLock {
    /// The previous tray of this session ended while it held the lock (a crash or a kill). It counts as taken; worth a
    /// log line once the log is open.
    pub fn abandoned(&self) -> bool {
        self.0.abandoned()
    }
}

/// Step 4. `None`: another tray of this session holds it, and the caller exits 0. No wait, so a second start ends at
/// once. It comes before the log, so two trays that start together never roll the log under each other.
pub fn take_tray(boot: &Boot) -> Result<Option<TrayLock>, WinError> {
    take_tray_within(boot, 0)
}

fn take_tray_within(boot: &Boot, wait_ms: u32) -> Result<Option<TrayLock>, WinError> {
    let mutex = NamedMutex::open(&boot.names.tray)?;
    Ok(mutex.take(wait_ms)?.map(TrayLock))
}

/// Step 4 in the Store build when `take_tray` found the mutex taken: the quit request to a GitHub tray
/// (`handover::take_from_github_tray`), before this tray holds the mutex for good. `None`: another tray stays, and the
/// caller exits 0. Its lines go to the log without a roll, as the mutex failure's do: the tray that holds the mutex may
/// be rolling it.
pub fn take_from_github_tray(boot: &Boot) -> Result<Option<TrayLock>, WinError> {
    let log: Box<dyn Log> = match LogWriter::open(&boot.dir.logs(), Proc::Tray) {
        Ok(writer) => Box::new(writer),
        Err(_) => Box::new(NoLog),
    };
    let os = TrayHandover {
        boot,
        find: window::find_tray,
    };
    let own = boot.flavor.family().unwrap_or(package::STORE_FAMILY);
    Ok(match handover::take_from_github_tray(&os, own, &*log)? {
        Handed::Go(lock) => Some(lock),
        Handed::Stay => None,
    })
}

/// A GitHub tray that let the tray mutex go for the Store build: watches up to `wait_ms` for the Store tray's window
/// (`handover::watch_store_start`). `Some`: none came and this tray holds the mutex again, to run itself.
pub fn watch_store_start(
    boot: &Boot,
    wait_ms: u32,
    log: &dyn Log,
) -> Result<Option<TrayLock>, WinError> {
    let os = TrayHandover {
        boot,
        find: window::find_tray,
    };
    Ok(match handover::watch_store_start(&os, wait_ms, log)? {
        Watched::Back(lock) => Some(lock),
        Watched::StoreRuns => None,
    })
}

/// The real [`QuitOs`]: this tray's mutex, the window found by `find`, the other process's package.
struct TrayHandover<'a> {
    boot: &'a Boot,
    /// `window::find_tray` in the tray; tests look for their own class, never a real tray.
    find: fn() -> Result<Option<TrayWindow>, WinError>,
}

impl QuitOs for TrayHandover<'_> {
    type Lock = TrayLock;

    fn take_tray(&self, wait_ms: u32) -> Result<Option<TrayLock>, WinError> {
        take_tray_within(self.boot, wait_ms)
    }

    fn find_window(&self) -> Result<Option<TrayWindow>, WinError> {
        (self.find)()
    }

    fn process_family(&self, pid: u32) -> Result<Option<String>, WinError> {
        package::process_family(pid)
    }

    fn post_close(&self, window: TrayWindow) -> Result<bool, WinError> {
        window::post_close(window.hwnd)
    }

    fn pause(&self, ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }
}

/// `Global\Wakeshot.Settings` (or its dry-run name), held: this tray may change power settings.
#[derive(Debug)]
pub struct SettingsLock(HeldMutex);

impl SettingsLock {
    /// A tray that held it ended without releasing it. It counts as taken.
    pub fn abandoned(&self) -> bool {
        self.0.abandoned()
    }
}

/// Step 7, and the dispatcher's retry on each safety tick while it is not the owner. `None`: another session's tray
/// holds it, or it cannot be opened (a denied open across users); both mean requests only (architecture section 4,
/// "Processes"). No error comes back: the retry runs every 30 s, so a line per failure would bury the log.
pub fn try_settings(boot: &Boot) -> Option<SettingsLock> {
    let mutex = NamedMutex::open(&boot.names.settings).ok()?;
    mutex.take(0).ok().flatten().map(SettingsLock)
}

/// Step 5: rolls the log when it is over 1 MiB and drops old rolled files (`LogWriter::roll`), then opens it for
/// process `tray`. A failed roll is logged; the next line over the size tries again. A log that cannot be opened gives
/// a log that drops every line: keeping the PC awake and restoring settings must not depend on the log.
pub fn open_log(boot: &Boot) -> Arc<dyn Log> {
    let logs = boot.dir.logs();
    let rolled = LogWriter::roll(&logs);
    let Ok(writer) = LogWriter::open(&logs, Proc::Tray) else {
        return Arc::new(NoLog);
    };
    if let Err(e) = rolled {
        let text = format!(
            "log not rolled: {} failed with {}; the next line over the size tries again",
            e.call, e.code
        );
        writer.line(Level::Warn, AREA, &text);
    }
    Arc::new(writer)
}

struct NoLog;

impl Log for NoLog {
    fn line(&self, _: Level, _: &'static str, _: &str) {}
}

/// Step 5: every panic, on any thread, is logged and ends the whole tray, in every build profile. Dev and test builds
/// unwind, and an IO thread that ended alone would leave the tray running with nothing to restore. No restore here:
/// the IO thread may be mid-apply; the guard restores when the tray dies, and the next start covers the rest. Only the
/// tray calls this, so tests that need unwinding keep the default hook.
pub fn install_panic_hook(log: Arc<dyn Log>) {
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map_or_else(
            || "an unknown place".to_owned(),
            |at| format!("{}:{}", at.file(), at.line()),
        );
        let message: String = info
            .payload_as_str()
            .unwrap_or("no message")
            .chars()
            .take(PANIC_TEXT_MAX)
            .collect();
        let current = thread::current();
        let name = current.name().unwrap_or("unnamed");
        let text = format!("panic on thread {name} at {place}: {message}; the tray stops");
        log.line(Level::Error, "panic", &text);
        std::process::abort();
    }));
}

/// Step 6, before any other thread starts: the executor's startup restore, with one quick retry when `journal.json`
/// did not read. `Startup::unread` already makes the core retry it on each tick; this retry catches a failure of a
/// moment before the tray is up, so a leftover override goes back at once and not at the first safety tick, while a
/// lid close in between would find it still in force. If the second read fails too, that is logged and the tray goes
/// on.
pub fn startup_restore<P: PlanIo, G: GuardControl>(
    executor: &mut PowerExecutor<P, FileNet<G>>,
    log: &dyn Log,
) -> Startup {
    restore_with_retry(executor, log, || {
        thread::sleep(Duration::from_millis(JOURNAL_RETRY_MS));
    })
}

/// `pause` runs between the two tries; tests change the folder there.
fn restore_with_retry<P: PlanIo, G: GuardControl>(
    executor: &mut PowerExecutor<P, FileNet<G>>,
    log: &dyn Log,
    pause: impl FnOnce(),
) -> Startup {
    let done = retry_unread(executor, log, pause);
    // An unread journal has its own lines.
    if done.unread {
        return done;
    }
    // The executor says nothing when there is no journal, so without this line a log could not show that step 6 ran.
    let text = match &done.journal {
        None => "startup restore done: no journal entry is left".to_owned(),
        Some(journal) => format!(
            "startup restore done: {} journal entries left for the retry on the tick",
            journal.entries.len()
        ),
    };
    log.line(Level::Info, AREA, &text);
    done
}

fn retry_unread<P: PlanIo, G: GuardControl>(
    executor: &mut PowerExecutor<P, FileNet<G>>,
    log: &dyn Log,
    pause: impl FnOnce(),
) -> Startup {
    let first = executor.startup();
    // Only a read that failed, or a damaged file that did not go aside, is worth a second try: any other file has given
    // its answer.
    if !first.unread {
        return first;
    }
    let text = format!(
        "journal.json did not read or go aside at start; one more try in {JOURNAL_RETRY_MS} ms"
    );
    log.line(Level::Info, AREA, &text);
    pause();
    let second = executor.startup();
    if second.unread {
        // The executor's own line before this one names the failed call.
        log.line(
            Level::Warn,
            AREA,
            "journal.json still does not read or go aside after one retry; the core retries it on each tick",
        );
    }
    second
}

/// `config.json` at start, and whether this is the first run. `first_run` only for a missing file: the core then shows
/// the first-run notice and writes the config this gives, the default, or in the Store build Automatic as the GitHub
/// build's `config.json` has it (`handover::first_run_config`, read only). A newer file is kept for the version that
/// wrote it, and a bad or unreadable one is left for the user to see; each means the default (Automatic on) for this
/// run, and a log line.
pub fn read_config(boot: &Boot, log: &dyn Log) -> (Config, bool) {
    let warn = |text: &str| log.line(Level::Warn, AREA, text);
    let bytes = match store::read_whole(&boot.dir.file(DataFile::Config)) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            let config = match &boot.github_config {
                Some(github) => handover::first_run_config(store::read_whole(github), log),
                None => Config::default(),
            };
            return (config, true);
        }
        Err(e) => {
            warn(&format!(
                "config.json does not read: {} failed with {}; the default (Automatic on) for this run",
                e.call, e.code
            ));
            return (Config::default(), false);
        }
    };
    match files::read::<Config>(&bytes) {
        Read::Value(config) => (config, false),
        Read::Newer(version) => {
            warn(&format!(
                "config.json is version {version}, newer than this version's {}: ignored and kept as it is; the \
                 default (Automatic on) for this run",
                Config::VERSION
            ));
            (Config::default(), false)
        }
        Read::Bad => {
            warn(&format!(
                "config.json is not a version {} config: ignored; the default (Automatic on) for this run",
                Config::VERSION
            ));
            (Config::default(), false)
        }
    }
}

/// Removes the temp files `store::write_atomic` leaves (`<name>.<pid>.<n>.<16 hex>.tmp`, read by `store::temp_pid`)
/// when its process stops between the temp write and the move, in every folder it writes (`DataDir::written_folders`:
/// the data folder, `holds\`, and the journal folder when it is apart, as in the Store build, so a journal temp never
/// keeps `.wakeshot` alive). A temp is stale when its pid runs no process, or runs one that started after the temp's
/// last write, so it cannot be the writer (the hold file rule, architecture section 6). A pid of Unknown liveness keeps
/// its file. So a live writer's temp is never removed, and this is safe at any time.
pub fn remove_stale_temps(boot: &Boot, liveness: &dyn Liveness, log: &dyn Log) {
    for folder in boot.dir.written_folders() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => {
                let text = format!("temp files in {} not checked: {e}", folder.display());
                log.line(Level::Warn, AREA, &text);
                continue;
            }
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some((name, pid)) = file_name
                .to_str()
                .and_then(|n| store::temp_pid(n).map(|p| (n, p)))
            else {
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let written = FileTime(meta.last_write_time());
            let stale = match liveness.start_of_pid(pid) {
                Lookup::NotRunning => true,
                Lookup::Running(start) => start > written,
                Lookup::Unknown => false,
            };
            if !stale {
                continue;
            }
            let (level, text) = match store::remove(&entry.path()) {
                Ok(_) => (
                    Level::Info,
                    format!("removed {name}, a temp file left by pid {pid}"),
                ),
                Err(e) => (
                    Level::Warn,
                    format!(
                        "temp file {name} left by pid {pid} not removed: {} failed with {}",
                        e.call, e.code
                    ),
                ),
            };
            log.line(level, AREA, &text);
        }
    }
}

/// The `Started` event, first into the core. `owner`: `try_settings` gave a lock. A console check that fails counts as
/// off the console, the safe side (requests only, the user's settings untouched), with a log line. Build it after
/// `session::register`: a console attach still in progress at sign-in reads as off the console, and the
/// `WTS_CONSOLE_CONNECT` that ends it can then reach the window (not verified).
pub fn started(
    boot: &Boot,
    config: Config,
    first_run: bool,
    startup: &Startup,
    owner: bool,
    log: &dyn Log,
) -> Event {
    let on_console = session::on_console().unwrap_or_else(|e| {
        let text = format!(
            "console check failed: {} failed with {}; counted as off the console",
            e.call, e.code
        );
        log.line(Level::Warn, AREA, &text);
        false
    });
    Event::Started {
        config,
        journal: startup.journal.clone(),
        journal_unread: startup.unread,
        owner,
        on_console,
        tray: boot.tray,
        first_run,
    }
}

/// Whether to post `Session(SessionChange::Locked)` right before `Started`: the only way the core learns of a lock that
/// began before the tray. Read it after `session::register`, so a lock that comes between the two is still seen: at
/// worst twice, which leaves the core locked as before.
pub fn locked_at_start(log: &dyn Log) -> bool {
    locked_from(session::locked_now(), log)
}

/// An unknown lock state counts as unlocked. If the session was locked after all, a lid close then looks like a lock
/// that failed, and the core steps back toward sleep (`core/lid.rs`): the safe side. Counted as locked, a lock that
/// really failed would go unseen.
fn locked_from(state: Option<bool>, log: &dyn Log) -> bool {
    state.unwrap_or_else(|| {
        log.line(
            Level::Warn,
            AREA,
            "lock state at start unknown; counted as unlocked",
        );
        false
    })
}

/// Wakeshot's hook folders in the agents, once per start (`agent_hooks::at_start`): v1 adds none, since Cursor and
/// Antigravity are out of v1 ("No guessing", `docs/product.md`), and removes the folders an earlier build added. A
/// later version that adds one again gets `Event::HooksAdded` posted for each folder added (`docs/agent-hooks.md`,
/// "Adding"). Call it once the loop window and its sink exist. The work runs on a thread of its own, so the loop never
/// waits on another app's folders; a tray that quits during it leaves at most a staging folder, which the next start
/// removes. A dry run, a tray not run from Velopack's `current` folder (a dev build, a Store build) and a tray above
/// Medium touch no agent's folder. `None`: nothing to do, or the thread did not start (logged).
pub fn add_agent_hooks(
    boot: &Boot,
    sink: Arc<dyn EventSink>,
    log: Arc<dyn Log>,
) -> Option<thread::JoinHandle<()>> {
    if boot.dry_run {
        return None;
    }
    let record = boot.dir.root().join(agent_hooks::RECORD);
    let thread_log = Arc::clone(&log);
    let spawned = thread::Builder::new()
        .name("agent-hooks".to_owned())
        .spawn(move || {
            let log = &*thread_log;
            let tray = std::env::current_exe().map_err(|e| WinError {
                call: "GetModuleFileNameW",
                code: e.raw_os_error().map_or(u32::MAX, |code| code as u32),
            });
            match tray.and_then(|tray| Ok((tray, agent_hooks::Folders::real()?))) {
                Ok((tray, folders)) => agent_hooks_for(
                    &tray,
                    &folders,
                    &record,
                    process::current_above_medium(),
                    &*sink,
                    log,
                ),
                Err(e) => {
                    let text = format!(
                        "no agent hooks: the tray exe or the profile folder does not read: {} failed with {}",
                        e.call, e.code
                    );
                    log.line(Level::Warn, AREA, &text);
                }
            }
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(e) => {
            let text = format!("no agent hooks: their thread did not start ({e})");
            log.line(Level::Warn, AREA, &text);
            None
        }
    }
}

/// The thread's work, with every place passed in for tests.
fn agent_hooks_for(
    tray_exe: &Path,
    folders: &agent_hooks::Folders,
    record: &Path,
    above_medium: Result<bool, WinError>,
    sink: &dyn EventSink,
    log: &dyn Log,
) {
    let Some(hook_exe) = agent_hooks::installed_hook_exe(tray_exe, &folders.local_app_data) else {
        log.line(
            Level::Info,
            AREA,
            "this tray is not Velopack's install, so it touches no agent's hook folder",
        );
        return;
    };
    for agent in agent_hooks::at_start(folders, record, &hook_exe, above_medium, log) {
        if let Err(e) = sink.post(Event::HooksAdded { agent }) {
            // The folder is there and the record says so, so the notice is lost for good: the log keeps it.
            let text = format!(
                "the notice that {agent} got hooks is lost: {} failed with {}",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;

    use wakeshot_core::event::SessionChange;
    use wakeshot_core::files::{JournalFile, JournalFileEntry, JournalKey};
    use wakeshot_core::ownership::fake::{FakePlans, SetBy};
    use wakeshot_core::process::Alive;
    use wakeshot_core::settings::{Guid, Journal, JournalEntry, PlanValues, SettingKey};
    use wakeshot_core::view::MenuCommand;
    use windows::core::{PCWSTR, w};

    use super::*;
    use crate::app::{Flow, LoopHandler};
    use crate::log::MemoryLog;
    use crate::power::journal::NoGuard;
    use crate::process::FakeLiveness;
    use crate::sink::FakeEventSink;

    const BALANCED: Guid = Guid(0x381b4222_f694_41f0_9685_ff5bb260df2e);
    const ME: JournalOwner = JournalOwner {
        pid: 4242,
        proc_start: FileTime(134_381_300_000_000_000),
        session: 1,
    };
    const DEAD: JournalOwner = JournalOwner {
        pid: 9120,
        proc_start: FileTime(134_381_211_391_959_336),
        session: 1,
    };
    const KEYS: [SettingKey; 3] = [SettingKey::LidAc, SettingKey::LidDc, SettingKey::SleepDc];

    /// `std::process::abort()` on Windows is a fast fail, which ends the process with `STATUS_STACK_BUFFER_OVERRUN`.
    const ABORT_EXIT: u32 = 0xC000_0409;
    /// A test that panics with the default hook fails, and the test binary exits with this.
    const PANIC_EXIT: i32 = 101;
    const PANIC_CHILD: &str = "WAKESHOT_STARTUP_TEST_PANIC_LOGS";

    /// A fresh folder under `%TEMP%`, removed with everything in it when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("wakeshot-startup-{tag}-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn boot(tag: &str) -> (TempDir, Boot) {
        let dir = TempDir::new(tag);
        let names = Names::test(&format!("startup-{tag}"));
        let boot = Boot::at(DataDir::at(dir.0.clone()), names, false).unwrap();
        (dir, boot)
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn lines(log: &MemoryLog) -> Vec<(Level, &'static str, String)> {
        log.lines.lock().unwrap().clone()
    }

    /// The user's own values before any hold. Test values only, not read from any laptop.
    fn user_values() -> PlanValues {
        PlanValues {
            active: BALANCED,
            lid_ac: 1,
            lid_dc: 1,
            sleep_ac: 10_800,
            sleep_dc: 14_400,
            saver_threshold_dc: 30,
        }
    }

    fn user_value(key: SettingKey) -> u32 {
        match key {
            SettingKey::LidAc | SettingKey::LidDc => 1,
            SettingKey::SleepDc => 14_400,
            SettingKey::SleepAc => 10_800,
            SettingKey::VideoIdleAc | SettingKey::VideoIdleDc => {
                unreachable!("these tests start from hold entries only")
            }
        }
    }

    fn entry(key: SettingKey) -> JournalEntry {
        JournalEntry {
            plan: BALANCED,
            key,
            original: user_value(key),
            written: 0,
            restored: false,
        }
    }

    /// The plans, the log and the liveness answers one test's executors share.
    struct Rig {
        fake: FakePlans,
        liveness: Arc<FakeLiveness>,
        log: Arc<MemoryLog>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                fake: FakePlans::new(user_values()),
                liveness: Arc::default(),
                log: Arc::default(),
            }
        }

        /// The tray's executor over a real journal file in the boot folder, with the dry run's safety net (no RunOnce,
        /// no guard) and fake plans.
        fn executor(&self, boot: &Boot) -> PowerExecutor<FakePlans, FileNet<NoGuard>> {
            PowerExecutor::new(
                self.fake.clone(),
                FileNet::dry_run(boot.dir.clone(), self.log.clone()),
                ME,
                boot.names.clone(),
                boot.dir.clone(),
                self.liveness.clone(),
                self.log.clone(),
            )
        }

        /// What an apply by `owner` left: our 0 stored and in force for every key, and its journal on disk.
        fn overridden_by(&self, boot: &Boot, owner: JournalOwner) {
            {
                let mut s = self.fake.state();
                for key in KEYS {
                    s.set_stored(BALANCED, key, 0, SetBy::Override);
                    s.set_in_force(BALANCED, key, 0, SetBy::Override);
                }
            }
            let file = JournalFile {
                version: JournalFile::VERSION,
                owner,
                entries: KEYS
                    .iter()
                    .map(|&key| JournalFileEntry {
                        plan: BALANCED,
                        key: JournalKey::Known(key),
                        original: user_value(key),
                        written: 0,
                        restored: false,
                    })
                    .collect(),
            };
            let bytes = serde_json::to_vec(&file).unwrap();
            fs::write(boot.dir.file(DataFile::Journal), bytes).unwrap();
        }

        fn alive(&self, owner: JournalOwner, alive: Alive) {
            let process = ProcessRef {
                pid: owner.pid,
                start: owner.proc_start,
            };
            self.liveness.alive.lock().unwrap().push((process, alive));
        }

        fn stored(&self) -> Vec<Option<u32>> {
            let s = self.fake.state();
            KEYS.iter().map(|&key| s.stored(BALANCED, key)).collect()
        }

        fn warned(&self, part: &str) -> usize {
            lines(&self.log)
                .iter()
                .filter(|(level, _, text)| *level == Level::Warn && text.contains(part))
                .count()
        }

        /// The Info lines of this module's area.
        fn said(&self) -> Vec<String> {
            lines(&self.log)
                .into_iter()
                .filter(|(level, area, _)| *level == Level::Info && *area == AREA)
                .map(|(_, _, text)| text)
                .collect()
        }
    }

    fn restored_values() -> Vec<Option<u32>> {
        KEYS.iter().map(|&key| Some(user_value(key))).collect()
    }

    #[test]
    fn boot_names_and_folders() {
        let real = Boot::new(false).unwrap();
        let dry = Boot::new(true).unwrap();
        assert_eq!(real.names, Names::real());
        assert_eq!(dry.names, Names::dry_run());
        assert!(dry.names.tray.ends_with(".DryRun"));
        assert_eq!(dry.dir.root(), real.dir.root().join("dry-run"));
        assert!(!real.dry_run && dry.dry_run);

        let me = process::current().unwrap();
        assert_eq!(real.tray, me);
        assert_eq!(
            real.journal_owner(),
            JournalOwner {
                pid: me.pid,
                proc_start: me.start,
                session: process::current_session().unwrap(),
            }
        );
        // The test exe has no package: the GitHub build, which copies no config; a dry run hands nothing over.
        assert_eq!(real.flavor, Flavor::Github);
        assert_eq!((real.role(), dry.role()), (Role::Github, Role::None));
        assert_eq!((real.github_config, dry.github_config), (None, None));
    }

    /// `take` on the thread that holds a mutex succeeds again (Windows counts per owning thread), so the second tray
    /// and the second settings owner are other threads.
    fn on_other_thread<T: Send + 'static>(boot: &Boot, take: fn(&Boot) -> T) -> T {
        let boot = boot.clone();
        thread::spawn(move || take(&boot)).join().unwrap()
    }

    #[test]
    fn second_tray_is_refused_while_the_first_holds_the_lock() {
        let (_dir, boot) = boot("tray");
        let second = |boot: &Boot| take_tray(boot).unwrap().is_some();

        let first = take_tray(&boot)
            .unwrap()
            .expect("the first tray takes the lock");
        assert!(!first.abandoned());
        assert!(!on_other_thread(&boot, second));

        drop(first);
        assert!(on_other_thread(&boot, second));
    }

    #[test]
    fn a_tray_lock_left_by_an_ended_tray_counts_as_taken() {
        let (_dir, boot) = boot("tray-abandoned");
        // The thread ends while it holds the lock, as a tray that crashed.
        on_other_thread(&boot, |boot| {
            std::mem::forget(take_tray(boot).unwrap().unwrap())
        });

        let lock = take_tray(&boot)
            .unwrap()
            .expect("an abandoned lock is taken");
        assert!(lock.abandoned());
    }

    #[test]
    fn settings_lock_has_one_owner() {
        let (_dir, boot) = boot("settings");
        let second = |boot: &Boot| try_settings(boot).is_some();

        let first = try_settings(&boot).expect("the first tray owns the settings");
        assert!(!first.abandoned());
        assert!(!on_other_thread(&boot, second));

        drop(first);
        assert!(on_other_thread(&boot, second));
    }

    #[test]
    fn read_config_missing_is_the_first_run() {
        let (_dir, boot) = boot("config-missing");
        let log = MemoryLog::default();

        assert_eq!(read_config(&boot, &log), (Config::default(), true));
        assert!(lines(&log).is_empty());
    }

    #[test]
    fn read_config_takes_its_own_version() {
        let (_dir, boot) = boot("config-own");
        let log = MemoryLog::default();
        // A BOM, as Windows PowerShell 5.1 writes, and a field a later version may add.
        let bytes = b"\xEF\xBB\xBF{ \"version\": 1, \"automatic\": false, \"later\": 3 }\r\n";
        fs::write(boot.dir.file(DataFile::Config), bytes).unwrap();

        assert_eq!(read_config(&boot, &log), (Config::new(false), false));
        assert!(lines(&log).is_empty());
    }

    #[test]
    fn read_config_newer_keeps_the_file_byte_for_byte() {
        let (_dir, boot) = boot("config-newer");
        let log = MemoryLog::default();
        let path = boot.dir.file(DataFile::Config);
        let bytes = b"{ \"version\": 2, \"automatic\": { \"mode\": \"off\" } }";
        fs::write(&path, bytes).unwrap();

        assert_eq!(read_config(&boot, &log), (Config::default(), false));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let lines = lines(&log);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].0, Level::Warn);
        assert!(lines[0].2.contains("version 2"), "{lines:?}");
    }

    #[test]
    fn read_config_bad_gives_the_default_and_a_line() {
        let (_dir, boot) = boot("config-bad");
        let log = MemoryLog::default();
        let path = boot.dir.file(DataFile::Config);
        fs::write(&path, b"{ \"version\": 1, \"automatic\": \"yes\"").unwrap();

        assert_eq!(read_config(&boot, &log), (Config::default(), false));
        let bad = lines(&log);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].2.contains("not a version 1 config"), "{bad:?}");

        // A file that does not open (a folder in its place) is the same: the default, a line, no first run.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let log = MemoryLog::default();
        assert_eq!(read_config(&boot, &log), (Config::default(), false));
        let unread = lines(&log);
        assert_eq!(unread.len(), 1, "{unread:?}");
        assert!(unread[0].2.contains("does not read"), "{unread:?}");
    }

    fn store_flavor() -> Flavor {
        Flavor::Store {
            family: package::STORE_FAMILY.to_owned(),
            full_name: "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0".to_owned(),
        }
    }

    /// A Store build's boot whose GitHub config sits in `github\config.json` of the test folder.
    fn store_boot(tag: &str) -> (TempDir, Boot, PathBuf) {
        let (dir, boot) = boot(tag);
        let github_dir = dir.0.join("github");
        fs::create_dir(&github_dir).unwrap();
        let github = github_dir.join("config.json");
        let boot = Boot {
            flavor: store_flavor(),
            github_config: Some(github.clone()),
            ..boot
        };
        (dir, boot, github)
    }

    /// The Store build's first run takes Automatic from the GitHub build's config.json and only reads it: the core
    /// writes the Store build's own file (`WriteConfig`), never this step.
    #[test]
    fn a_store_first_run_copies_automatic_from_the_github_config_read_only() {
        let (dir, boot, github) = store_boot("config-store-copy");
        let bytes = b"{ \"version\": 1, \"automatic\": false }";
        fs::write(&github, bytes).unwrap();
        let log = MemoryLog::default();

        assert_eq!(read_config(&boot, &log), (Config::new(false), true));
        assert_eq!(fs::read(&github).unwrap(), bytes);
        assert_eq!(names_in(&dir.0.join("github")), ["config.json"]);
        assert!(!boot.dir.file(DataFile::Config).exists());
        assert!(
            lines(&log)
                .iter()
                .any(|(_, _, t)| t.contains("Automatic off copied")),
            "{:?}",
            lines(&log)
        );

        // Its own config, once there, wins: the GitHub file is not read again.
        fs::write(
            boot.dir.file(DataFile::Config),
            b"{ \"version\": 1, \"automatic\": true }",
        )
        .unwrap();
        assert_eq!(read_config(&boot, &log), (Config::new(true), false));
        assert_eq!(fs::read(&github).unwrap(), bytes);
    }

    /// A newer, bad or missing GitHub config gives the default; it is still the Store build's first run.
    #[test]
    fn a_store_first_run_without_a_usable_github_config_takes_the_default() {
        let (dir, boot, github) = store_boot("config-store-default");
        for bytes in [
            &b"{ \"version\": 2, \"automatic\": false }"[..],
            b"{ \"version\": 1, \"automatic\": \"no\" }",
        ] {
            fs::write(&github, bytes).unwrap();
            let log = MemoryLog::default();
            assert_eq!(read_config(&boot, &log), (Config::default(), true));
            assert_eq!(fs::read(&github).unwrap(), bytes, "never rewritten");
        }
        fs::remove_file(&github).unwrap();
        let log = MemoryLog::default();
        assert_eq!(read_config(&boot, &log), (Config::default(), true));
        assert!(names_in(&dir.0.join("github")).is_empty(), "nothing made");
    }

    /// The GitHub build has no GitHub config to copy: a file at that place is never read.
    #[test]
    fn a_github_first_run_copies_nothing() {
        let (_dir, store, github) = store_boot("config-github-first");
        fs::write(&github, b"{ \"version\": 1, \"automatic\": false }").unwrap();
        let boot = Boot {
            flavor: Flavor::Github,
            github_config: None,
            ..store
        };
        assert_eq!(
            read_config(&boot, &MemoryLog::default()),
            (Config::default(), true)
        );
    }

    /// A test loop window that quits on `WM_CLOSE`, as every tray takes it.
    struct QuitOnClose;

    impl LoopHandler for QuitOnClose {
        fn event(&self, event: Event) -> Flow {
            if event == Event::Menu(MenuCommand::Quit) {
                Flow::Quit
            } else {
                Flow::Go
            }
        }

        fn session(&self, _: SessionChange) -> Flow {
            Flow::Go
        }

        fn timer(&self) -> Flow {
            Flow::Go
        }

        fn next_timer_ms(&self) -> u32 {
            60_000
        }
    }

    fn handover_class() -> PCWSTR {
        w!("Wakeshot.Loop.Test.Handover")
    }

    /// The quit request on real objects with test names: this unpackaged test process plays the GitHub tray, with a
    /// test tray mutex and a loop window of a test class on another thread. The Store side finds it, sees no package,
    /// asks it to quit and takes the mutex after it. No real tray, mutex or class is touched.
    #[test]
    fn the_quit_request_closes_a_github_tray_and_takes_its_mutex() {
        let (_dir, boot) = boot("handover");
        let (ready_tx, ready_rx) = mpsc::channel();
        let holder_boot = boot.clone();
        let holder = thread::spawn(move || {
            let lock = take_tray(&holder_boot)
                .unwrap()
                .expect("the GitHub side takes the mutex");
            let loop_window = window::LoopWindow::with_class(handover_class()).unwrap();
            ready_tx.send(()).unwrap();
            let result = loop_window.run(&QuitOnClose);
            // As a tray's: the mutex goes last, after the loop.
            drop(lock);
            result
        });
        ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            take_tray(&boot).unwrap().is_none(),
            "the GitHub side holds it"
        );

        let os = TrayHandover {
            boot: &boot,
            find: || window::find_class(handover_class()),
        };
        let log = MemoryLog::default();
        let handed = handover::take_from_github_tray(&os, package::STORE_FAMILY, &log).unwrap();

        assert!(matches!(handed, Handed::Go(_)), "{handed:?}");
        assert_eq!(holder.join().unwrap(), Ok(()));
        let asked = format!(
            "a GitHub tray runs (pid {}): asked it to quit",
            std::process::id()
        );
        assert!(
            lines(&log).iter().any(|(_, _, t)| t.contains(&asked)),
            "{:?}",
            lines(&log)
        );
    }

    /// The watch after a yield on real objects with test names: no Store tray in this unpackaged test process, so a
    /// free mutex comes back to this tray, and one another thread holds is left to it.
    #[test]
    fn the_watch_after_a_yield_takes_a_free_mutex_back() {
        let (_dir, boot) = boot("watch");
        let os = TrayHandover {
            boot: &boot,
            find: || window::find_class(w!("Wakeshot.Loop.Test.Watch")),
        };
        let log = MemoryLog::default();
        let back = handover::watch_store_start(&os, 0, &log).unwrap();
        assert!(matches!(back, Watched::Back(_)), "{back:?}");
        drop(back);

        let (held_tx, held_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let holder_boot = boot.clone();
        let holder = thread::spawn(move || {
            let lock = take_tray(&holder_boot)
                .unwrap()
                .expect("the other side takes it");
            held_tx.send(()).unwrap();
            done_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            drop(lock);
        });
        held_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let left = handover::watch_store_start(&os, 0, &log).unwrap();
        assert!(matches!(left, Watched::StoreRuns), "{left:?}");
        done_tx.send(()).unwrap();
        holder.join().unwrap();
    }

    /// Until a reset worked, which is the core's to send: a start that ends before it reports the file again.
    #[test]
    fn corrupt_journal_left_by_others_is_reported_until_its_reset() {
        let (_dir, boot) = boot("corrupt-left");
        let rig = Rig::new();
        fs::write(
            boot.dir.file(DataFile::JournalCorrupt),
            b"{ set aside by restore mode",
        )
        .unwrap();

        let first = startup_restore(&mut rig.executor(&boot), rig.log.as_ref());
        assert!(first.corrupt);
        assert_eq!(first.journal, None);
        assert_eq!(names_in(boot.dir.root()), ["journal.json.corrupt"]);

        let mut second = rig.executor(&boot);
        assert!(startup_restore(&mut second, rig.log.as_ref()).corrupt);
        second.run(&wakeshot_core::command::Command::ResetLost { damaged: true });
        assert_eq!(names_in(boot.dir.root()), ["journal.json.corrupt.seen"]);

        let third = startup_restore(&mut rig.executor(&boot), rig.log.as_ref());
        assert!(!third.corrupt);
        assert_eq!(names_in(boot.dir.root()), ["journal.json.corrupt.seen"]);
    }

    #[test]
    fn startup_restore_restores_a_gone_owner() {
        let (_dir, boot) = boot("restore-gone");
        let rig = Rig::new();
        rig.overridden_by(&boot, DEAD);

        let startup = startup_restore(&mut rig.executor(&boot), rig.log.as_ref());

        assert_eq!(
            startup,
            Startup {
                journal: None,
                corrupt: false,
                unread: false,
            }
        );
        assert_eq!(rig.stored(), restored_values());
        assert!(!boot.dir.file(DataFile::Journal).exists());
        assert_eq!(
            rig.said(),
            ["startup restore done: no journal entry is left"]
        );
    }

    #[test]
    fn startup_restore_keeps_a_live_owners_entries() {
        for alive in [Alive::Yes, Alive::Unknown] {
            let (_dir, boot) = boot("restore-alive");
            let rig = Rig::new();
            rig.overridden_by(&boot, DEAD);
            rig.alive(DEAD, alive);
            let mut paused = false;

            let startup = restore_with_retry(&mut rig.executor(&boot), rig.log.as_ref(), || {
                paused = true;
            });

            let journal = Journal {
                owner: DEAD,
                entries: KEYS.iter().map(|&key| entry(key)).collect(),
            };
            assert_eq!(startup.journal, Some(journal), "{alive:?}");
            assert!(!paused, "a journal that read is not tried again");
            assert_eq!(rig.stored(), [Some(0); 3]);
            assert!(boot.dir.file(DataFile::Journal).exists());
            assert_eq!(
                rig.said(),
                ["startup restore done: 3 journal entries left for the retry on the tick"]
            );
        }
    }

    #[test]
    fn startup_restore_without_a_journal_tries_once() {
        let (_dir, boot) = boot("restore-none");
        let rig = Rig::new();
        let mut paused = false;

        let startup = restore_with_retry(&mut rig.executor(&boot), rig.log.as_ref(), || {
            paused = true;
        });

        assert_eq!(
            startup,
            Startup {
                journal: None,
                corrupt: false,
                unread: false,
            }
        );
        assert!(!paused);
        // The one line that shows step 6 ran, as the restore at Quit has its own.
        assert_eq!(
            rig.said(),
            ["startup restore done: no journal entry is left"]
        );
    }

    #[test]
    fn a_journal_read_that_fails_is_tried_once_more() {
        let (_dir, boot) = boot("retry-works");
        let rig = Rig::new();
        rig.overridden_by(&boot, DEAD);
        let journal = boot.dir.file(DataFile::Journal);
        let left = fs::read(&journal).unwrap();
        // A folder in the file's place makes the open fail with 5, as a pending delete does.
        fs::remove_file(&journal).unwrap();
        fs::create_dir(&journal).unwrap();
        let mut pauses = 0;

        let startup = restore_with_retry(&mut rig.executor(&boot), rig.log.as_ref(), || {
            pauses += 1;
            fs::remove_dir(&journal).unwrap();
            fs::write(&journal, &left).unwrap();
        });

        assert_eq!(pauses, 1);
        assert_eq!(startup.journal, None);
        assert!(!startup.unread, "the second read worked");
        assert_eq!(rig.stored(), restored_values());
        assert!(!journal.exists());
        assert_eq!(rig.warned("still does not read"), 0);
    }

    #[test]
    fn a_journal_that_still_does_not_read_is_logged() {
        let (_dir, boot) = boot("retry-fails");
        let rig = Rig::new();
        fs::create_dir(boot.dir.file(DataFile::Journal)).unwrap();
        let mut pauses = 0;

        let startup = restore_with_retry(&mut rig.executor(&boot), rig.log.as_ref(), || {
            pauses += 1;
        });

        assert_eq!(pauses, 1);
        assert_eq!(
            startup,
            Startup {
                journal: None,
                corrupt: false,
                unread: true,
            }
        );
        assert_eq!(
            rig.warned("still does not read or go aside after one retry"),
            1
        );
        // The executor's own line for each of the two reads.
        assert_eq!(rig.warned("startup: journal.json does not read"), 2);
        assert!(
            rig.said()
                .iter()
                .all(|t| !t.starts_with("startup restore done")),
            "the warnings say it: {:?}",
            rig.said()
        );
    }

    #[test]
    fn started_carries_this_tray() {
        let (_dir, boot) = boot("started");
        let log = MemoryLog::default();
        let journal = Journal {
            owner: DEAD,
            entries: vec![entry(SettingKey::LidDc)],
        };
        let me = process::current().unwrap();

        // `unread` never comes with a journal from the executor; the copy is checked field by field all the same.
        for (owner, first_run, unread) in [(true, false, false), (false, true, true)] {
            let startup = Startup {
                journal: Some(journal.clone()),
                corrupt: true,
                unread,
            };
            let event = started(&boot, Config::new(false), first_run, &startup, owner, &log);
            let Event::Started {
                config,
                journal: got,
                journal_unread,
                owner: got_owner,
                on_console,
                tray,
                first_run: got_first_run,
            } = event
            else {
                panic!("not Started: {event:?}");
            };
            assert_eq!(tray, me);
            assert_eq!(config, Config::new(false));
            assert_eq!(got, Some(journal.clone()));
            assert_eq!(journal_unread, unread);
            assert_eq!((got_owner, got_first_run), (owner, first_run));
            assert_eq!(on_console, session::on_console().unwrap_or(false));
        }
    }

    #[test]
    fn lock_state_at_start() {
        let log = MemoryLog::default();
        assert!(locked_from(Some(true), &log));
        assert!(!locked_from(Some(false), &log));
        assert!(lines(&log).is_empty());

        assert!(!locked_from(None, &log));
        let unknown = lines(&log);
        assert_eq!(unknown.len(), 1, "{unknown:?}");
        assert!(unknown[0].2.contains("unknown"), "{unknown:?}");
    }

    /// A temp file name in `store::write_atomic`'s shape, `<target>.<pid>.<n>.<16 hex>.tmp` (`store::temp_name`), with
    /// a fixed random part.
    fn temp(target: &str, pid: u32, n: u64) -> String {
        format!("{target}.{pid}.{n}.00c0ffee1234abcd.tmp")
    }

    /// The clean-up reads names with `store::temp_pid`, so the names its test makes must read back there; the old
    /// 3-part shape, which no write makes any more, is not a temp of ours.
    #[test]
    fn temp_names_give_their_pid() {
        assert_eq!(store::temp_pid(&temp("config.json", 1234, 0)), Some(1234));
        assert_eq!(store::temp_pid(&temp("run-77.json", 4, u64::MAX)), Some(4));
        for other in [
            "config.json".to_owned(),
            "notes.tmp".to_owned(),
            "config.json.1234.0.tmp".to_owned(),
            format!("{}.json", temp("config.json", 1234, 0)),
        ] {
            assert_eq!(store::temp_pid(&other), None, "{other}");
        }
    }

    /// The Store layout: the journal has its own folder, which the clean-up scans too, so a journal temp left there
    /// never keeps the folder alive.
    #[test]
    fn stale_temp_files_are_removed() {
        let (dir, _) = boot("temps");
        let (root, journal) = (dir.0.join("data"), dir.0.join(".wakeshot"));
        let boot = Boot::at(
            DataDir::split(root.clone(), journal.clone()),
            Names::test("startup-temps"),
            false,
        )
        .unwrap();
        let liveness = FakeLiveness::default();
        let log = MemoryLog::default();
        let holds = boot.dir.holds();
        for folder in [&root, &holds, &journal] {
            fs::create_dir_all(folder).unwrap();
        }
        // Pid 10 runs no process (`FakeLiveness` answers `NotRunning` for any pid it was not given).
        fs::write(root.join(temp("config.json", 10, 0)), b"{}").unwrap();
        fs::write(holds.join(temp("run-5.json", 10, 1)), b"{}").unwrap();
        // Pid 20 started before the write, so it may be the writer; pid 30 started after it, a reused pid.
        fs::write(root.join(temp("state.json", 20, 2)), b"{}").unwrap();
        fs::write(journal.join(temp("journal.json", 30, 3)), b"{}").unwrap();
        fs::write(journal.join(temp("journal.json", 20, 6)), b"{}").unwrap();
        // Pid 40's liveness is Unknown.
        fs::write(holds.join(temp("keep-awake.json", 40, 4)), b"{}").unwrap();
        // Not temp files of ours, or not files.
        fs::write(root.join("config.json"), b"{}").unwrap();
        fs::write(root.join("notes.tmp"), b"").unwrap();
        fs::write(root.join("config.json.10.7.tmp"), b"").unwrap();
        fs::create_dir(root.join(temp("old.json", 10, 5))).unwrap();
        *liveness.starts.lock().unwrap() = vec![
            (20, Lookup::Running(FileTime(1))),
            (30, Lookup::Running(FileTime(u64::MAX))),
            (40, Lookup::Unknown),
        ];

        remove_stale_temps(&boot, &liveness, &log);

        let mut kept_in_root = vec![
            "config.json".to_owned(),
            "config.json.10.7.tmp".to_owned(),
            "holds".to_owned(),
            "notes.tmp".to_owned(),
            temp("old.json", 10, 5),
            temp("state.json", 20, 2),
        ];
        kept_in_root.sort();
        assert_eq!(names_in(&root), kept_in_root);
        assert_eq!(names_in(&holds), [temp("keep-awake.json", 40, 4)]);
        assert_eq!(names_in(&journal), [temp("journal.json", 20, 6)]);
        let mut removed: Vec<String> = lines(&log)
            .into_iter()
            .map(|(level, _, text)| {
                assert_eq!(level, Level::Info, "{text}");
                text
            })
            .collect();
        removed.sort();
        assert_eq!(
            removed,
            [
                format!(
                    "removed {}, a temp file left by pid 10",
                    temp("config.json", 10, 0)
                ),
                format!(
                    "removed {}, a temp file left by pid 30",
                    temp("journal.json", 30, 3)
                ),
                format!(
                    "removed {}, a temp file left by pid 10",
                    temp("run-5.json", 10, 1)
                ),
            ]
        );
    }

    #[test]
    fn stale_temps_in_a_new_folder_need_nothing() {
        let (dir, _) = boot("temps-none");
        let boot = Boot::at(
            DataDir::split(dir.0.join("not-made-yet"), dir.0.join("no-journal-yet")),
            Names::test("t"),
            false,
        )
        .unwrap();
        let log = MemoryLog::default();
        remove_stale_temps(&boot, &FakeLiveness::default(), &log);
        assert!(lines(&log).is_empty());
    }

    #[test]
    fn open_log_rolls_then_opens_as_tray() {
        let (_dir, boot) = boot("log");
        let logs = boot.dir.logs();
        fs::create_dir(&logs).unwrap();
        let old = vec![b'x'; 1024 * 1024 + 1];
        fs::write(logs.join("wakeshot.log"), &old).unwrap();

        let log = open_log(&boot);
        log.line(Level::Info, "test", "first line after the roll");
        drop(log);

        let files = crate::log::log_files(&logs);
        assert_eq!(files.len(), 2, "{files:?}");
        assert_eq!(fs::read(&files[0]).unwrap(), old);
        let text = fs::read_to_string(logs.join("wakeshot.log")).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(
            text.contains(" tray ") && text.contains("test: first line after the roll"),
            "{text}"
        );
    }

    #[test]
    fn open_log_makes_the_folder() {
        let (_dir, boot) = boot("log-new");
        let log = open_log(&boot);
        log.line(Level::Info, "test", "hello");
        drop(log);
        let text = fs::read_to_string(boot.dir.logs().join("wakeshot.log")).unwrap();
        assert!(text.contains("test: hello"), "{text}");
    }

    fn wait_up_to(child: &mut Child, limit: Duration) -> ExitStatus {
        let end = Instant::now() + limit;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > end {
                let _ = child.kill();
                panic!("the child did not end within {limit:?}");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn panic_hook_logs_then_aborts() {
        if let Some(logs) = std::env::var_os(PANIC_CHILD) {
            let log = Arc::new(LogWriter::open(Path::new(&logs), Proc::Tray).unwrap());
            install_panic_hook(log);
            panic!("startup test panic {}", "x".repeat(PANIC_TEXT_MAX));
        }
        let dir = TempDir::new("panic");
        let logs = dir.0.join("logs");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "app::startup::tests::panic_hook_logs_then_aborts",
                "--exact",
                "--test-threads=1",
            ])
            .env(PANIC_CHILD, &logs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let status = wait_up_to(&mut child, Duration::from_secs(60));

        assert_ne!(status.code(), Some(PANIC_EXIT), "the panic unwound");
        assert_eq!(status.code().map(|c| c as u32), Some(ABORT_EXIT));
        let text = fs::read_to_string(logs.join("wakeshot.log")).unwrap();
        let panics: Vec<&str> = text.lines().filter(|l| l.contains("panic")).collect();
        assert_eq!(panics.len(), 1, "{text}");
        let line = panics[0];
        assert!(line.contains(" tray ") && line.contains("ERROR"), "{line}");
        assert!(line.contains("startup.rs:"), "{line}");
        assert!(line.contains("startup test panic"), "{line}");
        // Cut to the limit: the message's tail never reaches the log.
        assert!(!line.contains(&"x".repeat(PANIC_TEXT_MAX)), "{line}");
    }

    /// v1 adds no hook folder, so the "hooks added" notice never posts: the installed tray's start removes the Cursor
    /// folder an earlier build added and posts nothing. This fails if a start adds a folder or posts the notice again.
    #[test]
    fn the_installed_start_removes_an_old_hook_folder_and_posts_no_notice() {
        let dir = TempDir::new("agent-hooks");
        let folders = agent_hooks::Folders {
            profile: dir.0.join("profile"),
            local_app_data: dir.0.join("local"),
        };
        let current = folders
            .local_app_data
            .join(r"HaikAsatryan.Wakeshot\current");
        fs::create_dir_all(&current).unwrap();
        let hook_exe = current.join(agent_hooks::HOOK_EXE);
        fs::write(&hook_exe, b"MZ").unwrap();
        fs::create_dir_all(folders.profile.join(".cursor")).unwrap();
        let record = dir.0.join(r"Wakeshot\agent-hooks.json");
        let tray = current.join("wakeshot-tray.exe");
        let sink = FakeEventSink::default();
        let log = MemoryLog::default();
        let plugin = folders.profile.join(r".cursor\plugins\local\wakeshot");
        let earlier = || agent_hooks::add_as_an_earlier_build(&folders, &record, &hook_exe, &log);

        // A dev build's tray and a tray above Medium touch nothing and post nothing.
        assert_eq!(earlier(), ["Cursor"]);
        let dev = dir.0.join(r"target\debug\wakeshot-tray.exe");
        agent_hooks_for(&dev, &folders, &record, Ok(false), &sink, &log);
        agent_hooks_for(&tray, &folders, &record, Ok(true), &sink, &log);
        assert!(plugin.join(agent_hooks::MARKER).is_file());
        let said = |part: &str| lines(&log).iter().any(|(_, _, text)| text.contains(part));
        assert!(said(
            "this tray is not Velopack's install, so it touches no agent's hook folder"
        ));

        // The installed tray at Medium: the folder goes, and no notice, now or at the next start.
        agent_hooks_for(&tray, &folders, &record, Ok(false), &sink, &log);
        assert!(!plugin.exists());
        assert!(said(r"Cursor: .cursor\plugins\local\wakeshot removed"));
        agent_hooks_for(&tray, &folders, &record, Ok(false), &sink, &log);
        assert!(!plugin.exists());
        assert_eq!(sink.events(), []);
    }

    #[test]
    fn a_dry_run_adds_no_agent_hooks() {
        let dir = TempDir::new("agent-hooks-dry");
        let boot = Boot::at(
            DataDir::at(dir.0.clone()),
            Names::test("startup-agent-hooks-dry"),
            true,
        )
        .unwrap();
        let sink = Arc::new(FakeEventSink::default());
        let started = add_agent_hooks(&boot, sink.clone(), Arc::new(MemoryLog::default()));
        assert!(started.is_none());
        assert!(sink.events().is_empty());
    }
}
