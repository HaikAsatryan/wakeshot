# Architecture

How Wakeshot v1 is built, and why. Decisions: `product.md`. Facts: `research.md`, cited by section name.
"Not tested" marks a point that no test on the test laptop backs yet; where a check of the manual checklist
(section 9) covers it, its number is named.

## 1. Shape

```
inputs                          core                              outputs
agent files (Claude, ...)  ┐                                     ┌ power requests
hold files (CLI, scripts)  │                                     │ power settings (lid action, battery sleep)
menu and CLI choices       ├─► Event ─► Core::handle ─► Command ─┤ lock, hibernate
lid, AC, battery, plan,    │           (pure; fake clock         │ tray icon, tooltip, menu
suspend, resume, session   ┘            in tests)                └ notices, sounds, files, log
```

- The core takes `(Now, Event)` and returns `Vec<Command>`. It has no OS code, no I/O, no clock reads and no
  `unsafe` (`#![forbid(unsafe_code)]`), so it builds and tests on any OS.
- Adapters in `wakeshot-windows` turn OS signals into events and run commands. Each command's result comes back as
  an event, so the core picks every fallback.

## 2. Crates and modules

One Cargo workspace, edition 2024.

| Crate | Kind | Holds | Depends on |
|---|---|---|---|
| `wakeshot-core` | lib | events, state, policies, holds, settings ownership, file formats, source parsers, view models | `serde`, `serde_json` |
| `wakeshot-windows` | lib | every Windows call: power requests and settings, OS events, processes, folder watch, files and registry, tray, notices, sounds | `wakeshot-core`, `windows`, `serde_json` (the IO thread reads and writes the files) |
| `wakeshot-tray` | bin `wakeshot-tray.exe`, GUI subsystem | the mode dispatch (`main`, `mode`), guard mode (`guard`), restore mode (`restore`), the Velopack wiring (`velo`, the only file that names `velopack`, built only in the `github` flavor), the restart registration (`restart`, built only in the `store` flavor), and the tray-mode call into `wakeshot_windows::app::tray_mode::run`; no wiring logic | both libs, `windows`; `velopack` only with the `github` feature |
| `wakeshot-cli` | bin `wakeshot.exe`, console | the `wakeshot` command: the dispatch (`main`, `command`), argument parsing (`args`), one file per command (`run`, `keep_awake`, `automatic`, `status`, `restore`, `open_log`, `diagnostics`, and `hook`, which agents' hooks run and the help does not show) | both libs, `windows` |

The bins call Windows only through `wakeshot-windows`. Both libs have a `test-support` feature with the fakes; only
dev-dependencies turn it on, and the Windows lib's feature turns on the core's. Both exes take their resources
(manifest, app icon `assets/wakeshot.ico`, version) from `crates/build-resources.rs`, pulled into each `build.rs` with
`include!`.

Two exes because a console exe flashes a window at login and a GUI exe cannot print. Two bin crates, not one package
with two bins, because their dependencies differ: only the tray takes `velopack`, and the bins of one package share
every dependency. Resources are not the reason: `embed-resource`'s `compile_for` can embed a different `.rc` file in
each bin of one package (docs.rs). Change it to one package if the two dependency
lists end up the same. macOS and Linux later add an adapter crate next to `wakeshot-windows`; the core does not change.

Two builds, from one codebase: the GitHub build (Velopack Setup, from GitHub Releases and winget) and the Microsoft
Store build (an MSIX bundle the Store installs and updates). What differs is set in three ways:

| Part | How it is chosen |
|---|---|
| Velopack (the updater, its hooks, the explicit app id); the restart registration | at build time: the tray's cargo feature `github` (the default) links `velopack` and builds `velo.rs`; `store` (`--no-default-features --features store`) links no updater and builds `restart.rs` instead. `main.rs` stops a build with both features or with neither (`compile_error!`), so never `--all-features` |
| Data and journal folders, Run and RunOnce values, the tray icon's GUID, the handover role, starts outside the package | at run time, by the package identity the process has: `package::Flavor::detect()` (`GetCurrentPackageFamilyName`; 15700, `APPMODEL_ERROR_NO_PACKAGE`, is the GitHub flavor; any package identity is the Store flavor, so a sideloaded test package acts the same) |
| The guard's folders, its RunOnce clean-up and its give-up | at run time, by the build the tray names on the guard's command line (`recovery::GuardBuild`), never by the guard's own identity (section 5, "Guard") |

The feature keeps the updater out of the Store exe, so a Store reviewer finds none, and that exe is smaller (x64
release: 1,643,520 bytes against 3,224,576; research "The tray's Store flavor: features, tree, size and restart
errors"). The libs have no flavor feature: a lib feature would unify into both bins of a workspace build, so
`wakeshot-windows` follows the identity and its tests pass a `Flavor` value. A Store-feature exe run from `target\` has
no identity and behaves like a GitHub build without updates. The CLI has no feature: it never links Velopack, and its
Store behavior follows the identity too. Change it when a third flavor comes or a path must differ at build time.

### Modules

`wakeshot-core`:

| Module | Main types |
|---|---|
| `time` | `Now { wall_ms: i64, mono_ms: u64 }`, `Deadline { Wall(i64), Mono(u64) }`, trait `Clock { fn now(&self) -> Now }`; `testing::FakeClock` |
| `process` | `ProcessRef { pid, start: FileTime }`, `Alive { Yes, Gone, Unknown }`, `Lookup { Running(FileTime), NotRunning, Unknown }` (a pid-only hold file), `FileTime` (FILETIME; a decimal string in files). In the core because `HoldFacts.alive`, `Liveness::Process` and `Started.tray` need them without the `windows` crate |
| `event`, `command` | `Event`, `Command`, `Outcome` and their field types (section 3); a compile-time check that both are `Send` |
| `core` | `Core::new(Config)`, `Core::handle(&mut self, Now, Event) -> Vec<Command>`, `Core::next_deadline(&self) -> Option<Deadline>`; `state` (private) |
| `holds` | `HoldId`, `HoldKind { Agent, Run, Script, KeepAwake }`, `HoldFacts`; `holds::file`: hold file parsing, `parse_expires`, `format_expires` |
| `sources` | trait `AgentSource`, `WantedFile`, `Feed`, `Fed`, `SessionFacts`, `Activity`, `Liveness`, `FormatHealth`; `claude::{status, transcript}`, `codex`, `copilot`, `opencode`, `vscode`, `cursor`, `antigravity`, `hooked` (what the two hooked sources and the `hook` command share), `cron` (Claude's cron syntax, local time) |
| `policy` | pure rules: `requests`, `lid`, `lock`, `floor` (battery floor), `ending` (the countdown to sleep), `sessions` (agent sessions to holds), `hold_files` (hold files to holds) |
| `ownership` | traits `PlanIo` (plan calls) and `SafetyNet` (journal file, RunOnce, guard), `JournalRead`; `apply`, `restore`, `check`: the one apply, restore routine and ownership check every process runs (section 5), generic over the two traits; `journal`: `JournalFile` split into known entries and the rest, and merged back; `fake::FakePlans` (test-support): stored and in-force values, a call log, a script of failures, stops and changes by call index |
| `settings` | `Guid(u128)` (text lowercase `8-4-4-4-12`; the bit order of `windows::core::GUID::from_u128`), `SettingKey { LidAc, LidDc, SleepDc, SleepAc, VideoIdleAc, VideoIdleDc }` (`HOLD` the first three, `SHORT` the sleep route's four), `OwnedKey { plan, key }`, `PlanValues`, `Journal`, `JournalOwner`, `JournalEntry` |
| `files` | `Config`, `StateFile`, `JournalFile`, `JournalFileEntry`, `JournalKey { Known(SettingKey), Other(String) }`, `HoldFile`, `RestoreRequest`, `VersionProbe`: serde structs, each with `version`; `read::<T>(bytes) -> Read<T> { Value(T), Newer(u32), Bad }`, the version rule (section 6) for every file but the journal |
| `view` | `TrayView { icon: IconState, tooltip, menu: MenuModel }`, `MenuModel`, `MenuItem { Label { text, icon: Option<IconState> }, Separator, Action { text, command, checked, enabled }, Submenu { text, items } }`, `KeepAwake { Off, Minutes(u32), UntilOff }`, `MenuCommand { Automatic(bool), KeepAwake(KeepAwake), KeepScreenOn(bool), Restore, OpenLog, Quit }`, `Notice`, `Cue` |
| `present` | `TrayView`, `MenuModel` and `StateFile` from the core's state; every word from `text` |
| `text` | every user-facing string: menu, status line, tooltip pieces, notices (`NoticeText`, `NoticeClick`); called by `present` |
| `sim`, `testing` | the `Sim` harness; `FakeClock`, `FakeSource` (test-support) |

`wakeshot-windows`:

| Module | Main types, and what they wrap |
|---|---|
| `error` | `WinError { call, code }`, `From<WinError> for Failure` |
| `clock` | `now() -> Now` (`GetSystemTimePreciseAsFileTime`, `QueryUnbiasedInterruptTime`), `SystemClock` (implements `Clock`), `input_idle_ms()` (`GetLastInputInfo`) |
| `power::requests` | `PowerRequests`: `PowerCreateRequest`, `PowerSetRequest`, `PowerClearRequest`, `retake()`; real and dry run |
| `power::plan` | `Win32Power` and `DryRunPower`, the Windows forms of the core's `PlanIo`; `PlanSetting { LidAc, LidDc, SleepAc, SleepDc, SaverThresholdDc, VideoIdleAc, VideoIdleDc }` (reads need the saver threshold for `PlanValues`; writes stay limited to `SettingKey`) |
| `power::journal` | `FileNet`, the Windows `SafetyNet` (journal file, RunOnce, guard); `restore_locked`, `apply_locked`, `check_locked`: the core's routines under `Local\Wakeshot.Journal`, the only way any process calls them |
| `power::executor` | runs `ReadPlan` (`check_locked`, then `PlanIo::values`), `Apply` and `Restore` on the IO thread; the startup restore |
| `power::hibernate` | the hibernate thread: the last check, the going to sleep sound, the lid once more, `SetSuspendState`; the same check and sound with no hibernate for the sleep route (`run_sleep_check`) |
| `power::system` | lid, AC, battery, active plan, suspend and resume notifications |
| `io_queue` | `IoQueue`: the IO thread's commands in order; `push_front` and the end-of-session rule (section 4) |
| `session` | session notifications, `lock()`; real and dry run |
| `recovery` | guard mode, restore mode, the tray's guard control |
| `process` | trait `Liveness` (`check`, `start_of_pid`, `list`) with `SystemLiveness` and `FakeLiveness`; `liveness(ProcessRef) -> Alive` (types from the core), `ProcessHandle`, exit waits (`ExitWait`), the system process list with each process's parent, spawns outside the tray's tree (`spawn_outside_tree`); starts outside the package: `spawn_outside_package` (same console, desktop app policy 0x1 in the Store flavor) and `start_outside_package` (Explorer's `ShellExecute` in the Store flavor, a plain start otherwise); for the `hook` command `image_path`, `command_line_contains` (searched and dropped inside), `current_above_medium`, `harden_dll_search` |
| `package` | `Flavor { Github, Store { family, full_name } }` and `Flavor::detect()`, `STORE_FAMILY` (`Haik.Wakeshot_ys8fx5e73rvh0`), `local_state` and `family_local_state` (`%LocalAppData%\Packages\<family>\LocalState`), `family_registered` (`GetPackagesByPackageFamily`), `process_family` (another process's family), `register_restart` and `RESTARTED_ARG` |
| `handover` | the rules for both builds on one PC (section 4, "Two builds on one PC"): `Role`, `Start`, the quit request (`take_from_github_tray`), the GitHub yield (`github_yields`, `Yield`, `watch_store_start`), `github_installed`, `remove_github`, `first_run_config`, `github_tray_runs` for the Store CLI |
| `watch` | `dir` (folder notices), `read` (whole reads, tails, finds, names), `data` (holds, config, restore request), `agents` (sources and their liveness), `thread` |
| `lockowner`, `localtime`, `child`, `shell` | which process holds a file open (Restart Manager); `SystemZone` for cron times; `wakeshot run`'s child and Ctrl+C handler; open a file or `ms-settings:` URI with the default app |
| `store` | `DataDir` and `DataFile` (the data folder and the journal's folder, which the Store build keeps apart; section 6), `local_app_data`, `write_atomic` (temp files `CREATE_NEW`, `temp_target` and `temp_pid` read their shape), `read_whole`, `remove`, `Names` and `NamedMutex` (the three mutexes), `AutoStart` (Run and RunOnce values; off in the Store flavor, where it writes, reads and removes nothing) |
| `sink` | trait `EventSink`, how off-loop threads post events to the loop; `FakeEventSink`. The real sink is `app::window::WindowSink` |
| `tray` | `Anchor`, `IconIdentity`, trait `MenuView`; `icon` (`TrayIcon`, its own hidden window; `IconKind` and its fixed GUID per build), `menu` (`OwnerDrawnMenu`), `menu_paint`, `theme`, `art` (icon art as code) |
| `notify`, `sound`, `log` | trait `Notifier` with `BalloonNotifier`; trait `SoundPlayer` with the WASAPI player; trait `Log` with `LogWriter` and `MemoryLog`, `log_files` (every log file, oldest first) |
| `diagnostics` | `machine_facts` (the start header's facts), `Redact`, `write_bundle` and `desktop` for `wakeshot diagnostics` (section 8, "Log") |
| `install`, `hooks`, `update` | the CLI folder in the user Path (the Run value is `store::AutoStart`'s); what each Velopack hook does (`HookEnv`; `SIGNIN_ARG`, the Run value's `--signin`); update check, download and apply (`UpdateFeed`). The GitHub build only: without Velopack no hook runs and no update is checked |
| `app` | the tray mode's wiring: `window` (the loop's hidden top-level window, the pump, its one timer, `WindowSink`), `dispatch` (`Dispatcher`: the core in the loop, the runner for each command, the tick, end of session, quit), `io_thread` (the IO thread loop over `IoQueue`), `startup` (startup steps 3 to 7, `Started`, and the real forms of the quit request and the watch after a yield), `tray_mode` (the composition root) |
| `testing` | the fakes in one place (re-exports) and `FakeMenuView` (test-support) |

### Boundary traits

Only where an implementation is swapped:

```rust
// wakeshot-core::sources: one per agent. Bytes in, facts out; no I/O. The watch thread owns them as
// Box<dyn AgentSource + Send>. WantedFile: Folder { dir, accept: fn(&str) -> bool } (the name filter runs before any
// open) | Names { dir, depth, accept } (listed, never opened) | Tail(path) | FindTail { root, depth, name_suffix };
// FileId(PathBuf).
pub trait AgentSource {
    fn id(&self) -> SourceId;
    fn wanted(&self) -> Vec<WantedFile>;                  // folders and files the adapter must feed
    fn feed(&mut self, file: &FileId, data: Feed) -> Fed;  // Feed: Whole | Appended | Present | Gone;
                                                           // Fed: Taken | RetryOnce (read again 200 ms later, once)
    fn sessions(&self) -> Vec<SessionFacts>;
    fn notes(&self) -> Vec<Note> { Vec::new() }           // log only (section 8): Note { session, text, field }
}

// wakeshot-core::ownership::io. The steps of the apply, the restore routine and the ownership check, one call each,
// so the routine in the core owns their order. `wakeshot-windows` implements both, real and dry run.
pub trait PlanIo {                                    // `plans`: the whole list or an error
    fn active_plan(&mut self) -> Result<Guid, Failure>;
    fn plans(&mut self) -> Result<Vec<Guid>, Failure>;
    fn can_write(&mut self, key: SettingKey) -> Result<(), Failure>;
    fn read(&mut self, plan: Guid, key: SettingKey) -> Result<u32, Failure>;
    fn write(&mut self, plan: Guid, key: SettingKey, value: u32) -> Result<(), Failure>;  // stored only
    fn set_active(&mut self, plan: Guid) -> Result<(), Failure>;                          // now in force
    fn values(&mut self) -> Result<PlanValues, Failure>;  // for Event::Plan; the routines never call it
}
pub trait SafetyNet {
    fn load_journal(&mut self) -> JournalRead;        // Missing | Corrupt | Failed(Failure) | Read(JournalFile)
    fn save_journal(&mut self, journal: &JournalFile) -> Result<(), Failure>;  // atomic, write-through
    fn delete_journal(&mut self) -> Result<(), Failure>;
    fn set_aside_journal(&mut self) -> Result<(), Failure>;   // to journal.json.corrupt
    fn reset_facts(&mut self) -> ResetFacts;                  // what an earlier reset left; the other build's journal
    fn mark_seen(&mut self) -> Result<(), Failure>;           // .corrupt to .corrupt.seen, once its reset worked
    fn mark_left(&mut self, left: &ResetLeft) -> Result<(), Failure>;  // .corrupt kept, with what a reset left
    fn set_run_once(&mut self) -> Result<bool, Failure>;      // true: this call added it
    fn clear_run_once(&mut self) -> Result<(), Failure>;
    fn ensure_guard(&mut self) -> Result<bool, Failure>;      // true: this call started one
    fn stop_guard(&mut self) -> Result<(), Failure>;
}
// The routines: restore(plans, net, plan: Option<Guid>, expect_owner: Option<JournalOwner>) -> Restored;
// apply(plans, net, me: JournalOwner, plan, writes) -> Applied; check(plans, net) -> Checked.

// wakeshot-windows.
pub trait EventSink: Send + Sync { fn post(&self, event: Event) -> Result<(), WinError>; }  // to the loop window
pub trait MenuView { fn show(&mut self, menu: &MenuModel, anchor: Anchor); }  // choice returns as Event::Menu
pub trait Notifier: Send { fn show(&self, notice: &Notice) -> Result<(), WinError>; }  // becomes Outcome::Notified
pub trait SoundPlayer: Send + Sync {
    fn play(&self, cue: Cue);  // never blocks; the result comes back as Done(Sound) through the sink, for the log
    fn play_and_wait(&self, cue: Cue) -> Result<SoundEnd, WinError>;  // hibernate thread only; at most 3 s
}
pub trait Liveness: Send + Sync {
    fn check(&self, process: ProcessRef) -> Alive;
    fn start_of_pid(&self, pid: u32) -> Lookup;
    fn list(&self) -> Result<Vec<ProcessEntry>, WinError>;
}
pub trait Log: Send + Sync { fn line(&self, level: Level, area: &'static str, text: &str); }
```

`MenuView` is the seam for how the menu is drawn. The core builds `MenuModel`; the drawing does not change the core
or the loop. v1 draws owner-drawn items in the classic Win32 menu plus `DWMWCP_ROUND` on the menu window
(`research/tray-menu-look.md`, "Pick"). The menu follows the Windows mode (`SystemUsesLightTheme`), like the tray
icon. If a later version needs a XAML flyout, its thread and runtime stay inside the `MenuView` implementation.

`SoundPlayer` (research, "Lid-close sound"): Wakeshot's own short chimes, built into the exe,
played through WASAPI shared mode on a thread of their own. Device rule for every Wakeshot sound: the default render
device, unless its form factor is display audio (HDMI or DisplayPort, `DigitalAudioDisplayDevice`); then the active
endpoint with form factor Speakers, or the default if there is none. Headphones and headsets stay as they are. With no
default device: the first active Speakers endpoint, else the first active one (`sound/device.rs` `pick`). The three
chimes are made in code (`sound/chime.rs`); the sound scheme "No sounds" (`.None`) skips the sound, which ends as
`SoundEnd::Skipped` (research "Tray UX: chimes"). `PlaySound` with `SND_SYSTEM` is not used: it plays on the default
device, which in one test run was a screen with no speakers. A sound starts about 0.3 to 0.8 s after the call here
(stream start-up); nothing waits for it. Which moments get a sound: `product.md`.

### Ported from the test programs

Before the crates, throwaway test programs (not kept in the repo) checked each Windows call on the test laptop. Their
code was ported by reading and rewriting, with its tests; never copied whole.

| Tested code | Now in |
|---|---|
| Power settings: the setting GUIDs, read, write, set active, the access checks, the plan list | `power::plan`; the plan list ends only at 259 (`ERROR_NO_MORE_ITEMS`) and fails on any other code, where the test program's loop stopped as if the list ended (section 5, restore step 2) |
| The journal's entries per plan and their tests, without the plan copy parts | `ownership` (core) |
| The power request, its re-take, `SetSuspendState`, the hibernate check | `power::requests`, `power::system` |
| The power notifications and their callbacks | `power::system`; callbacks post to the loop |
| The shutdown privilege, input idle, unbiased time, the session lock state, the power status | `clock`, `session`, `power::system` |
| The chime, the device rule, the WASAPI play | `sound` |
| Process opens with exact rights, creation time, exit wait, the system process list | `process` |
| Claude Code's file names, the first JSON object, the transcript find, the tail reader, the session summary | `sources::claude` (core) and `watch` |
| The tray icon, the menu, the theme reads, `build.rs`, the manifest | `tray`, the tray's `build.rs` |

Not ported: the plan copy, heat, display count, wake timer and log code, and the `PlaySound` code (no v1 rule uses
them).

## 3. The core

### Events, state, commands

```rust
pub enum Event {
    Started { config: Config, journal: Option<Journal>, journal_unread: bool, owner: bool, on_console: bool,
              tray: ProcessRef, first_run: bool },
                                                // config wins over Core::new's; journal: known entries only, None
                                                // when there are none; journal_unread: journal.json did not read at
                                                // start, so the core retries it as Restore { why: Leftover } on
                                                // each tick, for two minutes, then ResetLost; owner: holds the
                                                // settings mutex; on_console:
                                                // this session is the one on the PC's own screen
                                                // (WTSGetActiveConsoleSessionId); tray: this tray's own process,
                                                // for state.json and the Keep awake hold; first_run: config.json
                                                // was missing (Notify(FirstRun) and WriteConfig)
    SettingsOwner,                              // the settings mutex was taken later (retried on each tick)
    Tick,                                       // safety tick and due deadlines
    Sources { source: SourceId, sessions: Vec<(SessionFacts, Alive)> },
                                                // full snapshot per source; each session paired with the
                                                // adapter's liveness answer, so the core can tell Gone from Unknown
    Holds(Vec<HoldFacts>),                      // parsed hold files, with liveness
    ConfigChanged(Config),
    Menu(MenuCommand),                          // Automatic, Keep awake, Restore (also from the CLI), Open log, Quit
    Lid { closed: bool },
    Power { ac: bool, battery_pct: Option<u8> },
    Plan(Result<PlanValues, Failure>),          // a failed read is a failure, never values
    ActivePlan(Guid),                           // the active plan changed (GUID_ACTIVE_POWERSCHEME); the core
                                                // sends ReadPlan when it differs from the last read, never more
    UserChanged(OwnedKey),                      // the IO thread saw a value we wrote change; it dropped the entry
    JournalCorrupt,                             // a corrupt journal was set aside (by this run, or before it and
                                                // not reset since); the journal is lost: the core sends
                                                // ResetLost { damaged: true }
    InputIdle { ms: u64 },                      // read on each tick
    Suspending, Resumed,
    Session(SessionChange),                     // Locked, Unlocked, Ending, EndCancelled, Ended,
                                                // ConsoleLeft, ConsoleBack (WTS_CONSOLE_DISCONNECT, _CONNECT)
    UpdateReady { version: String },            // an update is downloaded; once per version per run
    Updated { version: String },                // Velopack restarted the tray after this update; at most once, at
                                                // start, after Started; the core sends Notify(Updated)
    HooksAdded { agent: &'static str },         // the tray added its hook folder to this agent (section 12); the
                                                // core sends Notify(HooksAdded) for each
    OtherCopy,                                  // the Store build found the GitHub build installed; at most once,
                                                // at start, after Updated; the core sends Notify(OtherCopy) once
                                                // per run (section 4, "Two builds on one PC")
    Done(Outcome),                              // result of a command
}

pub enum Command {
    Requests { system: bool, display: bool },   // system means SYSTEM plus EXECUTION
    Retake,                                     // after resume; answers as Outcome::Requests
    ReadPlan,                                   // every 10 s while anything is owned, and at a tick once the
                                                // last read is 10 s old or more (at most one per 10 s)
    Apply { plan: Guid, writes: Vec<(SettingKey, u32)> },
                                                // writes: the three keys less the released ones, never less a key
                                                // already at its target; the apply restores this plan's entries
                                                // for other keys in the same run (section 5)
    Restore { plan: Option<Guid>, why: RestoreWhy }, // None: every entry; Some: that plan's entries only
                                                // why: WorkEnded, UserAsked, PlanSwitch, Floor, Quit, SessionEnd,
                                                // ConsoleLeft, Leftover (a journal left at start; run only when
                                                // its owner is Gone or this tray), ShortTimeouts (the sleep
                                                // route's 1-minute timeouts go back)
    ResetLost { damaged: bool },                // a lost journal ("A journal that cannot be read" below): on the
                                                // plan in use each key at a value Wakeshot writes (a hold's 0,
                                                // the sleep route's 1 minute) goes to the plan's Windows
                                                // default, the bad file goes aside, and is marked seen once
                                                // every call worked (ownership::reset)
    Lock,
    SleepCheck { reason: CountdownReason, floor_pct: u8, last_resume_mono_ms: Option<u64> },
                                                // the countdown is due: the hibernate thread's last check and the
                                                // going to sleep sound, no hibernate; then the core writes the
                                                // short timeouts ("The sleep route" below)
    Hibernate { reason: CountdownReason, floor_pct: u8, last_resume_mono_ms: Option<u64> },
                                                // the fallback: what the hibernate thread's last check needs
                                                // (section 5); that thread plays the going to sleep sound, never
                                                // the core
    Tray(TrayView), Notify(Notice), Play(Cue),
    WriteState(StateFile), WriteConfig(Config),
    WriteHold { id: HoldId, hold: HoldFile },    // Keep awake from the menu (holds\keep-awake.json)
    DeleteHold(HoldId),
    FinishRestoreRequest(StateFile),            // after Done(Restored { why: UserAsked }): write state.json, then
                                                // delete restore-request.json
    Log(String),                                // a line only the core can write (section 8); no answer
    OpenLog,
    ApplyUpdate,                                // only when no hold counts, no hold file other than Keep awake
                                                // names a live or Unknown process, nothing may be owned, no
                                                // countdown, work end or hibernate is on, and the session is not
                                                // ending; an expired Keep awake file does not wait: it names this
                                                // tray, which quits for the update
    Quit,
}

pub enum CountdownReason { WorkEnded, Floor }
pub enum HibernateSkip { LidOpen, LidUnknown, InputSeen, OnAc, AboveFloor }  // the why of HibernateEnd::Skipped
pub enum FileKind { State, Config, Hold(HoldId), RestoreRequest }
                                       // Written also answers WriteHold, DeleteHold and FinishRestoreRequest
pub enum SoundEnd { Played, Skipped }  // Skipped: the user's sound scheme is No sounds

pub struct PlanValues { pub active: Guid, pub lid_ac: u32, pub lid_dc: u32, pub sleep_ac: u32, pub sleep_dc: u32,
                        pub saver_threshold_dc: u32 }
pub struct OwnedKey { pub plan: Guid, pub key: SettingKey }
pub struct Failure { pub call: &'static str, pub code: u32 }  // what the Windows layer's WinError carries

pub struct HoldFacts {
    pub id: HoldId,                    // file name
    pub kind: HoldKind,                // Run, Script, KeepAwake
    pub alive: Alive,                  // Yes | Gone | Unknown (section 5, "Liveness")
    pub expires_wall_ms: Option<i64>,
    pub reason: Option<String>,        // cut to 60 characters
    pub screen: bool,                  // read only from keep-awake.json
}

pub enum Outcome {
    Requests(Result<(), Failure>),
    Applied { plan: Guid, written: Vec<SettingKey>, result: Result<(), ApplyError>, journal: Vec<JournalEntry> },
    Restored { plan: Option<Guid>, why: RestoreWhy, result: Result<(), Failure>, journal: Vec<JournalEntry> },
                                       // Err: journal kept, retried on the tick while still wanted (episode flow)
                                       // journal: the entries after the command; the core's mirror is this copy
    ResetLost { reset: Vec<SettingKey>, result: Result<(), Failure>, journal: Vec<JournalEntry> },
                                       // reset: the keys set to the default; journal: known entries when the
                                       // file read after all, and then nothing was reset
    Locked(Result<(), Failure>),
    SleepCheck(Result<(), HibernateSkip>),  // Ok: write the short timeouts; LidUnknown counts as Ok
    Hibernate(HibernateEnd),           // Skipped(HibernateSkip) | NotAllowed | Failed(Failure) | Resumed
    Sound(Result<SoundEnd, Failure>),  // logged only
    Notified(Result<(), Failure>),
    Written { file: FileKind, result: Result<(), Failure> },
    Update(Result<(), Failure>),       // Ok: the updater waits for this process to exit, so the core takes the
                                       // menu's Quit path (requests off, restore, Keep awake file deleted, Quit)
}
pub enum ApplyError {
    PlanChanged,                       // the active plan is not `plan`: at step 1 nothing written; at step 6 written
                                       // to a plan now inactive, journaled, left to the plan switch (section 5)
    SafetyNet(Failure),                // access check, read, RunOnce, guard or journal failed: nothing written
    Write(Failure),                    // a write, read-back or the call failed: the restore routine ran on
                                       // this plan's entries (section 5, Apply step 6)
}
```

`Notice` variants: `FirstRun`, `UserChanged(SettingKey)`, `RestoredByUser`, `StepBack { floor_pct }`, `RequestsOnly`
(settings blocked or a failed apply), `CannotHold`, `RestoreFailed`, `HibernateFailed`, `LockFailed`, `ClosedLidReport {
ran_ms, held_by }`, `UpdateWakeshot { agent }`, `JournalLost { reset, failed }` (a lost journal's reset set these keys
to Windows defaults, or a call of it failed), `IdleLocked` (Keep screen on locked the PC), `Updated { version }`
(Wakeshot updated itself), `HooksAdded { agent }` (Wakeshot added its hook folder to an agent, quiet; section 12),
`OtherCopy` (the Store build found the GitHub build installed and offers to remove it). `text::notice` words each one;
its `NoticeClick` says what a click on the balloon does: `Nothing`, `OpenTaskbarSettings` (`FirstRun`), `OpenLog`, or
`RemoveOtherCopy` (`OtherCopy`: the GitHub build's uninstaller, after a Yes; section 4, "Two builds on one PC"). A notice raised while the session is locked or another session has the PC's screen waits,
and the waiting ones go out in order once the session is unlocked and on the console again: a balloon shown to nobody is
lost. The same notice twice in one absence waits once. Sounds never wait.

State is one struct owned by the loop thread: `automatic`; holds by source; live `PlanValues`; `ac`, `battery_pct`,
`floor_pct`, `lid`; `episode: Option<Episode>` (from the first hold to the last: `released: Set<SettingKey>`, on every
plan, `lid_closed_since`, labels of what held); a mirror of the journal, a copy of the entries that `Done(Applied)` and
`Done(Restored)` carry, less the keys `UserChanged` names, with when it became unknown and whether a `ResetLost` is
out; `requests`; `stepped_back` (battery floor); `source_since_mono` (when the power source last changed, which the
source lock counts from) and `floor_since_mono` (the AC loss after AC that lasted 30 s, which the floor's grace counts
from); `on_console`;
`session_ending`; `ending: Option<Countdown>`; `short` (the sleep route's short timeouts in force, with the fallback's
deadline) and the short keys the user changed in this countdown; `last_resume_mono` and `last_unlock_mono`; notices
already shown; and the lid side's own
memory (`lock: LockWatch`): the lock watch (a closed-lid `Lock` until `Session(Locked)` confirms it), the lock step
back, the lock after a hibernate that did not happen, notices kept for the user's return, countdown rules waiting for
a plan read that tells the user's own lid action, and the journal mirror as the last settle pass saw it.

The lid, lock and countdown rules read the plan as in force now (`Core::in_force`), not the last plan read, which an
apply leaves up to 10 s behind: each mirror entry on the active plan sets its key to `written`, and an `Apply` with no
answer yet on the active plan counts as written for each key not already at its target. Both err toward a lock: an entry
the user changed in the last 10 s, or an apply in flight that fails, still counts as ours. A restore leaves the plan
copy behind the other way, showing what Wakeshot wrote until the next read (up to 30 s once nothing is owned): an entry
that left the mirror, whose key the copy still shows at `written`, puts its `original` back in the copy, and a later
read replaces it. Before the first plan read, a countdown rule that meets the lid closed while the `Started` journal
holds entries (a crashed tray's values) waits for that read and decides on it. A work-end or Floor countdown also waits
while the journal is unknown ("A journal that cannot be read", below): a Do nothing in force may be a crashed tray's,
and once a restore or the reset puts another value in, the copy shows the Do nothing until a later read, since no mirror
entry names the key. So a countdown that waited takes no Do nothing as final: it starts once a read shows the user's own
action for its power source (battery for Floor) as not Do nothing, and ends when the lid opens, a hold starts or, for
Floor, AC comes back. When the unknown window ends, known or lost, with the lid closed and nothing holding, the work-end
want starts waiting the same way; with a hold that holds nothing because of the battery floor, the Floor want does
(`Core::unknown_journal_ended`). A lid close inside the window, with the session unlocked, gets no lock then; that lock
waits until the lid opens or the session locks, not only until the window ends (`Core::settle_window_lock`). It comes,
with the chime (with the battery floor sound instead when a floor step back starts in the same pass, as for the lock
after an unplug), once the journal is known and Wakeshot keeps the closed laptop running (a hold holds: at the window's
end, when one starts later, or when a step back ends; or its own Do nothing is in force), and a read shows the user's
own lid action as not Do nothing on a power source that has lasted 30 s, so a dock's short AC drop does not lock a
docked user. With the user's own Do nothing, no lock, as at a lid close. It is watched like a lid-close lock, also when
the hold runs on requests only. A reset of the lost journal that fails locks such a laptop at once: the journal then
counts as known and empty, so a Do nothing the reset could not put back would read as the user's own, and nothing else
would ever lock it.

### Clocks

- `wall_ms` (UTC) for times a person reads as clock time: Keep awake end, Claude timer due times, the 1 hour waiting
  limit (from `statusUpdatedAt`), hold `expires`. After a manual sleep past such a time, the hold ends at resume.
- `mono_ms` (unbiased interrupt time) for how long the PC ran: the closed-lid report, and the run-time cap on the
  waiting limit (section 7). It skips suspended time and counts screen-off standby, where apps still run (research,
  "Clock").
- Input idle (`GetLastInputInfo`) counts suspended time (research, "Clock"). The core treats a resume as input:
  idle = min(reported idle, `mono_ms` since the last `Resumed`). The two count the same time there, because no
  suspend lies between the last resume and now. So a countdown never sleeps a PC the user just woke. The countdown
  also counts idle from the last `Unlocked`: a sign-in by face or fingerprint may give no input Windows counts, and the
  user who just signed in must not hear the going to sleep sound. Input after the short
  timeouts is a reading under the one before: reported idle only grows while nobody types, a sleep included, and
  readings come at least every 30 s, far below the 5 minutes the short timeouts start from.
- Safety tick every 30 s. It reads input idle, runs due deadlines, issues `ReadPlan` (any tick does, once the last
  read is 10 s old or more, so a burst of short deadlines sends no burst of reads), re-checks liveness that only the
  system process list can see, and retries the settings mutex when this tray does not own it. The loop keeps one
  timer set to the nearer of the next deadline and the next tick.

### Episode flow

Holding starts (first hold, not stepped back):

1. `Requests { system: true, display }`; `display` only for Keep screen on.
2. If this instance owns settings, its session is on the console and no policy blocks them: `Apply` to the active
   plan: lid AC, lid DC (Do nothing, 0) and sleep DC (Never, 0), less the keys the user released in this episode. The
   IO thread skips a key whose live value already is the target and has no journal entry (the user's own value), and
   takes over an entry left by a failed restore (section 5, Apply step 3). Written also on AC (section 5).

While holding:

- `ReadPlan` every 10 s while anything is owned. The IO thread decides ownership (section 5, "Ownership"): a value we
  wrote that changed is the user's; the IO thread drops its entry and posts `UserChanged`; the core marks the key
  released on every plan for the rest of the episode and shows a notice. A failed read releases nothing.
- Plan switch (a `Plan` with a new active id, handled first in that event): `Restore { plan: Some(old) }`, then
  `Apply` to the new plan.
-  Lid closes while the lid action in force is our Do nothing: `Lock` and `Play(LidClosedHolding)` at once, side by
  side; note `lid_closed_since`. Also with nothing holding, when a restore that failed or has not landed left our Do
  nothing in force (the countdown below starts too). While the journal is unknown ("A journal that cannot be read",
  below) there is no lock at a lid close (the lock that close did not get waits: "Events, state, commands" above) and no
  source lock: no entry names a key, and a Do nothing in force may be the user's own. The lock is watched: a lock that
  fails, or that no `Session(Locked)` follows within 5 s (`LockWorkStation` only starts it), is sent once more at the
  next tick; if that one goes the same way, step back as at the floor (requests off, restore, the work-end countdown)
  until the session locks or the lid opens, then hold again as at a hold start (section 8, "Lock fails"). The same for
  the source lock below. A lock that goes out while a floor step back lasts with the lid closed keeps its check after
  the step back's restore takes our Do nothing away, since the closed laptop runs on (`Core::floor_guards`). The lock
  does not wait for the sound. Tested: the Windows alias sound played in full with the lock 0.2 ms after its call, and
  our chime was heard both in a session already locked and with its stream running before the lock (research, "Lid-close
  sound", "Lid-close results"). Not tested: our chime with the lock landing during its stream start, which is the v1
  order (checklist 16). Change it when a test shows the lock cuts a sound. A user whose own lid action is Do nothing
  (docked use) gets no lock and no sound.
-  Power source changes while the lid is closed: if the lid action in force for the new source is our Do nothing, and
  either it was the user's own before (their AC action is Do nothing, ours is the DC one) or the change is AC to
  battery, then once the new source has lasted 30 s: `Lock` and `Play(LidClosedHolding)`. AC to battery covers a user
  who signed in on an external screen after the lid-close lock and then unplugs the dock: without it the laptop goes
  into a bag running and unlocked. The 30 s keep a dock's short AC drop (5.3 s and 6.3 s on the test laptop; research,
  "AC can drop for a few seconds while docked", "Short AC drops on the dock") from locking someone who types on an
  external screen; someone who unplugs only the charger while doing so is locked, the safe side (decision 18). What
  Windows itself would do with the user's values at that moment: not tested (checklist 8). An unplug under the battery
  floor makes this lock and the floor step back (below) due in the same settle pass: the source lock settles first, so
  its `Lock` goes out ahead of the step back's `Restore`, and without `Play(LidClosedHolding)`, since the step back's
  `Play(BatteryFloor)` and notice go with it and the chime says the laptop keeps running. Change it when both sounds are
  wanted. Under a charger that flaps the step back can come first, since its grace counts from an earlier loss: a source
  lock still waiting then stays through the step back's restore while the step back lasts with the lid closed and the
  user's own action for the source is not Do nothing, and locks with the chime once the source has lasted 30 s.
- Another user's session takes the PC's own screen and keyboard (fast user switching, `Session(ConsoleLeft)`):
  `Restore { plan: None }` and hold the system request only, also with Keep screen on; `ConsoleBack`: the screen
  request again if asked for, and `Apply` as at a hold start. Plans are machine-wide, so our Do nothing would keep the
  laptop running when the other user closes the lid, this tray can lock only its own session, and the other user's
  tray reads Do nothing as their own value (no lock, no chime). The screen request goes too, so the other user's
  screen still turns off and Windows locks their session (whether Windows honors a screen request from a session not
  on the console: not verified). Remote Desktop into this session most likely counts as leaving too (Microsoft's text
  names "the console terminal or RemoteFX session"; not tested), so a user working over Remote Desktop gets requests
  only. A restore that fails here warns in this session, not the user at the screen; it is retried at the ticks (below).
  Session notices: not tested (checklist 11).
- On battery under the floor (energy saver threshold DC; 20 when it is 0 "Never" or 100 "On battery"), once the PC has
  been on battery for 30 s since the AC loss the core heard after AC that lasted 30 s (`policy::floor::decide` and
  `battery_run_start`, `GRACE_MS`, the source lock's 30 s; AC that comes back for less keeps the run's first loss, so
  a charger that flaps still steps back; at once when the core heard no such loss, as for a tray that starts on
  battery): step back: `Requests` off,
  `Restore`, notice and `Play(BatteryFloor)`; if the lid is closed and the user's own battery lid action is not Do
  nothing, start the countdown (reason Floor). Until then holds hold, the settle pass gives the grace's end as a
  deadline, and AC back within the 30 s does nothing: no step back, sound, notice, restore or apply (without the
  grace, each dock drop of 4 to 10 s under the floor gave all of these on the test laptop, 2026-11-05). A lid close
  after the step back follows the same rule. With the lid closed, the restore 1 s after an unplug made Windows' own lid
  action sleep the laptop at once, so the countdown never ran (test laptop, 2026-11-05; whether the source change or
  the restore made Windows act: not verified); with the 30 s it is not known
  whether Windows still acts at the restore or the countdown runs; both are safe. No hold starts while stepped back.
  AC back: hold again.
-  Keep screen on: `Lock` and `Notify(IdleLocked)` when input idle passes the user's own sleep timeout for the current
  power source (from the journal's `original` while we own it; none when it is Never), once per idle period. Windows
  locks by itself at screen-off standby otherwise (research, "Lock").
- `Resumed`: `Retake` if any request is on.

Holding ends (last hold gone):

-  `Requests` off and, when anything may be owned, `Restore { plan: None }` at once, lid open or closed. May be owned:
  the mirror holds an entry, an `Apply` has no answer yet, a restore failed (the mirror may not know what the journal
  holds), or a lost journal's reset has not answered. The console-left and battery-floor restores follow the same rule;
  the user's Restore, Quit and session end go out whatever the mirror says.
- If the lid is closed and the user's own lid action is not Do nothing: countdown (reason WorkEnded). Settings come
  back first, so a crash during the countdown leaves nothing overridden; the sleep route's short timeouts come later,
  as journal entries like the hold's.

A failed `Restore` is retried at a tick, at most once per 10 s, right before that tick's `ReadPlan`, so the read's
ownership check sees the journal the retry left. While the core applies (holding, on the console, not stepped back,
not at session end, some hold key not released, and no `Apply` failed in this episode; a short key the user changed
in a step back is released too, but never stops the hold), the retry takes only
the entries on plans other than the active one, one `Restore { plan: Some(p) }` per plan, and the hold's `Apply` takes
over the entries on the active plan and restores those whose key the user released. Otherwise the retry is
`Restore { plan: None }`, so after a failed apply (`SafetyNet` or `Write`: requests only for the episode) it does not
wait for an apply that never comes. So a retry never undoes a running hold, and a hold that starts while a restore
fails rests on entries the journal still holds. The 10 s read deadline is set only while the mirror holds an entry or
an apply waits for a plan (`core/settings.rs` `plan_read_due`), so with an empty mirror (a journal that did not read)
the retry comes at the 30 s safety tick (measured in a scenario trace: retries at 1 s, 30 s and 60 s).

A journal that cannot be read (product "User settings safety" 7). The journal is unknown while a restore is still wanted
and the mirror names no entry (`journal.json` did not read at start, or a restore failed to load a journal the mirror
knew as empty), and while a `ResetLost` waits for its answer. A failed load with a known mirror is not this case: the
mirror names what is ours, and the retry goes on as above. While the journal is unknown the retry goes on at the ticks,
a failed one shows no `RestoreFailed` (the window ends in a read or the reset, each with its own word), and there is no
lid lock and no countdown (both above). Two minutes of run time after it became unknown (a sleep in between pauses the
clock, so the tries still happen), the tick sends `ResetLost { damaged: false }` in place of the retry; `JournalCorrupt`
sends `ResetLost { damaged: true }` at once. The reset (`ownership::reset`, under the journal mutex) loads the file once
more: known entries mean it read after all, nothing is reset, and the mirror takes them; a missing file, or one with no
known entry, means someone else restored it, unless `damaged`. Otherwise, on the plan in use, each key that holds
exactly a value Wakeshot writes gets the plan's Windows default (`PowerRead*DefaultIndex` of the plan's personality,
research "Windows defaults of the three keys"), then `PowerSetActiveScheme` (also when nothing was written: a run
stopped right before it left defaults stored but not in force) if that plan is still the active one, read again right
before as in restore step 5; any other value is the user's and stays. A key whose read answers 2
(`ERROR_FILE_NOT_FOUND`) is not on this PC: nothing to reset (research "Reads of a setting or a plan that is not
there"). Those values are a hold's (lid Do nothing, battery sleep Never) and the sleep route's (sleep and screen off
after 1 minute, AC and battery), so a crash while the 1-minute timeouts are in force does not leave them for good (the
cost is the same: a user's own 1 minute goes to the default). With `damaged`, known entries are this tray's own apply
when it owns the settings (only the owner applies): it ran between the set-aside and the reset, since the IO queue held
it already, and took the values in force as its originals, Wakeshot's own among them (a hold that starts over the
1-minute timeouts journals battery sleep at 60 s). So the core sends `Restore { plan: None }`, the reset again and the
apply again (and the short timeouts, if they are in force), in that order on the IO queue; once only, so a second find
keeps the entries. The bad file goes aside afterwards (a failed move is logged, nothing more). The routine's last step,
still under the mutex and only when every call of the reset worked, marks the set-aside file seen:
`journal.json.corrupt` becomes `.corrupt.seen`, so the next start does not reset again. Until then `.corrupt` stays, and
each start of the tray reports it and resets, so no stop between two steps, and no failed call, leaves the values with
nothing that leads back; a second run finds the defaults in place and changes nothing. After a failed call the routine
adds what is left to the end of `.corrupt`, after the damaged bytes and in one atomic write: the plan and the keys whose
own call failed (no key: only `PowerSetActiveScheme` failed). The next reset takes only that, on that plan, so a reset
that can never work does not put a user's own later Do nothing or Never on the other keys to the default at each start.
A reset that reached no key (the mutex, the plan id, the other build's journal) changes nothing in the file. A damaged
journal set aside later replaces it: every key again.

The reset also reads the other build's `journal.json` (`DataDir::other_journal`: the GitHub build's folder or
`%USERPROFILE%\.wakeshot`; under the same journal mutex, which both builds share; never written). A (plan, key) that
file names is not lost: the other build's tray may hold it right now, and its entry leads back, so the reset leaves it
alone. An entry counts only when that build's restore would take the value there is (restore step 3: live equals
`written`, or the entry is marked and live equals `original`); one it would drop leads nowhere. An entry whose original
is itself a value Wakeshot writes leads nowhere (that build took the lost value over as the user's), so its key is
reset. A file that does not read or parse, or is a newer version's, stops the whole reset, as a failed one: `.corrupt`
stays until that file can tell. The rule is in the routine, so it holds for both builds, at a tray's start, Quit and
session end and in the uninstall hook: there the Store tray may hold while the user removes the GitHub build, and a
Store tray may reset beside the journal of a GitHub tray that died. A dry run looks at no other build. Not covered
(accepted): a tray of another Windows user, whose folders this one cannot read.

A `Restore` for Quit or the end of the session that finds a `.corrupt`, its own or an older one, runs the reset itself,
in the same IO thread job and so within the waits of those paths (up to 10 s at Quit, 4 s at the session's end, section
4), and answers `Done(ResetLost)` in place of `JournalCorrupt`: the core takes no event after Quit, and may take none
after the session's end. Such a reset shows no notice, unless a cancelled session end lets the core hear of it. The log
has a line per key with its old and new value, or why it stayed. The answer makes the journal known and empty, also when
a call failed; then a read goes out, since the plan copy shows the old values. A running hold and the short timeouts
apply again: a reset whose own load failed right after their apply wrote put their values to the defaults too; an apply
still out runs after the reset, so none goes out twice. One `JournalLost` notice when a key was reset or a call failed,
kept for the user's return like `HibernateFailed`; nothing reset is the log's only. A reset whose answer never comes
goes out again two minutes later. Only the plan in use is reset: a lost journal's values on another plan stay (rare: a
crash after a plan switch whose restore failed, then a journal that never reads).

Countdown: due when input idle (clamped at resume and unlock as above) reaches 5 minutes. Cancelled by a new hold (not
while stepped back, at the floor or after a failed lock, since no hold holds then), lid open, or AC back (Floor reason;
a step back after a failed lock is no floor one). It pauses while another session has the PC's screen: input idle is
this session's, so the other user's typing would not count. A work-end countdown also pauses while the user's own lid
action for the current power source is Do nothing; after that pause it starts again only once a source whose own action
is not Do nothing has lasted 30 s (`policy::lid::SOURCE_SETTLE_MS`), so a dock's short AC drop never sleeps a docked
laptop left idle. A lid close on our Do nothing while nothing holds (a restore that failed or has not landed) starts the
countdown as a work end does. When due: the sleep route below; the hibernate thread plays the "going to sleep" sound
after its last check, and the core sends no `Play` for it.

The sleep route. On Modern Standby no app call starts a sleep (product, work end), so Wakeshot uses Windows' own idle
sleep. The same for the work end, the battery floor and the step back after a failed lock:

1. Due: `SleepCheck`. The hibernate thread checks the lid, idle and (Floor) the battery as before a hibernate, plays
   the sound, and reads the lid once more; an unknown lid does not stop it, since the core's own reading says closed.
   Input, AC or the floor skip it as they skip a hibernate; the lid open ends the countdown. A pass that comes when
   the last input reading, clamped at an unlock or a resume as the countdown counts, is under 5 minutes counts as a
   skip for input: the thread checked before input, an unlock or a resume the core has heard of since.
2. Passed: `Apply` of the four short keys (sleep after and screen off, AC and DC) at 60 s, less the keys the user
   changed in this countdown or in a stepped-back episode. The apply writes a key only where the value in force is
   longer or Never (`ownership::apply::meets`), as Wakeshot-owned journal entries with the RunOnce value and the
   guard, like a hold's. The screen timeout is needed: on the test laptop the sleep came when the screen timer turned
   the screen off, not at the sleep timeout (research, "Idle sleep with the lid closed").
3. Fallback: 5 minutes of run time after the write, and again after each resume, if the PC has not slept and nothing
   took the short timeouts back: `Hibernate` as before. A sleep is `Suspending` from the suspend-resume callback,
   followed by `Resumed`, or, when that post was lost, by a tick whose wall clock moved at least 5 s past run time. Not
   allowed, failed or the lid unknown: `HibernateFailed`, once per countdown; the short timeouts stay, so Windows
   sleeps the laptop once nothing holds it, and the relock below. A failed write makes the fallback due at once. Where
   nothing can be written (another session owns the settings, a policy blocked them, the session ends, every short key
   is the user's), the countdown sends `Hibernate` at once, as before the sleep route.
4. They go back (`Restore { why: ShortTimeouts }`) at an unlock (the user is there), input (then the countdown waits 5
   minutes again), the lid open, a hold start (before its apply, which also takes battery sleep over), the countdown's
   end (AC back for Floor, a pause, a resumed hibernate) and every other restore point (quit, sign-out, next start,
   uninstall, guard). Not at a wake alone: a laptop that wakes with the lid closed sleeps again. A user's change to a
   short key is released as a hold's is. A plan switch moves them to the new plan. A restore of every plan meant for
   other entries (a retry, the take back of a released hold key) takes them too: once it worked, they go out again
   while the countdown wants them, unless their apply is still out; not after the user's own restore.

While the lid stays closed after a hibernate that did not happen, the core locks the laptop, `Lock` with
`Play(LidClosedHolding)`, at an input reading 5 minutes idle with the session unlocked and on the PC's screen, at most
every 5 minutes, until the lid opens; not on a power source whose own lid action is Do nothing (as without Wakeshot),
and only once that source lasted 30 s.

Closed-lid report: after a hold that ran with the lid closed, a notice says how long the PC kept running with the lid
closed (`mono_ms`) and what held it. It goes out at the first unlock with the lid open, or when the lid opens while
unlocked; a docked user who signs in on the external screen with the lid closed gets it when the lid opens. Notices a
closed laptop showed with the session unlocked, which nobody may have seen (`LockFailed` at a lock step back,
`HibernateFailed`), go out again right before it, also when no report is due.

User actions: "Restore my power settings" (menu, or `wakeshot restore` through its request file, section 4) restores,
marks all three keys released for the episode (so no plan gets a write until the work ends, also after a plan
switch), keeps the requests, shows a notice. Quit: requests off, restore, delete the Keep awake hold, exit. Automatic
off: agent, run and script holds stop counting; Keep awake still counts.

### Decisions and where they live

Every decision in `product.md`, by section, and where the design carries it out.

| # | Decision | Where |
|---|---|---|
| 0 | The user always understands what happens: the icon shows the state; a notice or a sound explains every action Wakeshot takes on its own | the routine start and end of a hold show in the icon and tooltip only; every user change, `Lock`, `Hibernate`, step back and failed restore comes with a `Notify` or `Play`; a property test checks it |
| 1 | Windows 11 only, x64 and ARM64, English only | section 10 targets; strings only in `text`, no translation layer; the Store package needs Windows 11 24H2 or later (`MinVersion` 10.0.26100.0, section 6, "The Store build's package") |
| 2 | Rust with windows-rs | section 11 |
| 3 | Core has no OS code | section 1; CI tests the core on Linux |
| 4 | Claude Code from status files and transcripts; listed fields only; no hooks | section 7 |
| 5 | `busy` holds, also while background subagents run | section 7 |
| 6 | Idle with a timer due within 1 hour holds; none for the hidden loop fallback | section 7 |
| 7 | `waiting` holds only with Remote Control, at most 1 hour | section 7 |
| 8 | `shell` and open background tasks of non-terminal sessions hold while the process lives | section 7 |
| 9 | Codex CLI, Copilot CLI, Copilot in VS Code (its Copilot harness chats) and OpenCode in v1; VS Code's own Local chats, Antigravity and Cursor out of v1; others later; logic may be ported from the MIT rivals with credit | section 7; a credit line in the README for each port |
| 10 | `wakeshot run -- <command>` with a documented hold file | sections 4 and 6 |
| 11 | Keep awake on demand | `holds\keep-awake.json` (section 6), episode flow |
| 12 | Every signal checked against a fact; only the waiting hour and the battery floor limit time | `Liveness` on every hold and session (sections 5, 6, 7); only the Codex fallback for a Restart Manager failure is not tied to its session (section 7) |
| 13 | App rules and WSL later | not in v1 |
| 14 | No plugins, no scripting | sources are compiled in |
| 15 | SYSTEM plus EXECUTION; DISPLAY only for Keep screen on | section 5, power requests |
| 16 | Re-take after every resume | section 5, power requests |
| 17 | Only the lid action and battery sleep (Never); written at hold start, also on AC | section 5, power settings |
| 18 | Never lower security: lid-close lock, Keep screen on idle lock, sign-in Never exception | episode flow (lock at lid close, and at a power source change with the lid closed; no override while another user is on the console); section 5, lock |
| 19 | Sounds: lid closed while holding, going to sleep, battery floor; one device rule | `Cue`, `SoundPlayer` (section 2) |
| 20 | Notice at sign-in after a closed-lid hold | episode flow, closed-lid report |
| 21 | Battery floor | episode flow; section 5, hibernate |
| 22 | No closed-lid time limit, no heat guard | no timer on holds; nothing reads temperature |
| 23 | Work ends with the lid closed: sleep after 5 minutes with no input (1-minute timeouts, hibernate as the fallback) | episode flow, "The sleep route"; section 5 |
| 24 | Save the original before any write | section 5 apply steps (a failed safety step means no write), in the core's `ownership::apply`; section 6 journal |
| 25 | Restore only what is still ours | section 5 ownership and restore routine, in the core's `ownership` |
| 26 | The user's latest change wins; "Restore my power settings" counts as one | `UserChanged` from the IO thread (`ownership::check`); 10 s read; `released` by key, on every plan |
| 27 | Follow a plan switch | section 5 |
| 28 | Restore on work end, quit, sign-out, next start, uninstall, crash or kill; the crash gap accepted | sections 4, 5 (guard, RunOnce, gap left), 6 (hooks); the Store build: removal's end-of-session messages, the guard, the next start, no RunOnce (section 5, "Gap left") |
| 29 | Policy blocks writes: requests only, tell the user | section 8 |
| 30 | No window; the menu covers the CLI except `run` and `diagnostics` | section 4; CLI commands in `product.md` |
| 31 | Automatic: on by default, survives restart, starts at login | `config.json`; Run value (GitHub build), startup task (Store build) |
| 32 | Keep awake times, Until I turn it off, Keep screen on; ends at sign-out or restart | Keep awake hold carries the tray's pid |
| 33 | Menu sketch | `MenuModel`; the words in `text` |
| 34 | Icon states holding, idle, off; crisp; light, dark, high contrast; menu follows the theme | `IconState`; `tray`; `MenuView` |
| 35 | Tooltip and menu name what holds | `TrayView` from hold labels |
| 36 | First run: a notice that offers to pin the icon | `Notice::FirstRun` |
| 37 | Unreadable format: "update Wakeshot" once per start per agent; unknown status counts as working | section 7 |
| 38 | Restore fails: warning notice | section 5 restore routine (outside the tray: retries, then the tray starts); section 8 |
| 39 | No Pause, no icon style, no efficiency mode, nothing that touches other apps | not in `MenuModel` |
| 40 | No telemetry; the log stays on the PC | section 8 |
| 41 | Public repo, MIT; README; a GitHub Pages page | `README.md`, `site/`. The README must say: the crash gap and every path into it (section 5, "Gap left"), one signed-in user per PC, that `winget upgrade` kills `wakeshot run`, and a credit line for each port from a rival |
| 42 | Velopack per user; updates only when idle; hooks restore; `run` wrapper may die on `winget upgrade` | section 6 hooks; run hold follows the child. The Store build has no Velopack: the Store updates it, at the next start (section 6, "The Store build's package") |
| 43 | winget first, scoop later; the Microsoft Store as well, since removal lets the tray restore | `packaging/winget/`; the winget job of `release.yml`; `packaging/msix/`, the `bundle` and `store` jobs (section 10) |
| 44 | v1 unsigned; SignPath later | `release.yml` has no signing step yet; the Store signs the Store package |

## 4. Processes and threads

### Processes

| Process | Started by | Lives | Job |
|---|---|---|---|
| Tray: `wakeshot-tray.exe` | GitHub build: the Run value at sign-in (`--signin`), Start menu, Velopack after an update, restore mode or guard after a failed restore. Store build: the startup task at sign-in, Start menu, a GitHub tray that hands over ("Two builds on one PC" below), Windows itself after a removal, a reset or an update closed the app (`--restarted`, "Tray startup" step 2), the guard after a failed restore while the package is installed | the user session | everything |
| Guard: `wakeshot-tray.exe --guard <pid> <start> <stop event> [<data folder> <journal folder>] [build=<build>]` | the tray, before its first settings write, outside the tray's process tree (section 5); the tray passes its two folders and its build, so the guard restores the journal the tray wrote, by that build's rules | while settings are overridden; the tray starts a new one if it ends | wait on the tray; restore if it dies |
| Restore: `wakeshot-tray.exe --restore` | GitHub build only: RunOnce at the next sign-in (the Velopack hooks run the restore routine in their own process, section 6). The Store build sets no RunOnce, so nothing starts this mode there | seconds; up to 2 minutes when the restore fails | restore if a journal exists and its owner is dead |
| CLI: `wakeshot.exe` | the user; in the Store build through the app execution alias `wakeshot.exe` | one command | run, Keep awake, Automatic, status, restore, open log, diagnostics |

- One tray per session: mutex `Local\Wakeshot.Tray`. One settings owner per machine, because power plans are
  machine-wide: mutex `Global\Wakeshot.Settings`. A tray that cannot take it (another session owns it, or the open is
  denied) holds requests only and tries again on each safety tick; when it gets it, `SettingsOwner` lets the core apply
  as at a hold start. Creating a `Global\` mutex needs no special privilege (Microsoft, "Kernel object namespaces"; a
  Medium process created one, tested, research "Real checks of the power layer on the test laptop"); a denied open
  across users: not tested (no second account). The owner also applies only while its session is on the console;
  under fast user switching it restores and holds requests only (episode flow). Two users on one PC: v1 assumes one
  signed-in user at a time.
- The three mutexes are shared by both builds: a full-trust packaged app makes its named objects in the global
  namespace, not in a package-only one (Microsoft, "Sharing named objects"; seen both ways between a packaged and an
  unpackaged process, research "MSIX: children, named objects, LocalState and reset"). So with both installed there is
  still one tray per session and one settings owner per PC; "Two builds on one PC" below says which tray it is.
- Every apply and every restore, in any process, runs under mutex `Local\Wakeshot.Journal`, so two processes never
  change the journal or the plan at the same time (tray and RunOnce restore at sign-in, the CLI, the hooks). A wait
  that returns `WAIT_ABANDONED` (a process ended while holding it) counts as taken: Microsoft grants ownership to the
  caller then, and the journal is whole because every write of it is atomic. A Medium process and an elevated one
  (an admin `wakeshot restore`) open and wait on each other's lock, both ways: tested with the same call on probe
  names, not with the Rust exes (research "Real checks of the power layer on the test laptop").

How they talk: files, and one window message between the two builds' trays. No pipes, no sockets.

| From, to | Through |
|---|---|
| CLI to tray | `config.json` (Automatic), `holds\*.json` (run, Keep awake), `restore-request.json` (restore) |
| Tray to CLI | `state.json` |
| `wakeshot restore` | A journal whose owner (pid and start time, not `state.json`) is alive: write `restore-request.json`; the tray runs the same path as the menu item on its IO thread and deletes the file; the CLI waits up to 5 s for the file to go, then prints the result from `state.json`. Owner dead: the CLI runs the whole restore routine itself. No journal: "nothing to restore" |
| Tray and guard | the tray's process handle and the guard's (each waits on the other); the guard's own stop event; the journal |
| Store tray to GitHub tray | `WM_CLOSE` to its loop window, the quit request ("Two builds on one PC" below) |

### Tray threads

| Thread | Does | Never does |
|---|---|---|
| Loop (main) | hidden top-level window, tray icon and menu, timers, the core, power requests, lock, input idle, the settings mutex | file or registry I/O, power plan reads or writes, WinRT, sound |
| IO | runs commands in order: journal, RunOnce value, guard start, power plan reads and writes, the ownership check on each plan read, restore, config, state and hold files, log appends, notices | tray UI; the loop never waits for it, except for the restore at end of session |
| Watch | overlapped `ReadDirectoryChangesW` on the data folder (`config.json` gives `ConfigChanged`, `holds\` gives `Holds`, `restore-request.json` gives `Menu(Restore)`) and the agent folders; file reads; source and hold parsers; process opens and every process exit wait (`RegisterWaitForSingleObject`; the pool callback only wakes the watch thread) | power calls |
| System callbacks | power setting, suspend and resume callbacks | anything but posting to the loop |
| Sound | one short-lived thread per sound: the WASAPI stream (section 2) | anything else |
| Hibernate | one short-lived thread per sleep check or hibernate: checks, the sound, then `SetSuspendState` for a hibernate (returns only after resume) | |

- Other threads post boxed events to the loop window (`PostMessage(hwnd, WM_APP, ...)`), never to the thread: thread
  messages are lost while a modal loop runs, and a menu runs one (Microsoft, `PostThreadMessage` Remarks). A failed
  post (10,000 message limit, 1816) is logged as a warning; the next tick recovers. A post after the loop window is
  gone (1400, as after a quit) is logged once as Info by the IO and watch threads, since nothing is wrong
  (the `post` of `app/io_thread.rs` and of `watch/thread.rs`).
- The loop window handles `WM_CLOSE` as Quit from the menu. The tray icon's and the menu's windows pass a `WM_CLOSE`
  on to it: `taskkill` without `/F` posts one, to the tray's first top-level window in z-order, which was one of
  those two in every run seen (research, "Plain taskkill and the tray's windows"). The menu's window ignores
  `SC_CLOSE`, so an Alt+F4 that reaches it after a menu open does not quit. A handler call that re-enters (a runner
  that pumps messages, such as the modal menu) queues its event; the outer call feeds it to the core after its own
  batch.
- Power events come through `DEVICE_NOTIFY_CALLBACK` callbacks (tested), not `WM_POWERBROADCAST` (window
  registration not tested).
- At `WM_ENDSESSION` the loop puts the restore at the front of the IO queue; the IO thread runs it next and drops
  queued notices and queued `Apply` commands. After `Session(Ending)` the core issues no `Apply`, since the loop keeps
  handling posted events until Windows ends the process. A cancelled end (`WM_ENDSESSION` with FALSE,
  `Session(EndCancelled)`) lifts both. The loop waits up to 4 s for the restore, then returns; Windows ends the process
  after that. Tested with sent messages on an active plan copy: `WM_QUERYENDSESSION` answered TRUE, and the
  `WM_ENDSESSION` send returned after 39 and 56 ms with the copy restored (research "End to end on real settings: holds,
  user changes, quit and the guard"). A real sign-out: tested too (checklist 6, 2026-11-04).

### Tray startup

1. GitHub build: `VelopackApp::build().run()` first; it exits for a hook. The Store build has no Velopack.
2. Mode from the arguments: tray (no argument; `--signin`, which the GitHub build's Run value passes at sign-in; or
   `--restarted`, which Windows passes when it starts the Store build again), `--guard`, `--restore`, `--dry-run`.
   Each but `--guard` stands alone. Both flavors take `--signin` and `--restarted`; only the GitHub yield reads
   `--signin` ("Two builds on one PC"). The Store build then registers its restart, for tray mode only (`restart.rs`):
   `RegisterApplicationRestart("--restarted", RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT)`, so when
   Windows closes the app for an update it starts it again (Learn: only after 60 s of run time; seen with a forced
   update in a test package, research "MSIX: startup task, alias, deferred updates, restart, bundle and tray icon"). A
   removal and a reset close it the same way: after a removal that closed the tray (a clean Quit, or a frozen tray that
   Windows ended) the next install, and after a reset the reset itself, made `sihost.exe` start the tray with
   `--restarted` within a second, once for a tray that had run 39 s (seen with the real package, research "Store build
   end to end (2026-11-27)"). A removal or a reset leaves no `config.json`, so such a tray is a first run and copies
   Automatic from the GitHub build (step 7), and a start from the Start menu after it finds it running and exits (step
   4). Crash and hang restarts stay off, as in the GitHub build; the startup task covers a reboot. A failed registration
   is one warning in the log, before the start line.
3. The data folders of the build that runs (section 6). `--dry-run` uses its own data folder (`dry-run` under each of
   the build's folders: `%LocalAppData%\Wakeshot\dry-run` in the GitHub build), mutex names ending in `.DryRun` and
   `DryRunPower`. It never loads, writes or deletes the real journal, never touches Run or RunOnce, and has no
   handover role.
4. Take `Local\Wakeshot.Tray`; if another tray has it, exit 0. The Store build first asks a GitHub tray that holds it
   to quit, and takes it after that tray let go ("Two builds on one PC").
5. Panic hook: log, then `std::process::abort()`, in every build profile. `panic = "abort"` is set only for release;
   dev and test builds unwind, and a panic that ends only the IO thread would leave the tray alive with nothing
   restoring. The hook runs before any unwinding (Rust, `std::panic::set_hook`). Only the tray's `main` sets it, so
   tests that need unwinding (proptest shrinking, most likely; not verified) are not affected. No restore in the hook:
   it would run beside the IO thread, which may be mid-apply. The guard restores when the tray dies; the next start
   covers the rest.
6. Restore if a journal exists and its owner (pid and start time) is Gone (section 5, "Liveness"). Unknown: retry on
   each tick. A journal that does not read (a read error, not a parse error), or that is damaged and does not go aside
   (another program has it open, or the journal mutex was not free), is tried once more after 500 ms; still so,
   `Started` carries `journal_unread`, and the core retries it on each tick as a leftover restore, for two minutes, then
   resets it as a lost journal (section 3, "A journal that cannot be read"; `app/startup.rs`). A tray
   that writes the journal makes itself the owner and keeps the entries already in it (section 5, Apply step 3).
   Right after it, before step 7, a GitHub tray that finds the Store package installed may hand over and exit, so it
   leaves no settings owner and no icon behind ("Two builds on one PC").
7. Try `Global\Wakeshot.Settings`. Read `config.json`; the Store build's first run (no `config.json` of its own)
   copies Automatic from the GitHub build's `%LocalAppData%\Wakeshot\config.json` when that reads as version 1, read
   only.
8. Window, icon (retry until the taskbar exists; re-add on `TaskbarCreated`, tested; its GUID per build, section 5),
   notifications (one banner at a time, section 5), watchers, first reads, then `Session(Locked)` when the session was
   locked at start, then `Started` (after the lock, so the first-run notice it raises waits for the unlock like every
   other notice), then `JournalCorrupt` when a `journal.json.corrupt` is there (set aside at start, or left by
   another process or an earlier tray whose reset did not run; the core resets it as a lost journal), then `Updated`
   when Velopack restarted the tray, then `OtherCopy` when the Store build finds the GitHub build installed. After Quit:
   the IO thread runs what is queued (up to 10 s), the update and watch threads stop, the icon and the requests go, the
   mutexes are released.

### CLI

Commands: `product.md`, UX. `wakeshot run -- <command>`: starts the child with the same console,
then writes `holds\run-<pid>.json` with the child's pid and start time, waits, deletes the file, exits with the child's
code, whole (also above 255, such as `0xC000013A` after Ctrl+C). Its own exit codes are the ones GNU `env` and
`timeout` use, so a script can tell them from the child's: 127, the command is not found; 126, it cannot start (a
file kind it does not start, such as `.ps1`, or a failed start); in both cases no hold file is written. 125, it lost
the child (the wait failed; the hold file stays, and the tray deletes it once the process is gone). From
`wakeshot-cli/src/run.rs`. It ignores Ctrl+C itself; the child gets it from the console. Keep awake and Automatic
write their files; `restore` is in the table above; `status` reads `state.json` and says "not running" when the tray's
pid and start time are not alive. `diagnostics [folder]` writes the bug report bundle (section 8, "Log") to the
folder or the Desktop and shows it in Explorer. `hook <agent> <event>` is what agents' hooks run (section 12), not in
the help: whatever follows `hook`, it never gives the help or exit 2 (Cursor's block code), and it always prints `{}`
and exits 0.

The Store build's `wakeshot` is reached through the app execution alias `wakeshot.exe`, declared on the package's one
app (`App`, the tray's) with its own `Executable`, so it runs with the package identity and uses the Store folders
(section 6). `wakeshot run`
there takes two hops, so the command runs outside the package, with no identity and real writes to HKCU and
AppData. A plain child of the alias process already ran outside in a test package, except when the alias process
itself was started with desktop app policy 0x2; two hops got out in every case (research "MSIX: children, named
objects, LocalState and reset"). So the first process checks the line, opens its folders and log, then starts its own
exe as `--run-helper <pid>:<start> <data folder> <journal folder> -- <command>` through
`process::spawn_outside_package` (desktop app policy 0x1, the same console, only the three standard handles
inherited), turns its own Ctrl+C off only after that start, waits, and exits with the helper's whole code. The helper
runs the steps above unchanged, into the folders on its line, so the hold file names the command's own pid. It logs
one warning when the command has a package identity after all, or its package cannot be read. `--run-helper` is not
in the help: unless it is the first argument, in exactly that shape, and the pid and start time name this process's
parent in the system process list, it gets the usual unknown-option error and exit 2 (a list that cannot be read lets
it run, since a refusal would leave the command unrun). If the helper does not start, the first process logs a
warning and runs the command itself; a lost helper gives 125. The GitHub build runs `run` in its one process (a
debug-only `WAKESHOT_TEST_TWO_HOPS` makes a test exe take the two hops). From `wakeshot-cli/src/run.rs`; research
"`wakeshot run` in two hops: the CLI side". Seen through the alias of the real package: both `wakeshot` processes have
the identity, the command has none, and its HKCU value and its `%LOCALAPPDATA%` folder are real; its output, its exit
codes and Ctrl+C came through, and it worked from an elevated shell too (research "Store build end to end
(2026-11-27)"; the same with the alias on the one app, "The alias on the one app, sideloaded (2026-12-01)").

In the Store build, when its own tray is not running but this session's tray window belongs to a process that is not a
Store tray, `status`, `keep-awake` and `run` say that Wakeshot from GitHub is running and to open Wakeshot from Start;
`run` still runs the command. That happens between a Store install and the Store tray's first start: the alias already
makes `wakeshot` the Store CLI, while the GitHub tray reads only its own folder (`handover::github_tray_runs`; seen
live for `status`, which wrote no `config.json`, so the first-run copy still followed). A read that fails counts as no
GitHub tray.

### Two builds on one PC

Both builds can be installed at once (two Start entries named Wakeshot). The mutexes are shared (above), so one tray
runs per session; the Store build wins, since Microsoft signs and updates it. `handover::Role`: the Store build's tray
is `Store`; a GitHub build's tray, or any exe run from `target\`, is `Github`; a dry run, and a GitHub tray that took
the mutex back, has none. Each build owns its own journal: the Store build never reads or writes the GitHub one, and
only Automatic is copied, once.

| Moment | What happens |
|---|---|
| The Store tray starts while a GitHub tray (any version) holds the tray mutex | It finds this session's loop window (class `Wakeshot.Loop`) and its process. A process that is not a Store tray (no package identity, or another app's) is asked to quit with `WM_CLOSE`, which every version takes as Quit from the menu: restore, guard stopped. The Store tray waits 20 s for the mutex; then, unless a window of another process shows that a new tray took the mutex, it waits on, up to 120 s from the ask, and starts as soon as the mutex comes free. Still held then (a hung tray): it exits 0 with a warning. A holder with no window yet (both builds start at sign-in) is looked for every 250 ms for up to 120 s, with the mutex tried each time. A Store tray of its own or the Store's family, a window or process that does not read, or a failed post (an elevated GitHub tray): nothing is asked, and this tray exits 0. It goes on only with the mutex in hand, so never two trays run |
| The Store tray starts while the GitHub build is installed | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\HaikAsatryan.Wakeshot` has an `UninstallString` (a packaged app reads the real HKCU where it has no private copy). `Event::OtherCopy` at start, so the notice "Two copies of Wakeshot" once per run. A value that does not read counts as not installed |
| The user clicks that notice | A Yes/No question, No the default. Only Yes runs the key's command, read again then, with Velopack's `--silent` added, through Explorer (`process::start_outside_package`), so the uninstaller runs outside the package and its hooks write the real HKCU and AppData: the GitHub journal restored; Run, RunOnce, Path, the notice key and the StartupApproved value removed; `%LocalAppData%\Wakeshot` deleted. None of that is the Store build's. A command that cannot start opens Settings > Apps > Installed apps instead; an Explorer time-out does nothing more, since it may still start. The log never names the command: its path holds the user name |
| The Store tray's first run | Automatic from the GitHub build's `config.json` (step 7) |
| A GitHub tray starts while the Store package is installed (`GetPackagesByPackageFamily`) | Right after its startup restore, and only when that restore left no work (no entries kept, no journal that did not read or go aside, no damaged journal waiting for the core's reset), it lets the tray mutex go and opens the Store app (`explorer.exe shell:AppsFolder\Haik.Wakeshot_ys8fx5e73rvh0!App`), then watches up to 30 s for a loop window of a Store tray. None comes (an app that needs repair, is blocked by policy or fails at start): it takes the mutex back and runs, with no second handover in that run. The mutex held by another by then: it exits. With work left it runs, finishes it on its tick, and hands over at a later start. A failed package query counts as not installed |
| The same at sign-in (`--signin`), once the Store tray has run before | It exits after its startup restore and opens nothing, so the Store build's startup task alone decides, and the user's switch for it in Settings > Apps > Startup wins. "Has run before": the Store package's `LocalState\state.json` exists; only a running Store tray writes it. Before that first Store start the task is not on yet, so it opens the Store app as at any other start |
| The Store CLI, its own tray not running, a GitHub tray running | the line under "CLI" above |

Versions before 1.0.0 do not know the Store build: such a tray takes the mutex as usual (taken: exit 0), and the Store
tray asks it to quit as above (both seen with 0.1.0). Its Run value has no `--signin` until 1.0.0's Setup or update
writes it (section 6).

On a move from one build to the other, each tray restores its own values when it quits, and the GitHub uninstaller
restores the GitHub journal again. Keep awake ends with the tray that held it (its hold names that tray). Start at
sign-in moves from the Run value to the startup task, which Windows turns on at the Store app's first start. The
pinned icon starts fresh, since each build has its own icon GUID (section 5); the first-run notice offers to pin it.

Seen with both builds installed on one PC (2026-11-30, x64, holds on a plan copy; research "Two builds on one PC: the
handover live"):

- The Store tray, opened while GitHub 0.1.0 and then 1.0.0 ran and held, had the mutex 0.09 to 0.10 s after its ask. The
  GitHub tray put its values back, deleted its journal and its RunOnce value, its guard ended, and it exited 0. The
  Store tray copied Automatic, found the GitHub build installed and held itself.
- A 0.1.0 start while the Store tray ran exited 0 at once. A GitHub 1.0.0 start handed over: the Store tray's log begins
  0.4 s after the open, and the GitHub tray exited 0 after 0.57 s, with no power write, no journal and no loop window.
  The same with `--signin`, after the Store tray had run: exit 0 after 39 ms, and nothing was opened.
- Never two loop windows in over 2,000 samples, about 110 ms apart (two gaps of about 0.4 s). Two tray processes at once
  only inside a handover, for under 0.25 s.
- With the screen locked, the Store tray showed neither its first-run notice nor "Two copies of Wakeshot".
- `UninstallString` named an `Update.exe` that is there.
- A real sign-in with both builds (2026-12-11, after a Windows Update restart): the GitHub tray from its Run value
  exited without opening anything, the Store tray started from its startup task, and its "Two copies of Wakeshot" notice
  waited until the user was back. A click and a Yes ran Velopack's uninstall, which removed every piece of the GitHub
  build; the Store tray went on (research "The Store listing live: winget's matches and the install command").

Not tested: ARM64; a click on "Two copies of Wakeshot" as the older of two banners; a first Store start opened by a GitHub tray (a
first start through the same `shell:AppsFolder` target did turn the startup task on, research "Store build end to end
(2026-11-27)"); a quit slower than 0.1 s, so neither of the two waits; a Store app that does not open, so not the watch;
an elevated GitHub tray; an update, not a Setup run, from 0.1.0 to 1.0.0. The handover's rules have unit tests (research
"Two builds on one PC: the handover in the tray" and "Two builds on one PC: the sign-in start and the Store CLI").

## 5. Windows layer

### Power requests

- One request object per tray (`PowerCreateRequest`, reason "Wakeshot: keeping the PC awake for running work").
  SYSTEM and EXECUTION together; DISPLAY only for Keep screen on.
- After every resume (`PBT_APMRESUMEAUTOMATIC` through `PowerRegisterSuspendResumeNotification`): clear, then set,
  each type that is on, same handle. That is the tested form (research, "Resume", H4). Taking a new request before
  dropping the old one is not used, so it needs no test. Re-take on battery: tested too (checklist 3, 2026-11-04).
- Never judge a request by `powercfg /requests` or `SystemExecutionState`: the first lists requests Windows no longer
  honors, the second gives no warning before the battery rule (research, "Resume", "Battery rule").

### Power settings

Wakeshot edits the active plan in place, never a copy: Settings writes battery sleep and the battery lid action to the
user's plan even while a copy is active, and a copy loses other changes made during a hold (research, "What Windows
Settings writes").

A hold writes:

| Key | Target | Skipped when |
|---|---|---|
| Lid action AC | 0, Do nothing | the live value is already 0, or the user released it in this episode |
| Lid action DC | 0, Do nothing | same |
| Sleep after DC | 0, Never | same |

The sleep route (section 3) writes, once the countdown after a closed-lid work end is due:

| Key | Target | Skipped when |
|---|---|---|
| Sleep after AC and DC (`STANDBYIDLE`) | 60 s | the live value is already 60 s or less and not Never, or the user changed it in this countdown |
| Screen off AC and DC (`VIDEOIDLE`, `GUID_VIDEO_POWERDOWN_TIMEOUT`) | 60 s | same |

-  Written when holding starts, also on AC, so an unplug or a short AC drop on a USB-C dock never meets the battery rule
  first (research, "AC can drop for a few seconds while docked"). Sleep DC Never kept requests honored for 16 minutes on
  battery with the lid open (research, "Battery sleep Never stops the battery rule"). With the lid closed: tested too
  (checklist 1, 2026-11-04). A finite value would only move the point where Windows ends the requests: a time limit,
  which `product.md` rules out (signals are checked against facts, not capped by time).
- A hold never touches AC sleep: on AC a held request blocks idle sleep (research, "Resume", H run 1). Only the sleep
  route writes it, with no hold running.
- A timeout target other than Never is a ceiling: the apply keeps a live value at or under it, and a hold's battery
  sleep Never that a failed restore left over a user's own shorter value goes back to that value, not to 60 s.

Apply, on the IO thread, under `Local\Wakeshot.Journal`:

1. Read the active plan. The read fails: write nothing, report `SafetyNet`. Not the `plan` of the command: write
   nothing and report `PlanChanged`; the next plan read handles the switch.
2. `PowerSettingAccessCheckEx` for each key; read the current values. A key whose live value already is the target
   and has no journal entry holds the user's own value: skip it.
3. The safety net, journal last: the RunOnce value; a new guard if none runs or the current one's stop event is set
   (it is on its way out); then the journal file (atomic, write-through), with this tray as its owner. A key that
   already has an entry for this plan that is still ours (live equals `written`, or marked `restored` with live equal
   to `original`; a restore failed) keeps its `original` and its `restored` mark: the hold takes the entry over, and
   step 6 clears the mark only once our value is in force again. An entry not marked whose live value is its
   `original` was never written: a new entry replaces it. Any other live value is the user's change since our write,
   which no ownership check has seen yet (one runs every 10 s): the key is skipped and its entry kept as it is, so the
   next check reports it and the core releases the key; writing over it would break "the latest change wins at once".
   A new entry has the live value as `original` and is saved marked `restored`, so a run that never writes it (a
   stop, or a failed write whose own restore fails too) leaves nothing the next check reads as the user's change.
4. Any failure in steps 2 or 3: write nothing (decision 24); if the journal held no known entry (a read error does
   not count), take back the RunOnce value and the guard this apply added; report `SafetyNet`. The core holds
   requests only for the episode (for the run when the access check is denied, section 8) and shows one notice. The
   journal comes last, so a failure never leaves entries for keys that were never written.
5. `PowerWrite*ValueIndex` for each key whose live value is not the target; read back.
6. Read the active plan again, right before the call. The same as in step 1: one `PowerSetActiveScheme` with that
   GUID, never a stored one (a write is stored at once but applied only by it, research "Stored at once, applied only
   on `PowerSetActiveScheme`"). Success: clear the `restored` marks of this plan's entries it took over or added (one
   journal write; if it fails the marks stay, which only hides from the ownership check a user change back to exactly
   `original`, until the next restore, and that restore handles a marked entry right). Changed: skip the call and
   report `PlanChanged`; the writes went to a plan that is now inactive, the journal holds them, and the plan switch
   path restores them. A write, the read-back, this second plan read or the call fails: run the restore routine on
   this plan's entries (`plan: Some`) and report `Write`. So an entry leaves the journal only after a successful
   `PowerSetActiveScheme`, from a complete plan list, or on a successful read that shows a value we never wrote or the
   user's own.

Every stop point keeps the user's values reachable (an entry taken over in step 3 is E; one new in this apply is F):
before step 3's journal write, nothing changed. After it: F reads "marked, live equals `original`": the restore drops
it after its call (harmless: nothing of ours was written) and the ownership check keeps it, so it is never taken for a
user change; E keeps its state, so a restore still finishes it. After a write in step 5: F and E read "marked, live
equals `written`": both restored. After the call, before the marks are cleared: the same, restored again; harmless.
The restore routine's own stop points are covered by its write-ahead (step 4 below).

Ownership. Our writes and the user's look the same to every detector (research), so a key is ours exactly while its live
value equals what we wrote. The IO thread decides it, because it owns the journal and runs commands in order. On each
`ReadPlan` it reads the active plan id first, then each journal entry's value from that entry's own plan. A value that
differs from `written`: drop the entry, post `UserChanged { plan, key }`. A read error: keep the entry, post the
failure. An entry marked `restored` is also ours at its `original` (a restore waits for its call, or an apply for its
write); any other value is the user's, as restore step 3 reads it, so a mark never hides a change to a third value. So a
read taken before an `Apply` never sees that apply's entries, and a plan switch never looks like a user change.
Accepted: a user who sets exactly our value is not seen (since Settings already shows our value, that needs two changes
inside one 10 s read); a user change between Apply steps 2 and 5, a few calls apart, is overwritten, and the restore
puts back the value read in step 2; a user change between restore steps 3 and 4 (the read and the write of `original`,
with the mark save between them) is overwritten by `original` (research, "The restore routine overwrites a user change
between its steps 3 and 4"). When the check drops the last entry, the clean-up of restore step 6 runs.

- `ReadPlan`: the core issues it every 10 s while anything is owned, and at any tick once the last read is 10 s old or
  more, so on each safety tick (docked use and the Keep screen on lock need the user's values). No registry watch: its
  key path is not a documented API.
- Plan switch (`GUID_ACTIVE_POWERSCHEME`, 4 ms, tested, or a read with a new active id): restore the old plan's keys
  (an inactive plan needs no apply), then apply to the new plan. "No apply" rests on two points, both tested on the
  laptop (research "Real checks of the power layer on the test laptop"): a write to an inactive plan changes only that
  plan (section 9), and activating the plan later applies its stored values.
- Apply and restore run at every hold start and end, which is each agent turn, each with a `PowerSetActiveScheme`.
  Side effects of that many calls, from 50 cycles on the laptop (checklist 15, research "Real checks of the power
  layer on the test laptop"):
  brightness unchanged, no error or warning in the System and Application logs, one System log event 12 per call. Not
  verified: a visible flicker and other apps' setting callbacks; the cycles ran on battery only.

Restore routine (`ownership::restore`, always called through `power::journal::restore_locked`), the same in the tray,
guard, restore mode, Velopack hooks and the CLI, always under `Local\Wakeshot.Journal`:

1. Load `journal.json`. Missing: nothing to do. Any other read error: this run fails. No entries (a stop before the
   clean-up): the clean-up of step 6. Corrupt (read in full, but it does not parse): move it to `journal.json.corrupt`;
   the routine changes no value. In the tray the journal is then lost (`JournalCorrupt`): the reset puts each key that
   holds a value Wakeshot writes back to Windows' default, with one notice ("A journal that cannot be read", section 3).
   Restore mode and `wakeshot restore` only set the file aside, the guard and the install and updated hooks leave it as
   it is, and the tray's next start resets; the uninstall hook runs the reset itself, also for a file set aside before
   it, since no tray starts after it (section 6); a `Restore` for Quit or the end of the session resets in the same run
   (section 3). The log holds the old values (every settings write is logged with old and new values). An apply that
   finds the file corrupt writes nothing and fails with `SafetyNet(JOURNAL_CORRUPT)`; the core then sends one
   `Restore { plan: None }`, once per corrupt file and not per apply, so this step sets the file aside and
   `JournalCorrupt` reaches the user.
2. Read the active plan id and the whole plan list: `PowerEnumerate` until it returns 259 (`ERROR_NO_MORE_ITEMS`, the
   end code on the test laptop). If the id read fails, or the list stops on any other code, this run fails before any
   entry is dropped or written: "plan deleted" is judged only from a complete list. A `Restore { plan: Some(p) }`
   takes only `p`'s entries from here on.
3. For each entry, read its live value from its own plan:
   - its plan is not in the list: drop it (plan deleted);
   - the read fails: keep it; this run fails;
   - not marked `restored`, live equals `written`: to restore;
   - marked `restored`, live equals `written`: the write never happened (a stop after step 4's mark), or an apply
     took the entry over and wrote it again (Apply step 3): to restore again;
   - marked `restored`, live equals `original`: keep it for step 5;
   - otherwise: drop it (the user's, or never written).
4. Write ahead: mark every entry to restore `restored` and rewrite the journal (write-through); that write fails: this
   run fails, nothing written. Then write `original` for each; a write fails: keep the entry, this run fails. So a stop
   between the write and the mark cannot happen, and a stop after the mark is caught by step 3.
5. If any entry is marked `restored` with its `original` stored, read the active plan id again right before the call.
   The read fails: keep them, this run fails. Entries on any other plan need no apply (the two points under "Plan
   switch"): drop them. Entries on that plan: `PowerSetActiveScheme` with it; success: drop them; failure: keep them,
   this run fails.
6. Whenever the last entry is dropped, on any path (this routine or the ownership check, each only after a successful
   read): delete the file and the RunOnce value, set the current guard's stop event.
7. A failed run keeps the journal and reports. The tray retries at a tick, at most once per 10 s (episode flow), and
   warns once.
   Restore mode and the guard retry every 10 s for 2 minutes. Each retry reloads the journal and goes on only while
   its owner is still the dead process it started for; another tray took the journal over: exit. In restore mode an
   owner whose liveness is Unknown counts as a failed run, so it is retried. After 2 minutes they start the tray, which
   keeps retrying and shows the warning (decision 38). The
   Velopack hooks must not show UI (`research/distribution.md`): they retry within an inner limit, log a failure and
   keep the journal. Velopack kills a hook that runs past its own limit; measured: install 30 s, updated 15 s,
   uninstall 60 s, where the Velopack docs say 30 s (research "Velopack checks for Wakeshot", point 6). The inner
   limits (`hooks.rs`): 25 s for install and uninstall, 10 s for updated, since the updated
   hook always runs a just-extracted exe, which took up to 1.7 s to start. Each limit counts from the hook's start, so
   the registry steps' time comes out of it; a failed run is tried again every 2 s while another try fits, and one try
   always runs (section 6). `hooks.rs` is built and tested with fakes, and `velo.rs` calls it from Velopack's hook
   callbacks. Real installs, updates and uninstalls on the test laptop ran it and put a journaled value back (research
   "Install, update and uninstall end to end at Medium" and "Update end to end: a local feed, the wait for holds and
   Setup over a hold").

Liveness, one mapping for hold files, the journal owner, the guard's tray and agent sessions: open the process with
exactly `SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION` and compare its creation time. On `0x80070057` (no such
process), `0x80070005` (denied) or any other open error, read the system process list: alive when a process with that
pid and creation time is listed (research, "Reading elevated Claude Code sessions"). The list call fails: Unknown.
Unknown keeps the last state, is logged and retried on the next tick, and never deletes a file or starts a restore.

Guard:

-  A separate process outside the tray's process tree, so Task Manager does not list it under the tray and End task on
  the Wakeshot group does not end it: the tray starts it with `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` set to the shell's
  Explorer (the process of `GetShellWindow`). A Medium process may use Explorer as the parent (tested, research "Process
  opens, the system process list and exit waits"). Not verified: how Task Manager then groups the guard (checklist 4).
  If it fails: a short-lived launcher that starts the guard and exits; if End task still ends both, the gap list below
  covers it.
- The tray keeps the guard's handle from `CreateProcess`, waits on it, and starts a new guard if it ends while anything
  is owned.
- Each guard gets its own stop event, `Local\Wakeshot.GuardStop.<tray pid>.<n>`, named on its command line, so an
  event left set never stops the next guard.
- Opens the tray with exactly `SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION` (rights tested, research "Reading
  elevated Claude Code sessions"), checks the start time, waits on the handle and on its stop event. Tray gone with a
  journal left that names this tray as its owner: run the restore routine (with the retries above), log, exit. A journal
  that names another tray: exit. A corrupt journal names no one, so the guard leaves it; the RunOnce value is still set,
  and the next sign-in's restore mode sets it aside (restore step 1; the Store build has no RunOnce value, so there its
  next tray start does). Stop event: exit. Tested with the tray ended by pid during a hold on an active plan copy: the
  copy was back 63 to 87 ms after the end, the RunOnce value gone, the guard's exit code 0 (research "End to end on real
  settings: holds, user changes, quit and the guard").
- No hang check (change it when a tray hang shows up in a test or a report).
- Velopack kills the guard with the tray on update, uninstall and Setup.exe over an install; the hooks restore
  (section 6).
- The tray passes its data and journal folders on the guard's command line (full paths), and the guard restores the
  journal there, whatever its own identity says; without them it uses its build's folders (`recovery::guard_data_dir`).
- The tray passes its build too, last: `build=github`, or `build=store:<package full name>`. Every rule of the guard
  that depends on the build follows it, never the guard's own identity: a Store guard's token has no package (seen:
  `GetPackageFullName` on its handle gives 15700), while `GetCurrentPackageFullName` reads the process's own memory
  and may still say the package (research "The Store guard's identity, read from inside and from outside"). A line
  without it, from an older tray, is the GitHub build's. A build the guard does not know is logged and never stops
  it: it waits and restores as always, clears no RunOnce value and starts no tray.
- Store build: removal and a Store reset end the package's processes but not a process started with Explorer as its
  parent, so the guard lives on, and its power writes still work (seen with the real package; research "Store build end
  to end (2026-11-27)"). Its log is in LocalState, which removal deletes: the log opens its file for each line and makes
  no folder (`log.rs`), so the guard keeps nothing open there and its later lines are dropped. Its restore clears no
  RunOnce value: the Store build sets none, and the real one may be a GitHub leftover's (shown by unit tests only). The
  give-up after 2 minutes of failed restores differs too. Before it starts a tray it reads `GetPackagesByPackageFamily`
  for the family on its line twice, 5 s apart (`PACKAGE_RECHECK_MS`; a Store reset read 0 for about 0.4 s while the
  package stayed), and only when both say the package is gone it starts no tray, logs an error, keeps the journal and
  exits. A read that fails counts as installed. Otherwise it asks Explorer to open the package's app
  (`shell:AppsFolder\<family>!App`, as Start does), never the exe by its path, whose token would have no package.
  Explorer gives no answer, so a start that opens nothing looks the same to the guard: it exits 1 and the journal stays
  for the next tray start, as after a start that fails. Change it, to go on retrying until a tray's window shows, when a
  log shows a give-up with no tray start after it. Both ends seen with the real package (same section): after a removal
  no tray start, and the journal kept; after a reset, with another tray running, the opened one found it and exited, and
  with none, a Medium tray with the package identity and no arguments came and restored. Store policy 10.2.7's "exits
  after its restore" holds: a guard already exits after its restore or its stop event.

Logon restore: while anything is owned, `HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce` value `WakeshotRestore`
runs `wakeshot-tray.exe --restore` at the next sign-in, also with start at login off. Windows deletes the value before
it runs the command (Microsoft, "Run and RunOnce Registry Keys"), so the restore mode must not write to that key, and
its retries (step 7) are the only second chance. Explorer runs RunOnce once per sign-in, after every Run entry (39 to 65
s after sign-in on the test laptop, research "Manual power checks: sleep, a closed lid, sign-out and RunOnce"), so a
value the tray sets before that pass is run by that same pass: restore mode finds the owner alive and exits, and the
value is gone. So the tray sets it again before each plan read, apply and restore while `journal.json` reads and holds a
known entry, as it replaces a guard that ended (`PowerExecutor::keep_guard`; a value that is there and right is only
read): it is back within one plan read, 10 s while anything is owned. This holds whatever the journal's owner: a
leftover of another tray that this tray cannot restore yet (owner alive or Unknown, or a restore that keeps failing)
gets the value too, so the next sign-in still restores it if this tray dies first; restore mode checks the owner, so for
a live or Unknown one the value costs only a start that exits. Only a journal this tray owns gets a guard (a guard waits
on this tray). Picked over a logon task: one value, no task XML. Tested (research "Manual power checks: sleep, a closed
lid, sign-out and RunOnce"): restore mode's start from RunOnce, its journal read, its owner check, and its restore of a
gone owner's journal at sign-in (checklist 5, one sign-in, 2026-11-04). Shown only by tests: a hold that starts before
its sign-in's RunOnce pass gets the value back at its next plan read.

The Store build has no RunOnce value: a packaged app's HKCU writes go to its private hive, which Explorer never runs
(seen in a test package, research "MSIX: removal and update while the app runs"), so `store::AutoStart` is off there
and writes, reads and removes nothing. A leftover journal is restored by the tray's own startup restore (startup step
6) at its next start (the startup task at sign-in, while the user's switch for it is on), by the guard while it
lives, or by a reinstall. Removal and a Store reset send every top-level window `WM_QUERYENDSESSION` with
`ENDSESSION_CLOSEAPP`, then `WM_ENDSESSION` and `WM_CLOSE`, and end what is left after about 30 s (seen in a test
package), so the tray runs its end-of-session restore (section 4, "Tray threads") and the guard follows. Seen with the
real package (research "Store build end to end (2026-11-27)"): at a removal, and at a reset, during a hold the values
were back 0.11 to 0.12 s after the call, the tray stopped its guard and exited 0, and the journal and its folder were
gone; a frozen tray was ended by Windows after about 33 s, and the guard restored 0.03 to 0.12 s later; a journal that
every restore failed on before a removal was restored by the tray of the next install. Not tested: the startup task's
own start at a sign-in, a Store-signed package, build 26100.

Gap left. In these cases nothing restores for a while, so the lid action stays Do nothing and battery sleep Never, and
a closed laptop at the sign-in screen does not sleep (accepted; the README says so). Until the next sign-in:

- an OS crash or a power cut during a hold: a restore before sign-in would need a boot-time task, and that needs admin
  (not verified);
- the user picks "Shut down anyway", or Windows ends the session, before the end-of-session restore finishes;
- End task ends the tray and the guard together, if the guard's own parent does not keep them apart (checklist 4).

Longer, until Wakeshot next starts (a manual start, or the next sign-in when start at login is on), because Windows
deleted the RunOnce value before restore mode ran:

- restore mode fails for 2 minutes at sign-in and the tray it starts fails to start;
- restore mode panics (it aborts, with no retry and no tray start).

Also until Wakeshot next starts, since there is no RunOnce value then: an OS crash, a power cut, or End task on tray
and guard together in the up to 10 s between a sign-in's RunOnce pass and the tray's next plan read ("Logon restore"),
while the tray cannot write the value back (each command logs it), or while `journal.json` does not read (the tray
then knows nothing of the file and skips the value; such reads fail rarely and briefly). Stronger, not built: keep the
last read's answer and, on a failed read after one with a known entry, still set the value (a stale value is harmless:
restore mode finds no journal or a live owner); change to it when a log shows journal reads failing for longer than one
plan read.

Until a reinstall, with no warning: an uninstall during a hold whose restore fails for the hook's whole 25 s. The exe
is gone, hooks show no UI, and the uninstall removes the RunOnce value; the journal stays, so a reinstall's install
hook restores.

Until the next tray start resets them to Windows' defaults: a journal file that reads but does not parse, met by the
guard, restore mode, the install or updated hook or `wakeshot restore` (restore step 1). The log holds the old values.
The uninstall hook resets at once, since no tray starts after it. The reset covers the sleep route's 1-minute timeouts
too, so a lost journal while they were in force ends at the defaults. A reset with a failed call, or one that did not
get the journal mutex in 10 s, is not tried again in that run: its notice says to set the values by hand, `.corrupt`
stays, and each later start resets what is left, with the notice, until one works. Meanwhile a GitHub tray does not hand
over to the Store build, as with a restore that keeps failing. A reset that ran twice (a stop right before its mark)
changes only what holds exactly a value Wakeshot writes by then: a user's own Do nothing, Never or 1 minute set in
between goes to the default, as at any reset, with the notice. A `.corrupt` whose rename to `.seen` fails after its
reset is deleted instead; when it cannot be deleted either, each start resets again, which finds nothing to set and so
shows no notice (but for such a value of the user's own), and a GitHub tray stays until the file can go. One left by
`wakeshot restore` while a tray ran is reported only at that tray's next start; the late reset is kept, since nothing
else would ever take back the values that file named.

The Store build's own gap list. With no RunOnce, the cases above that wait "until the next sign-in" wait until the
tray next starts, which is the next sign-in while the startup task is on; restore mode's cases do not apply. Beyond
that:

- Start at sign-in off (the user's switch in Settings > Apps > Startup): a leftover waits until the user opens
  Wakeshot.
- A removal or a Store reset during a hold whose tray restore and guard restores both fail: the journal stays in
  `%USERPROFILE%\.wakeshot` (section 6) until a Store reinstall, whose tray restores it; the GitHub build never restores
  it, and a reset of its own leaves what it names (section 3). After a reset the next tray start restores it too. A
  guard that gives up after a removal starts no tray. Where a tray ran, Windows starts it again at that reinstall, or
  right after the reset (section 4, "Tray startup" step 2), so neither waits for the user to open Wakeshot (seen).
- An update: `defer` means an update never closes the app (section 6, "The Store build's package"). If anything does
  close it, Windows starts it again with `--restarted` (Learn: once it ran 60 s); that tray restores a leftover at
  start.
- A roaming profile could carry `%USERPROFILE%\.wakeshot` to another PC (not tested; the folder exists only while
  settings are overridden). Change it when a report shows it.

### Lock and hibernate

- Lock: `LockWorkStation` (tested, returns in 0.5 ms). When: episode flow. The exception "no lock when sign-in after
  sleep is Never" waits for a test that shows which stored value means Never. There is no test account on the test
  laptop, so v1 always locks at lid close while holding.
-  Hibernate, on its own thread: check again right before the call: the lid is closed (a fresh lid registration; its
  first callback came at once in a test program, research "Lid notification", but Microsoft says it comes only once a
  lid device and its state are known, so the thread waits at most 2 s and an unknown lid never hibernates), input idle
  still at least 5 minutes with no resume since the countdown started, and for the Floor reason still on battery and
  under the floor. Then SeShutdownPrivilege (works from a process started by Explorer, tested) and
  `IsPwrHibernateAllowed`, then the "going to sleep" sound (the thread waits at most 3 s for it,
  `SoundPlayer::play_and_wait`; a failed sound is logged and the run goes on), then the lid once more (open or no
  answer: no hibernate, so a user who hears the sound can open the lid to stop it; an agent turn that starts during the
  sound is not seen, since nothing cancels the thread), then `SetSuspendState(TRUE, FALSE, FALSE)` (hibernates here,
  returns only after resume, tested). The two checks come before the sound, so a PC with hibernate off never plays
  "going to sleep" and then stays awake. Not allowed or failed: a notice; the hold's settings are already restored and
  the sleep route's 1-minute timeouts stay, so Windows most likely sleeps the laptop once nothing holds it (inferred;
  with the lid closed not tested, checklist 2); with the lid still closed the core then locks it whenever it is left
  idle (section 3, "Countdown"). A hibernate is the sleep route's fallback, 5 minutes after the short timeouts.
- Sleep check (`Command::SleepCheck`, `power::hibernate::run_sleep_check`), on the same thread: the lid, input idle
  and the floor as above, the sound, the lid once more; no privilege, no hibernate check, no call. An unknown lid is
  logged and the check goes on. It answers `Done(SleepCheck)`; on `Ok` the core writes the short timeouts.
- One hibernate thread at a time, a sleep check included: the dispatcher starts none while one runs, from its start to
  its `Done`, since a second could put the PC down again as soon as it wakes. The thread's last act posts that end; a
  post the full queue refuses (1816) is tried again every 1 s, up to 60 tries, and any other error ends the tries with
  a warning. A thread that cannot start is fed as `Done(Hibernate(Failed))` at once, not posted, and a sleep check that
  cannot start as `Done(SleepCheck(Ok))`: the core checked the lid, idle and floor before it asked, so only the sound
  and the second look are lost (`app/dispatch.rs`, `app/tray_mode.rs`).

### OS events

| Signal | API | Tested here |
|---|---|---|
| Lid | `PowerSettingRegisterNotification(GUID_LIDSWITCH_STATE_CHANGE)`, callback | yes: Medium token, no window, first value at once |
| AC or battery; battery percent | `GUID_ACDC_POWER_SOURCE`; `GUID_BATTERY_PERCENTAGE_REMAINING` | yes |
| Active plan | `GUID_ACTIVE_POWERSCHEME` | yes, 4 ms |
| Suspend, resume | `PowerRegisterSuspendResumeNotification` | yes: `PBT_APMSUSPEND`, `PBT_APMRESUMEAUTOMATIC` |
| Lock, unlock; console left and back | `WTSRegisterSessionNotification`, `WM_WTSSESSION_CHANGE` (`WTS_SESSION_LOCK`, `_UNLOCK`, `WTS_CONSOLE_DISCONNECT`, `_CONNECT`); `WTSGetActiveConsoleSessionId` at start | lock and unlock: yes (2026-11-04); console left and back: no (checklist 11) |
| Sign-out, shutdown | `WM_QUERYENDSESSION`, `WM_ENDSESSION` on the hidden top-level window | sign-out: yes (checklist 6); shutdown: no |
| Input idle | `GetLastInputInfo` on each tick | yes |
| Folder changes | `ReadDirectoryChangesW`, overlapped | yes: several folders on one thread, the data folder, `holds\` and each agent folder (`watch/thread/tests.rs`; at most 60 folders, `watch/dir.rs` `MAX_FOLDERS`) |
| Process exit | `RegisterWaitForSingleObject` on a process handle, registered by the watch thread | the wait itself yes; the pool wait not tested |
| Theme | `WM_SETTINGCHANGE` "ImmersiveColorSet"; compare registry values after the broadcasts settle | yes |
| Taskbar restart | `TaskbarCreated` | yes |

### Tray, notices, sounds

-  Icon: `Shell_NotifyIcon` with `NIF_GUID` and version 4 (tested). The exe has a Common Controls 6 manifest (needed for
  `LoadIconMetric`) and per-monitor v2 DPI (tested). Reload the icon on `WM_DISPLAYCHANGE` and `TaskbarCreated`, not on
  `WM_DPICHANGED`: the hidden window never got that one when the primary display changed (research, "Tray, menu and
  notifications", "`LoadIconMetric` follows the system DPI"). Icon art for each taskbar mode, high contrast and scale is
  drawn in code (`tray::art`). Pick the glyph from the registry (`SystemUsesLightTheme`), not from cached uxtheme
  values. Each build has its own fixed GUID (`tray::icon::IconKind`): the GitHub build's `Product`, the Store build's
  `StoreProduct` (`1403db9d-c481-40ca-b03d-dd7c2a70e8b2`). Windows keeps one settings entry per GUID, the pin in it,
  and in a test package moved that entry to each new exe path through package updates, so the Store build keeps its
  pin across Store updates; an icon without a GUID got a new entry, and lost its pin, at each update (research "MSIX:
  startup task, alias, deferred updates, restart, bundle and tray icon"). Learn says a GUID used from a second exe path
  fails unless both exes are signed by the same company, so the two builds never share one.
- Menu: the `MenuView` seam (section 2), built fresh on each open. In v1 it opens only from a click on the icon. A menu
  opened by code (a hotkey, a notice click) may not close on an outside click (research, "Menu details"), so any such
  path needs that fix and a check on screen.
- Notices: `BalloonNotifier`, tray balloons (`NIF_INFO`). Tested: Windows 11 shows them as toast banners with no app
  registration, while an unregistered toast shows no banner. Windows files a balloon under the tray's app id. An
  installed tray has `velopack.HaikAsatryan.Wakeshot`, which the hooks register for the header's name and picture
  (section 6, "The notice header"). A tray run from `target\` gets the shell's generated
  `NotifyIconGeneratedAumid_<NotifyIconSettings id>`, under which the shell stores no balloon, so its on/off switch
  most likely follows the icon's settings entry (research, "Balloon"). With the key registered, the installed tray's
  header shows the Wakeshot icon and name from both start paths, the Start menu and the exe itself as the Run value
  starts it, and Windows files each balloon as a banner-only toast (`bannerOnly="true"` in its notification
  database) that Win+N never lists (research, "Screen session of 2026-11-05"). So the uninstall clears no stored
  balloon: it removes the app id key, and Windows' own `Notifications\Settings` key of the id stays (section 6).
  Never count balloon events: `NIN_BALLOONTIMEOUT` came twice in the same millisecond (research, "Balloon"). A
  successful call never proves the user saw a notice. A balloon click (`NIN_BALLOONUSERCLICK`): a synthetic click on
  the banner gave its notice's action about 20 ms later, and a click on the older of two banners gave no click message
  at all (research "Tray UX: notices", "Click" and "Pair"). So the tray shows one banner at a time
  (`BalloonNotifier::one_banner_at_a_time`), and each click stays with its own banner: a notice that comes while a
  banner is up waits until that banner ends (`NIN_BALLOONTIMEOUT`, `NIN_BALLOONHIDE` or its click), or until it has
  counted as up for 60 s with no such message; a gone message within 500 ms of the show ends nothing (the doubled
  message above). The Store build's balloons are filed under the package's app id, with no key to write (seen in a
  test package, whose header showed the exe's name). The real package's header is "Wakeshot" with the package's logo,
  and the title and body are the notice's own (seen, research "Store build end to end (2026-11-27)"). A notice
  the shell refuses is tried once more after 1 s, at once if the icon was added during the call (a refusal seen right
  after a resume, research "Notice retry"); the notifier logs the retry and its outcome. Refused again (the icon is
  not added yet, as at a sign-in before the taskbar exists, or Explorer restarts), it is kept, in order and once
  each, and shown again through the IO thread when the icon is added (`BalloonNotifier::icon_added`); one shown again
  skips the core's rule that holds notices while the session is locked.
- Change to registered toasts when a notice needs buttons. Then uninstall must clear the stored toasts
  (`ToastNotificationManager.History.Clear`, not tested) before deleting the app id keys, the toast icon's colours
  need a check on screen (R and B showed swapped; the method is in research.md), and a different `DisplayName` should
  be tried once to see which name Windows shows.
- Sounds: the `SoundPlayer` seam and its device rule (section 2).

## 6. Files

The GitHub build's data folder is `%LocalAppData%\Wakeshot`, never inside Velopack's install folder
`%LocalAppData%\HaikAsatryan.Wakeshot` (pack id `HaikAsatryan.Wakeshot`), which Setup.exe over an install deletes
with no hook (research, "Distribution"). The pack id cannot change after the first release.
Velopack accepts the dot: pack, install, updates, Setup.exe over an install and uninstall all worked with it (tested,
research "Velopack checks for Wakeshot", point 1).

The Store build keeps its files apart from the GitHub build's (`store::DataDir`):

| File | GitHub build | Store build | After a Store removal |
|---|---|---|---|
| `config.json`, `state.json`, `holds\`, `restore-request.json`, `logs\`, `agents\`, `agent-hooks.json`, `journal.json.corrupt.seen` | `%LocalAppData%\Wakeshot` | the package's LocalState, `%LocalAppData%\Packages\Haik.Wakeshot_ys8fx5e73rvh0\LocalState` | deleted by Windows |
| `journal.json`, `journal.json.corrupt` | `%LocalAppData%\Wakeshot` | `%USERPROFILE%\.wakeshot`, a hidden folder | there only if every restore failed, or a damaged one's reset failed or did not run; the folder goes when its last file goes |
| Run value, RunOnce value, Path entry, notice app id key | under HKCU | none: the startup task, the alias and the package's app id (section 6, "The Store build's package") | |

Why: LocalState is a real folder that every process sees the same way (the tray, the guard, the CLI through the alias, a
user's script, the editor Open log starts): in a test package an unpackaged Medium process made, renamed and deleted
files there, and the app's `ReadDirectoryChangesW` saw each change (research "MSIX: children, named objects, LocalState
and reset"). Windows deletes it at removal, so a normal removal leaves nothing (Store policy 10.2.7). The journal is the
one file that must outlive the package: a guard that restores after removal, a Store reset (which empties LocalState)
and a reinstall all need it, and a race with the removal's own deletion must never decide whether settings come back. A
file a packaged app writes in the profile outside AppData is real and stayed through three resets and two removals
(seen). The journal folder exists only while settings are overridden: the journal clean-up deletes it once it is empty,
and each journal save hides it again. `.corrupt.seen`, the last copy of a corrupt journal's bytes once its reset ran,
stays in LocalState, so the profile folder goes with its last journal file; a `.corrupt` whose reset did not run stays
in the profile. LocalState's path comes from the documented layout, not from WinRT `ApplicationData` (equal in the test
package; change it when a Windows build moves LocalState). The guard, which a removal does not end, keeps no file open
there (the log opens its file for each line, with delete sharing), and a removal deleted LocalState while the guard ran
on (seen with the real package); a file held without delete sharing kept its LocalState folder after a removal (seen in
a test package). Neither build writes or restores the other's journal; the reset of a lost one only reads it (section
3), under the `Local\Wakeshot.Journal` mutex, which serializes both builds. `--dry-run` uses `dry-run` under each
folder; a debug build's `WAKESHOT_DATA_DIR` holds everything, the journal too.

Every file is UTF-8 JSON with `"version": 1`. A reader takes its own version and older ones. A file with a newer version
is ignored and logged, and never written over (the tray's menu then changes Automatic for this run only, and `wakeshot
automatic` refuses with a message); the journal is the one exception (below). The reader reads `VersionProbe` first, so
a newer file whose fields changed shape is still recognized as newer. Writes go to a temp file, flush, then
`MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`. That move gives 5 while a reader has the target open, so
`store::write_atomic` then renames by handle with POSIX semantics (`SetFileInformationByHandle(FileRenameInfoEx)`), as
Rust's `std::fs::rename` does; that works while the reader shares delete (tested, research "Files, the registry and
named mutexes"). What a power cut right after the move leaves: not tested. The temp file,
`<name>.<pid>.<n>.<16 hex>.tmp` (`store::temp_target` reads the shape), is made with `CREATE_NEW` under a name with a
random part, so a hard link another process planted at that name is never written through; a name that exists is
skipped for a new one, three in all, and nothing is deleted to free one, so a temp file a crash left stays
(`agent-hooks.md`, "The hook command", step 5). A junction over the folder can still redirect the write
(`agent-hooks.md`, "Known risks"), so file work in a folder a Medium process can change runs at Medium (section 12); an
elevated `wakeshot run` keeps that gap (not checked).

| File | Written by | Content |
|---|---|---|
| `config.json` | tray (menu), CLI | `{ "version": 1, "automatic": true }` |
| `holds\keep-awake.json` | tray (menu), CLI | hold format; `pid` and `procStart` are the tray's, so Keep awake ends with the tray (sign-out, restart) |
| `holds\run-<pid>.json` | `wakeshot run` | hold format; `pid` is the child's, so the hold outlives a wrapper killed by an update |
| `holds\<any>.json` | any tool or script | hold format (the user doc is `docs/hold-files.md`) |
| `restore-request.json` | CLI | `{ "version": 1 }`; the tray restores and deletes it |
| `state.json` | tray, on change (1 s debounce) | tray pid and start, Automatic, what holds, what is overridden, stepped back |
| `journal.json` | IO thread and every restore, under `Local\Wakeshot.Journal` | owned keys (below) |
| `logs\wakeshot.log` | every process | text log (section 8) |
| `agents\<agent>\<chat>.json`, `problem.json`, `blocked.json` | `wakeshot hook <agent> <event>` at Medium, under `Local\Wakeshot.AgentHooks` | one agent chat that works, or a hook input problem (`docs/agent-hooks.md`, "The files it writes"); the tray only reads them |
| `agent-hooks.json` | installed tray at start, at Medium (`agent_hooks::at_start`) | `{ "version": 1, "cursor": "added" }`: `added` once Wakeshot added an agent's hook folder, `removed` once it found that folder gone, so it never adds it again; a v1 start, which adds no folder, drops an `added` mark once that folder is gone (`agent_hooks::retire`); marks of agents a version does not know are kept. A file that does not read as version 1 adds nothing and stays as it is. Goes with the data folder at uninstall |

Hold format:

```json
{ "version": 1, "pid": 4242, "procStart": "134381211391959336",
  "reason": "nightly backup", "expires": "2026-11-03T18:00:00Z", "screen": false }
```

- `pid` is required. `procStart` is optional: the process creation time as a FILETIME decimal string, the same form as
  Claude's status files. If it is missing, the process counts only if it started at or before the file's last write
  time: a process that started later cannot be the writer, so a reused pid never counts. The check keeps no state, so
  it holds across a tray restart.
- `reason` (optional) shows in the tooltip and the log, cut to 60 characters. `wakeshot run` writes only the program
  name, never the full command line, which may hold secrets.
- `expires` (optional, UTC). `screen` (optional) counts only in `keep-awake.json`: `product.md` holds the display
  only when the user asks through Keep screen on.
- `HoldFile.expires` stays text. `holds::file` parses it (RFC 3339, `Z` or an offset) and formats it for Keep awake
  (UTC, whole seconds) in its own code: no date crate.
- A hold counts while its process is alive and before `expires`. A file whose process is Gone is deleted; Unknown
  keeps the file and the last state (section 5, "Liveness").

Journal format:

```json
{ "version": 1, "owner": { "pid": 9120, "procStart": "134381211391959336", "session": 1 },
  "entries": [ { "plan": "381b4222-f694-41f0-9685-ff5bb260df2e", "key": "lidAc", "original": 1, "written": 0,
                 "restored": false } ] }
```

- An entry exists while the key is ours, and while its restore waits for `PowerSetActiveScheme` (`restored`). An empty
  journal is deleted.
- One file, no second copy: the atomic write with write-through covers a torn write. Change it when a lost or corrupt
  journal shows up in a test or a report.
- The entry fields above are frozen: a later version only adds fields, and every version restores the entries whose
  `key` it knows, also from a newer journal, so a downgrade (winget can install an older version) still restores.
- Keys: `lidAc`, `lidDc`, `sleepDc` (a hold), and `sleepAc`, `videoIdleAc`, `videoIdleDc` (the sleep route's
  1-minute timeouts; `sleepDc` too, with `written` 60).

Agent files are only read, never written (section 7). Every open of `watch::read` shares read, write and delete, and
a source's name filter runs before any open; lock files are listed, never opened. A `Recent` file (VS Code chat
sessions) last written more than 24 hours ago, and before the tray started, is not opened until it changes; it is read
whole, up to 64 MiB (`watch::read::RECENT_CAP`). A `Query` (OpenCode's `opencode.db`) opens the database read only
through Windows' `winsqlite3.dll` (`sqlite.rs`), and only while the db, its `-wal` and its `-shm` exist; SQLite's own
opens share read and write only, so an agent's delete or rename of those files fails while a read runs. OpenCode
leaves the `-wal` and `-shm` after a crash and after a clean stop, and each read then rebuilds the `-shm`, so only a
change notice of the db or its `-wal` runs a query at once, and the poll reads only after the `-shm`'s first 48 bytes
changed; those 48 bytes are read with every sharing flag. The queries name only the session and schedule tables
(section 7).

Registry values the GitHub build writes, all under HKCU, all removed by uninstall (the Store build writes none):
`...\CurrentVersion\Run\Wakeshot` (start at login, set by the install hook; its data is the quoted tray exe and
`--signin`, so the tray knows a sign-in start, section 4, "Two builds on one PC"); `...\CurrentVersion\RunOnce\WakeshotRestore` (only while overriding);
`Software\Classes\AppUserModelId\velopack.HaikAsatryan.Wakeshot` with `DisplayName` "Wakeshot" and `IconUri` naming
`current\wakeshot-notice.png` (the notice header's name and picture, set by the install and updated hooks). Windows
itself writes `Control Panel\NotifyIconSettings\<id>` for the icon, a `NotifyIconGeneratedAumid_<id>` key for the
balloons of a tray run from `target\`, and `...\Notifications\Settings\velopack.HaikAsatryan.Wakeshot` for the
installed tray's balloons; uninstall leaves these. `store::AutoStart` is the one code that writes or removes the Run
and RunOnce values (the hooks and the journal call it), and at uninstall it also removes the Run value's
`StartupApproved` switch value; `install` keeps only the Path entry;
`notify::NoticeAppId` is the one code that writes or removes the app id key.

The notice header: `VelopackApp::run` gives every start of an installed tray (Start menu, Run
value, restart after an update) the explicit app id `velopack.HaikAsatryan.Wakeshot`, the Start menu shortcut's id, and
Windows files the balloons under it. With no key for that id the header showed a plain white square. So the package
ships `wakeshot-notice.png` (48 px, the app icon's flat drawing from `tray::art`, kept equal to `assets/` by a test,
`docs/brand.md`) beside the tray exe, and the hooks write the key that names it; Velopack puts the file in place and
removes it with the app. A tray run from `target\` has no explicit id and keeps the shell's generated one; so does a
dry run from `target\`, while a dry run started from an installed copy gets the real id (research "The notice header's
icon and the app id key").

Velopack hooks (`hooks.rs`): the registry steps come first and the restore last, so a restore that hangs until
Velopack's kill never leaves a Run value or a Path entry that names a deleted folder. Install (also Setup.exe over an
install) writes the Run value, adds the CLI folder to the user Path and writes the notice app id key; updated adds the
Path entry and writes the key (so an update from a version without it gets it). Updated rewrites the Run value only
from the form versions before 1.0.0 wrote, the quoted exe alone (compared without case), to the form with `--signin`;
a missing value stays missing, so one the user removed stays removed, and any other command stays as it is; a read or
write that fails leaves the value as it was, with a warning. The user's switch in Settings > Apps > Startup is a value
of its own under the same name, which keeps its bytes when the Run value's data changes (seen with a throwaway value;
that the next sign-in then skips the entry: not tested, research "Two builds on one PC: the sign-in start and the
Store CLI"). A tray exe before 1.0.0 refuses `--signin` and exits 2, so a downgrade that kept the new value would start
no tray at sign-in; Setup.exe of an older version runs its own install hook, which writes the bare form again (seen:
0.1.0's Setup over 1.0.0, silent, with no version check and no question; 1.0.0's Setup over 0.1.0 writes `--signin`;
research "Two builds on one PC: the handover live"). An update, not a Setup run, from a real 0.1.0: not tested.
Both then run the restore routine if a journal exists and its owner is dead. Uninstall removes the Run value, the
RunOnce value, the Path entry, the notice app id key and then the agents' hook folders
(`HookEnv::remove_agent_hooks`, section 12) first (the files they name are being removed, so RunOnce goes even when the
restore then fails), and right after the Run value its `Explorer\StartupApproved\Run\Wakeshot` value: Windows writes
that one for the Settings > Apps > Startup switch, install and updated leave it, so an off switch outlasts `winget
upgrade`, and uninstall removes it, so a later install starts as on a new PC. Then it restores, then cleans the data
folder: after a restore that worked or found no journal, `%LocalAppData%\Wakeshot` goes whole; otherwise `journal.json`,
a `journal.json.corrupt` whose reset did not work, and `logs\` stay (section 5, "Gap left"). A failed restore is tried
again every 2 s until the hook's inner limit, counted from its start: 25 s for install and uninstall, 10 s for updated
(section 5, restore step 7). An owner that is alive or Unknown, or a journal that does not parse or holds only a newer
version's entries, ends the tries at once with one log line; the journal stays as it is, but for one that does not parse
at uninstall: no tray starts after it, so the hook runs the tray's lost-journal reset (`power::journal::reset_locked`,
`damaged`), each lid, sleep and screen value at exactly Wakeshot's goes to the plan's Windows default and the file goes
aside, with log lines only, and `logs\` stays for the old values. The same for a `journal.json.corrupt` set aside before
the hook, after the restore and only when that left no entry of `journal.json` in force. What the Store build's journal
names stays, as that build's tray may hold it (section 3). The obsolete hook only logs. Updates apply only when nothing
holds and nothing is overridden. Tested on a real install with a local feed: a downloaded update did not apply for 120 s
while Keep awake held; after Keep awake off the plan copy came back, then the update applied and Velopack started the
new tray. Setup.exe over the install and an uninstall, each during a hold, put the copy back through the hook (checklist
14; research "Update end to end: a local feed, the wait for holds and Setup over a hold"). The `current` folder keeps
its path across updates, though the folder itself is new each time, so Run, RunOnce and Path can point at it (tested,
research "Velopack checks for Wakeshot", point 3). Accepted (the README says so): `winget upgrade` runs Setup.exe
silent, which does not start the app, and a hook cannot start it (`research/distribution.md`), so after such an upgrade
Wakeshot is off until the next sign-in or a manual start.

The Store build's package (`packaging/msix/`): one `.msix` per CPU, packed by `pack-msix.ps1` from
`AppxManifest.template.xml` with the Store-feature exes, and a bundle of both. Identity `Haik.Wakeshot`, publisher
`CN=FB1CFE2F-1735-4355-ACAD-29AD439EAEE3`, family `Haik.Wakeshot_ys8fx5e73rvh0`, version `MAJOR.MINOR.PATCH.0` (the
Store keeps the fourth number). `Windows.Desktop` with `MinVersion` 10.0.26100.0 (Windows 11 24H2) and
`MaxVersionTested` 10.0.26300.0. One app: `App`, the tray (`packagedClassicApp`, `mediumIL`), with the startup task
`WakeshotStartup` (`Enabled="true"`) and the app execution alias `wakeshot.exe`, whose extension names
`Executable="wakeshot.exe"`, as Windows Terminal declares `wt.exe`. One app, because Partner Center refused the bundle
with the command as a second, hidden app (`research/distribution.md` section 7, "Partner Center refused the hidden
second application"). The only capability is `runFullTrust`; the language is `en-us`; the logos come from `tray::art`
(`docs/brand.md`).

- Start at sign-in: Windows keeps no state for the startup task until the tray app's first start, which turns it on,
  and it stayed on through an update (seen with the real package; a `wakeshot` call through the alias before that
  start turned nothing on, with the alias on a second app and with it on `App`, research "The alias on the one app,
  sideloaded (2026-12-01)"). No toast came with it (seen in a test package and with the one-app package). A start by
  the task at a sign-in: not tested. Only the app that declares the task can read it: from a second app of the package
  the `StartupTask` calls failed with E_INVALIDARG (seen). The CLI is now in the app that declares it, where those
  calls are not tested, so code that reads or changes the task stays in the tray. The user's switch in Settings > Apps
  > Startup wins.
- Updates: `<uap17:UpdateWhileInUse>defer</uap17:UpdateWhileInUse>` in `<Properties>`, which needs build 26100, hence
  the `MinVersion`. While the app ran, a plain and a forced `Add-AppxPackage` both failed with 0x80073D02, and the app
  got no message; only `-DeferRegistrationWhenPackagesAreInUse` applied the update, at the next start (seen in a test
  package, research "MSIX: startup task, alias, deferred updates, restart, bundle and tray icon", and with the real
  package, whose tray held on through all three and ran the new version at the start after Quit, research "Store build
  end to end (2026-11-27)"). So an update waits until Wakeshot next starts (sign-in, restart, or Quit and open), even
  when nothing holds, and never ends a hold. Which path the Store itself takes: not tested. The Store sends no message
  for a deferred update, so the tray has no update code; its log says "the Microsoft Store updates Wakeshot" at each
  start. Change it when users report old versions: then an in-app restart to update while nothing holds.

## 7. Sources

```rust
pub struct SessionFacts {
    pub key: SessionKey,          // source plus its own id
    pub liveness: Liveness,       // Process { pid, start: FileTime }
                                  // | AnyProcess { image: &'static str, lock_file: PathBuf }
                                  // | ImageSince { images: &'static [&'static str], since_wall_ms: Option<i64> }
    pub activity: Activity,       // Working | Waiting { since_wall_ms: Option<i64>, remote } | Idle
                                  // since_wall_ms None: no statusUpdatedAt in the file; the parser has no
                                  // clock, so the core keeps the time it first saw waiting
    pub timers: Vec<i64>,         // next due times, wall ms: jobs, wakeups, Monitor timeouts
    pub open_tasks: u32,          // background tasks with no known end, seen open in the transcript
    pub label: &'static str,      // "Claude Code"
    pub format: FormatHealth,     // Ok | Unreadable(&'static str) | UnknownValue(field, value)
                                  // Unreadable takes a fixed text, so file content cannot reach the log
}
```

- The watch thread owns the parsers: it feeds whole status files and appended transcript bytes, asks each source
  which files it wants, checks liveness (the adapter, never the parser), and posts one snapshot per source.
- The core turns facts into holds and deadlines. Parsers never decide policy, so one fake clock tests all timing.
- Unknown format: `Unreadable` (still not parsed after one retry 200 ms later) gives no signal for that session.
  `UnknownValue` for Claude's `status` counts as working while the process lives (`product.md`, UX). Both
  show the "update Wakeshot" notice once per Wakeshot start for each agent, plus a log line; the tooltip does not
  repeat it.
- Parsers read only the listed fields. Prompts and other text are never stored or logged. Claude's `.key` files are
  never opened: names are filtered before any open.

What a source can ask the watch thread for (`WantedFile`; the full rules are in `sources.rs`):

- `Folder` (whole files: Claude status files), `Names` (listed, never opened: lock files), `Tail` and `FindTail`
  (appended lines; for `FindTail` the file found first stays the one read).
- `FindNewest`: of the files whose name the source's `matches` passes, the newest by modified time
  is tailed; on a switch the old file is fed `Gone`, then the new one from its start. The folders are listed again on
  each read, once per call for one root. Codex follows a reverted thread's `..._<rollout id>.jsonl` with it.
- `Recent` (VS Code rule 3): whole reads of the files `root\<levels>\<sub>\<name>`, only those
  written since the tray started or in the last 24 hours, again on each change, `Gone` on delete, and one more read
  200 ms later on `RetryOnce` (a last line cut by a write). The listing's size and write time tell a changed file, a
  hash of its bytes an unchanged one, so a big file is not kept in memory. The root is watched with its subtree.
- `Query` (OpenCode): read-only SQL on a SQLite database through `sqlite::query`, fed as JSON
  (`{"rows":[...]}` or `{"error":"<kind>"}`) under `FileId::query(db, name)`. It runs only while `<db>-wal` exists:
  on a change notice of `<db>` or `<db>-wal` in its folder (never `-shm`, below), and every 2 s (`QUERY_POLL_MS`, while
  the db exists) and on the safety tick when the `-shm`'s first 48 bytes, SQLite's WAL-index header, which every
  commit changes (sqlite.org/walformat.html), differ from those after its last read; at most once a second per want (a
  run held back comes when due, with no tick). The poll is there because OpenCode's commits give no notice: its `-wal`
  keeps one size and its listed write time stays stale while it is open (seen live). A wake that was only a
  poll and read nothing posts nothing, since a snapshot of an `ImageSince` session lists every process (about 14 ms).
  `Gone` once the db or its `-wal` goes; `SQLITE_BUSY`, and an I/O error other than the shim's refused delete (each
  `opencode service stop` gave `SQLITE_IOERR` for about 20 ms), give no feed. `sqlite.rs` loads Windows'
  `winsqlite3.dll` (3.22.0 or later, else `no_sqlite`) and reads through a VFS
  shim that opens the db and its `-wal` read only, never creates them and refuses every delete; it reads only while
  the db, `-wal` and `-shm` exist, skips the checkpoint on close, and finalizes and closes on every call, so it never
  blocks the agent's writes or checkpoints. A killed or crashed agent leaves its `-wal` and `-shm`; each read then
  rebuilds the `-shm` (only that file changes). A `-shm` notice would so run the next read, a loop of three reads a
  second, so the watch thread never runs a query on one. An
  agent's commit always writes the `-wal`, a checkpoint the db. Files a stopped agent left are read once, then not
  again until the header changes (the rebuild writes the same header each time, tested across processes).

`Liveness::ImageSince`: alive while the system process list (no rights needed) has a process of
one of the images, case ignored, that started at or before `since_wall_ms` plus 2 s (`IMAGE_SINCE_SLACK_MS`), or at
any time for `None`. Each match gets an exit wait with `QUERY_LIMITED | SYNCHRONIZE` only, so an exit checks again at
once. For OpenCode rows, and for VS Code rule 7 (`research/copilot-vscode-signals.md`): a request whose `timestamp` is
older than every running `Code.exe` is a crash leftover, so the VS Code source needs no other contract change. The list
is asked once per snapshot round.

Claude Code, Codex CLI, Copilot CLI, OpenCode, VS Code chat, Cursor and Antigravity each have a `SourceId` and a
module in `sources/`. The tray starts the first four; VS Code chat, Cursor and Antigravity are out of v1, and their
code and tests stay for a later version (each below).

Claude Code follows `research/claude-code-signals.md`, "Recommended detection rules" 1 to 9, with these
rulings:

- A session counts only while its process lives: pid plus start time equal to `procStart`, wait on the handle (rule 2).
- Transcripts are read on each status file change and on the safety tick, not watched: each transcript line that
  matters (timer created, task closed, `/clear`) comes with a status write; an Esc cancel writes nothing anywhere.
- Timer margin: due time plus 2 minutes. Fires come 0.1 to 1 s late and the turn then shows `busy`
  (`research/claude-code-signals.md`, "Live test results", test 3).
- Waiting limit: `statusUpdatedAt` plus 1 hour, wall time (the time Wakeshot first saw `waiting` if the field is
  missing), and at most what was left of that hour when Wakeshot first saw the wait, in run time (`mono_ms`), so a
  clock set back cannot stretch it; "dialog open" counts as idle.
- Rule 11 (transcript growth when the status file is missing or unknown) is dropped. It contradicts the
  unknown-format rule above.
- `claude --resume` in a new process reuses the transcript and writes no line for it (live test,
  `research/claude-code-signals.md`, "Live shapes", "Resume findings"). So lines older than the session
  process's start (`procStart`) are an earlier process's, and the transcript parser applies the resume rule at that
  time: `CronCreate` jobs come back (a recurring one counts its next fire from the resume and is dropped at 7 days
  old; a one-shot whose time passed is dropped), while wakeups and background tasks from before it are dropped.

Codex CLI and Copilot CLI: the same trait. Liveness comes from `research/other-agent-signals.md` (Codex files hold no
pid: "a `codex.exe` is alive and the thread lock file exists"). Wakeshot maps the lock file to the process that holds it
open (Restart Manager `RmGetList`, `lockowner`) and checks that pid and start time, so the Codex rule ends with its
session (live test below). Only the fallback when Restart Manager fails (any live `codex.exe` counts) is marked "can
outlive its session": a crash leaves the lock file until the next Codex start, and a shared `codex app-server` or the
desktop app's `codex.exe` can live for days. Each agent gets one live test (product). `wakeshot run` and hold files are
not a source; the watch thread parses them into `Event::Holds`.

Codex live test (2026-11-06, Codex CLI 0.167.0): Restart Manager names the TUI's or `codex exec`'s own
`codex.exe` as the lock file's holder, with the same pid and start time. A crash leaves the lock file with no holder,
read `Gone` at once, and the next Codex start deletes it. So with Restart Manager the rule does not outlive its session;
only the fallback for a Restart Manager failure (any `codex.exe`) still can, and the Codex desktop app keeps
`codex.exe` processes running. While a thread is listed, the Codex source also lists `sessions\` one level deep with a
filter that takes no name, only so the watch thread watches that tree: rollout appends then reach the source within a
second instead of at the 30 s tick. The tray starts the Codex source beside Claude Code (`app/tray_mode.rs`), and also
Copilot CLI (`COPILOT_HOME`, else `.copilot`) and OpenCode, each found by its agent's own rule (below), with one log
line each saying which.

OpenCode (2.x only): `OpenCodeSource` reads `<data>\opencode\opencode.db` (`XDG_DATA_HOME`, else
`%USERPROFILE%\.local\share`) with three `Query` wants: a `sqlite_master` probe for `session_v2` and `schedule`, then
the sessions with `time_busy` newer than `time_idle` (working, `ImageSince` from `time_busy` on `opencode.exe` or
`opencode-cli.exe`) and the active schedules (timers, due at the later of `next_due_at` and `retry_at`). No query names
another table: the file also holds OpenCode's login tokens, and a test fails if one does. A failed or odd answer is one
`Unreadable("opencode.db")` entry; `no_sqlite` (no usable `winsqlite3.dll`) is no signal and no notice. 1.x is not read
(its state is in `message` rows, which hold prompt text). `docs/research/opencode-signals.md`.

VS Code chat: out of v1: a Local chat whose window closes mid-turn stays Pending on disk until VS Code exits, so its
end is not seen (tested live). `tray_mode::watched_sources` leaves it out; the code and its tests stay for
a later version. VS Code's Copilot harness chats are Copilot CLI sessions of `copilot-runtime.exe` and hold through
`CopilotSource`. `VsCodeSource` follows `research/copilot-vscode-signals.md` rules 1 to 5 and 7, label "Copilot in
VS Code".

- Two `Recent` wants per build (Stable and Insiders, found from `VSCODE_APPDATA`, else `APPDATA`):
  `<User>\workspaceStorage\<workspace>\chatSessions\<id>.jsonl` and `<User>\globalStorage\emptyWindowChatSessions\
  <id>.jsonl`, the latter watched as its own folder so `globalStorage`'s other writes give no notices. Portable
  installs are not read (VS Code sets `VSCODE_PORTABLE` inside its own process).
- Each feed is a whole log, replayed from scratch on `requests` with VS Code's own line rules; only the outcome is
  kept (activity, a time, a problem), never the requests or any text. Key: the session id from the file name; the same
  id in two folders (a chat moved from an empty window) is one session, the file that says most stands.
- Working if any request's `modelState.value` is 0, waiting (no time, not remote) if any is 4, else idle. An unknown
  `kind` on a path the source reads, or an unknown value on the newest request, is `UnknownValue`; a line that does not
  read, or no Initial line, is `RetryOnce`, then `Unreadable`.
- Liveness: `ImageSince { images: ["Code.exe"] (or "Code - Insiders.exe"), since_wall_ms }` with the newest send time
  of the requests that decide the activity, so a crash leftover stops counting once VS Code starts anew; `None` (any
  start) when such a request has no usable time or went back from done to Pending (a retry keeps its first time).
  Rule 6 (`AnyProcess` on `state.vscdb`) is not used.

Cursor, editor and CLI (out of v1, section 12; the code stays for a later version): no file of Cursor's own is read.
Wakeshot's hook
(section 12, `agent-hooks.md`) writes `agents\cursor\<chat>.json` while a turn runs, and the source reads that folder
(`WantedFile::Folder`): one `Working` session per file, `Liveness::Process` on the Cursor process the hook's walk
found, label "Cursor" or "Cursor CLI" from the source's own strings; `problem.json` and `blocked.json` give the
"update Wakeshot" notice while their process lives. The shared code is `sources::hooked` (`HookedSource` and the
`Agent` table), so Antigravity adds only its table.

Antigravity, CLI and IDE (out of v1, `product.md` "Other agents"; the code stays for a later version): the same way,
from
`agents\antigravity\<chat>.json`. `agy` 1.5.2 runs each hook as `cmd /c <command>` with the input on stdin
(`research.md`, "Antigravity hook payload form"). `PreInvocation` (before every model call) writes the chat's file as
`working`, skipped when it already says so; `Stop` deletes it when `fullyIdle` is true and rewrites it as `background`
when false, which the source gives as `Idle` with one open task. There is no session end event, so every session
lives only while the `agy.exe` the walk found runs (`Liveness::Process`): label "Antigravity CLI" under
`%LocalAppData%\agy\bin`, else "Antigravity" (the IDE's hub in `.gemini\bin`). A `Stop` with no plain `fullyIdle` is
unreadable input: `problem.json`, the "update Wakeshot" notice.

## 8. Errors and logging

The core never fails. The Windows layer returns `Result<T, WinError>` (`WinError { call: &'static str, code: u32 }`);
every failure that changes behavior comes back as `Event::Done` or `Event::Plan(Err)`, and the core picks the
fallback. The one exception is `watch::read` (the watch thread's file reads, std calls): it returns `io::Result`, so
`NotFound` maps straight to a file that is gone. No `unwrap` on OS results outside tests.

| Failure | What happens |
|---|---|
| Power request fails | log, notice "cannot keep the PC awake" |
| Settings access denied (5 or 1260 from `PowerSettingAccessCheckEx` or a `PowerWrite*` call) | requests only for this run, one notice |
| Journal load, lock or write, RunOnce value or guard start fails in an apply, with any code (also 5: an elevated `wakeshot restore` may hold the journal mutex) | nothing written; requests only for the episode; one notice. Before each plan read, apply and restore (`keep_guard`, section 5 "Logon restore"), a failed RunOnce write or guard start only logs, and the next command tries again |
| Active plan changed before a write | nothing written; the next plan read handles the switch |
| Active plan changed between the writes and `PowerSetActiveScheme` | no call; the writes are journaled; the plan switch restores them |
| Plan list or active plan read fails in a restore | the run fails before any entry is dropped or written; retried |
| Write, read-back or `PowerSetActiveScheme` fails in an apply | the restore routine on this plan's entries (they stay until it succeeds), requests only for the episode, notice |
| Active plan read fails at the start of an apply | nothing written; requests only for the episode, notice |
| Plan read fails | nothing released; log; retried at the next read |
| Restore fails | journal kept; the tray retries at a tick, at most once per 10 s, while the restore is still wanted and warns once; restore mode and the guard retry for 2 minutes while the journal's owner is still the dead process, then start the tray; the Velopack hooks retry every 2 s for up to 25 s (updated: 10 s) |
| Journal corrupt | moved aside; the tray resets each key at a value Wakeshot writes to Windows' default, with one `JournalLost` notice (section 3, "A journal that cannot be read"); restore mode and the CLI only move it aside, the guard and the install and updated hooks leave it, and each start of the tray resets until a reset worked; Quit, the end of the session and the uninstall hook reset themselves, with log lines only (section 3; section 5, "Gap left") |
| Liveness Unknown | last state kept, retried on the next tick; no file deleted, no restore started |
| Settings mutex held by another session | requests only; retried on each tick |
| Hibernate not allowed, fails, or lid state unknown | notice, once per countdown; the hold's settings were already restored and the sleep route's 1-minute timeouts stay, so Windows sleeps the laptop once nothing holds it; while the lid stays closed, `Lock` with the chime at each input reading 5 minutes idle with the session unlocked and on the PC's screen, at most every 5 minutes, until the lid opens, unless the user's own lid action for the power source is Do nothing; a notice raised with the lid closed and the session unlocked is shown again with the closed-lid report |
| Lock fails | log, notice; a closed-lid lock also counts as failed when no `Session(Locked)` comes within 5 s (`LockWorkStation` only starts the lock); with the lid closed on our Do nothing: `Lock` once more at the next tick; if that fails too, step back as at the floor (`Requests` off, `restore_all`) and start the work-end countdown, until the session locks or the lid opens; `LockFailed` is shown again with the closed-lid report, when the user is back at the open laptop |
| Sound fails | log only |
| Agent file format unknown | "update Wakeshot" notice |
| Tray icon add fails at sign-in | retry with backoff; re-add on `TaskbarCreated` |
| Panic | the hook logs, then aborts, in every build profile; the guard restores; the next start covers the rest |

Log:

- `logs\wakeshot.log` in the data folder, plain English, one line per event or action. Each line: local wall time
  with its UTC offset, monotonic seconds, process (tray, guard, restore, cli, hook), level, area, text. Wall time is
  read for every line, never derived from a start time plus a counter: a test program's millisecond counter drifted
  16 s from the wall clock (research, "The spike's log clock drifted 16 s").
- Every line opens the file for append (`FILE_APPEND_DATA` without `FILE_WRITE_DATA`, all sharing), writes it with one
  `WriteFile` and closes it, in every process (tray, guard, restore mode, CLI, hook). Such lines never mix, tested on
  a local NTFS disk with four writer processes, also with a roll every 64 KiB while they write (research, "Log
  appends, rolls and the UTC offset" and "Logs that clean themselves"). Network shares, FAT and ReFS: not verified.
- Clean-up: a writer that finds the file over 1 MiB after its line rolls it, in any process:
  it checks the size and renames the file on one handle to `wakeshot.<UTC time>.log`, so two writers never roll twice
  and no lock is needed; a process mid-line keeps writing to the renamed file, so no line is lost. After a roll, and at
  each tray start, the prune deletes rolled files last written over 30 days ago, and the oldest ones while all logs
  take more than 8 MiB. The current file always stays; a file another program holds without delete sharing waits for
  the next prune. Older builds' `wakeshot.1.log` and `wakeshot.2.log` count as the oldest rolled files. A reader that
  holds `wakeshot.log` without delete sharing stops the roll until it lets go; each later line tries again.
- Start header: right after `Wakeshot <version> starts`, one `start` line each for Wakeshot (version, build arch),
  Windows (name, edition, release, version with build and revision), the processor (name, logical processors, native
  arch), the PC (maker, family, model, firmware), sleep (Modern Standby, S3, hibernate, lid, battery), power (AC or
  battery, percent), the active power plan with every value Wakeshot reads (lid actions in words, timeouts in
  seconds, the energy saver threshold), and whether the tray runs elevated (`diagnostics::machine_facts`). Read before
  the startup restore, so a leftover value shows. A `Package` line says which build runs: "none (GitHub build)", or
  the package's full name with "(Store build)". The lines after it name each watched agent and its folder.
- Logged: each hold start and end with its label; one line per agent session at each start and end of its hold, with
  a short id (a pid as is, any other id as 8 hex digits of its FNV-1a hash, never the id, a prompt, a title or a path)
  and the reason (working, background tasks, a timer due, waiting with Remote Control, idle, waiting for the user, the
  waiting hour over, the process ended, its file does not read, gone from the agent's files, Automatic off); the same
  for each hold file by its bare name; each request change, each settings write and restore with old and new values,
  each user change, lock, each hibernate check, each notice and sound, each format problem (at most once a minute per
  source). The watch also says, once while it lasts and in that same line: why a session whose files show work counts
  as ended (no process of its image holds its lock file, with the other holders' exe names; or no process of its
  images runs, or none started before it), a folder on the way to a transcript or rollout that cannot be listed while
  the file is not found, a query's error word (`no_sqlite`: Windows' own SQLite is not usable), and a database another
  process has open without its `-wal`. The same goes for each source's notes (`AgentSource::notes`), which change no
  hold and show no notice: Claude Code and Copilot CLI, a format problem that is told only while its session works
  (`session 4242: an unknown value is ignored while the session is not working (cron)`, noted while the problem stands,
  so once per session, not at each turn); OpenCode, a database with no `session_v2` table (an OpenCode 1.x file, or a
  renamed table); Codex CLI, a rollout that names a turn (`turn_id`) but has no turn event Wakeshot knows (renamed
  events: a turn whose first event is still to come looks the same), or one with an event line that is not JSON
  (skipped). Each hold file the tray deletes, or finds gone already; the data folder or `holds\` when it cannot be
  watched (not when `holds\` is just not made yet). Never logged: prompts, transcript text, full command lines, `.key`
  file names.
- "Open log" opens the file with the default app (`ShellExecuteW` "open"). The log never leaves the PC by itself.
- Bug reports: `wakeshot diagnostics [folder]` writes one text file, `wakeshot-diagnostics-<local time>.txt`, to the
  folder or the Desktop (`FOLDERID_Desktop`), never over a file, and shows it in Explorer
  (`SHOpenFolderAndSelectItems`). It holds the machine facts of the start header, whether the tray runs, the list of
  Wakeshot's files, then each file whole: the data folder's own files (`config.json`, `state.json`, the journal and
  its set-aside copies, the journal ones from their own folder in the Store build, `restore-request.json`,
  `agent-hooks.json`), `holds\*.json`, `agents\<agent>\*.json` and the
  log files, oldest first. Files are found by these names only, and a link or junction in their place is skipped, so
  no other app's file and no prompt can get in. Before it is written, the whole text goes through `Redact`: the
  profile folder becomes `%USERPROFILE%`, any `Users\<name>` path piece and the user name as a whole path segment
  become `<user>`, and every word that looks like a token (a known prefix such as `sk-`, `ghp_`, `AKIA`, `eyJ`, or 32
  or more letters and digits that are not a GUID) becomes `[token removed]`. Nothing is sent; the user attaches the
  file to the GitHub bug form. A text file, not a zip, so the user can read what they send. A tray menu item for it:
  not in v1 (change it when users without a terminal report bugs).

## 9. Testing

Core:

- Scenario tests: a `Sim` harness feeds `(Now, Event)` pairs and checks the commands. The fake clock moves `wall_ms`
  and `mono_ms` apart, so suspends and wall clock jumps are covered.
- Property tests (`proptest`) on random event sequences, including plan switches, failed plan reads, user changes and
  outcomes that arrive late: owned keys are always restored after the last hold, quit and end of session; a released key
  is never written again in its episode, on any plan; a restore retry never takes an entry a running hold uses, and
  after a failed apply it covers every entry; no `Apply` after `Session(Ending)` until `EndCancelled`; no `Apply` and no
  screen request while another session is on the console; no request is on with no hold; no `Hibernate` within 5 minutes
  of a resume or of input; no `Lock` when the lid action in force is the user's own, except while a restore retry is
  wanted and the mirror is empty, where the lock rules lock on any Do nothing by design (section 3, "Lid closes"); every
  `Lock`, `Hibernate`, step back and user change comes with a notice or a sound.
- Windows layer unit tests for the IO thread's ownership check, `Apply` and the restore routine, against
  `DryRunPower` with a scripted plan: reads in flight around an `Apply`, two plans in one journal, a failed read, a
  failed or short plan list, a failed active plan read, a failed `PowerSetActiveScheme` then a retry, a stop between
  step 4's mark and the write, a plan switch between the writes and `PowerSetActiveScheme`, a `SafetyNet` failure at
  each step (no entry left behind), an `Apply` that takes over entries of a failed restore (marked and not), then a
  failed write, a failed call, and a stop at each point between its steps (no entry still in force is dropped), a
  failed active plan read at Apply step 1, and a guard or restore mode retry after another tray took the journal
  over.
- Parser fixtures: redacted files under `crates/wakeshot-core/tests/fixtures/`, one per case in the Claude live tests
  table, plus broken and unknown-format files.

Windows layer, never on the user's real settings:

- Power plan tests use a throwaway copy that is never made active (`PowerDuplicateScheme`, named "Wakeshot test
  <pid>" with the test process's pid, deleted at the end; a leftover whose pid is not running is deleted at the next
  run). The install end-to-end test names its copy "Wakeshot test e2e", which no sweep touches. Tests never call
  `PowerSetActiveScheme`. That a write to an inactive plan changes only that plan is tested:
  `real_write_to_inactive_copy_changes_only_the_copy` (`power/plan.rs`) reads the real plan before and after a write
  to the inactive copy, and the values in force stayed the same (research "Real checks of the power layer on the test
  laptop").
- Liveness with child processes the test starts; folder watch, atomic writes and file formats in a temp folder; the
  restore routine against the copy.
- `--dry-run`: `DryRunPower` logs each request and write instead of making it; lock and hibernate are only logged; its
  own data folder (section 4).
- CI runs every test that is not `#[ignore]`d. A test that needs the real laptop (a plan copy, the lid, the screen,
  Explorer as the shell, the real data folder) is `#[ignore]`d with its reason in the attribute and runs by hand on
  the test laptop. Whether hosted runners have power plans: not verified; no test that needs one runs in CI.

Integration: wiring tests with fakes and the real core in CI (`app/` tests); the manual checklist below on an active
plan copy. The end-to-end suites and scripts below were built and run on the test laptop on 2026-11-04, never in CI:
each starts the tray, or the whole script, at Medium through `explorer.exe`, and the two suites are `#[ignore]`d tests
named `real_e2e_*`.

- `crates/wakeshot-tray/tests/e2e_dry_run.rs`: the two exes together in dry run on a temp data folder, 12 tests
  (research "Dry-run end to end: the tray and the CLI together").
- `crates/wakeshot-tray/tests/e2e_real.rs`: the real tray with real holds on plan copies `Wakeshot int A` and `B`,
  made active before the tray starts: hold start and end, user change, plan switch, Restore my power settings, Quit,
  end of session and a killed tray (the agent's parts of checklists 4 and 6; checklist 9), and `wakeshot restore`
  with a dead owner, 10 tests (research "End to end on real settings: holds, user changes, quit and the guard").
- `packaging/e2e.ps1`: install, update, Setup.exe over the install and uninstall of packed builds, each hook
  putting back a journaled value on the inactive copy `Wakeshot test e2e`, 81 checks (research "Install, update and
  uninstall end to end at Medium").
- `packaging/e2e-update.ps1`: the update path on a real install with a local feed (debug builds only,
  `WAKESHOT_UPDATE_FEED`) and checklist 14, on the active copy `Wakeshot int update`, 125 checks (research
  "Update end to end: a local feed, the wait for holds and Setup over a hold").
- `packaging/store-e2e.ps1` (2026-11-27, 2026-11-30 and 2026-12-01): the Store build from a locally signed package, on
  the active copy `Wakeshot test store-e2e`: holds, `wakeshot run`, a removal, a reset and an update during a hold,
  the guard's give-up, 229 checks (research "Store build end to end (2026-11-27)" and "The alias on the one app,
  sideloaded (2026-12-01)").

A real Wakeshot changes the same settings, so the dev tools look for one first (`store::RealPlaces`, `RealSign`). The
harness `examples/power_check.rs` refuses every command that changes something while a tray runs, the Store package
is installed (its startup task, or a GitHub tray that hands over, could start a tray mid-run) or a read fails, and
all but `cleanup` while a journal of either build (any file in `%USERPROFILE%\.wakeshot` counts) or the RunOnce value
is there. `packaging/e2e.ps1` refuses while a tray runs, either build is or was installed, or a journal of either
build exists. A tray run from `target\` is the GitHub flavor, so with the Store package installed it hands over to it
after its startup restore (section 4, "Two builds on one PC"): run it with `--dry-run`, or remove the package first.

Manual checklist: checks that need a person at the test laptop. Rule for any test that uses a plan copy: Settings and
the Control Panel write some battery values to the user's real plan even while a copy is active (research), so read
the real plan before and after, and change nothing by hand during the test.

| # | Check |
|---|---|
| 1 | Lid closed, on battery, request held, battery sleep Never: no suspend past 916 s |
| 2 | Lid closed, no request, on battery, past the 600 s timeout: how long the PC keeps running |
| 3 | Re-take after Start > Sleep, on battery |
| 4 | End task on the tray in Task Manager, then on its group: the guard (Explorer as parent) lives on and restores |
| 5 | Tray and guard killed, start at login off, sign out and in: RunOnce restores |
| 6 | Sign out during a hold: restored before the session ends |
| 7 | Work ends with the lid closed: sleeps (1-minute timeouts) after 5 minutes, hibernates 5 minutes later if it did not; not while typing on an external screen |
| 8 | Battery floor with a short AC drop on the dock; the lid closed on the dock with the user's own AC lid action Do nothing, then unplugged: lock and sound, and what Windows does with the user's own values; the lid closed on the dock while holding, signed in on the external screen, then unplugged: lock and sound after 30 s on battery, none for a short AC drop |
| 9 | Plan switch during a hold |
| 10 | Unlock after a closed-lid hold: the report notice |
| 11 | `Global\` mutex as a normal user; a second session (optional): fast user switching during a hold gives `WTS_CONSOLE_DISCONNECT` and the restore, coming back gives `WTS_CONSOLE_CONNECT` and the apply; the same for Remote Desktop into the session |
| 12 | A sign-in delay other than "Every Time", and which stored value means Never (needs an account without Windows Hello; none on the test laptop) |
| 13 | Theme switch, high contrast, display scales, sounds by ear, toast icon colours if toasts are used |
| 14 | `winget upgrade` and uninstall during a hold |
| 15 | About 50 apply and restore cycles on the active plan: display brightness, other apps, the System log |
| 16 | Lid close while holding, no loopback capture running: the chime is heard and the session locks (the lock lands during the chime's stream start) |

## 10. CI and build targets

- Targets `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`, each built on its own CPU. No 32-bit build.
- Rust pinned in `rust-toolchain.toml` (1.99.1, with rustfmt, clippy and both targets); a bump is its own change.
- Static CRT (`target-feature=+crt-static` in `.cargo/config.toml`), so the exes need no Visual C++ runtime on the
  user's PC. Without the flag Rust links the runtime DLL; with it the exes import only system DLLs (research,
  "Workspace build"). Never set `RUSTFLAGS` (or `CARGO_ENCODED_RUSTFLAGS`), in CI or locally: it replaces the config
  flags and drops the static CRT.
- Release profile: `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`. The panic hook aborts in
  every profile (section 4, tray startup).
- GitHub Actions `ci.yml` on push and pull request. Jobs on `windows-latest` (x64) and `windows-11-arm` (ARM64): fmt
  check (x64 only), clippy with `-D warnings` twice (with `--all-targets`, then without it, so the libs are checked
  as they ship, without `test-support`), tests, release build, exes as artifacts. Each clippy, test and build
  command passes `--locked` and `--target <triple>`. A step reads the release exes' imports with `dumpbin
  /dependents` and fails on `VCRUNTIME`, `MSVCP`, `ucrtbase` or `api-ms-win-crt-*`. CI never sets `RUSTFLAGS`. One
  `ubuntu-latest` job tests `wakeshot-core` alone, which proves it has no OS code, and fails if `cargo tree` for every
  target lists a `windows` crate under it. Read-only token. Actions from `actions/` by major tag; any other action
  pinned by commit SHA. The workspace runs check only the tray's default flavor, so each Windows job also checks the
  Store flavor (`-p wakeshot-tray --no-default-features --features store`): clippy with and without `--all-targets`,
  a step that fails when that flavor's `cargo tree` lists `velopack`, and its tests. Never `--all-features`: both
  flavors at once fail to build on purpose (section 2).
- Releases: `release.yml` on a `v*` tag, or by hand as a dry run (`workflow_dispatch`). It checks the tag
  against `[workspace.package] version`; per CPU it tests, builds, checks the imports as `ci.yml` does, packs with
  `vpk` 1.2.161 (`packaging/pack.ps1`) and runs `packaging/smoke-test.ps1` (silent install, checks, uninstall). One
  upload job (`contents: write`) puts both CPUs in one GitHub release; a version with `-` is a pre-release. The
  winget job runs only for a stable version and when the repository variable `WINGET_SUBMIT` is `true`. How to cut a
  release: `packaging/README.md`.
- The Store build in `release.yml`: per CPU the build job also builds the Store flavor of both exes into
  `target/store` (`-p wakeshot-tray -p wakeshot-cli --no-default-features --features wakeshot-tray/store`), checks
  their imports the same way and keeps them as a run artifact. The `bundle` job packs one `.msix` per CPU with
  `packaging/msix/pack-msix.ps1` and the bundle of both, kept as the run artifact `store-bundle` for 90 days and never
  as a release asset: it is unsigned until the Store signs it. The `store` job runs after the GitHub release, for a
  stable version, and only while the repository variable `STORE_SUBMIT` is `true`: the `msstore` CLI (action
  `microsoft/microsoft-store-apppublisher`, pinned), telemetry off, signed in with the secrets `STORE_TENANT_ID`,
  `STORE_SELLER_ID`, `STORE_CLIENT_ID` and `STORE_CLIENT_SECRET`; the bundle goes into a draft submission, the draft
  is set to go live once it passes certification (`TargetPublishMode` `Immediate`), then submitted and polled.
  Microsoft requires the first submission by hand in Partner Center; `packaging/store/README.md` has it and the
  manual fallback.

## 11. Dependencies

Checked 2026-11-03 on crates.io (research, "Crates, runners and Windows APIs read for the design").

| Crate | Version | Used in | Why |
|---|---|---|---|
| `windows` | 0.62.2 | `wakeshot-windows`, both exes (declared, `Win32_Foundation` only) | Win32 and WinRT bindings |
| `serde` (derive) | 1.0.229 | core | file formats |
| `serde_json` | 1.0.154 | core, `wakeshot-windows` | file formats and agent files; the IO thread reads and writes the files |
| `embed-resource` | 3.0.12 | both exes' `build.rs` | manifest, icons, version info |
| `proptest` | 1.12.0 | core, declared as a dev-dependency | property tests |
| `velopack` | 1.2.161 | the tray's `github` flavor only (`velo.rs`), pinned `=1.2.161` in the root `[workspace.dependencies]` (`Cargo.lock` grew from 80 to 181 packages with it, 160 after the `idna_adapter` pin); ARM64 builds need clang for `ring` | installer and updates; 1.3.39-g8d2844f is a pre-release |
| `idna_adapter` | 1.0.0 | the tray's `github` flavor only, pinned `=1.0.0` in the root `[workspace.dependencies]`; never named in code | picks the IDNA back end with no Unicode data for velopack's `url`, so the 21 ICU packages leave the build; `url` then rejects non-ASCII host names, and the one URL the tray parses is ASCII (research, "Tray size") |
| cron next time | none: our own code | core (`sources::cron`) | `sources/cron.rs` copies Claude Code's own scheduler (parser, search, jitter; research "Claude Code cron: parser, search and fire times"), so a due time is the one Claude Code picks; no `croner` or `jiff` |
| SQLite | none: Windows' own `winsqlite3.dll`, loaded at run time | `wakeshot-windows` (`sqlite.rs`) | OpenCode's `opencode.db`; zero size and no C build, Microsoft documents it for app use and updates it with Windows (`research/opencode-signals.md`). Change it when a supported Windows lacks it or Wakeshot needs more SQLite: then `rusqlite` with `bundled` |

- `windows`: windows-rs moved its smaller crates to 0.100.0 on 2026-09-03 but has not published `windows` or
  `windows-sys` at that version, and says they may come later with changed API shapes (research). 0.62.2 is the
  current `windows` crate. Change when a `windows` 0.100 or later ships; that move is a port, not a version bump.
- Nothing else: no async runtime, no CLI parser crate (seven commands, the hidden `hook` and the Store build's hidden `--run-helper`), no logging or error
  crate.
- Both libs have a `test-support` feature with the fakes; only dev-dependencies turn it on.

## 12. Agent hooks

Design: `agent-hooks.md`. v1 adds no hook folder to any agent (the last item below); the design and its code stay for
a later version. In short, for an agent with no file signal (Cursor; Antigravity the same way, from
`.gemini\config\plugins\wakeshot\` with `PreInvocation` and `Stop`):

- The installed tray adds a folder of its own that the agent loads, `%USERPROFILE%\.cursor\plugins\local\wakeshot\`
  (a Cursor local plugin), once per user, with one notice; never an edit of the user's own settings. A folder the
  user removed is never added again; a file the user changed is never overwritten.
- The hook runs `wakeshot.exe hook cursor <event>` on `beforeSubmitPrompt`, `stop` and `sessionEnd`. It keeps four
  input fields, names the agent process by walking up its parents, writes or deletes
  `%LocalAppData%\Wakeshot\agents\cursor\<chat>.json`, prints `{}` and always exits 0.
- File work in agent folders and in `agents\` runs only at Medium integrity: an elevated hook or uninstall hands it
  to a Medium copy of itself (`process::spawn_outside_tree`), an elevated tray skips it. The plugin's file set is
  fixed in code; nothing reads a path from the marker.
- A hook ships for an agent only when every app that loads its folder hands the hook its input through a temp file
  or stdin, never on a command line (audit logs). Cursor's editor and CLI share one folder, so a command-line editor
  means no Cursor plugin at all. The build checks it in the editor's code first, and each hook run checks its parent
  PowerShell's command line and removes the plugin if a later Cursor switches.
- `sources::cursor` reads that folder (`WantedFile::Folder`), one working session per file with
  `Liveness::Process`. No new `WantedFile` or `Liveness` variant.
- The uninstall hook removes the plugin right after the registry steps, before the restore.
- Code: `sources::hooked` (core: the state file, the id rule, the event rules, the parent walk over a process list),
  `sources::cursor` and `sources::antigravity` (core), `agent_hooks` (Windows: add, rewrite, remove), `process`
  (the list with parents, image paths, the token check), the CLI's `hook` command (one for every agent), a step in
  `hooks.rs`, a call in `app/startup.rs`, `Event::HooksAdded` and `Notice::HooksAdded`.
- What the hook code shares with the rest: `Command::Hook { agent, event, values }` with its frozen parse (any words
  after `hook` give `Hook`, never help or exit 2); `ProcessEntry.parent`; `process::image_path` and
  `process::command_line_contains`, both on a `ProcessRef`, so a reused pid never answers for another process (the
  command line is searched and dropped inside); `process::current_above_medium` and `process::harden_dll_search`;
  `store::write_atomic` with `CREATE_NEW` temp files, `store::temp_target` for the prune, `store::local_app_data`;
  `Event::HooksAdded` and `Notice::HooksAdded` with their words; `HookEnv::remove_agent_hooks`, called right after
  `remove_notices`.
- Antigravity's folder `.gemini\config\plugins\wakeshot\` (`plugin.json`, `hooks.json` and the marker, no subfolder)
  runs `<exe> hook antigravity PreInvocation` and `... Stop` with the exe as a bare path, since `agy` runs each hook
  as `cmd /c <command>` and only a path with no space, quote or `cmd` sign survives that; any other path gets no
  Antigravity hooks. A start adds only the agents of `agent_hooks::ADDED_AT_START`, while remove and uninstall still
  know Antigravity and Cursor. The tray calls `startup::add_agent_hooks` once per start
  (`tray_mode::start_agent_hooks`). An agent whose own folder (`.cursor`, `.gemini\config`) is gone at a start is
  dropped from the record, so a reinstall of that agent gets the hooks again; only Wakeshot's folder gone, the
  agent's still there, stays "removed".
- Out of v1: a Cursor chat deleted while it runs sends no `stop`, only the `sessionEnd` that Ctrl+F4 also sends, so
  its end cannot be seen; Antigravity is out for its own reasons (`product.md`, "Other agents"). So `ADDED_AT_START`
  is empty and the tray starts no hooked source. A start removes the folder an earlier build added, Cursor's and
  Antigravity's, with the uninstall's own rules (`agent_hooks::retire`: unchanged, deleted; changed, moved to
  `wakeshot-removed`), and drops the `added` mark once the folder is gone, so a later version that adds it again
  starts as on a new PC. No v1 start posts `Event::HooksAdded`; the event, the notice and their words stay for a later
  version. v1 adds no hook folder to any agent.
