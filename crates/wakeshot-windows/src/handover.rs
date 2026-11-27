//! The rules for both builds on one PC (`docs/phases/09-store.md`, "Two builds on one PC"): the Store tray asks a
//! running GitHub tray to quit, tells the core the GitHub build is installed, runs its uninstaller on the notice's
//! click once the user says Yes, and copies Automatic on its first run; a GitHub tray that finds the Store package
//! opens it and exits, or runs after all when no Store tray comes; at sign-in, once the Store tray has run, it only
//! exits. The Store CLI asks whether a GitHub tray runs instead of its own.
//!
//! Every rule gets the Windows reads it needs as values or through a small trait, so the tests run each row with fakes
//! and never touch a real tray, the real uninstall key or the Store app. The real forms are here too, except the quit
//! request's, which `app::startup` gives: it owns the tray mutex.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use wakeshot_core::files::{self, Config, Read};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_TIMEOUT,
    GetLastError, WIN32_ERROR,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW,
};
use windows::core::HSTRING;

use crate::WinError;
use crate::app::window;
use crate::log::{Level, Log};
use crate::package::{self, Flavor, STORE_FAMILY};
use crate::process::{self, Started};
use crate::shell;
use crate::store::{DataDir, DataFile};

const AREA: &str = "handover";

/// The GitHub build's uninstall key under `HKCU`, named after Velopack's pack id. Velopack writes it at install and on
/// each update, with `UninstallString` = `"<install folder>\Update.exe" --uninstall` (`docs/research/distribution.md`,
/// section 1).
pub const GITHUB_UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\HaikAsatryan.Wakeshot";

const UNINSTALL_VALUE: &str = "UninstallString";

/// Velopack's global flag for no dialog (`Update.exe -s, --silent`; its `QuietUninstallString` is the command plus
/// this). The tray asks first ([`REMOVE_QUESTION`]), so Velopack's own dialogs would only ask again.
const SILENT: &str = "--silent";

/// Settings > Apps > Installed apps: where the user can remove the GitHub build when its uninstaller does not start.
pub const INSTALLED_APPS: &str = "ms-settings:appsfeatures";

/// How long the Store tray waits for a GitHub tray it asked to quit before it looks whether another tray took the
/// mutex meanwhile. A tray destroys its loop window as soon as its loop takes the Quit, then restores the user's
/// settings, stops its guard and its threads, and lets the mutex go last.
pub const QUIT_WAIT_MS: u32 = 20_000;

/// How long the Store tray waits for the tray mutex in each of its two waits, so up to about twice this from its first
/// look: while the holder has no loop window yet (one still starting: at sign-in both builds start together, and a tray
/// makes its window after its startup restore, architecture section 4, "Tray startup" step 8), then again from the ask
/// to quit (the holder's loop may be busy before it takes the Quit, its IO thread may take 10 s, then its threads and
/// the icon go). The second wait is not cut short by the first: a holder whose window comes late is as slow to quit as
/// any other, and staying out sooner could leave no tray at all. Change it when a field log shows a quit or a start
/// that takes longer.
pub const LEAVING_WAIT_MS: u32 = 120_000;

/// How often the Store tray looks again, for the window and for the mutex coming free.
pub const WINDOW_POLL_MS: u32 = 250;

/// How long a GitHub tray that yielded watches for the Store tray's window before it takes the mutex back and runs
/// itself. The Store tray makes its window after its own startup restore, so at sign-in it can take a while. Change it
/// when the live test shows a Store start that takes longer.
pub const STORE_START_WAIT_MS: u32 = 30_000;

/// What the handover does in this tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The GitHub build, or any exe run from `target\`: it yields to an installed Store build.
    Github,
    /// The Store build: it asks a GitHub tray to quit and offers to remove the GitHub build.
    Store,
    /// No handover: a dry run (its own mutex and window class, so it never meets a real tray), or a GitHub tray that
    /// took the mutex back because the Store build did not start.
    None,
}

impl Role {
    pub fn of(flavor: &Flavor, dry_run: bool) -> Self {
        match (flavor, dry_run) {
            (_, true) => Self::None,
            (Flavor::Github, false) => Self::Github,
            (Flavor::Store { .. }, false) => Self::Store,
        }
    }
}

/// How this tray was started, which only the GitHub yield reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// By the GitHub build's Run value at sign-in, which carries [`crate::hooks::SIGNIN_ARG`].
    SignIn,
    /// Any other way: from Start or a shortcut, by Velopack after an update, by the Store, or a dry run.
    Other,
}

/// A Store tray: a process of this tray's own package family or of the Store build's. Any other family is another
/// app's, which a GitHub exe started inside that app's package carries (R2 finding 8).
fn is_store_tray(family: &str, own_family: &str) -> bool {
    family == own_family || family == STORE_FAMILY
}

/// The loop window of the tray that holds the mutex, and its process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayWindow {
    /// The window as a number, as `WindowSink` keeps it.
    pub hwnd: isize,
    pub pid: u32,
}

/// What the quit request needs from Windows: the tray mutex, the other tray's window and process, a pause.
pub trait QuitOs {
    /// The held tray mutex.
    type Lock;
    /// `None`: not taken within `wait_ms`.
    fn take_tray(&self, wait_ms: u32) -> Result<Option<Self::Lock>, WinError>;
    /// This session's real tray window (`Wakeshot.Loop`, never the dry run's); `None`: no such window.
    fn find_window(&self) -> Result<Option<TrayWindow>, WinError>;
    /// `None`: the process has no package identity.
    fn process_family(&self, pid: u32) -> Result<Option<String>, WinError>;
    /// Posts `WM_CLOSE`. `false`: the window went first.
    fn post_close(&self, window: TrayWindow) -> Result<bool, WinError>;
    fn pause(&self, ms: u64);
}

/// How the quit request ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Handed<L> {
    /// The tray mutex is this tray's now: the start goes on.
    Go(L),
    /// Another tray stays: this one exits 0, so never two trays run.
    Stay,
}

/// The Store tray found the tray mutex taken. A GitHub tray (a loop window whose process is not a Store tray: no
/// package, or another app's package, as a GitHub exe started inside one carries) is asked to quit, which every
/// version takes as Quit from the menu (restore, guard stopped) once its loop gets to it. Once asked, it is waited for
/// up to [`LEAVING_WAIT_MS`] in all, whether its window is gone (quitting) or still there (its loop busy); only a window
/// of another process at [`QUIT_WAIT_MS`] (a new tray took the mutex) ends the wait sooner. A Store tray of
/// `own_family` or the Store's family, a window or process that does not read, or a failed ask: nothing was asked, the
/// holder runs on, and this tray stays out. It goes on only with the mutex, so never two trays run, and it never
/// stays out while a tray it asked to quit is about to let go. `Err` only when the mutex itself fails.
pub fn take_from_github_tray<O: QuitOs>(
    os: &O,
    own_family: &str,
    log: &dyn Log,
) -> Result<Handed<O::Lock>, WinError> {
    let window = match holder_window(os, log)? {
        Holder::Window(window) => window,
        Holder::Gone(lock) => return Ok(Handed::Go(lock)),
        Holder::Unknown => return Ok(Handed::Stay),
    };
    let pid = window.pid;
    match os.process_family(pid) {
        Ok(None) => {}
        Ok(Some(family)) if is_store_tray(&family, own_family) => {
            let text =
                format!("another Store tray runs (pid {pid}, package {family}); this one exits");
            log.line(Level::Info, AREA, &text);
            return Ok(Handed::Stay);
        }
        Ok(Some(family)) => {
            let text = format!(
                "the running tray (pid {pid}) runs inside another app's package ({family}), so it is a GitHub tray"
            );
            log.line(Level::Info, AREA, &text);
        }
        Err(e) => {
            let text = format!(
                "the running tray's package does not read (pid {pid}): {} failed with {}; this tray exits",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            return Ok(Handed::Stay);
        }
    }
    let wait_s = QUIT_WAIT_MS / 1000;
    let text = match os.post_close(window) {
        Ok(true) => {
            format!("a GitHub tray runs (pid {pid}): asked it to quit, waiting up to {wait_s} s")
        }
        // It is quitting already: its mutex comes free all the same.
        Ok(false) => format!(
            "a GitHub tray ran (pid {pid}) and its window went before the ask; waiting up to {wait_s} s"
        ),
        Err(e) => {
            let text = format!(
                "a GitHub tray runs (pid {pid}), but the ask to quit failed: {} failed with {}; this tray exits",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            return Ok(Handed::Stay);
        }
    };
    log.line(Level::Info, AREA, &text);
    if let Some(lock) = os.take_tray(QUIT_WAIT_MS)? {
        log.line(Level::Info, AREA, "the GitHub tray quit; this tray starts");
        return Ok(Handed::Go(lock));
    }
    let more_s = (LEAVING_WAIT_MS - QUIT_WAIT_MS) / 1000;
    let text = match os.find_window() {
        // The asked tray let the mutex go and a new one took it: that one runs, so this one stays out.
        Ok(Some(other)) if other.pid != pid => {
            let text = format!(
                "the GitHub tray (pid {pid}) is gone, and another tray (pid {}) holds the tray mutex now; this tray \
                 exits",
                other.pid
            );
            log.line(Level::Info, AREA, &text);
            return Ok(Handed::Stay);
        }
        Ok(Some(_)) => format!(
            "the GitHub tray (pid {pid}) still has its window after {wait_s} s: its loop has not taken the Quit yet; \
             waiting up to {more_s} s more"
        ),
        Ok(None) => format!(
            "the GitHub tray closed its window and is still quitting after {wait_s} s; waiting up to {more_s} s more"
        ),
        Err(e) => format!(
            "the GitHub tray did not quit within {wait_s} s, and its window does not read ({} failed with {}); \
             waiting up to {more_s} s more",
            e.call, e.code
        ),
    };
    log.line(Level::Info, AREA, &text);
    match os.take_tray(LEAVING_WAIT_MS - QUIT_WAIT_MS)? {
        Some(lock) => {
            log.line(Level::Info, AREA, "the GitHub tray quit; this tray starts");
            Ok(Handed::Go(lock))
        }
        None => {
            let text = format!(
                "another tray still holds the tray mutex {} s after the ask; this tray exits",
                LEAVING_WAIT_MS / 1000
            );
            log.line(Level::Warn, AREA, &text);
            Ok(Handed::Stay)
        }
    }
}

enum Holder<L> {
    Window(TrayWindow),
    /// The mutex came free while the window was looked for.
    Gone(L),
    Unknown,
}

/// The holder's window. A tray that is starting has none yet and one that is quitting has none any more, so it is
/// looked for again every [`WINDOW_POLL_MS`] for up to [`LEAVING_WAIT_MS`], with the mutex tried each time: a quitting
/// tray, or a GitHub tray that yields to this build, lets it go meanwhile.
fn holder_window<O: QuitOs>(os: &O, log: &dyn Log) -> Result<Holder<O::Lock>, WinError> {
    let mut waited = 0;
    loop {
        match os.find_window() {
            Ok(Some(window)) => return Ok(Holder::Window(window)),
            Ok(None) => {}
            Err(e) => {
                let text = format!(
                    "another tray holds the tray mutex, and its window does not read: {} failed with {}; this tray \
                     exits",
                    e.call, e.code
                );
                log.line(Level::Warn, AREA, &text);
                return Ok(Holder::Unknown);
            }
        }
        if let Some(lock) = os.take_tray(0)? {
            log.line(
                Level::Info,
                AREA,
                "the tray that held the tray mutex ended; this tray starts",
            );
            return Ok(Holder::Gone(lock));
        }
        if waited >= LEAVING_WAIT_MS {
            let text = format!(
                "another tray holds the tray mutex and has no window after {} s; this tray exits",
                LEAVING_WAIT_MS / 1000
            );
            log.line(Level::Warn, AREA, &text);
            return Ok(Holder::Unknown);
        }
        os.pause(u64::from(WINDOW_POLL_MS));
        waited += WINDOW_POLL_MS;
    }
}

/// How a GitHub tray's watch after its yield ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Watched<L> {
    /// A Store tray runs (its window came), or another tray holds the mutex: this tray exits.
    StoreRuns,
    /// No Store tray came and the mutex was free: this tray took it back and runs itself.
    Back(L),
}

/// The GitHub tray let the mutex go and opened the Store app: it watches up to `wait_ms` ([`STORE_START_WAIT_MS`]; 0
/// when the open failed) for a loop window of a Store tray. None came (a package that needs repair, an app blocked by
/// policy, a Store exe that fails at start): it takes the mutex back and runs, so a Store build that does not start
/// never leaves the PC with no tray. A mutex someone else holds by then is a Store tray still starting: this tray
/// exits, and never two run.
pub fn watch_store_start<O: QuitOs>(
    os: &O,
    wait_ms: u32,
    log: &dyn Log,
) -> Result<Watched<O::Lock>, WinError> {
    let mut waited = 0;
    loop {
        if let Ok(Some(window)) = os.find_window()
            && os.process_family(window.pid).ok().flatten().as_deref() == Some(STORE_FAMILY)
        {
            let text = format!("the Store tray runs (pid {}); this tray exits", window.pid);
            log.line(Level::Info, AREA, &text);
            return Ok(Watched::StoreRuns);
        }
        if waited >= wait_ms {
            break;
        }
        os.pause(u64::from(WINDOW_POLL_MS));
        waited += WINDOW_POLL_MS;
    }
    let wait_s = wait_ms / 1000;
    match os.take_tray(0)? {
        Some(lock) => {
            let text = format!(
                "no Store tray came within {wait_s} s; this tray takes the tray mutex back and runs, and hands over \
                 at a later start"
            );
            log.line(Level::Warn, AREA, &text);
            Ok(Watched::Back(lock))
        }
        None => {
            let text = format!(
                "another tray holds the tray mutex {wait_s} s after the handover, with no Store window yet; this \
                 tray exits"
            );
            log.line(Level::Info, AREA, &text);
            Ok(Watched::StoreRuns)
        }
    }
}

/// The Store tray at start: whether the GitHub build is installed, from its uninstall key's command. A key that does
/// not read counts as not installed, so a bad read never shows the notice.
pub fn github_installed(command: Result<Option<String>, WinError>, log: &dyn Log) -> bool {
    match command {
        Ok(Some(command)) if !command.trim().is_empty() => {
            log.line(
                Level::Info,
                AREA,
                "the GitHub build is installed too: its uninstall key has a command",
            );
            true
        }
        Ok(_) => {
            log.line(Level::Info, AREA, "the GitHub build is not installed");
            false
        }
        Err(e) => {
            let text = format!(
                "the GitHub build's uninstall key does not read: {} failed with {}; counted as not installed",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            false
        }
    }
}

/// What the clicks and the yield do on the desktop: start processes and open targets outside this process's package,
/// and ask the user.
pub trait Desktop {
    fn start_outside(&self, exe: &Path, args: &OsStr) -> Result<Started, WinError>;
    fn open(&self, target: &OsStr) -> Result<(), WinError>;
    /// Asks the user [`REMOVE_QUESTION`] with Yes and No; `true` only for Yes.
    fn confirm_removal(&self) -> Result<bool, WinError>;
}

/// The title of the question before the GitHub build is removed.
pub const REMOVE_TITLE: &str = "Wakeshot";

/// The question before the GitHub build is removed. Asked on every click, so no click the user did not mean (a stray
/// click message, the X of a banner, a click on another banner) can ever start the uninstall.
pub const REMOVE_QUESTION: &str = "Remove the copy of Wakeshot from GitHub?\n\nOnly one copy runs at a time. \
                                   The copy from the Microsoft Store stays.";

/// The real [`Desktop`] for this process's flavor: Explorer starts a process in the Store build
/// (`process::start_outside_package`).
pub struct RealDesktop<'a>(pub &'a Flavor);

impl Desktop for RealDesktop<'_> {
    fn start_outside(&self, exe: &Path, args: &OsStr) -> Result<Started, WinError> {
        process::start_outside_package(self.0, exe, args)
    }

    fn open(&self, target: &OsStr) -> Result<(), WinError> {
        shell::open_with_default_app(target)
    }

    /// A plain message box with No as the default button, so a stray Enter keeps the GitHub build. It comes to the
    /// front and stays on top: the tray has no window of its own for it to sit behind.
    fn confirm_removal(&self) -> Result<bool, WinError> {
        let (text, title) = (HSTRING::from(REMOVE_QUESTION), HSTRING::from(REMOVE_TITLE));
        // SAFETY: both strings are live and NUL-terminated for the call; no owner window.
        let answer = unsafe {
            MessageBoxW(
                None,
                &text,
                &title,
                MB_YESNO | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST,
            )
        };
        if answer.0 == 0 {
            // SAFETY: no arguments.
            let code = unsafe { GetLastError() }.0;
            return Err(WinError {
                call: "MessageBoxW",
                code,
            });
        }
        Ok(answer == IDYES)
    }
}

/// How the notice's click ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    Started(Started),
    /// The key has no command any more: the GitHub build is gone already.
    Gone,
    /// The user said No, or the question did not show: nothing started.
    Kept,
    /// Explorer did not answer in time and may still start the uninstaller, so nothing else is done.
    MayStart,
    /// The uninstaller did not start, so Installed apps opened instead (`opened`: that worked).
    Settings {
        opened: bool,
    },
}

/// The Store tray's `OtherCopy` notice was clicked: asks the user, then runs the GitHub build's uninstall command,
/// read again now from its key, with Velopack's silent flag, outside this package, so its hooks write the real `HKCU`
/// and `AppData`. Only a Yes starts it. When it cannot start, Installed apps opens instead, so the user can remove it
/// there; when Explorer did not answer in time, nothing more is done, as it may still start it. The log never names
/// the command: its path holds the user's name.
pub fn remove_github(
    command: Result<Option<String>, WinError>,
    desktop: &dyn Desktop,
    log: &dyn Log,
) -> Removal {
    let command = match command {
        Ok(Some(command)) if !command.trim().is_empty() => command,
        Ok(_) => {
            log.line(
                Level::Info,
                AREA,
                "notice click: the GitHub build's uninstall key has no command, so it is removed already",
            );
            return Removal::Gone;
        }
        Err(e) => {
            let why = format!(
                "its uninstall key does not read: {} failed with {}",
                e.call, e.code
            );
            return installed_apps(desktop, log, &why);
        }
    };
    let Some((exe, args)) = split_command(&command) else {
        return installed_apps(desktop, log, "its uninstall command does not parse");
    };
    match desktop.confirm_removal() {
        Ok(true) => {}
        Ok(false) => {
            log.line(
                Level::Info,
                AREA,
                "notice click: the user keeps the GitHub build",
            );
            return Removal::Kept;
        }
        Err(e) => {
            let text = format!(
                "notice click: the question did not show ({} failed with {}), so the GitHub build stays",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            return Removal::Kept;
        }
    }
    let args = with_silent(&args);
    match desktop.start_outside(&exe, OsStr::new(&args)) {
        Ok(started) => {
            let (level, text) = match started {
                Started::ByExplorer => (
                    Level::Info,
                    "notice click: the GitHub build's uninstaller started through Explorer"
                        .to_owned(),
                ),
                Started::Plain {
                    pid,
                    explorer: None,
                } => (
                    Level::Info,
                    format!("notice click: the GitHub build's uninstaller started, pid {pid}"),
                ),
                Started::Plain {
                    pid,
                    explorer: Some(e),
                } => (
                    Level::Warn,
                    format!(
                        "notice click: Explorer did not start the GitHub build's uninstaller ({} failed with {}), \
                         so this tray started it, pid {pid}",
                        e.call, e.code
                    ),
                ),
            };
            log.line(level, AREA, &text);
            Removal::Started(started)
        }
        // `start_outside_package` gives this when Explorer took longer than its wait; it does not start a second one.
        Err(e) if e.code == ERROR_TIMEOUT.0 => {
            let text = format!(
                "notice click: Explorer did not answer within {} s; the GitHub build's uninstaller may still start, \
                 and the next start reads the uninstall key again",
                process::EXPLORER_WAIT_MS / 1000
            );
            log.line(Level::Warn, AREA, &text);
            Removal::MayStart
        }
        Err(e) => {
            let why = format!(
                "its uninstaller did not start: {} failed with {}",
                e.call, e.code
            );
            installed_apps(desktop, log, &why)
        }
    }
}

fn installed_apps(desktop: &dyn Desktop, log: &dyn Log, why: &str) -> Removal {
    let text = format!(
        "notice click: the GitHub build is not removed, {why}; Installed apps opens instead"
    );
    log.line(Level::Warn, AREA, &text);
    let opened = match desktop.open(OsStr::new(INSTALLED_APPS)) {
        Ok(()) => true,
        Err(e) => {
            let text = format!(
                "notice click: Installed apps did not open: {} failed with {}",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            false
        }
    };
    Removal::Settings { opened }
}

/// The exe and the argument text of an uninstall command, the exe split off by `CommandLineToArgvW`'s rule for the
/// first token: up to the closing quote when it starts with one, else up to the first space or tab. An unclosed quote
/// or an empty exe is `None`, so a damaged value never runs.
fn split_command(command: &str) -> Option<(PathBuf, String)> {
    let command = command.trim_start();
    let (exe, rest) = match command.strip_prefix('"') {
        Some(quoted) => {
            let end = quoted.find('"')?;
            (&quoted[..end], &quoted[end + 1..])
        }
        None => command.split_at(command.find([' ', '\t']).unwrap_or(command.len())),
    };
    (!exe.is_empty()).then(|| (PathBuf::from(exe), rest.trim().to_owned()))
}

/// `args` with Velopack's silent flag, unless it has it already.
fn with_silent(args: &str) -> String {
    let silent = args
        .split_whitespace()
        .any(|arg| arg.eq_ignore_ascii_case(SILENT) || arg.eq_ignore_ascii_case("-s"));
    match (silent, args.is_empty()) {
        (true, _) => args.to_owned(),
        (false, true) => SILENT.to_owned(),
        (false, false) => format!("{args} {SILENT}"),
    }
}

/// The Store tray's first run (no `config.json` of its own): Automatic from the GitHub build's `config.json` when it
/// reads as a version 1 config, else the default (on). `read` is the file's bytes; nothing of the GitHub build is ever
/// written or deleted.
pub fn first_run_config(read: Result<Option<Vec<u8>>, WinError>, log: &dyn Log) -> Config {
    let (level, text, config) = match read {
        Ok(None) => (
            Level::Info,
            "first run: the GitHub build has no config.json, so Automatic starts on".to_owned(),
            Config::default(),
        ),
        Err(e) => (
            Level::Warn,
            format!(
                "first run: the GitHub build's config.json does not read: {} failed with {}; Automatic starts on",
                e.call, e.code
            ),
            Config::default(),
        ),
        Ok(Some(bytes)) => match files::read::<Config>(&bytes) {
            Read::Value(github) => (
                Level::Info,
                format!(
                    "first run: Automatic {} copied from the GitHub build's config.json",
                    if github.automatic { "on" } else { "off" }
                ),
                Config::new(github.automatic),
            ),
            Read::Newer(version) => (
                Level::Info,
                format!(
                    "first run: the GitHub build's config.json is version {version}, newer than this version's {}, \
                     so it is not copied; Automatic starts on",
                    Config::VERSION
                ),
                Config::default(),
            ),
            Read::Bad => (
                Level::Warn,
                format!(
                    "first run: the GitHub build's config.json is not a version {} config, so it is not copied; \
                     Automatic starts on",
                    Config::VERSION
                ),
                Config::default(),
            ),
        },
    };
    log.line(level, AREA, &text);
    config
}

/// What a GitHub tray does right after its startup restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Yield {
    /// It runs as the tray.
    No,
    /// It lets the tray mutex go and opens the Store app ([`hand_over_to_store`]), then watches for the Store tray.
    OpenStore,
    /// It lets the tray mutex go and exits, opening nothing: started at sign-in, while the Store tray has run before,
    /// so the Store build's own startup entry alone decides whether a tray starts, and the user's switch for it in
    /// Settings > Apps > Startup wins (R2 finding 3).
    Quiet,
}

/// Right after the startup restore: whether this tray hands over to the Store build. Only in the GitHub role, only
/// when the Store package is installed (`registered` is asked only then; a failed query counts as not installed, so a
/// GitHub tray never stops on a guess), and only when the startup restore left no work (`leftover`: entries kept, a
/// journal that did not read, or a damaged journal whose values still need the core's reset). A tray that yields gets
/// no tick retry and no reset, and the Store tray never reads this build's journal, so with a leftover it runs and
/// finishes it; it hands over at a later start.
///
/// A start by the Run value at sign-in ([`Start::SignIn`]) yields without the open once the Store tray has run before
/// (`store_ran`, asked only then): its startup task is on from that first start, unless the user turned it off. Before
/// that first start the task is not on yet, so the tray opens the Store app as at any other start, or no tray would run.
pub fn github_yields(
    role: Role,
    start: Start,
    leftover: bool,
    registered: impl FnOnce() -> Result<bool, WinError>,
    store_ran: impl FnOnce() -> bool,
    log: &dyn Log,
) -> Yield {
    if role != Role::Github {
        return Yield::No;
    }
    match registered() {
        Ok(true) if leftover => {
            log.line(
                Level::Info,
                AREA,
                "Wakeshot from the Microsoft Store is installed, but the startup restore left settings to retry or a \
                 damaged journal to reset: this tray runs and finishes that, and hands over at a later start",
            );
            Yield::No
        }
        Ok(true) if start == Start::SignIn && store_ran() => {
            log.line(
                Level::Info,
                AREA,
                "Wakeshot from the Microsoft Store is installed and has run before, and this tray started at sign-in: \
                 the Store copy's own startup entry decides, so this tray exits without opening it",
            );
            Yield::Quiet
        }
        Ok(true) => {
            let text = match start {
                Start::SignIn => {
                    "Wakeshot from the Microsoft Store is installed but has not run yet, so its own startup entry is \
                     not on: this tray hands over to it and exits"
                }
                Start::Other => {
                    "Wakeshot from the Microsoft Store is installed: this tray hands over to it and exits"
                }
            };
            log.line(Level::Info, AREA, text);
            Yield::OpenStore
        }
        Ok(false) => Yield::No,
        Err(e) => {
            let text = format!(
                "the Store package query failed: {} failed with {}; counted as not installed, so this tray goes on",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            Yield::No
        }
    }
}

/// Whether the Store tray has run for this user: its `state.json` is in `local_state`, the Store package's LocalState.
/// Only a running Store tray writes that file; the Store CLI only reads it (it writes `config.json` and the log, so
/// neither is a sign). No other process can read the startup task's state (`docs/research.md`, "MSIX: startup task,
/// alias, deferred updates, restart, bundle and tray icon"), and every Store tray start is an app launch, the first of
/// which turns the task on. Removal deletes LocalState and a Store reset empties it, so after either this reads `false`
/// again. A read that fails is `false`: the GitHub tray then opens the Store app, so a tray still runs.
pub fn store_tray_ran(local_state: Result<PathBuf, WinError>) -> bool {
    local_state.is_ok_and(|root| DataDir::at(root).file(DataFile::State).is_file())
}

/// The Store CLI: whether the tray of this session is a GitHub tray, a loop window (`find`) whose process (`family_of`)
/// is not a Store tray. Between the Store install and the Store tray's first start the alias already makes `wakeshot`
/// the Store CLI, while a GitHub tray still runs and reads only its own folder (R2 finding 5). Any read that fails is
/// `false`, so the CLI says only what its own files say.
pub fn github_tray_runs(
    find: impl FnOnce() -> Result<Option<TrayWindow>, WinError>,
    family_of: impl FnOnce(u32) -> Result<Option<String>, WinError>,
    own_family: &str,
) -> bool {
    let Ok(Some(window)) = find() else {
        return false;
    };
    match family_of(window.pid) {
        Ok(None) => true,
        Ok(Some(family)) => !is_store_tray(&family, own_family),
        Err(_) => false,
    }
}

/// [`github_tray_runs`] with the real reads: this session's `Wakeshot.Loop` window and its process's package.
pub fn github_tray_runs_here(own_family: &str) -> bool {
    github_tray_runs(window::find_tray, package::process_family, own_family)
}

/// The argument that makes Explorer start the Store build's tray app, as the install command does.
pub fn store_app_target() -> String {
    format!(r"shell:AppsFolder\{STORE_FAMILY}!App")
}

/// The GitHub tray yields: lets the tray mutex go first, so the Store tray it opens can take it, then has Explorer
/// open the Store app. `true`: the open went out; the caller then watches for the Store tray
/// ([`watch_store_start`]). `false`: it did not, and the caller takes the mutex back at once.
pub fn hand_over_to_store<L>(
    tray_lock: L,
    explorer: Result<PathBuf, WinError>,
    desktop: &dyn Desktop,
    log: &dyn Log,
) -> bool {
    drop(tray_lock);
    let target = store_app_target();
    let opened = explorer.and_then(|exe| desktop.start_outside(&exe, OsStr::new(&target)));
    let (level, text) = match &opened {
        Ok(_) => (
            Level::Info,
            "the tray mutex is let go and Explorer opens Wakeshot from the Microsoft Store"
                .to_owned(),
        ),
        Err(e) => (
            Level::Warn,
            format!(
                "Wakeshot from the Microsoft Store did not open: {} failed with {}",
                e.call, e.code
            ),
        ),
    };
    log.line(level, AREA, &text);
    opened.is_ok()
}

/// `explorer.exe` in the system's Windows folder, not the per-user one a terminal server can give.
pub fn explorer_exe() -> Result<PathBuf, WinError> {
    let mut buf = [0u16; 260];
    // SAFETY: the buffer and its length come from one live local array.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 {
        // SAFETY: no arguments.
        let code = unsafe { GetLastError() }.0;
        return Err(WinError {
            call: "GetSystemWindowsDirectoryW",
            code,
        });
    }
    // A longer answer is the size it needs; no Windows folder is that long.
    if len >= buf.len() {
        return Err(win32("GetSystemWindowsDirectoryW", ERROR_MORE_DATA));
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..len])).join("explorer.exe"))
}

/// The GitHub build's uninstall command, from the real key. A packaged process reads the real `HKCU` when it has no
/// private copy of the key (`p9-spike-processes`).
pub fn read_uninstall_command() -> Result<Option<String>, WinError> {
    read_user_text(GITHUB_UNINSTALL_KEY, UNINSTALL_VALUE)
}

/// A `REG_SZ` value under `HKCU`; `None` when the key or the value is missing.
fn read_user_text(key: &str, name: &str) -> Result<Option<String>, WinError> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut size = 0u32;
    // SAFETY: a size query: no buffer, so only the live count is written.
    let query = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&raw mut size),
        )
    };
    // The value can grow between the size query and the read; a second size covers one rewrite.
    for read in [query, ERROR_MORE_DATA] {
        match read {
            ERROR_SUCCESS | ERROR_MORE_DATA => {}
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(win32("RegGetValueW", other)),
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut got = size;
        // SAFETY: `buf` holds `got` bytes or more; the names are live, NUL-terminated strings.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut got),
            )
        };
        match read {
            ERROR_SUCCESS => {
                buf.truncate(got as usize / 2);
                while buf.last() == Some(&0) {
                    buf.pop();
                }
                return String::from_utf16(&buf)
                    .map(Some)
                    .map_err(|_| win32("RegGetValueW", ERROR_INVALID_DATA));
            }
            ERROR_MORE_DATA => size = got,
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(win32("RegGetValueW", other)),
        }
    }
    Err(win32("RegGetValueW", ERROR_MORE_DATA))
}

fn win32(call: &'static str, code: WIN32_ERROR) -> WinError {
    WinError { call, code: code.0 }
}

#[cfg(test)]
mod tests;
