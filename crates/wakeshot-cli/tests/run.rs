//! The built `wakeshot.exe run`: exit codes, `--dry-run`, Ctrl+C in a console of its own, and the Store build's two
//! hops through `--run-helper`.
//!
//! Every run sets `WAKESHOT_DATA_DIR` (read by debug builds only) to a temp folder, so nothing touches
//! `%LocalAppData%\Wakeshot`. A release build skips every test that starts the exe: its exe ignores the variable.
//!
//! The tests run unpackaged, so the exe is the GitHub build. `WAKESHOT_TEST_TWO_HOPS` (debug builds only) makes it
//! take the Store build's path all the same: it starts itself as the helper, which starts the command. So each case
//! runs both ways.

use std::fs::File;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use wakeshot_core::holds::file::{Parsed, parse};
use wakeshot_core::process::{Alive, ProcessRef};
use wakeshot_windows::process::{self, Liveness, ProcessEntry, SystemLiveness, liveness};
use windows::Win32::System::Console::{
    CTRL_C_EVENT, GenerateConsoleCtrlEvent, GetConsoleProcessList, SetConsoleCtrlHandler,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

const DATA_DIR: &str = "WAKESHOT_DATA_DIR";
const TWO_HOPS: &str = "WAKESHOT_TEST_TWO_HOPS";
const HELPER: &str = "WAKESHOT_TEST_CTRL_C_HELPER";
const HELPER_HOPS: &str = "WAKESHOT_TEST_CTRL_C_HOPS";
const SLEEPER: &str = "WAKESHOT_TEST_SLEEPER";
/// `STATUS_CONTROL_C_EXIT`: the code of a process the default Ctrl+C handler ended.
const CONTROL_C_EXIT: i32 = 0xC000_013A_u32 as i32;
const REFUSED: &str = "wakeshot: unknown option '--run-helper'. Run 'wakeshot --help'.\n";

/// The GitHub build's one process, or the Store build's outer process and its helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hops {
    One,
    Two,
}

const BOTH: [Hops; 2] = [Hops::One, Hops::Two];

impl Hops {
    fn set(self, command: &mut Command) {
        match self {
            Self::One => command.env_remove(TWO_HOPS),
            Self::Two => command.env(TWO_HOPS, "1"),
        };
    }
}

/// `true` when this test must not run: a release exe ignores `WAKESHOT_DATA_DIR` and would use the real data folder.
fn release_build() -> bool {
    if cfg!(debug_assertions) {
        return false;
    }
    eprintln!("skipped: a release exe ignores {DATA_DIR} and would use the real data folder");
    true
}

/// A fresh folder under the temp folder, removed on drop.
struct Temp(PathBuf);

static NEXT: AtomicU32 = AtomicU32::new(0);

impl Temp {
    fn new(tag: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("wakeshot-run-e2e-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `wakeshot <before> <raw>`, with `raw` passed exactly as written.
fn command(data: &Path, hops: Hops, before: &[&str], raw: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wakeshot"));
    command
        .args(before)
        .raw_arg(raw)
        .env(DATA_DIR, data)
        .stdin(Stdio::null());
    hops.set(&mut command);
    command
}

fn wakeshot(data: &Path, hops: Hops, before: &[&str], raw: &str) -> Output {
    command(data, hops, before, raw).output().unwrap()
}

fn json_files(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "json"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn the_exe_exits_with_the_childs_whole_code() {
    if release_build() {
        return;
    }
    for hops in BOTH {
        let data = Temp::new("codes");
        for (raw, want) in [
            ("cmd /d /c exit 7", 7),
            ("cmd /d /c exit 125", 125),
            ("cmd /d /c exit 126", 126),
            ("cmd /d /c exit 127", 127),
            ("cmd /d /c exit 300", 300),
            ("cmd /d /c exit 70000", 70000),
            ("cmd /d /c exit -1073741510", CONTROL_C_EXIT),
        ] {
            let out = wakeshot(&data.0, hops, &["run", "--"], raw);
            assert_eq!(out.status.code(), Some(want), "{hops:?} {raw}");
            assert_eq!(
                String::from_utf8(out.stderr).unwrap(),
                "wakeshot: Wakeshot is not running, so nothing keeps the PC awake for this command until it starts.\n",
                "{hops:?} {raw}"
            );
        }
        assert_eq!(json_files(&data.0.join("holds")), Vec::<PathBuf>::new());
        let log = std::fs::read_to_string(data.0.join(r"logs\wakeshot.log")).unwrap();
        assert!(
            log.contains("cli: run: cmd exited with -1073741510 (0xC000013A)"),
            "{hops:?} {log}"
        );
        // An unpackaged child: the helper's package check finds no package, so it says nothing.
        assert!(!log.contains("WARN"), "{hops:?} {log}");
    }
}

#[test]
fn dry_run_echo_hi_prints_hi_and_uses_the_dry_run_folder() {
    if release_build() {
        return;
    }
    for hops in BOTH {
        let data = Temp::new("dry-run");
        let out = wakeshot(&data.0, hops, &["--dry-run", "run", "--"], "cmd /c echo hi");
        assert_eq!(out.status.code(), Some(0), "{hops:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "hi\r\n", "{hops:?}");
        let log = std::fs::read_to_string(data.0.join(r"dry-run\logs\wakeshot.log")).unwrap();
        assert!(
            log.contains("cli: run: cmd started, pid "),
            "{hops:?} {log}"
        );
        assert!(
            log.contains("cli: run: cmd exited with 0"),
            "{hops:?} {log}"
        );
        assert!(!data.0.join("logs").exists(), "{hops:?}");
    }
}

#[test]
fn quotes_and_spaces_reach_the_child_as_typed() {
    if release_build() {
        return;
    }
    for hops in BOTH {
        let data = Temp::new("typed");
        let said = r#""a  b" c\d\"e "" \\x\\" end"#;
        let out = wakeshot(
            &data.0,
            hops,
            &["run", "--"],
            &format!("cmd /d /c echo {said}"),
        );
        assert_eq!(out.status.code(), Some(0), "{hops:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{said}\r\n"),
            "{hops:?}"
        );
    }
}

#[test]
fn a_program_not_found_exits_127_and_a_script_126() {
    if release_build() {
        return;
    }
    for hops in BOTH {
        let data = Temp::new("missing");
        let out = wakeshot(
            &data.0,
            hops,
            &["run", "--"],
            "wakeshot-test-no-such-program x",
        );
        assert_eq!(out.status.code(), Some(127), "{hops:?}");
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("'wakeshot-test-no-such-program' was not found in PATH."),
            "{hops:?}"
        );
        let script = data.0.join("deploy.ps1");
        std::fs::write(&script, "Write-Output hi").unwrap();
        let out = wakeshot(
            &data.0,
            hops,
            &["run", "--"],
            &format!("\"{}\"", script.display()),
        );
        assert_eq!(out.status.code(), Some(126), "{hops:?}");
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("is a PowerShell script;"),
            "{hops:?}"
        );
        assert_eq!(json_files(&data.0.join("holds")), Vec::<PathBuf>::new());
    }
}

/// A `cmd` line that waits for `go`, then exits 0; it gives up with 3 after about 30 s.
fn waits_for(go: &Path) -> String {
    format!(
        r#"cmd /d /c "(for /l %i in (1,1,30) do @if exist "{}" (exit 0) else ping -n 2 127.0.0.1 >nul) & exit 3""#,
        go.display()
    )
}

/// Waits up to 15 s for the one hold file in `holds`, and gives the process it names.
fn hold_in(holds: &Path, wakeshot: &mut Child) -> (PathBuf, ProcessRef) {
    let deadline = Instant::now() + Duration::from_secs(15);
    let path = loop {
        if let Some(path) = json_files(holds).pop() {
            break path;
        }
        if let Some(status) = wakeshot.try_wait().unwrap() {
            panic!("wakeshot ended with {status:?} before its hold file was seen");
        }
        assert!(Instant::now() < deadline, "no hold file within 15 s");
        thread::sleep(Duration::from_millis(20));
    };
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let file = match parse(&name, &std::fs::read(&path).unwrap()) {
        Parsed::Ok(hold) => hold.file,
        other => panic!("{other:?}"),
    };
    let child = ProcessRef {
        pid: file.pid,
        start: file.proc_start.expect("procStart is written"),
    };
    (path, child)
}

fn entry(list: &[ProcessEntry], pid: u32) -> &ProcessEntry {
    list.iter()
        .find(|e| e.pid == pid)
        .unwrap_or_else(|| panic!("pid {pid} not listed"))
}

/// The process that started `child`: `wakeshot` itself with one hop, its helper with two. Panics on any other tree.
fn starter_of(child: u32, wakeshot: u32, hops: Hops) -> u32 {
    let list = SystemLiveness.list().unwrap();
    let parent = entry(&list, child).parent;
    match hops {
        Hops::One => assert_eq!(parent, wakeshot, "the child's parent"),
        Hops::Two => {
            let helper = entry(&list, parent);
            assert_ne!(parent, wakeshot, "two hops, yet wakeshot started the child");
            assert_eq!(helper.parent, wakeshot, "the helper's parent");
            assert!(
                helper.image.eq_ignore_ascii_case("wakeshot.exe"),
                "{helper:?}"
            );
        }
    }
    parent
}

/// The GitHub build starts the command itself; with two hops the command is the helper's child, and the hold file
/// names the command, never the helper.
#[test]
fn the_hold_file_names_the_command_and_only_two_hops_start_a_helper() {
    if release_build() {
        return;
    }
    for hops in BOTH {
        let data = Temp::new("tree");
        let go = data.0.join("go");
        let mut wakeshot = Running(
            command(&data.0, hops, &["run", "--"], &waits_for(&go))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let (hold, child) = hold_in(&data.0.join("holds"), &mut wakeshot.0);
        assert_eq!(liveness(child), Alive::Yes);
        let list = SystemLiveness.list().unwrap();
        assert!(
            entry(&list, child.pid)
                .image
                .eq_ignore_ascii_case("cmd.exe"),
            "{hops:?}"
        );
        starter_of(child.pid, wakeshot.0.id(), hops);
        std::fs::write(&go, b"").unwrap();
        let status = wait_for(&mut wakeshot.0, Duration::from_secs(15)).expect("wakeshot ended");
        assert_eq!(status.code(), Some(0), "{hops:?}");
        assert!(!hold.exists(), "{hops:?}");
    }
}

/// The helper form typed by a user, or named after a process that is not this one's parent: the same answer as any
/// unknown option, and nothing runs.
#[test]
fn a_users_run_helper_is_refused() {
    if release_build() {
        return;
    }
    let data = Temp::new("refused");
    let marker = data.0.join("ran.txt");
    let ran = format!("cmd /d /c echo x>\"{}\"", marker.display());
    let me = process::current().unwrap();
    let not_parent = format!("{}:{}", me.pid, me.start.0 + 1);
    let dead = {
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/c", "exit"])
            .spawn()
            .unwrap();
        let start = process::start_of(&child).unwrap();
        child.wait().unwrap();
        format!("{}:{}", child.id(), start.0)
    };
    let folder = data.0.display().to_string();
    for (before, raw) in [
        (vec!["--run-helper"], String::new()),
        (vec!["--run-helper", "--"], ran.clone()),
        (
            vec!["--run-helper", "4", &folder, &folder, "--"],
            ran.clone(),
        ),
        (
            vec!["--run-helper", &not_parent, &folder, &folder, "--"],
            ran.clone(),
        ),
        (
            vec!["--run-helper", &dead, &folder, &folder, "--"],
            ran.clone(),
        ),
        (
            vec!["--dry-run", "--run-helper", &dead, &folder, &folder, "--"],
            ran.clone(),
        ),
    ] {
        let out = wakeshot(&data.0, Hops::One, &before, &raw);
        assert_eq!(out.status.code(), Some(2), "{before:?} {raw}");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            REFUSED,
            "{before:?} {raw}"
        );
        assert!(!marker.exists(), "{before:?} {raw}");
    }
    assert!(!data.0.join("holds").exists());
    assert!(!data.0.join("logs").exists());
}

/// The helper started by its real parent (this test, with its own pid and start time) runs today's `run` into the
/// folders it is given, not into the one its own flavor or `WAKESHOT_DATA_DIR` names: the Store build's outer process
/// passes its folders, so the helper writes where the Store tray reads whatever its own identity.
#[test]
fn the_helper_runs_the_command_into_the_folders_its_parent_gives() {
    if release_build() {
        return;
    }
    let data = Temp::new("given");
    let own = data.0.join("own");
    let root = data.0.join("Local State");
    let journal = data.0.join(r"profile\.wakeshot");
    let me = process::current().unwrap();
    let token = format!("{}:{}", me.pid, me.start.0);
    let (root_arg, journal_arg) = (root.display().to_string(), journal.display().to_string());
    let go = data.0.join("go");
    let mut helper = Running(
        command(
            &own,
            Hops::One,
            &["--run-helper", &token, &root_arg, &journal_arg, "--"],
            &waits_for(&go),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap(),
    );
    let (hold, child) = hold_in(&root.join("holds"), &mut helper.0);
    assert_eq!(liveness(child), Alive::Yes);
    // The helper is this run's only Wakeshot: it starts the command itself.
    starter_of(child.pid, helper.0.id(), Hops::One);
    std::fs::write(&go, b"").unwrap();
    let status = wait_for(&mut helper.0, Duration::from_secs(15)).expect("the helper ended");
    assert_eq!(status.code(), Some(0));
    assert!(!hold.exists());
    let log = std::fs::read_to_string(root.join(r"logs\wakeshot.log")).unwrap();
    assert!(log.contains("cli: run: cmd exited with 0"), "{log}");
    assert!(!own.exists(), "the helper used WAKESHOT_DATA_DIR");
    assert!(
        !journal.exists(),
        "run has no business in the journal folder"
    );

    // No folders: the command runs with no hold and no log, as `run` does when the data folder cannot be found.
    let none = wakeshot(
        &own,
        Hops::One,
        &["--run-helper", &token, "", "", "--"],
        "cmd /d /c exit 300",
    );
    assert_eq!(none.status.code(), Some(300));
    assert_eq!(String::from_utf8(none.stderr).unwrap(), "");
    assert!(!own.exists());
}

#[test]
fn ctrl_c_ends_the_child_and_wakeshot_exits_with_its_code() {
    if release_build() {
        return;
    }
    for hops in BOTH {
        let data = Temp::new("ctrl-c");
        // A console with no window of its own: Ctrl+C sent there reaches only the processes this test starts.
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "ctrl_c_helper",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HELPER, &data.0)
            .env(HELPER_HOPS, format!("{hops:?}"))
            .env_remove(TWO_HOPS)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        // Shown with `--nocapture`: what the helper saw.
        println!("{hops:?}: {text}");
        assert!(
            out.status.success(),
            "{hops:?}: {text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains(&format!("wakeshot exited with {CONTROL_C_EXIT}")),
            "{hops:?}: {text}"
        );
    }
}

/// Ends a child that is still running when a check fails, by its handle.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait_for(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() > deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "runs only inside ctrl_c_ends_the_child_and_wakeshot_exits_with_its_code, in its own console"]
fn ctrl_c_helper() {
    let Some(root) = std::env::var_os(HELPER).map(PathBuf::from) else {
        return;
    };
    let hops = match std::env::var(HELPER_HOPS).as_deref() {
        Ok("Two") => Hops::Two,
        _ => Hops::One,
    };
    // Normal Ctrl+C handling, whatever this process inherited: the ignore flag passes to children.
    // SAFETY: a plain call; the NULL handler form needs no function.
    unsafe { SetConsoleCtrlHandler(None, false) }.unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_wakeshot"));
    command
        .args(["run", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["sleeper", "--exact", "--ignored", "--nocapture"])
        .env(DATA_DIR, &root)
        .env(SLEEPER, "1")
        .env_remove(HELPER)
        .env_remove(HELPER_HOPS)
        .stdin(Stdio::null())
        .stdout(File::create(root.join("out.txt")).unwrap())
        .stderr(File::create(root.join("err.txt")).unwrap());
    hops.set(&mut command);
    let mut wakeshot = Running(command.spawn().unwrap());

    // The hold file is written after the child starts and after the handler of the process that started it is set.
    let (hold, child) = hold_in(&root.join("holds"), &mut wakeshot.0);
    assert_eq!(liveness(child), Alive::Yes);
    let starter = starter_of(child.pid, wakeshot.0.id(), hops);

    // Never send to a console that holds a process this test did not start.
    let mut attached = [0_u32; 16];
    // SAFETY: the call writes at most the array's length.
    let count = unsafe { GetConsoleProcessList(&mut attached) } as usize;
    let ours = [std::process::id(), wakeshot.0.id(), starter, child.pid];
    assert!(
        (1..=attached.len()).contains(&count) && attached[..count].iter().all(|p| ours.contains(p)),
        "console shared with {:?}; ours {ours:?}",
        &attached[..count.min(attached.len())]
    );
    println!(
        "console holds {:?}: helper {}, wakeshot {}, its starter {}, child {}",
        &attached[..count],
        ours[0],
        ours[1],
        ours[2],
        ours[3]
    );

    // Set after wakeshot started, so it does not inherit it.
    // SAFETY: plain call; the NULL handler form needs no function.
    unsafe { SetConsoleCtrlHandler(None, true) }.unwrap();
    // SAFETY: plain call.
    unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) }.unwrap();
    let status = wait_for(&mut wakeshot.0, Duration::from_secs(15));
    let err = std::fs::read_to_string(root.join("err.txt")).unwrap_or_default();
    let status =
        status.unwrap_or_else(|| panic!("wakeshot still runs 15 s after Ctrl+C; stderr: {err}"));
    println!("wakeshot exited with {}", status.code().unwrap());
    assert_eq!(liveness(child), Alive::Gone, "the child still runs");
    // Both show that wakeshot outlived the Ctrl+C: the default handler would have ended it at once.
    assert!(!hold.exists(), "the hold file is still there");
    let log = std::fs::read_to_string(root.join(r"logs\wakeshot.log")).unwrap();
    assert!(
        log.contains("exited with -1073741510 (0xC000013A)"),
        "{log}"
    );
}

#[test]
#[ignore = "the child of ctrl_c_helper"]
fn sleeper() {
    if std::env::var_os(SLEEPER).is_some() {
        // Ends by itself if Ctrl+C never comes, so no process outlives the test for long.
        thread::sleep(Duration::from_secs(20));
    }
}
