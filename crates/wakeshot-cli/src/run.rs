//! `wakeshot run -- <command>`: hold the PC awake while a command runs (decision 10; architecture section 4, "CLI").
//!
//! The Store build runs as a package, and a command its own process starts could run inside the package too, its
//! writes going to Wakeshot's private storage. So there `run` takes two hops (`docs/research.md`, "MSIX: children,
//! named objects, LocalState and reset"): it starts its own exe as `--run-helper`, with the policy that puts the
//! helper's children outside the package, and only waits; the helper runs the steps below and exits with the
//! command's code, which the first process passes on. The GitHub build runs them in its one process.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};
use std::sync::Arc;

use wakeshot_core::files::{self, Config, HoldFile, Read};
use wakeshot_core::holds::file::render;
use wakeshot_core::process::ProcessRef;
use wakeshot_windows::WinError;
use wakeshot_windows::child::{self, Resolved};
use wakeshot_windows::log::{Level, Log, Proc};
use wakeshot_windows::package::{self, Flavor};
use wakeshot_windows::process::{self, Liveness, SystemLiveness};
use wakeshot_windows::recovery;
use wakeshot_windows::store::{self, DataDir, DataFile};

use crate::args;
use crate::command::Global;
use crate::status::{self, AREA, Look, Tray};

/// The wrapper's own exit codes, as GNU `env` and `timeout` use them, so a script can tell them from the child's.
const FAILED: i32 = 125;
const CANNOT_START: i32 = 126;
const NOT_FOUND: i32 = 127;

const NOT_RUNNING: &str =
    "Wakeshot is not running, so nothing keeps the PC awake for this command until it starts.";
const GITHUB_RUNS: &str = "Wakeshot from GitHub is running, so nothing keeps the PC awake for this command until \
                           you open Wakeshot from Start.";
const AUTOMATIC_OFF: &str = "Automatic is off, so this command does not keep the PC awake. Turn it on with \
                             'wakeshot automatic on'.";

/// Read only in debug builds: an unpackaged `run` then takes the Store build's two hops all the same, so the exe tests
/// run both ways (`tests/run.rs`). A release exe ignores it.
const TWO_HOPS_ENV: &str = "WAKESHOT_TEST_TWO_HOPS";

pub fn main(global: &Global) -> ExitCode {
    // From the raw command line, not `args_os`, so the child gets its text exactly as typed.
    let Some((tail, program, rest)) = args::run_tail(&child::command_line()).and_then(|tail| {
        let (program, rest) = args::split_program(&tail)?;
        Some((tail, program, rest))
    }) else {
        return args::bad("cannot find the command after 'run --'");
    };
    let mut stderr = std::io::stderr();
    let (dir, log): (Option<DataDir>, Arc<dyn Log>) = match status::open(global) {
        Ok((dir, log)) => (Some(dir), log),
        Err(answer) => {
            say(
                &mut stderr,
                &format!("{} The command runs anyway.", answer.text),
            );
            (None, Arc::new(NoLog))
        }
    };
    let flavor = Flavor::detect();
    let forced = cfg!(debug_assertions) && std::env::var_os(TWO_HOPS_ENV).is_some();
    if two_hops(flavor, forced) {
        let hop = Hop {
            flavor,
            log: &*log,
            ignore_ctrl_c: child::ignore_ctrl_c,
        };
        if let Some(code) = through_helper(&hop, dir.as_ref(), &mut stderr, &tail, &program) {
            std::process::exit(code)
        }
    }
    let parts = Parts {
        look: Look::real(),
        log: &*log,
        ignore_ctrl_c: child::ignore_ctrl_c,
        child_family: None,
    };
    let code = run(dir.as_ref(), &parts, &mut stderr, &program, &rest);
    // `ExitCode` holds 0 to 255 only; a code such as 0xC000013A (ended by Ctrl+C) must pass through whole.
    std::process::exit(code)
}

/// `--run-helper`, which [`main`] starts in the Store build: today's `run`, in the folders the first process gives,
/// for a command that now starts outside the package. The answer to any other use is the unknown option error, as
/// before this form existed: a line not of the exact form, or a process it names that is not this one's parent.
pub fn helper_main() -> ExitCode {
    let refused = || args::bad(&format!("unknown option '{}'", args::HELPER));
    let Some(line) = args::helper_line(&child::command_line()) else {
        return refused();
    };
    if !from_outer(line.outer, &SystemLiveness, std::process::id()) {
        return refused();
    }
    let Some((program, rest)) = args::split_program(&line.tail) else {
        return refused();
    };
    // The first process already said so when it found no data folder.
    let log: Arc<dyn Log> = match &line.dir {
        Some(dir) => recovery::open_log(dir, Proc::Cli),
        None => Arc::new(NoLog),
    };
    let parts = Parts {
        look: Look::real(),
        log: &*log,
        ignore_ctrl_c: child::ignore_ctrl_c,
        child_family: Some(package::process_family),
    };
    let code = run(
        line.dir.as_ref(),
        &parts,
        &mut std::io::stderr(),
        &program,
        &rest,
    );
    std::process::exit(code)
}

/// The Store build always; the GitHub build only when a debug test asks ([`TWO_HOPS_ENV`]).
fn two_hops(flavor: &Flavor, forced: bool) -> bool {
    flavor.is_store() || forced
}

/// Whether `outer` started this process (`me`): the system list names it as the parent, with that start time, so a
/// reused pid does not pass. A list that cannot be read lets the helper run: the line had the exact form, and a
/// refusal would leave the user's command unrun.
fn from_outer(outer: ProcessRef, liveness: &dyn Liveness, me: u32) -> bool {
    let Ok(list) = liveness.list() else {
        return true;
    };
    let parent = list.iter().find(|e| e.pid == me).map(|e| e.parent);
    parent == Some(outer.pid)
        && list
            .iter()
            .any(|e| e.pid == outer.pid && e.start == outer.start)
}

/// What the first of the two hops works with: the real ones in [`main`], fakes in tests.
pub(crate) struct Hop<'a> {
    pub flavor: &'a Flavor,
    pub log: &'a dyn Log,
    /// `child::ignore_ctrl_c`; tests pass one that leaves the test process as it is.
    pub ignore_ctrl_c: fn() -> Result<(), WinError>,
}

/// Starts this exe as the helper with this process's pid and start time, its folders and `tail`. `None`: no helper
/// started, so the caller runs the command itself.
fn through_helper(
    hop: &Hop,
    dir: Option<&DataDir>,
    warn: &mut dyn Write,
    tail: &OsStr,
    program: &OsStr,
) -> Option<i32> {
    let me = process::current().map_err(status::error_text);
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"));
    let (me, exe) = match (me, exe) {
        (Ok(me), Ok(exe)) => (me, exe),
        (Err(why), _) | (_, Err(why)) => {
            not_started(hop.log, &why);
            return None;
        }
    };
    outer(hop, &exe, &args::helper_args(me, dir, tail), warn, program)
}

/// Starts `exe` with the argument text `line` on this console with these standard handles, with the Store build's
/// policy that puts its children outside the package ([`process::spawn_outside_package`]), then waits and gives its
/// exit code, all 32 bits. `None`: it did not start, so nothing has run yet.
fn outer(
    hop: &Hop,
    exe: &Path,
    line: &OsStr,
    warn: &mut dyn Write,
    program: &OsStr,
) -> Option<i32> {
    let helper = match process::spawn_outside_package(hop.flavor, exe, line) {
        Ok(helper) => helper,
        Err(e) => {
            not_started(hop.log, &status::error_text(e));
            return None;
        }
    };
    let pid = helper.process().pid;
    // Only now, as in `run`: a Ctrl+C before the helper exists still ends this process, as the user meant.
    if let Err(e) = (hop.ignore_ctrl_c)() {
        let text = format!("run: Ctrl+C handler not set, {}", status::error_text(e));
        hop.log.line(Level::Warn, AREA, &text);
    }
    hop.log.line(
        Level::Info,
        AREA,
        &format!("run: helper started, pid {pid}"),
    );
    match helper.wait_exit_code() {
        // The whole 32 bits as the helper's own `exit` gave them, such as 0xC000013A.
        Ok(code) => Some(code as i32),
        Err(e) => {
            // The helper may still run; it deletes the hold file once the command ends.
            let text = format!("run: lost the helper, pid {pid}: {}", status::error_text(e));
            hop.log.line(Level::Error, AREA, &text);
            let text = format!(
                "lost track of '{}': {}",
                shown(program),
                status::error_text(e)
            );
            say(warn, &text);
            Some(FAILED)
        }
    }
}

/// Plain children of the Store build ran outside the package in every case `p9-spike-processes` tried but one (a
/// first process started with desktop app policy 0x2), so running the command here beats not running it.
fn not_started(log: &dyn Log, why: &str) {
    let text = format!("run: helper not started, {why}; the command runs in this process");
    log.line(Level::Warn, AREA, &text);
}

/// A process's package family by pid, `None` for no package: `package::process_family`, or a fake in tests.
pub(crate) type FamilyOf = fn(u32) -> Result<Option<String>, WinError>;

pub(crate) struct Parts<'a> {
    pub look: Look<'a>,
    pub log: &'a dyn Log,
    /// `child::ignore_ctrl_c`; tests pass one that leaves the test process as it is.
    pub ignore_ctrl_c: fn() -> Result<(), WinError>,
    /// In the helper, to check that the command runs outside the package; `None` in the GitHub build, which has no
    /// package.
    pub child_family: Option<FamilyOf>,
}

/// Runs the child and gives the code to exit with. `warn` gets the lines for the user. No `dir`: no hold, no warning.
pub(crate) fn run(
    dir: Option<&DataDir>,
    parts: &Parts,
    warn: &mut dyn Write,
    program: &OsStr,
    rest: &OsStr,
) -> i32 {
    let log = parts.log;
    let resolved = child::resolve(program);
    let path = match &resolved {
        Resolved::Exe(path) | Resolved::Batch(path) => path,
        Resolved::NotFound => {
            let text = format!("run: {} not found", name_of(Path::new(program)));
            log.line(Level::Warn, AREA, &text);
            say(warn, &not_found(program));
            return NOT_FOUND;
        }
        Resolved::NotRunnable(extension) => {
            let name = name_of(Path::new(program));
            let text = format!("run: {name} not started, a .{extension} file");
            log.line(Level::Warn, AREA, &text);
            say(warn, &not_runnable(program, extension));
            return CANNOT_START;
        }
    };
    let name = name_of(path);
    if let Some(warning) = dir.and_then(|dir| warning(dir, &parts.look)) {
        say(warn, warning);
    }
    let mut child = match child::start(&resolved, rest) {
        Ok(child) => child,
        Err(e) => {
            log.line(Level::Warn, AREA, &format!("run: {name} not started: {e}"));
            say(warn, &format!("could not start '{}': {e}", shown(program)));
            return CANNOT_START;
        }
    };
    // Only now: Ctrl+C before the child exists still ends this process, as the user meant.
    if let Err(e) = (parts.ignore_ctrl_c)() {
        let text = format!("run: Ctrl+C handler not set, {}", status::error_text(e));
        log.line(Level::Warn, AREA, &text);
    }
    log.line(
        Level::Info,
        AREA,
        &format!("run: {name} started, pid {}", child.id()),
    );
    let hold = dir.and_then(|dir| write_hold(dir, &child, &name, log, warn));
    if let Some(family_of) = parts.child_family {
        check_outside(family_of, child.id(), &name, log);
    }
    let status = match child.wait() {
        Ok(status) => status,
        Err(e) => {
            // The hold file stays: the child may still run, and the tray deletes the file once it is gone.
            log.line(Level::Error, AREA, &format!("run: lost {name}: {e}"));
            say(warn, &format!("lost track of '{}': {e}", shown(program)));
            return FAILED;
        }
    };
    if let Some(hold) = hold
        && let Err(e) = store::remove(&hold)
    {
        // Harmless: the tray deletes a hold file whose process is gone.
        let text = format!("run: hold file not deleted, {}", status::error_text(e));
        log.line(Level::Warn, AREA, &text);
    }
    // Windows always gives a code; `None` is for a Unix signal.
    let code = status.code().unwrap_or(FAILED);
    let text = format!("run: {name} exited with {}", code_text(code));
    log.line(Level::Info, AREA, &text);
    code
}

/// After the hold file, so the check never delays it. `p9-spike-processes` saw the helper's children outside the
/// package in every case, so one that is not, or cannot be read, is worth one line in a field log; the command runs on.
fn check_outside(family_of: FamilyOf, pid: u32, name: &str, log: &dyn Log) {
    let text = match family_of(pid) {
        Ok(None) => return,
        Ok(Some(family)) => format!("run: {name} runs inside package {family}"),
        Err(e) => format!("run: package of {name} not read, {}", status::error_text(e)),
    };
    log.line(Level::Warn, AREA, &text);
}

/// `run` always runs; it only says when nothing will hold the PC awake for it (`product.md`, UX).
fn warning(dir: &DataDir, look: &Look) -> Option<&'static str> {
    match status::seen(dir, look) {
        Tray::NotRunning | Tray::Unreadable(_) => Some(NOT_RUNNING),
        Tray::Github => Some(GITHUB_RUNS),
        Tray::Running(_) if automatic_off(dir) => Some(AUTOMATIC_OFF),
        // Cannot tell, or a newer tray, which reads version 1 hold files too: nothing to say for sure.
        Tray::Running(_) | Tray::Unknown | Tray::Newer(_) => None,
    }
}

/// Only a `config.json` that says off: a missing one means on, and a bad or newer one is the tray's to judge.
fn automatic_off(dir: &DataDir) -> bool {
    match store::read_whole(&dir.file(DataFile::Config)) {
        Ok(Some(bytes)) => matches!(files::read::<Config>(&bytes), Read::Value(c) if !c.automatic),
        _ => false,
    }
}

/// Writes `holds\run-<child pid>.json`; `None` when it could not (the user is told, and the command runs on).
fn write_hold(
    dir: &DataDir,
    child: &Child,
    name: &str,
    log: &dyn Log,
    warn: &mut dyn Write,
) -> Option<PathBuf> {
    let pid = child.id();
    // Read while this process holds the child's handle, so the pid cannot be reused yet. Without it the hold still
    // counts: the child started before the file was written (architecture section 6).
    let start = match process::start_of(child) {
        Ok(start) => Some(start),
        Err(e) => {
            let text = format!(
                "run: start of pid {pid} not read, {}",
                status::error_text(e)
            );
            log.line(Level::Warn, AREA, &text);
            None
        }
    };
    // Only the program's name: the arguments may hold secrets (architecture section 6).
    let file = HoldFile {
        reason: Some(name.to_owned()),
        ..HoldFile::new(pid, start)
    };
    let path = dir.holds().join(format!("run-{pid}.json"));
    match store::write_atomic(&path, render(&file).as_bytes()) {
        Ok(()) => Some(path),
        Err(e) => {
            let text = format!("run: hold file not written, {}", status::error_text(e));
            log.line(Level::Warn, AREA, &text);
            say(
                warn,
                &format!(
                    "could not write the hold file ({}), so this command does not keep the PC awake.",
                    status::error_text(e)
                ),
            );
            None
        }
    }
}

fn not_found(program: &OsStr) -> String {
    let typed = shown(program);
    match Path::new(program).file_name() == Some(program) {
        true => format!(
            "'{typed}' was not found in PATH. For a program in this folder, write '.\\{typed}'."
        ),
        false => format!("'{typed}' was not found."),
    }
}

fn not_runnable(program: &OsStr, extension: &str) -> String {
    let typed = shown(program);
    match extension.eq_ignore_ascii_case("ps1") {
        true => {
            let quoted = match typed.contains([' ', '\t']) {
                true => format!("\"{typed}\""),
                false => typed.clone(),
            };
            format!(
                "'{typed}' is a PowerShell script; run it as 'wakeshot run -- pwsh -File {quoted}'."
            )
        }
        false => format!(
            "Wakeshot starts .exe, .com, .bat and .cmd files, not '{typed}'. Run the program that opens it, such \
             as 'wakeshot run -- pwsh -File script.ps1'."
        ),
    }
}

/// The program's file name without extension: what the hold file and the log name, never the arguments.
fn name_of(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn code_text(code: i32) -> String {
    match code {
        0..=255 => code.to_string(),
        _ => format!("{code} (0x{:08X})", code as u32),
    }
}

fn shown(program: &OsStr) -> String {
    program.to_string_lossy().into_owned()
}

// Write errors are ignored: `eprintln!` would panic on a closed pipe, and the release build aborts on panic.
fn say(warn: &mut dyn Write, text: &str) {
    let _ = writeln!(warn, "wakeshot: {text}");
}

/// For a data folder that cannot be found: the command still runs, unlogged.
struct NoLog;

impl Log for NoLog {
    fn line(&self, _: Level, _: &'static str, _: &str) {}
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use wakeshot_core::holds::HoldKind;
    use wakeshot_core::holds::file::{Parsed, kind_of, parse};
    use wakeshot_core::process::{Alive, FileTime};
    use wakeshot_windows::log::MemoryLog;
    use wakeshot_windows::process::{FakeLiveness, ProcessEntry};

    use super::*;
    use crate::status::fixture::{TempData, dead, me, state_json};

    fn leave_ctrl_c() -> Result<(), WinError> {
        Ok(())
    }

    fn handler_fails() -> Result<(), WinError> {
        Err(WinError {
            call: "SetConsoleCtrlHandler",
            code: 6,
        })
    }

    struct Ran {
        code: i32,
        said: String,
        log: Vec<(Level, String)>,
    }

    fn run_with(
        dir: Option<&DataDir>,
        ignore_ctrl_c: fn() -> Result<(), WinError>,
        program: &str,
        rest: &str,
    ) -> Ran {
        run_checked(dir, ignore_ctrl_c, None, program, rest)
    }

    fn run_checked(
        dir: Option<&DataDir>,
        ignore_ctrl_c: fn() -> Result<(), WinError>,
        child_family: Option<FamilyOf>,
        program: &str,
        rest: &str,
    ) -> Ran {
        run_looked(dir, ignore_ctrl_c, child_family, || false, program, rest)
    }

    /// `github`: the Store CLI's answer to whether a GitHub tray runs instead.
    fn run_looked(
        dir: Option<&DataDir>,
        ignore_ctrl_c: fn() -> Result<(), WinError>,
        child_family: Option<FamilyOf>,
        github: fn() -> bool,
        program: &str,
        rest: &str,
    ) -> Ran {
        let log = MemoryLog::default();
        let parts = Parts {
            look: Look {
                liveness: &SystemLiveness,
                github,
            },
            log: &log,
            ignore_ctrl_c,
            child_family,
        };
        let mut said = Vec::new();
        let code = run(
            dir,
            &parts,
            &mut said,
            OsStr::new(program),
            OsStr::new(rest),
        );
        let log = log.lines.into_inner().unwrap();
        Ran {
            code,
            said: String::from_utf8(said).unwrap(),
            log: log
                .into_iter()
                .map(|(level, _, text)| (level, text))
                .collect(),
        }
    }

    fn ran(data: &TempData, program: &str, rest: &str) -> Ran {
        run_with(Some(&data.dir), leave_ctrl_c, program, rest)
    }

    fn hold_files(data: &TempData) -> Vec<String> {
        std::fs::read_dir(data.dir.holds())
            .map(|entries| {
                entries
                    .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A tray that runs (this test process) with Automatic as given; `None` writes no `config.json`.
    fn tray_running(data: &TempData, automatic: Option<bool>) {
        data.write(DataFile::State, &state_json(me(), true, &[], &[], false));
        if let Some(on) = automatic {
            data.write(
                DataFile::Config,
                &format!(r#"{{"version":1,"automatic":{on}}}"#),
            );
        }
    }

    #[test]
    fn the_childs_exit_code_comes_back() {
        let data = TempData::new("run-code");
        tray_running(&data, None);
        let seven = ran(&data, "cmd", "/d /c exit 7");
        assert_eq!(seven.code, 7);
        assert_eq!(seven.said, "");
        let pid = match &seven.log[..] {
            [(Level::Info, started), (Level::Info, ended)] => {
                assert_eq!(ended, "run: cmd exited with 7");
                started
                    .strip_prefix("run: cmd started, pid ")
                    .unwrap()
                    .to_owned()
            }
            other => panic!("{other:?}"),
        };
        assert!(pid.parse::<u32>().is_ok(), "{pid}");
        assert_eq!(ran(&data, "cmd", "/d /c exit 300").code, 300);
        assert_eq!(ran(&data, "cmd.exe", "/d /c exit 0").code, 0);
        assert_eq!(hold_files(&data), Vec::<String>::new());
    }

    #[test]
    fn a_crash_code_passes_through_whole() {
        let data = TempData::new("run-crash");
        tray_running(&data, None);
        let ctrl_c = ran(&data, "cmd", "/d /c exit -1073741510");
        assert_eq!(ctrl_c.code, 0xC000_013A_u32 as i32);
        assert_eq!(
            ctrl_c.log.last().unwrap().1,
            "run: cmd exited with -1073741510 (0xC000013A)"
        );
    }

    /// The most 1 s rounds the child of [`held_while_running`] waits for its `go` file. The slowest first sighting of
    /// a hold file measured on the test laptop was 2.9 s (pinned to one CPU under load), so this is about ten times
    /// that. Change it when a slow runner fails with "ended before its hold file was seen" while the run said nothing.
    const CHILD_ROUNDS: u32 = 30;

    /// Makes its file when dropped, a panic included, so the scope's join never waits out the child's rounds.
    struct Go<'a>(&'a Path);

    impl Drop for Go<'_> {
        fn drop(&mut self) {
            // Ignored: the child then ends after its rounds with code 3, which the caller sees.
            let _ = std::fs::write(self.0, b"");
        }
    }

    /// Runs `cmd` on a thread with a child that waits for a `go` file, then `<tail>`, and checks the hold file while
    /// the child runs: its name, kind, pid, start and reason. Gives the file's text and the exit code.
    ///
    /// The child runs until these checks are done. A child of fixed length raced them: on a slow runner the hold file
    /// can come too late to be seen before the child ends (CI run 42446800075, ARM64).
    fn held_while_running(tag: &str, tail: &str) -> (String, i32) {
        let data = TempData::new(tag);
        tray_running(&data, None);
        let holds = data.dir.holds();
        let go_path = data.dir.root().join("go");
        // `cmd /c` drops only the first and the last quote. `ping -n 2` waits about 1 s.
        let rest = format!(
            r#"/d /c "(for /l %i in (1,1,{CHILD_ROUNDS}) do @if exist "{}" (exit 0) else ping -n 2 127.0.0.1 >nul) & exit 3{tail}""#,
            go_path.display()
        );
        let (text, code) = thread::scope(|scope| {
            let go = Go(&go_path);
            let running = scope.spawn(|| ran(&data, "cmd", &rest));
            let (name, bytes) = loop {
                let found = std::fs::read_dir(&holds).ok().and_then(|entries| {
                    entries.flatten().find_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        // The atomic write's temp file comes first; it never ends in `.json`.
                        if !name.ends_with(".json") {
                            return None;
                        }
                        let bytes = std::fs::read(e.path()).ok()?;
                        Some((name, bytes))
                    })
                });
                if let Some(found) = found {
                    break found;
                }
                if running.is_finished() {
                    let ran = running.join().unwrap();
                    panic!(
                        "the command ended before its hold file was seen: code {}, said {:?}, log {:?}",
                        ran.code, ran.said, ran.log
                    );
                }
                thread::sleep(Duration::from_millis(20));
            };
            assert_eq!(kind_of(&name), Some(HoldKind::Run), "{name}");
            let hold = match parse(&name, &bytes) {
                Parsed::Ok(hold) => hold,
                other => panic!("{other:?}"),
            };
            assert_eq!(name, format!("run-{}.json", hold.file.pid));
            assert_eq!(hold.reason.as_deref(), Some("cmd"));
            assert_eq!(hold.expires_wall_ms, None);
            let start = hold.file.proc_start.expect("procStart is written");
            let child = ProcessRef {
                pid: hold.file.pid,
                start,
            };
            assert_eq!(SystemLiveness.check(child), Alive::Yes);
            // The child ends once `go` exists.
            drop(go);
            let code = running.join().unwrap().code;
            assert_eq!(SystemLiveness.check(child), Alive::Gone);
            (String::from_utf8(bytes).unwrap(), code)
        });
        assert_eq!(hold_files(&data), Vec::<String>::new());
        (text, code)
    }

    #[test]
    fn the_hold_file_exists_while_the_command_runs_and_is_gone_after() {
        let (_, code) = held_while_running("run-held", "");
        assert_eq!(code, 0);
    }

    #[test]
    fn the_reason_never_holds_the_arguments() {
        let (text, _) = held_while_running("run-reason", " & rem secret-token");
        for word in ["secret", "ping", "127.0.0.1", "/d"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
    }

    #[test]
    fn a_cmd_file_sees_its_arguments_as_typed() {
        let data = TempData::new("run-batch");
        tray_running(&data, None);
        let folder = data.dir.root().join("bin dir");
        std::fs::create_dir_all(&folder).unwrap();
        let script = folder.join("show args.cmd");
        std::fs::write(
            &script,
            "@echo off\r\n>\"%~dp0seen.txt\" echo(%*\r\n>>\"%~dp0seen.txt\" echo(%1\r\nexit /b 3\r\n",
        )
        .unwrap();
        let rest = r#""a  b" "c d" e\f --x"#;
        let batch = ran(&data, script.to_str().unwrap(), rest);
        assert_eq!(batch.code, 3);
        assert_eq!(
            batch.log[0].1.split(',').next(),
            Some("run: show args started")
        );
        let seen = std::fs::read_to_string(folder.join("seen.txt")).unwrap();
        assert_eq!(seen, format!("{rest}\r\n\"a  b\"\r\n"));
    }

    #[test]
    fn a_program_not_found_starts_nothing() {
        let data = TempData::new("run-missing");
        let bare = ran(&data, "wakeshot-test-no-such-program", "a b");
        assert_eq!(bare.code, 127);
        assert_eq!(
            bare.said,
            "wakeshot: 'wakeshot-test-no-such-program' was not found in PATH. For a program in this folder, write \
             '.\\wakeshot-test-no-such-program'.\n"
        );
        assert_eq!(
            bare.log,
            [(
                Level::Warn,
                "run: wakeshot-test-no-such-program not found".into()
            )]
        );
        let missing = data.dir.root().join("missing.exe");
        let path = ran(&data, missing.to_str().unwrap(), "");
        assert_eq!(path.code, 127);
        assert_eq!(
            path.said,
            format!("wakeshot: '{}' was not found.\n", missing.display())
        );
        assert!(!data.dir.holds().exists());
    }

    #[test]
    fn a_script_wakeshot_does_not_start_is_named() {
        let data = TempData::new("run-script");
        let script = data.dir.root().join("deploy.ps1");
        std::fs::write(&script, "Write-Output hi").unwrap();
        let ps1 = ran(&data, script.to_str().unwrap(), "-Force");
        assert_eq!(ps1.code, 126);
        assert_eq!(
            ps1.said,
            format!(
                "wakeshot: '{0}' is a PowerShell script; run it as 'wakeshot run -- pwsh -File {0}'.\n",
                script.display()
            )
        );
        assert_eq!(
            ps1.log,
            [(Level::Warn, "run: deploy not started, a .ps1 file".into())]
        );
        let text = data.dir.root().join("notes.txt");
        std::fs::write(&text, "").unwrap();
        let other = ran(&data, text.to_str().unwrap(), "");
        assert_eq!(other.code, 126);
        assert!(
            other
                .said
                .contains("Wakeshot starts .exe, .com, .bat and .cmd files, not '"),
            "{}",
            other.said
        );
        assert!(!data.dir.holds().exists());
    }

    #[test]
    fn a_spaced_script_path_is_quoted_in_the_hint() {
        let hint = not_runnable(OsStr::new(r"C:\my dir\x.ps1"), "PS1");
        assert_eq!(
            hint,
            r#"'C:\my dir\x.ps1' is a PowerShell script; run it as 'wakeshot run -- pwsh -File "C:\my dir\x.ps1"'."#
        );
    }

    #[test]
    fn warns_when_the_tray_is_not_running_and_runs_anyway() {
        let warned = format!("wakeshot: {NOT_RUNNING}\n");
        let data = TempData::new("run-no-tray");
        let missing = ran(&data, "cmd", "/d /c exit 7");
        assert_eq!((missing.code, missing.said.as_str()), (7, warned.as_str()));
        data.write(DataFile::State, &state_json(dead(), true, &[], &[], false));
        let gone = ran(&data, "cmd", "/d /c exit 7");
        assert_eq!((gone.code, gone.said.as_str()), (7, warned.as_str()));
        data.write(DataFile::State, "not json");
        let unreadable = ran(&data, "cmd", "/d /c exit 7");
        assert_eq!(
            (unreadable.code, unreadable.said.as_str()),
            (7, warned.as_str())
        );
        assert_eq!(hold_files(&data), Vec::<String>::new());
    }

    /// R2 finding 5: the Store CLI, its own tray not running while a GitHub tray runs, says so; the command still runs
    /// and keeps its exit code.
    #[test]
    fn names_a_github_tray_instead_of_this_one_and_runs_anyway() {
        let data = TempData::new("run-github");
        let ran = run_looked(
            Some(&data.dir),
            leave_ctrl_c,
            None,
            || true,
            "cmd",
            "/d /c exit 7",
        );
        assert_eq!(ran.code, 7);
        assert_eq!(
            ran.said,
            "wakeshot: Wakeshot from GitHub is running, so nothing keeps the PC awake for this command until you \
             open Wakeshot from Start.\n"
        );
        // Its own tray runs: no warning, and no look for another copy.
        tray_running(&data, Some(true));
        let ran = run_looked(
            Some(&data.dir),
            leave_ctrl_c,
            None,
            || panic!("a running tray needs no look for another"),
            "cmd",
            "/d /c exit 0",
        );
        assert_eq!((ran.code, ran.said.as_str()), (0, ""));
    }

    #[test]
    fn warns_when_automatic_is_off() {
        let data = TempData::new("run-automatic");
        tray_running(&data, Some(false));
        let off = ran(&data, "cmd", "/d /c exit 0");
        assert_eq!(off.said, format!("wakeshot: {AUTOMATIC_OFF}\n"));
        assert_eq!(off.code, 0);
        tray_running(&data, Some(true));
        assert_eq!(ran(&data, "cmd", "/d /c exit 0").said, "");
        data.write(DataFile::Config, "{ broken");
        assert_eq!(ran(&data, "cmd", "/d /c exit 0").said, "");
    }

    #[test]
    fn a_newer_tray_gets_no_warning() {
        let data = TempData::new("run-newer");
        data.write(DataFile::State, r#"{"version":9,"pid":4}"#);
        assert_eq!(ran(&data, "cmd", "/d /c exit 0").said, "");
    }

    #[test]
    fn a_failed_hold_write_warns_and_the_command_still_runs() {
        let data = TempData::new("run-no-holds");
        tray_running(&data, None);
        // A file where the folder belongs: the write cannot make `holds\`.
        std::fs::write(data.dir.holds(), "").unwrap();
        let blocked = ran(&data, "cmd", "/d /c exit 5");
        assert_eq!(blocked.code, 5);
        assert!(
            blocked
                .said
                .starts_with("wakeshot: could not write the hold file (")
                && blocked
                    .said
                    .ends_with("), so this command does not keep the PC awake.\n"),
            "{}",
            blocked.said
        );
        assert!(
            blocked.log.iter().any(|(level, text)| *level == Level::Warn
                && text.starts_with("run: hold file not written, ")),
            "{:?}",
            blocked.log
        );
    }

    /// The Store layout: `state.json` is read from LocalState and the hold file is written there, never in the
    /// journal folder.
    #[test]
    fn the_store_build_holds_in_its_data_folder() {
        let data = TempData::store("run-store");
        let missing = run_with(Some(&data.dir), leave_ctrl_c, "cmd", "/d /c exit 0");
        assert_eq!(missing.said, format!("wakeshot: {NOT_RUNNING}\n"));
        tray_running(&data, None);
        let ran = ran(&data, "cmd", "/d /c exit 6");
        assert_eq!((ran.code, ran.said.as_str()), (6, ""));
        // The hold file came and went: its folder stays.
        assert!(data.dir.root().join("holds").is_dir());
        assert_eq!(hold_files(&data), Vec::<String>::new());
        assert!(!data.dir.journal_dir().exists());
    }

    #[test]
    fn no_data_folder_still_runs_the_command() {
        let none = run_with(None, leave_ctrl_c, "cmd", "/d /c exit 4");
        assert_eq!((none.code, none.said.as_str()), (4, ""));
    }

    #[test]
    fn a_failed_ctrl_c_handler_is_logged_and_the_command_runs() {
        let data = TempData::new("run-handler");
        tray_running(&data, None);
        let failed = run_with(Some(&data.dir), handler_fails, "cmd", "/d /c exit 2");
        assert_eq!(failed.code, 2);
        assert_eq!(
            failed.log[0],
            (
                Level::Warn,
                "run: Ctrl+C handler not set, SetConsoleCtrlHandler failed with 6".into()
            )
        );
    }

    fn no_package(_: u32) -> Result<Option<String>, WinError> {
        Ok(None)
    }

    fn in_package(_: u32) -> Result<Option<String>, WinError> {
        Ok(Some("Haik.Wakeshot_ys8fx5e73rvh0".into()))
    }

    fn unreadable(_: u32) -> Result<Option<String>, WinError> {
        Err(WinError {
            call: "OpenProcess",
            code: 5,
        })
    }

    #[test]
    fn the_helper_says_when_its_command_is_not_outside_the_package() {
        let data = TempData::new("run-family");
        tray_running(&data, None);
        for (family, want) in [
            (no_package as FamilyOf, None),
            (
                in_package,
                Some("run: cmd runs inside package Haik.Wakeshot_ys8fx5e73rvh0"),
            ),
            (
                unreadable,
                Some("run: package of cmd not read, OpenProcess failed with 5"),
            ),
        ] {
            let ran = run_checked(
                Some(&data.dir),
                leave_ctrl_c,
                Some(family),
                "cmd",
                "/d /c exit 4",
            );
            assert_eq!((ran.code, ran.said.as_str()), (4, ""), "{want:?}");
            let warned: Vec<&str> = ran
                .log
                .iter()
                .filter(|(level, _)| *level == Level::Warn)
                .map(|(_, text)| text.as_str())
                .collect();
            assert_eq!(warned, want.into_iter().collect::<Vec<_>>());
        }
        // The helper's real check: this test's child has no package (it may have ended by then).
        let real = run_checked(
            Some(&data.dir),
            leave_ctrl_c,
            Some(package::process_family),
            "cmd",
            "/d /c exit 0",
        );
        assert!(
            real.log.iter().all(|(level, _)| *level == Level::Info),
            "{:?}",
            real.log
        );
        assert_eq!(hold_files(&data), Vec::<String>::new());
    }

    fn store() -> Flavor {
        Flavor::Store {
            family: "Haik.Wakeshot_ys8fx5e73rvh0".into(),
            full_name: "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0".into(),
        }
    }

    #[test]
    fn only_the_store_build_takes_two_hops_unless_a_test_asks() {
        assert!(!two_hops(&Flavor::Github, false));
        assert!(two_hops(&Flavor::Github, true));
        assert!(two_hops(&store(), false));
        assert!(two_hops(&store(), true));
        // This test process has no package, so it is the GitHub build.
        assert!(!two_hops(Flavor::detect(), false));
    }

    struct Hopped {
        code: Option<i32>,
        said: String,
        log: Vec<(Level, String)>,
    }

    fn hop_with(
        flavor: &Flavor,
        ignore_ctrl_c: fn() -> Result<(), WinError>,
        exe: &Path,
        line: &str,
    ) -> Hopped {
        let log = MemoryLog::default();
        let hop = Hop {
            flavor,
            log: &log,
            ignore_ctrl_c,
        };
        let mut said = Vec::new();
        let code = outer(&hop, exe, OsStr::new(line), &mut said, OsStr::new("npm"));
        Hopped {
            code,
            said: String::from_utf8(said).unwrap(),
            log: log
                .lines
                .into_inner()
                .unwrap()
                .into_iter()
                .map(|(level, _, text)| (level, text))
                .collect(),
        }
    }

    fn cmd_exe() -> PathBuf {
        match child::resolve(OsStr::new("cmd.exe")) {
            Resolved::Exe(path) => path,
            other => panic!("{other:?}"),
        }
    }

    /// `cmd` stands in for the helper: the first process only starts it, waits, and gives its code, whatever it is.
    #[test]
    fn the_outer_side_passes_the_helpers_whole_code() {
        for flavor in [Flavor::Github, store()] {
            for code in [
                0,
                7,
                125,
                126,
                127,
                255,
                256,
                300,
                70_000,
                -2,
                0xC000_013A_u32 as i32,
            ] {
                let hopped = hop_with(
                    &flavor,
                    leave_ctrl_c,
                    &cmd_exe(),
                    &format!("/d /c exit {code}"),
                );
                assert_eq!(hopped.code, Some(code), "{flavor:?}");
                assert_eq!(hopped.said, "");
                match &hopped.log[..] {
                    [(Level::Info, text)] => {
                        let pid = text.strip_prefix("run: helper started, pid ").unwrap();
                        assert!(pid.parse::<u32>().is_ok(), "{text}");
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
    }

    fn ctrl_c_not_expected() -> Result<(), WinError> {
        panic!("Ctrl+C turned off with no helper running")
    }

    #[test]
    fn a_helper_that_does_not_start_leaves_the_command_to_this_process() {
        let data = TempData::new("run-no-helper");
        let missing = data.dir.root().join("missing.exe");
        let hopped = hop_with(&store(), ctrl_c_not_expected, &missing, "x");
        assert_eq!(hopped.code, None);
        assert_eq!(hopped.said, "");
        assert_eq!(
            hopped.log,
            [(
                Level::Warn,
                // 2: `process` gives the Win32 code of a missing file, as the other modules do.
                "run: helper not started, CreateProcessW failed with 2; the command runs in this process"
                    .into()
            )]
        );
    }

    #[test]
    fn a_failed_ctrl_c_handler_in_the_outer_side_is_logged_and_the_code_comes_back() {
        let hopped = hop_with(&store(), handler_fails, &cmd_exe(), "/d /c exit 3");
        assert_eq!(hopped.code, Some(3));
        assert_eq!(
            hopped.log[0],
            (
                Level::Warn,
                "run: Ctrl+C handler not set, SetConsoleCtrlHandler failed with 6".into()
            )
        );
    }

    fn listed(pid: u32, parent: u32, start: u64) -> ProcessEntry {
        ProcessEntry {
            pid,
            parent,
            start: FileTime(start),
            image: "wakeshot.exe".into(),
        }
    }

    #[test]
    fn the_helper_runs_only_for_its_parent() {
        let outer = ProcessRef {
            pid: 10,
            start: FileTime(100),
        };
        let liveness = FakeLiveness::default();
        *liveness.processes.lock().unwrap() =
            vec![listed(4, 0, 1), listed(10, 4, 100), listed(20, 10, 150)];
        assert!(from_outer(outer, &liveness, 20));
        // A live process, but not the parent: a user who copied a running helper's line.
        let other = ProcessRef {
            pid: 4,
            start: FileTime(1),
        };
        assert!(!from_outer(other, &liveness, 20));
        // The parent's pid with another start time: a reused pid.
        let reused = ProcessRef {
            pid: 10,
            start: FileTime(101),
        };
        assert!(!from_outer(reused, &liveness, 20));
        // This process missing from the list.
        assert!(!from_outer(outer, &liveness, 30));
        // The parent gone from the list.
        *liveness.processes.lock().unwrap() = vec![listed(20, 10, 150)];
        assert!(!from_outer(outer, &liveness, 20));
        // No list at all: the line had the exact form, so the command runs.
        *liveness.list_error.lock().unwrap() = Some(WinError {
            call: "CreateToolhelp32Snapshot",
            code: 5,
        });
        assert!(from_outer(outer, &liveness, 20));
    }

    /// The real list: this test process is no child of a process with a start time no process has.
    #[test]
    fn the_real_list_names_this_processs_parent() {
        let list = SystemLiveness.list().unwrap();
        let me = std::process::id();
        let parent = list.iter().find(|e| e.pid == me).unwrap().parent;
        let start = list.iter().find(|e| e.pid == parent).map(|e| e.start);
        if let Some(start) = start {
            assert!(from_outer(
                ProcessRef { pid: parent, start },
                &SystemLiveness,
                me
            ));
            let wrong = FileTime(start.0 + 1);
            assert!(!from_outer(
                ProcessRef {
                    pid: parent,
                    start: wrong
                },
                &SystemLiveness,
                me
            ));
        }
    }

    #[test]
    fn the_name_is_the_file_name_without_extension() {
        assert_eq!(
            name_of(Path::new(r"C:\Program Files\nodejs\npm.cmd")),
            "npm"
        );
        assert_eq!(name_of(Path::new(r"C:\x\my.tool.exe")), "my.tool");
        assert_eq!(name_of(Path::new("tool")), "tool");
        assert_eq!(code_text(0), "0");
        assert_eq!(code_text(255), "255");
        assert_eq!(code_text(256), "256 (0x00000100)");
        assert_eq!(code_text(-1), "-1 (0xFFFFFFFF)");
    }
}
