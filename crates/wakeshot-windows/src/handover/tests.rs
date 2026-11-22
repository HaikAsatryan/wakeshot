use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use windows::Win32::System::Registry::{REG_DWORD, REG_SZ, RegSetKeyValueW};

use super::*;
use crate::log::MemoryLog;
use crate::store::ScratchKey;

const GITHUB_TRAY: TrayWindow = TrayWindow {
    hwnd: 0x5_0042,
    pid: 4242,
};

const FAILED: WinError = WinError {
    call: "OpenProcess",
    code: 5,
};

/// As Velopack writes it (`docs/research/distribution.md`, section 1), with a test user's folder.
const COMMAND: &str =
    r#""C:\Users\test\AppData\Local\HaikAsatryan.Wakeshot\Update.exe" --uninstall"#;
const UPDATE_EXE: &str = r"C:\Users\test\AppData\Local\HaikAsatryan.Wakeshot\Update.exe";

fn lines(log: &MemoryLog) -> Vec<(Level, String)> {
    log.lines
        .lock()
        .unwrap()
        .iter()
        .map(|(level, area, text)| {
            assert_eq!(*area, AREA, "{text}");
            (*level, text.clone())
        })
        .collect()
}

fn said(log: &MemoryLog, part: &str) -> bool {
    lines(log).iter().any(|(_, text)| text.contains(part))
}

fn store() -> Flavor {
    Flavor::Store {
        family: STORE_FAMILY.to_owned(),
        full_name: "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0".to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Take(u32),
    Find,
    Family(u32),
    Post(TrayWindow),
    Pause(u64),
}

/// Answers each call from its own list, in order; an empty list repeats the last answer. The lock is a number.
#[derive(Default)]
struct FakeQuit {
    takes: RefCell<VecDeque<Result<Option<u32>, WinError>>>,
    finds: RefCell<VecDeque<Result<Option<TrayWindow>, WinError>>>,
    family: Option<Result<Option<String>, WinError>>,
    post: Option<Result<bool, WinError>>,
    calls: RefCell<Vec<Call>>,
}

impl FakeQuit {
    fn new(
        finds: Vec<Result<Option<TrayWindow>, WinError>>,
        takes: Vec<Result<Option<u32>, WinError>>,
    ) -> Self {
        Self {
            takes: RefCell::new(takes.into()),
            finds: RefCell::new(finds.into()),
            ..Self::default()
        }
    }

    fn family(mut self, family: Result<Option<String>, WinError>) -> Self {
        self.family = Some(family);
        self
    }

    fn post(mut self, post: Result<bool, WinError>) -> Self {
        self.post = Some(post);
        self
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }

    fn next<T: Clone>(list: &RefCell<VecDeque<T>>) -> T {
        let mut list = list.borrow_mut();
        if list.len() > 1 {
            list.pop_front().unwrap()
        } else {
            list.front().cloned().expect("an answer for this call")
        }
    }
}

impl QuitOs for FakeQuit {
    type Lock = u32;

    fn take_tray(&self, wait_ms: u32) -> Result<Option<u32>, WinError> {
        self.calls.borrow_mut().push(Call::Take(wait_ms));
        Self::next(&self.takes)
    }

    fn find_window(&self) -> Result<Option<TrayWindow>, WinError> {
        self.calls.borrow_mut().push(Call::Find);
        Self::next(&self.finds)
    }

    fn process_family(&self, pid: u32) -> Result<Option<String>, WinError> {
        self.calls.borrow_mut().push(Call::Family(pid));
        self.family.clone().expect("no family read in this test")
    }

    fn post_close(&self, window: TrayWindow) -> Result<bool, WinError> {
        self.calls.borrow_mut().push(Call::Post(window));
        self.post.expect("no post in this test")
    }

    fn pause(&self, ms: u64) {
        self.calls.borrow_mut().push(Call::Pause(ms));
    }
}

fn posts(calls: &[Call]) -> usize {
    calls.iter().filter(|c| matches!(c, Call::Post(_))).count()
}

#[test]
fn roles_follow_the_build_and_a_dry_run_has_none() {
    assert_eq!(Role::of(&Flavor::Github, false), Role::Github);
    assert_eq!(Role::of(&store(), false), Role::Store);
    // A dry run never asks a tray to quit, never yields and never offers a removal.
    assert_eq!(Role::of(&Flavor::Github, true), Role::None);
    assert_eq!(Role::of(&store(), true), Role::None);
}

/// Row 1: a GitHub tray runs. Its window's process has no package, so it is asked to quit, and its mutex is waited for.
#[test]
fn a_running_github_tray_is_asked_to_quit_and_its_mutex_taken() {
    let os = FakeQuit::new(vec![Ok(Some(GITHUB_TRAY))], vec![Ok(Some(7))])
        .family(Ok(None))
        .post(Ok(true));
    let log = MemoryLog::default();

    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Go(7)));
    assert_eq!(
        os.calls(),
        [
            Call::Find,
            Call::Family(4242),
            Call::Post(GITHUB_TRAY),
            Call::Take(QUIT_WAIT_MS)
        ]
    );
    assert_eq!(QUIT_WAIT_MS, 20_000);
    assert!(said(
        &log,
        "a GitHub tray runs (pid 4242): asked it to quit"
    ));
    assert!(said(&log, "the GitHub tray quit; this tray starts"));
}

/// Row 2: a Store tray runs. It has the Store identity, so it is never asked to quit and this tray exits 0.
#[test]
fn a_running_store_tray_stays_and_this_one_exits() {
    let os = FakeQuit::new(vec![Ok(Some(GITHUB_TRAY))], vec![Ok(None)])
        .family(Ok(Some(STORE_FAMILY.to_owned())));
    let log = MemoryLog::default();

    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Stay));
    assert_eq!(os.calls(), [Call::Find, Call::Family(4242)]);
    assert_eq!(
        lines(&log),
        [(
            Level::Info,
            format!("another Store tray runs (pid 4242, package {STORE_FAMILY}); this one exits")
        )]
    );
}

/// Row 3: a window or a process that does not read is no proof of a GitHub tray: nothing is posted, this tray exits.
#[test]
fn an_unreadable_window_or_process_posts_nothing_and_exits() {
    let unread = WinError {
        call: "FindWindowW",
        code: 5,
    };
    let os = FakeQuit::new(vec![Err(unread)], vec![Ok(None)]);
    let log = MemoryLog::default();
    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Stay));
    assert_eq!(os.calls(), [Call::Find]);
    assert!(said(
        &log,
        "its window does not read: FindWindowW failed with 5"
    ));

    let os = FakeQuit::new(vec![Ok(Some(GITHUB_TRAY))], vec![Ok(None)]).family(Err(FAILED));
    let log = MemoryLog::default();
    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Stay));
    assert_eq!(os.calls(), [Call::Find, Call::Family(4242)]);
    assert!(said(&log, "OpenProcess failed with 5; this tray exits"));
}

/// Row 4: the GitHub tray does not quit within 20 s. This tray exits 0 without the mutex, so never two trays run, and
/// it waits once only.
#[test]
fn a_github_tray_that_does_not_quit_in_20_s_leaves_this_one_out() {
    let os = FakeQuit::new(vec![Ok(Some(GITHUB_TRAY))], vec![Ok(None)])
        .family(Ok(None))
        .post(Ok(true));
    let log = MemoryLog::default();

    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Stay));
    let calls = os.calls();
    assert_eq!(calls.last(), Some(&Call::Take(20_000)));
    assert_eq!(
        calls.iter().filter(|c| matches!(c, Call::Take(_))).count(),
        1
    );
    assert!(
        lines(&log).contains(&(
            Level::Warn,
            "the GitHub tray did not quit within 20 s; this tray exits, so only one tray runs"
                .to_owned()
        ))
    );
}

#[test]
fn a_failed_post_leaves_this_tray_out_and_a_gone_window_still_waits() {
    let denied = WinError {
        call: "PostMessageW",
        code: 5,
    };
    let os = FakeQuit::new(vec![Ok(Some(GITHUB_TRAY))], vec![Ok(Some(1))])
        .family(Ok(None))
        .post(Err(denied));
    let log = MemoryLog::default();
    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Stay));
    assert!(!os.calls().contains(&Call::Take(QUIT_WAIT_MS)));

    // The window went between the find and the post: that tray is quitting, so its mutex is waited for all the same.
    let os = FakeQuit::new(vec![Ok(Some(GITHUB_TRAY))], vec![Ok(Some(1))])
        .family(Ok(None))
        .post(Ok(false));
    let log = MemoryLog::default();
    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Go(1)));
    assert_eq!(os.calls().last(), Some(&Call::Take(QUIT_WAIT_MS)));
}

/// At sign-in both builds start together: the GitHub tray may hold the mutex before it has a window. The Store tray
/// looks again until the window comes.
#[test]
fn a_tray_still_starting_is_waited_for_until_its_window_comes() {
    let os = FakeQuit::new(
        vec![Ok(None), Ok(None), Ok(Some(GITHUB_TRAY))],
        vec![Ok(None), Ok(None), Ok(Some(3))],
    )
    .family(Ok(None))
    .post(Ok(true));
    let log = MemoryLog::default();

    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Go(3)));
    assert_eq!(
        os.calls(),
        [
            Call::Find,
            Call::Take(0),
            Call::Pause(WINDOW_POLL_MS),
            Call::Find,
            Call::Take(0),
            Call::Pause(WINDOW_POLL_MS),
            Call::Find,
            Call::Family(4242),
            Call::Post(GITHUB_TRAY),
            Call::Take(QUIT_WAIT_MS),
        ]
    );
}

/// A GitHub tray that yields to this build lets the mutex go before it ever has a window: this tray takes it.
#[test]
fn a_mutex_that_comes_free_while_looking_is_taken_without_a_post() {
    let os = FakeQuit::new(vec![Ok(None)], vec![Ok(None), Ok(Some(9))]);
    let log = MemoryLog::default();

    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Go(9)));
    assert_eq!(posts(&os.calls()), 0);
    assert!(said(&log, "the tray that held the tray mutex ended"));
}

#[test]
fn a_holder_with_no_window_in_10_s_leaves_this_tray_out() {
    let os = FakeQuit::new(vec![Ok(None)], vec![Ok(None)]);
    let log = MemoryLog::default();

    assert_eq!(take_from_github_tray(&os, &log), Ok(Handed::Stay));
    let calls = os.calls();
    let pauses: u64 = calls
        .iter()
        .map(|c| match c {
            Call::Pause(ms) => *ms,
            _ => 0,
        })
        .sum();
    assert_eq!(pauses, WINDOW_WAIT_MS);
    assert_eq!(posts(&calls), 0);
    assert!(said(&log, "has no window after 10 s; this tray exits"));
}

#[test]
fn a_failing_mutex_is_an_error() {
    let broken = WinError {
        call: "CreateMutexW",
        code: 5,
    };
    let os = FakeQuit::new(vec![Ok(None)], vec![Err(broken)]);
    assert_eq!(
        take_from_github_tray(&os, &MemoryLog::default()),
        Err(broken)
    );
}

/// Rows 5 and 6: the uninstall key with a command means the GitHub build is installed; none, an empty one or a failed
/// read means not.
#[test]
fn the_uninstall_key_says_whether_the_github_build_is_installed() {
    let log = MemoryLog::default();
    assert!(github_installed(Ok(Some(COMMAND.to_owned())), &log));
    assert!(!github_installed(Ok(None), &log));
    assert!(!github_installed(Ok(Some("  ".to_owned())), &log));
    assert!(!github_installed(
        Err(WinError {
            call: "RegGetValueW",
            code: 5
        }),
        &log
    ));
    let got = lines(&log);
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(got[3].0, Level::Warn);
    assert!(got[3].1.contains("counted as not installed"), "{got:?}");
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Launched {
    Start(PathBuf, String),
    Open(String),
}

/// Records each start and open; answers from the two results.
struct FakeLaunch {
    start: Result<Started, WinError>,
    open: Result<(), WinError>,
    done: RefCell<Vec<Launched>>,
}

impl FakeLaunch {
    fn new(start: Result<Started, WinError>) -> Self {
        Self {
            start,
            open: Ok(()),
            done: RefCell::default(),
        }
    }

    fn done(&self) -> Vec<Launched> {
        self.done.borrow().clone()
    }
}

impl Launch for FakeLaunch {
    fn start_outside(&self, exe: &Path, args: &OsStr) -> Result<Started, WinError> {
        self.done.borrow_mut().push(Launched::Start(
            exe.to_path_buf(),
            args.to_string_lossy().into_owned(),
        ));
        self.start
    }

    fn open(&self, target: &OsStr) -> Result<(), WinError> {
        self.done
            .borrow_mut()
            .push(Launched::Open(target.to_string_lossy().into_owned()));
        self.open
    }
}

/// The click runs the key's command, silent, outside the package, and opens nothing else.
#[test]
fn the_click_starts_the_uninstaller_from_the_key() {
    let launch = FakeLaunch::new(Ok(Started::ByExplorer));
    let log = MemoryLog::default();

    let removal = remove_github(Ok(Some(COMMAND.to_owned())), &launch, &log);

    assert_eq!(removal, Removal::Started(Started::ByExplorer));
    assert_eq!(
        launch.done(),
        [Launched::Start(
            PathBuf::from(UPDATE_EXE),
            "--uninstall --silent".to_owned()
        )]
    );
    assert_eq!(
        lines(&log),
        [(
            Level::Info,
            "notice click: the GitHub build's uninstaller started through Explorer".to_owned()
        )]
    );
    assert!(!said(&log, "Users"), "the log never names the path");

    // Started by this tray when Explorer could not: a warning that names why.
    let explorer = WinError {
        call: "CoCreateInstance",
        code: 0x8000_4005,
    };
    let launch = FakeLaunch::new(Ok(Started::Plain {
        pid: 31,
        explorer: Some(explorer),
    }));
    let log = MemoryLog::default();
    remove_github(Ok(Some(COMMAND.to_owned())), &launch, &log);
    assert_eq!(lines(&log)[0].0, Level::Warn);
    assert!(said(&log, "so this tray started it, pid 31"));
}

/// When the uninstaller cannot start, Installed apps opens, so the user can still remove the GitHub build.
#[test]
fn a_click_that_cannot_start_the_uninstaller_opens_installed_apps() {
    let missing = WinError {
        call: "GetFileAttributesW",
        code: 2,
    };
    let launch = FakeLaunch::new(Err(missing));
    let log = MemoryLog::default();
    assert_eq!(
        remove_github(Ok(Some(COMMAND.to_owned())), &launch, &log),
        Removal::Settings { opened: true }
    );
    assert_eq!(
        launch.done()[1],
        Launched::Open("ms-settings:appsfeatures".to_owned())
    );
    assert!(said(&log, "GetFileAttributesW failed with 2"));

    // A key that does not read, or a command that does not parse, starts nothing.
    for (command, why) in [
        (
            Err(WinError {
                call: "RegGetValueW",
                code: 5,
            }),
            "its uninstall key does not read",
        ),
        (
            Ok(Some(
                r#""C:\no closing quote\Update.exe --uninstall"#.to_owned(),
            )),
            "does not parse",
        ),
    ] {
        let launch = FakeLaunch::new(Ok(Started::ByExplorer));
        let log = MemoryLog::default();
        assert_eq!(
            remove_github(command, &launch, &log),
            Removal::Settings { opened: true }
        );
        assert_eq!(
            launch.done(),
            [Launched::Open(INSTALLED_APPS.to_owned())],
            "{why}"
        );
        assert!(said(&log, why), "{why}");
    }

    // Installed apps that does not open either is logged.
    let launch = FakeLaunch {
        open: Err(WinError {
            call: "ShellExecuteExW",
            code: 1155,
        }),
        ..FakeLaunch::new(Err(missing))
    };
    let log = MemoryLog::default();
    assert_eq!(
        remove_github(Ok(Some(COMMAND.to_owned())), &launch, &log),
        Removal::Settings { opened: false }
    );
    assert!(said(&log, "Installed apps did not open"));
}

#[test]
fn a_key_with_no_command_at_click_time_starts_nothing() {
    for command in [None, Some(String::new())] {
        let launch = FakeLaunch::new(Ok(Started::ByExplorer));
        let log = MemoryLog::default();
        assert_eq!(remove_github(Ok(command), &launch, &log), Removal::Gone);
        assert!(launch.done().is_empty());
    }
}

#[test]
fn uninstall_commands_split_as_command_lines_do() {
    let split = |c: &str| split_command(c).map(|(exe, args)| (exe.display().to_string(), args));
    assert_eq!(
        split(COMMAND),
        Some((UPDATE_EXE.to_owned(), "--uninstall".to_owned()))
    );
    assert_eq!(
        split(r"C:\Wakeshot\Update.exe --uninstall"),
        Some((
            r"C:\Wakeshot\Update.exe".to_owned(),
            "--uninstall".to_owned()
        ))
    );
    assert_eq!(
        split("  \"C:\\a b\\Update.exe\"\t--uninstall  --x "),
        Some((
            r"C:\a b\Update.exe".to_owned(),
            "--uninstall  --x".to_owned()
        ))
    );
    assert_eq!(
        split(r"C:\Wakeshot\Update.exe"),
        Some((r"C:\Wakeshot\Update.exe".to_owned(), String::new()))
    );
    for bad in [
        "",
        "   ",
        "\"\" --uninstall",
        "\"C:\\open\\Update.exe --uninstall",
    ] {
        assert_eq!(split(bad), None, "{bad:?}");
    }

    assert_eq!(with_silent("--uninstall"), "--uninstall --silent");
    assert_eq!(with_silent("--uninstall --silent"), "--uninstall --silent");
    assert_eq!(with_silent("-s --uninstall"), "-s --uninstall");
    assert_eq!(with_silent(""), "--silent");
}

/// Row 7: the Store tray's first run copies Automatic from a GitHub config of version 1, and nothing else.
#[test]
fn the_first_run_copies_automatic_from_a_version_1_github_config() {
    let log = MemoryLog::default();
    let off = b"\xEF\xBB\xBF{ \"version\": 1, \"automatic\": false, \"later\": 3 }".to_vec();
    assert_eq!(first_run_config(Ok(Some(off)), &log), Config::new(false));
    let on = br#"{ "version": 1, "automatic": true }"#.to_vec();
    assert_eq!(first_run_config(Ok(Some(on)), &log), Config::new(true));
    assert_eq!(
        lines(&log),
        [
            (
                Level::Info,
                "first run: Automatic off copied from the GitHub build's config.json".to_owned()
            ),
            (
                Level::Info,
                "first run: Automatic on copied from the GitHub build's config.json".to_owned()
            ),
        ]
    );
}

/// Newer, bad and missing GitHub configs, and one that does not read: the default (Automatic on), with a line each.
#[test]
fn the_first_run_takes_the_default_for_a_newer_bad_or_missing_github_config() {
    let newer = br#"{ "version": 2, "automatic": false }"#.to_vec();
    let bad = br#"{ "version": 1, "automatic": "no" }"#.to_vec();
    let unread = WinError {
        call: "CreateFileW",
        code: 32,
    };
    for (read, line) in [
        (Ok(Some(newer)), "version 2, newer than this version's 1"),
        (Ok(Some(bad)), "is not a version 1 config"),
        (Ok(None), "the GitHub build has no config.json"),
        (Err(unread), "CreateFileW failed with 32"),
    ] {
        let log = MemoryLog::default();
        assert_eq!(first_run_config(read, &log), Config::default(), "{line}");
        let got = lines(&log);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].1.contains(line), "{got:?}");
        assert!(got[0].1.ends_with("Automatic starts on"), "{got:?}");
    }
}

/// Rows 8 to 10: a GitHub tray yields when the Store package is there; not when it is not, nor when the query fails.
#[test]
fn a_github_tray_yields_only_when_the_store_query_says_installed() {
    let log = MemoryLog::default();
    assert!(store_installed(Ok(true), &log));
    assert!(said(&log, "this tray hands over to it and exits"));

    let log = MemoryLog::default();
    assert!(!store_installed(Ok(false), &log));
    assert!(lines(&log).is_empty());

    let log = MemoryLog::default();
    let failed = WinError {
        call: "GetPackagesByPackageFamily",
        code: 87,
    };
    assert!(!store_installed(Err(failed), &log));
    assert_eq!(
        lines(&log),
        [(
            Level::Warn,
            "the Store package query failed: GetPackagesByPackageFamily failed with 87; counted as not installed, \
             so this tray goes on"
                .to_owned()
        )]
    );
}

/// Drops record their moment, so the test sees the lock go before the open.
struct Lock(Rc<RefCell<Vec<&'static str>>>);

impl Drop for Lock {
    fn drop(&mut self) {
        self.0.borrow_mut().push("lock released");
    }
}

struct OrderedLaunch(Rc<RefCell<Vec<&'static str>>>, FakeLaunch);

impl Launch for OrderedLaunch {
    fn start_outside(&self, exe: &Path, args: &OsStr) -> Result<Started, WinError> {
        self.0.borrow_mut().push("store app opened");
        self.1.start_outside(exe, args)
    }

    fn open(&self, target: &OsStr) -> Result<(), WinError> {
        self.1.open(target)
    }
}

/// The yield lets the tray mutex go first, so the Store tray Explorer starts can take it, then opens the Store app.
#[test]
fn the_yield_lets_the_mutex_go_then_opens_the_store_app_through_explorer() {
    let order = Rc::new(RefCell::new(Vec::new()));
    let launch = OrderedLaunch(
        Rc::clone(&order),
        FakeLaunch::new(Ok(Started::Plain {
            pid: 12,
            explorer: None,
        })),
    );
    let log = MemoryLog::default();
    let explorer = PathBuf::from(r"C:\Windows\explorer.exe");

    hand_over_to_store(Lock(Rc::clone(&order)), Ok(explorer.clone()), &launch, &log);

    assert_eq!(*order.borrow(), ["lock released", "store app opened"]);
    assert_eq!(
        launch.1.done(),
        [Launched::Start(
            explorer,
            r"shell:AppsFolder\Haik.Wakeshot_ys8fx5e73rvh0!App".to_owned()
        )]
    );
    assert!(said(
        &log,
        "Explorer opens Wakeshot from the Microsoft Store"
    ));

    // No Explorer path: nothing starts, the lock still goes, and the log says how to open it.
    let order = Rc::new(RefCell::new(Vec::new()));
    let launch = OrderedLaunch(Rc::clone(&order), FakeLaunch::new(Ok(Started::ByExplorer)));
    let log = MemoryLog::default();
    let no_dir = WinError {
        call: "GetSystemWindowsDirectoryW",
        code: 8,
    };
    hand_over_to_store(Lock(Rc::clone(&order)), Err(no_dir), &launch, &log);
    assert_eq!(*order.borrow(), ["lock released"]);
    assert!(said(
        &log,
        "did not open: GetSystemWindowsDirectoryW failed with 8; open it from Start"
    ));
}

#[test]
fn explorer_is_in_the_windows_folder() {
    let exe = explorer_exe().unwrap();
    assert!(exe.ends_with("explorer.exe"), "{}", exe.display());
    assert!(exe.is_absolute() && exe.is_file(), "{}", exe.display());
}

fn set_value(key: &str, name: &str, kind: u32, data: &[u8]) {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // SAFETY: the names are live, NUL-terminated strings; the data and its length come from one slice.
    let set = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            kind,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
    };
    assert_eq!(set, ERROR_SUCCESS);
}

fn reg_sz(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// The read the Store tray makes of the uninstall key, on a scratch key: never the real one.
#[test]
fn a_user_text_value_reads_back_and_missing_is_none() {
    let scratch =
        ScratchKey::new("handover::tests::a_user_text_value_reads_back_and_missing_is_none");
    let key = format!(r"{}\Uninstall\HaikAsatryan.Wakeshot", scratch.path());
    assert_eq!(read_user_text(&key, UNINSTALL_VALUE), Ok(None), "no key");

    set_value(&key, "DisplayName", REG_SZ.0, &reg_sz("Wakeshot"));
    assert_eq!(read_user_text(&key, UNINSTALL_VALUE), Ok(None), "no value");

    set_value(&key, UNINSTALL_VALUE, REG_SZ.0, &reg_sz(COMMAND));
    assert_eq!(
        read_user_text(&key, UNINSTALL_VALUE),
        Ok(Some(COMMAND.to_owned()))
    );
    // Longer than any first guess at a buffer.
    let long = format!("\"{}\\Update.exe\" --uninstall", "x".repeat(600));
    set_value(&key, UNINSTALL_VALUE, REG_SZ.0, &reg_sz(&long));
    assert_eq!(read_user_text(&key, UNINSTALL_VALUE), Ok(Some(long)));

    // A value of another type is an error, never a command: 1630, `ERROR_UNSUPPORTED_TYPE`.
    set_value(&key, UNINSTALL_VALUE, REG_DWORD.0, &1u32.to_le_bytes());
    assert_eq!(
        read_user_text(&key, UNINSTALL_VALUE),
        Err(WinError {
            call: "RegGetValueW",
            code: 1630
        })
    );
    assert_ne!(key, GITHUB_UNINSTALL_KEY);
}
