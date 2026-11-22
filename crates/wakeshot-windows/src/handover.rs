//! The rules for both builds on one PC (`docs/phases/09-store.md`, "Two builds on one PC"): the Store tray asks a
//! running GitHub tray to quit, tells the core the GitHub build is installed, runs its uninstaller on the notice's
//! click and copies Automatic on its first run; a GitHub tray that finds the Store package opens it and exits.
//!
//! Every rule gets the Windows reads it needs as values or through a small trait, so the tests run each row with fakes
//! and never touch a real tray, the real uninstall key or the Store app. The real forms are here too, except the quit
//! request's, which `app::startup` gives: it owns the tray mutex.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use wakeshot_core::files::{self, Config, Read};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_MORE_DATA, ERROR_SUCCESS, GetLastError,
    WIN32_ERROR,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::core::HSTRING;

use crate::WinError;
use crate::log::{Level, Log};
use crate::package::{Flavor, STORE_FAMILY};
use crate::process::{self, Started};
use crate::shell;

const AREA: &str = "handover";

/// The GitHub build's uninstall key under `HKCU`, named after Velopack's pack id. Velopack writes it at install and on
/// each update, with `UninstallString` = `"<install folder>\Update.exe" --uninstall` (`docs/research/distribution.md`,
/// section 1).
pub const GITHUB_UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\HaikAsatryan.Wakeshot";

const UNINSTALL_VALUE: &str = "UninstallString";

/// Velopack's global flag for no dialog (`Update.exe -s, --silent`; its `QuietUninstallString` is the command plus
/// this). The click on a notice that says "Click to remove the GitHub copy" is the user's ask, so no second question.
const SILENT: &str = "--silent";

/// Settings > Apps > Installed apps: where the user can remove the GitHub build when its uninstaller does not start.
pub const INSTALLED_APPS: &str = "ms-settings:appsfeatures";

/// How long the Store tray waits for a GitHub tray it asked to quit: that tray restores the user's settings and stops
/// its guard first, then lets the mutex go last.
pub const QUIT_WAIT_MS: u32 = 20_000;

/// How long the Store tray looks for the window of the tray that holds the mutex. A tray makes its window only after
/// its startup restore (architecture section 4, "Tray startup" step 8), and at sign-in both builds start together.
pub const WINDOW_WAIT_MS: u64 = 10_000;

/// How often the Store tray looks again, for the window and for the mutex coming free.
pub const WINDOW_POLL_MS: u64 = 250;

/// What the handover does in this tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The GitHub build, or any exe run from `target\`: it yields to an installed Store build.
    Github,
    /// The Store build: it asks a GitHub tray to quit and offers to remove the GitHub build.
    Store,
    /// A dry run: its own mutex and window class, so it never meets a real tray and hands nothing over.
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

/// The Store tray found the tray mutex taken. A GitHub tray (a window whose process has no package identity) is
/// asked to quit, which every version takes as Quit from the menu (restore, guard stopped), and the mutex is waited
/// for up to [`QUIT_WAIT_MS`]. Another Store tray, a window or process that does not read, or a tray that does not
/// quit in time: this tray stays out. `Err` only when the mutex itself fails.
pub fn take_from_github_tray<O: QuitOs>(
    os: &O,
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
        Ok(Some(family)) => {
            let text =
                format!("another Store tray runs (pid {pid}, package {family}); this one exits");
            log.line(Level::Info, AREA, &text);
            return Ok(Handed::Stay);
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
    match os.take_tray(QUIT_WAIT_MS)? {
        Some(lock) => {
            log.line(Level::Info, AREA, "the GitHub tray quit; this tray starts");
            Ok(Handed::Go(lock))
        }
        None => {
            let text = format!(
                "the GitHub tray did not quit within {wait_s} s; this tray exits, so only one tray runs"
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

/// The holder's window. A tray that is still starting has none yet, so it is looked for again every
/// [`WINDOW_POLL_MS`] for up to [`WINDOW_WAIT_MS`]; a GitHub tray that yields to this build lets the mutex go meanwhile.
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
        if waited >= WINDOW_WAIT_MS {
            let text = format!(
                "another tray holds the tray mutex and has no window after {} s; this tray exits",
                WINDOW_WAIT_MS / 1000
            );
            log.line(Level::Warn, AREA, &text);
            return Ok(Holder::Unknown);
        }
        os.pause(WINDOW_POLL_MS);
        waited += WINDOW_POLL_MS;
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

/// Starts processes and opens targets, outside this process's package.
pub trait Launch {
    fn start_outside(&self, exe: &Path, args: &OsStr) -> Result<Started, WinError>;
    fn open(&self, target: &OsStr) -> Result<(), WinError>;
}

/// The real [`Launch`] for this process's flavor: Explorer starts it in the Store build (`process::start_outside_package`).
pub struct RealLaunch<'a>(pub &'a Flavor);

impl Launch for RealLaunch<'_> {
    fn start_outside(&self, exe: &Path, args: &OsStr) -> Result<Started, WinError> {
        process::start_outside_package(self.0, exe, args)
    }

    fn open(&self, target: &OsStr) -> Result<(), WinError> {
        shell::open_with_default_app(target)
    }
}

/// How the notice's click ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    Started(Started),
    /// The key has no command any more: the GitHub build is gone already.
    Gone,
    /// The uninstaller did not start, so Installed apps opened instead (`opened`: that worked).
    Settings {
        opened: bool,
    },
}

/// The Store tray's `OtherCopy` notice was clicked: runs the GitHub build's uninstall command, read again now from
/// its key, with Velopack's silent flag, outside this package, so its hooks write the real `HKCU` and `AppData`. When
/// it cannot start, Installed apps opens instead, so the user can remove it there. The log never names the command:
/// its path holds the user's name.
pub fn remove_github(
    command: Result<Option<String>, WinError>,
    launch: &dyn Launch,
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
            return installed_apps(launch, log, &why);
        }
    };
    let Some((exe, args)) = split_command(&command) else {
        return installed_apps(launch, log, "its uninstall command does not parse");
    };
    let args = with_silent(&args);
    match launch.start_outside(&exe, OsStr::new(&args)) {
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
        Err(e) => {
            let why = format!(
                "its uninstaller did not start: {} failed with {}",
                e.call, e.code
            );
            installed_apps(launch, log, &why)
        }
    }
}

fn installed_apps(launch: &dyn Launch, log: &dyn Log, why: &str) -> Removal {
    let text = format!(
        "notice click: the GitHub build is not removed, {why}; Installed apps opens instead"
    );
    log.line(Level::Warn, AREA, &text);
    let opened = match launch.open(OsStr::new(INSTALLED_APPS)) {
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

/// The GitHub tray after its startup restore: whether the Store build is installed. A failed query counts as not
/// installed, so a GitHub tray never stops on a guess.
pub fn store_installed(registered: Result<bool, WinError>, log: &dyn Log) -> bool {
    match registered {
        Ok(true) => {
            log.line(
                Level::Info,
                AREA,
                "Wakeshot from the Microsoft Store is installed: this tray hands over to it and exits",
            );
            true
        }
        Ok(false) => false,
        Err(e) => {
            let text = format!(
                "the Store package query failed: {} failed with {}; counted as not installed, so this tray goes on",
                e.call, e.code
            );
            log.line(Level::Warn, AREA, &text);
            false
        }
    }
}

/// The argument that makes Explorer start the Store build's tray app, as the install command does.
pub fn store_app_target() -> String {
    format!(r"shell:AppsFolder\{STORE_FAMILY}!App")
}

/// The GitHub tray yields: lets the tray mutex go first, so the Store tray it opens can take it, then has Explorer
/// open the Store app. A failed open is logged; the tray still exits, and Wakeshot runs again from Start or the next
/// sign-in.
pub fn hand_over_to_store<L>(
    tray_lock: L,
    explorer: Result<PathBuf, WinError>,
    launch: &dyn Launch,
    log: &dyn Log,
) {
    drop(tray_lock);
    let target = store_app_target();
    let opened = explorer.and_then(|exe| launch.start_outside(&exe, OsStr::new(&target)));
    let (level, text) = match opened {
        Ok(_) => (
            Level::Info,
            "the tray mutex is let go and Explorer opens Wakeshot from the Microsoft Store"
                .to_owned(),
        ),
        Err(e) => (
            Level::Warn,
            format!(
                "Wakeshot from the Microsoft Store did not open: {} failed with {}; open it from Start",
                e.call, e.code
            ),
        ),
    };
    log.line(level, AREA, &text);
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
