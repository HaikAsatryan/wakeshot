//! Runs `ReadPlan`, `Apply` and `Restore` on the IO thread, and the restore at tray startup (architecture section 4,
//! "Tray threads" and "Tray startup" step 6).
//!
//! The IO thread calls `run`, tray startup calls `startup`, and the test harness drives both. The ownership routines
//! are called only through `power::journal`'s locked entry points.

use std::sync::Arc;

use wakeshot_core::command::{Command, Failure, Outcome, RestoreWhy};
use wakeshot_core::event::Event;
use wakeshot_core::files::JournalKey;
use wakeshot_core::ownership::io::{JournalRead, PlanIo, SafetyNet};
use wakeshot_core::ownership::journal::JournalParts;
use wakeshot_core::ownership::restore::{Found, Restored};
use wakeshot_core::process::{Alive, ProcessRef};
use wakeshot_core::settings::{Guid, Journal, JournalEntry, JournalOwner, SettingKey};
use windows::Win32::Foundation::ERROR_BUSY;

use crate::log::{Level, Log};
use crate::power::journal::{
    FileNet, NoGuard, apply_locked, check_locked, corrupt_left, reset_locked, restore_locked,
};
use crate::power::plan::{DryRunPower, Win32Power};
use crate::process::Liveness;
use crate::store::{DataDir, Names};

const AREA: &str = "power";

/// A `Restore { why: Leftover }` not run: the journal's owner is alive, or another process took the journal over
/// between the owner check and the lock. 170 is `ERROR_BUSY` ("the requested resource is in use"), our choice.
pub const OWNER_ALIVE: Failure = Failure {
    call: "journal owner (alive)",
    code: ERROR_BUSY.0,
};

/// A `Restore { why: Leftover }` not run: the owner's liveness is Unknown, which never starts a restore (architecture
/// section 5, "Liveness").
pub const OWNER_UNKNOWN: Failure = Failure {
    call: "journal owner (liveness unknown)",
    code: ERROR_BUSY.0,
};

/// What the startup restore leaves for `Event::Started` and the events right after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Startup {
    /// `Event::Started`'s `journal`: the known entries the journal holds after the startup restore, with its owner;
    /// `None` when there are none. The core retries what is left as `Restore { why: Leftover }`. `None` also when
    /// `journal.json` did not read at all (logged): nothing can be known then.
    pub journal: Option<Journal>,
    /// `Event::Started`'s `journal_unread`: `journal.json` did not read (`JournalRead::Failed`), or it is damaged and
    /// could not be set aside, so nothing was restored and what it holds is not known. The core then retries it as
    /// `Restore { why: Leftover }` on each tick, whose run reads the file again, checks its owner and restores, or sets
    /// it aside. `false` for a missing or read file, and for a damaged one that went aside.
    pub unread: bool,
    /// `journal.json.corrupt` is there: set aside by this restore, or left by restore mode, a hook, `wakeshot restore`
    /// or a tray that ended before its reset worked. Post `Event::JournalCorrupt` once, after `Started` (and after
    /// `Session(Locked)` when that comes). The file stays until the reset that event brings worked
    /// (`ownership::reset`), so a tray that ends before that leaves it to the next start.
    pub corrupt: bool,
}

/// Runs the IO thread's power commands through the locked ownership routines and turns each into the events the core
/// expects (architecture section 3). One thread owns it at a time: the tray builds it, runs `startup` on its main
/// thread, then moves it to the IO thread.
///
/// Callers may rely on:
///
/// - `run` answers `ReadPlan`, `Apply`, `Restore` and `ResetLost`; every other command gives no event and makes no
///   call;
/// - before each of those three, a journal that reads and holds a known entry gets its RunOnce value
///   (`set_run_once`, which reads first and writes only a missing or wrong value), whatever its owner, and one this
///   tray owns also a guard (`ensure_guard`), so a value Windows deleted at a sign-in and a guard that ended are
///   replaced (architecture section 5, "Logon restore" and "Guard");
/// - `Restore { why: Leftover }` runs only when the journal's owner is Gone or this tray; otherwise it answers a failed
///   `Restored` (`OWNER_ALIVE`, `OWNER_UNKNOWN`) with the file's known entries, so the core retries on the tick;
/// - a restore that sets a corrupt journal aside answers `Done(Restored)`, then `JournalCorrupt`, and the file stays
///   `journal.json.corrupt` until a `ResetLost` worked;
/// - a `Restore` for Quit or the end of the session that worked runs that reset itself when a `journal.json.corrupt` is
///   there, and answers `Done(ResetLost)` in place of `JournalCorrupt`: the core may take no event after it.
pub struct PowerExecutor<P, N> {
    plans: P,
    net: N,
    me: JournalOwner,
    names: Names,
    dir: DataDir,
    liveness: Arc<dyn Liveness>,
    log: Arc<dyn Log>,
}

// The tray builds the executor for the startup restore and then moves it to the IO thread, so the forms it ships must
// be `Send`. With a guard, `FileNet<TrayGuard>`, that rests on `recovery::TrayGuard` staying `Send`.
const _: () = {
    const fn is_send<T: Send>() {}
    is_send::<PowerExecutor<Win32Power, FileNet<NoGuard>>>();
    is_send::<PowerExecutor<DryRunPower<Win32Power>, FileNet<NoGuard>>>();
};

impl<P: PlanIo, N: SafetyNet> PowerExecutor<P, N> {
    /// `me`: this tray, which every apply writes as the journal's owner (pid, start time and session). `names`: the
    /// mutex names of this process, real or dry run. `dir`: the folder of `net`'s journal, where a set-aside journal is
    /// looked for.
    pub fn new(
        plans: P,
        net: N,
        me: JournalOwner,
        names: Names,
        dir: DataDir,
        liveness: Arc<dyn Liveness>,
        log: Arc<dyn Log>,
    ) -> Self {
        Self {
            plans,
            net,
            me,
            names,
            dir,
            liveness,
            log,
        }
    }

    pub fn plans(&self) -> &P {
        &self.plans
    }

    pub fn net(&self) -> &N {
        &self.net
    }

    /// One command from the IO queue, and the events to post for it, in order.
    ///
    /// - `ReadPlan`: `Plan` with the active plan's values (`Err` when that read fails), then one `UserChanged` per
    ///   entry the ownership check dropped. An entry whose read fails is kept and logged, and `Plan` is still `Ok`.
    /// - `Apply`: `Done(Applied)`.
    /// - `Restore`: `Done(Restored)`, then `JournalCorrupt` when this run set a corrupt journal aside; for Quit and the
    ///   end of the session `Done(ResetLost)` instead, when one is set aside, by this run or before it.
    /// - `ResetLost`: `Done(ResetLost)`.
    pub fn run(&mut self, command: &Command) -> Vec<Event> {
        match command {
            Command::ReadPlan => {
                self.keep_guard("plan read");
                self.read_plan()
            }
            Command::Apply { plan, writes } => {
                self.keep_guard("apply");
                vec![self.apply(*plan, writes)]
            }
            Command::Restore { plan, why } => {
                let before = self.keep_guard("restore");
                self.restore(*plan, *why, &before)
            }
            // No guard: a lost journal names no owner a guard could wait on.
            Command::ResetLost { damaged } => vec![self.reset(*damaged)],
            _ => Vec::new(),
        }
    }

    fn reset(&mut self, damaged: bool) -> Event {
        let done = reset_locked(
            &mut self.plans,
            &mut self.net,
            damaged,
            &self.names,
            self.log.as_ref(),
        );
        Event::Done(Outcome::ResetLost {
            reset: done.reset_keys(),
            result: done.result,
            journal: done.journal,
        })
    }

    /// Tray startup step 6, on the tray's main thread before any other thread starts. A journal whose owner is Gone is
    /// restored at once; one whose owner is alive or Unknown, or one that does not read (`Startup::unread`), is left
    /// for the core's `Leftover` retry on the tick. A corrupt `journal.json` is set aside, as any restore would: no
    /// owner can be read from it, and setting it aside writes no setting. One that cannot be set aside is left for the
    /// same retry. A `journal.json.corrupt` is reported by each start until its reset worked.
    pub fn startup(&mut self) -> Startup {
        let (journal, unread) = match self.net.load_journal() {
            JournalRead::Missing => (None, false),
            JournalRead::Failed(f) => {
                let text = format!(
                    "startup: journal.json does not read: {}; nothing restored at start, the core retries it on \
                     each tick",
                    error_text(f)
                );
                self.note(Level::Warn, &text);
                (None, true)
            }
            JournalRead::Corrupt => {
                let done = self.restore_now(None, None);
                if let Err(f) = done.result {
                    self.note_not_set_aside(f);
                }
                (None, done.result.is_err())
            }
            JournalRead::Read(file) => self.leftover_at_start(JournalParts::split(file).known),
        };
        Startup {
            journal: journal.filter(|j| !j.entries.is_empty()),
            corrupt: corrupt_left(&self.dir),
            unread,
        }
    }

    fn note_not_set_aside(&self, f: Failure) {
        let text = format!(
            "startup: journal.json is damaged and not set aside: {}; the core retries it on each tick",
            error_text(f)
        );
        self.note(Level::Warn, &text);
    }

    fn leftover_at_start(&mut self, known: Journal) -> (Option<Journal>, bool) {
        let owner = known.owner;
        let how = match self.liveness.check(process_of(owner)) {
            Alive::Gone => None,
            Alive::Yes => Some("alive"),
            Alive::Unknown => Some("of unknown liveness"),
        };
        if let Some(how) = how {
            let text = format!(
                "startup: journal of pid {} start {} left for the retry on the tick: its owner is {how}",
                owner.pid, owner.proc_start
            );
            self.note(Level::Info, &text);
            return (Some(known), false);
        }
        let done = self.restore_now(None, Some(owner));
        let journal = match done.found {
            // Damaged since the read above, and still in place: the next read decides, as at a start that found it so.
            Found::SetAside if let Err(f) = done.result => {
                self.note_not_set_aside(f);
                return (None, true);
            }
            // The routine could not read the file, so it changed nothing and the entries read above are still there.
            // `Started` carries no result, so an empty journal would read as "nothing owned" and never be retried.
            Found::Nothing if done.result.is_err() => known,
            Found::OtherOwner(other) => Journal {
                owner: other,
                entries: done.journal,
            },
            _ => Journal {
                owner,
                entries: done.journal,
            },
        };
        (Some(journal), false)
    }

    /// Keeps the safety net of a journal that holds a known entry: the RunOnce value whatever its owner, and a guard
    /// when the owner is this tray. The value is set again because Windows deletes it when it runs it: Explorer runs
    /// RunOnce once per sign-in, after every Run entry (seen on the test laptop), so a hold that started before that
    /// pass loses it to a restore mode that finds this tray alive and exits. Another owner's leftover that this tray
    /// could not restore yet gets the value too, so the next sign-in still restores it if this tray dies first; restore
    /// mode checks the owner, so for a live or Unknown one the value costs only a start that exits. It gets no guard: a
    /// guard waits on this tray and restores only a journal that names this tray as owner (`recovery`), and an apply
    /// that takes the journal over starts one in its own step 3. A journal that does not read gets neither, as nothing
    /// is known of it (architecture section 5, "Gap left"). A failed write or start is logged and the command still
    /// runs: the other half of the net still covers most cases, and the next command tries again. Returns the journal
    /// as read, for the `Leftover` check.
    fn keep_guard(&mut self, what: &str) -> JournalRead {
        let read = self.net.load_journal();
        let (known, mine) = match &read {
            JournalRead::Read(file) => (
                file.entries
                    .iter()
                    .any(|e| matches!(e.key, JournalKey::Known(_))),
                file.owner == self.me,
            ),
            _ => (false, false),
        };
        if !known {
            return read;
        }
        // Apply step 3's order: the RunOnce value, then the guard.
        match self.net.set_run_once() {
            Ok(true) => {
                let text = format!(
                    "RunOnce value was missing while journal.json holds entries to restore; set again before the \
                     {what}"
                );
                self.note(Level::Info, &text);
            }
            Ok(false) => {}
            Err(f) => {
                let text = format!(
                    "RunOnce value not set before the {what}: {}; it runs without one",
                    error_text(f)
                );
                self.note(Level::Warn, &text);
            }
        }
        if !mine {
            return read;
        }
        if let Err(f) = self.net.ensure_guard() {
            let text = format!(
                "guard not started before the {what}: {}; it runs without one",
                error_text(f)
            );
            self.note(Level::Warn, &text);
        }
        read
    }

    /// The values are read before the check, so a user change the values show was also there for the check, and its
    /// `UserChanged` follows. The check runs also when the values do not read: an entry it drops must reach the core,
    /// or the next apply overrides the user's change.
    fn read_plan(&mut self) -> Vec<Event> {
        let values = self.plans.values();
        if let Err(f) = values {
            self.note(Level::Warn, &format!("plan read failed: {}", error_text(f)));
        }
        let checked = check_locked(
            &mut self.plans,
            &mut self.net,
            &self.names,
            self.log.as_ref(),
        );
        let mut events = vec![Event::Plan(values)];
        events.extend(checked.user_changed.into_iter().map(Event::UserChanged));
        events
    }

    fn apply(&mut self, plan: Guid, writes: &[(SettingKey, u32)]) -> Event {
        let done = apply_locked(
            &mut self.plans,
            &mut self.net,
            self.me,
            plan,
            writes,
            &self.names,
            self.log.as_ref(),
        );
        Event::Done(Outcome::Applied {
            plan,
            written: done.written,
            result: done.result,
            journal: done.journal,
        })
    }

    fn restore(&mut self, plan: Option<Guid>, why: RestoreWhy, before: &JournalRead) -> Vec<Event> {
        let expect_owner = match why {
            RestoreWhy::Leftover => match self.leftover(before) {
                Leftover::Run(owner) => owner,
                Leftover::Answer(result, journal) => {
                    return vec![restored(plan, why, result, journal)];
                }
            },
            _ => None,
        };
        let done = self.restore_now(plan, expect_owner);
        // With `Err` the move failed and the file is still in place, so no notice yet.
        let set_aside = done.found == Found::SetAside && done.result.is_ok();
        let result = match done.found {
            // Another process wrote the journal between the owner check and the lock: alive a moment ago.
            Found::OtherOwner(_) => Err(OWNER_ALIVE),
            _ => done.result,
        };
        let mut events = vec![restored(plan, why, result, done.journal)];
        // The core takes no event after Quit, and may take none after the end of the session, so nothing would send
        // `ResetLost` before the next start, which a Store tray that asked this one to quit, or a closed laptop at the
        // sign-in screen, may never bring. Not after a failed restore: the reset would find its entries, or wait for
        // the same lock.
        let last = matches!(why, RestoreWhy::Quit | RestoreWhy::SessionEnd);
        if last && result.is_ok() && corrupt_left(&self.dir) {
            events.push(self.reset(true));
        } else if set_aside {
            events.push(Event::JournalCorrupt);
        }
        events
    }

    /// The owner goes to the routine as `expect_owner`, so a journal another process took over between this read and
    /// the lock is left alone.
    fn leftover(&self, before: &JournalRead) -> Leftover {
        let file = match before {
            // What the routine would answer, without taking the lock: a journal written in between belongs to an owner
            // nobody checked.
            JournalRead::Missing => return Leftover::Answer(Ok(()), Vec::new()),
            // No owner can be read; the routine only sets the file aside, which writes no setting.
            JournalRead::Corrupt => return Leftover::Run(None),
            JournalRead::Failed(f) => {
                let text = format!(
                    "leftover restore not run: journal.json does not read: {}",
                    error_text(*f)
                );
                self.note(Level::Warn, &text);
                return Leftover::Answer(Err(*f), Vec::new());
            }
            JournalRead::Read(file) => file,
        };
        let owner = file.owner;
        if owner == self.me {
            return Leftover::Run(Some(owner));
        }
        let (failure, level, how) = match self.liveness.check(process_of(owner)) {
            Alive::Gone => return Leftover::Run(Some(owner)),
            Alive::Yes => (OWNER_ALIVE, Level::Info, "alive"),
            Alive::Unknown => (OWNER_UNKNOWN, Level::Warn, "of unknown liveness"),
        };
        let text = format!(
            "leftover restore not run: the journal's owner (pid {} start {}) is {how}; retried on the tick",
            owner.pid, owner.proc_start
        );
        self.note(level, &text);
        let known = JournalParts::split(file.clone()).known.entries;
        Leftover::Answer(Err(failure), known)
    }

    fn restore_now(&mut self, plan: Option<Guid>, expect_owner: Option<JournalOwner>) -> Restored {
        restore_locked(
            &mut self.plans,
            &mut self.net,
            plan,
            expect_owner,
            &self.names,
            self.log.as_ref(),
        )
    }

    fn note(&self, level: Level, text: &str) {
        self.log.line(level, AREA, text);
    }
}

/// What a `Restore { why: Leftover }` does after the owner check.
enum Leftover {
    /// Run the routine with this `expect_owner`.
    Run(Option<JournalOwner>),
    /// Answer this without running it.
    Answer(Result<(), Failure>, Vec<JournalEntry>),
}

fn restored(
    plan: Option<Guid>,
    why: RestoreWhy,
    result: Result<(), Failure>,
    journal: Vec<JournalEntry>,
) -> Event {
    Event::Done(Outcome::Restored {
        plan,
        why,
        result,
        journal,
    })
}

fn process_of(owner: JournalOwner) -> ProcessRef {
    ProcessRef {
        pid: owner.pid,
        start: owner.proc_start,
    }
}

fn error_text(f: Failure) -> String {
    format!("{} failed with {}", f.call, f.code)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use wakeshot_core::command::ApplyError;
    use wakeshot_core::files::{JournalFile, JournalFileEntry};
    use wakeshot_core::ownership::apply::JOURNAL_CORRUPT;
    use wakeshot_core::ownership::fake::{
        Action, Call, FakeGuard, FakeJournal, FakePlans, FakeState, SetBy,
    };
    use wakeshot_core::process::FileTime;
    use wakeshot_core::settings::{OwnedKey, PlanValues, SHORT_TIMEOUT_S};
    use wakeshot_core::view::Notice;

    use super::*;
    use crate::log::MemoryLog;
    use crate::power::journal::{RUN_ONCE_NAME, RecordingGuard};
    use crate::power::stop_points::{Act, Script, StopAt, until_stop};
    use crate::process::FakeLiveness;
    use crate::store::{AutoStart, DataFile, NamedMutex, ScratchKey, StartKey};

    const BALANCED: Guid = Guid(0x381b4222_f694_41f0_9685_ff5bb260df2e);
    const OTHER: Guid = Guid(0xa000_0000_0000_0000_0000_0000_0000_0001);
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
    const ALL: [(Guid, SettingKey); 3] = [
        (BALANCED, SettingKey::LidAc),
        (BALANCED, SettingKey::LidDc),
        (BALANCED, SettingKey::SleepDc),
    ];

    /// The user's own values before any hold. Test values only, not read from any laptop.
    fn user_values(plan: Guid) -> PlanValues {
        PlanValues {
            active: plan,
            lid_ac: 1,
            lid_dc: 1,
            sleep_ac: 10_800,
            sleep_dc: 600,
            saver_threshold_dc: 30,
        }
    }

    fn user_value(key: SettingKey) -> u32 {
        match key {
            SettingKey::LidAc | SettingKey::LidDc => 1,
            SettingKey::SleepDc => 600,
            SettingKey::SleepAc => 10_800,
            SettingKey::VideoIdleAc => wakeshot_core::ownership::fake::FAKE_SCREEN_OFF[0],
            SettingKey::VideoIdleDc => wakeshot_core::ownership::fake::FAKE_SCREEN_OFF[1],
        }
    }

    /// A fresh folder under `%TEMP%`, removed with everything in it when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "wakeshot-power-io-{tag}-{}-{n}",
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

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The fakes, a temp folder and test mutex names, so each test builds executors over one shared state.
    struct Rig {
        fake: FakePlans,
        liveness: Arc<FakeLiveness>,
        log: Arc<MemoryLog>,
        names: Names,
        dir: TempDir,
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            Self {
                fake: FakePlans::new(user_values(BALANCED)),
                liveness: Arc::default(),
                log: Arc::default(),
                names: Names::test(&format!("power-io-{tag}")),
                dir: TempDir::new(tag),
            }
        }

        fn executor(&self) -> PowerExecutor<FakePlans, FakePlans> {
            self.executor_over(self.fake.clone())
        }

        fn executor_over<N: SafetyNet>(&self, net: N) -> PowerExecutor<FakePlans, N> {
            PowerExecutor::new(
                self.fake.clone(),
                net,
                ME,
                self.names.clone(),
                self.dir.data(),
                self.liveness.clone(),
                self.log.clone(),
            )
        }

        /// The plan calls are the fake's, the journal files real, in `data`: the dry-run net renames and deletes them and
        /// touches no registry key.
        fn executor_at(&self, data: &DataDir) -> PowerExecutor<FakePlans, FileNet<NoGuard>> {
            self.executor_named(data, self.names.clone())
        }

        /// The same with a journal mutex that cannot be taken: Windows refuses the name at once, where one that another
        /// process holds is refused after the 10 s wait, and both give the caller the same answer.
        fn executor_without_lock(
            &self,
            data: &DataDir,
        ) -> PowerExecutor<FakePlans, FileNet<NoGuard>> {
            let names = Names {
                journal: r"Local\no such folder\journal".to_owned(),
                ..self.names.clone()
            };
            self.executor_named(data, names)
        }

        fn executor_named(
            &self,
            data: &DataDir,
            names: Names,
        ) -> PowerExecutor<FakePlans, FileNet<NoGuard>> {
            PowerExecutor::new(
                self.fake.clone(),
                FileNet::dry_run(data.clone(), self.log.clone()),
                ME,
                names,
                data.clone(),
                self.liveness.clone(),
                self.log.clone(),
            )
        }

        fn calls(&self) -> Vec<Call> {
            self.fake.state().calls.clone()
        }

        /// Scripts the call `offset` calls from now.
        fn script_next(&self, offset: usize, action: Action) -> usize {
            let index = self.fake.state().calls.len() + offset;
            self.fake.script(index, action);
            index
        }

        fn set_alive(&self, owner: JournalOwner, alive: Alive) {
            self.liveness
                .alive
                .lock()
                .unwrap()
                .push((process_of(owner), alive));
        }

        fn warned(&self, part: &str) -> bool {
            self.count(Level::Warn, part) > 0
        }

        fn count(&self, level: Level, part: &str) -> usize {
            self.log
                .lines
                .lock()
                .unwrap()
                .iter()
                .filter(|(l, _, text)| *l == level && text.contains(part))
                .count()
        }
    }

    fn known(plan: Guid, key: SettingKey, restored: bool) -> JournalEntry {
        JournalEntry {
            plan,
            key,
            original: user_value(key),
            written: 0,
            restored,
        }
    }

    fn file_entry(e: JournalEntry) -> JournalFileEntry {
        JournalFileEntry {
            plan: e.plan,
            key: JournalKey::Known(e.key),
            original: e.original,
            written: e.written,
            restored: e.restored,
        }
    }

    /// An entry a newer version wrote, with a key this version does not know.
    fn unknown_entry() -> JournalFileEntry {
        JournalFileEntry {
            plan: BALANCED,
            key: JournalKey::Other("hibernateAc".into()),
            original: 10_800,
            written: 0,
            restored: false,
        }
    }

    fn journal_file(owner: JournalOwner, entries: Vec<JournalFileEntry>) -> JournalFile {
        JournalFile {
            version: JournalFile::VERSION,
            owner,
            entries,
        }
    }

    /// Our values (0) stored and in force for `keys`, a journal of `owner` naming each (plus `extra`), and RunOnce set:
    /// what an apply by `owner` left.
    fn overridden(
        fake: &FakePlans,
        owner: JournalOwner,
        keys: &[(Guid, SettingKey)],
        extra: Vec<JournalFileEntry>,
    ) {
        let mut s = fake.state();
        for &(plan, key) in keys {
            s.set_stored(plan, key, 0, SetBy::Override);
            s.set_in_force(plan, key, 0, SetBy::Override);
        }
        let mut entries: Vec<JournalFileEntry> = keys
            .iter()
            .map(|&(plan, key)| file_entry(known(plan, key, false)))
            .collect();
        entries.extend(extra);
        s.journal = FakeJournal::File(journal_file(owner, entries));
        s.run_once = true;
    }

    fn all_three() -> Command {
        Command::Apply {
            plan: BALANCED,
            writes: KEYS.iter().map(|&k| (k, 0)).collect(),
        }
    }

    fn restore(why: RestoreWhy) -> Command {
        Command::Restore { plan: None, why }
    }

    /// What the core sends for `JournalCorrupt`.
    const LOST: Command = Command::ResetLost { damaged: true };

    fn reset_answer(reset: &[SettingKey]) -> Event {
        Event::Done(Outcome::ResetLost {
            reset: reset.to_vec(),
            result: Ok(()),
            journal: Vec::new(),
        })
    }

    /// A crashed tray's values of the three hold keys, stored and in force.
    fn held_by_a_dead_tray(fake: &FakePlans) {
        let mut s = fake.state();
        for key in KEYS {
            s.set_stored(BALANCED, key, 0, SetBy::Override);
            s.set_in_force(BALANCED, key, 0, SetBy::Override);
        }
    }

    /// No hold key is at a value Wakeshot writes, stored or in force.
    fn all_back(fake: &FakePlans) -> bool {
        let s = fake.state();
        let ours = |value: Option<u32>| value == Some(0) || value == Some(SHORT_TIMEOUT_S);
        s.held().is_empty()
            && KEYS
                .iter()
                .all(|&k| !ours(s.stored(BALANCED, k)) && !ours(s.in_force(BALANCED, k)))
    }

    /// Opens `path` without delete sharing, so it can be neither renamed, replaced nor deleted.
    fn held_open(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(path)
            .unwrap()
    }

    /// `rig`'s folder as the Store build lays it out: the data in LocalState, the journal in `.wakeshot`.
    fn store_layout(rig: &Rig) -> DataDir {
        let (root, folder) = (rig.dir.0.join("LocalState"), rig.dir.0.join(".wakeshot"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&folder).unwrap();
        DataDir::split(root, folder)
    }

    fn user_changed(plan: Guid, key: SettingKey) -> Event {
        Event::UserChanged(OwnedKey { plan, key })
    }

    #[test]
    fn read_plan_events_in_order() {
        let rig = Rig::new("read-plan");
        overridden(&rig.fake, ME, &ALL, vec![]);
        rig.fake.state().guard = FakeGuard::Running;
        {
            let mut s = rig.fake.state();
            s.user_write(BALANCED, SettingKey::LidDc, 2);
            s.user_write(BALANCED, SettingKey::SleepDc, 900);
        }
        let mut executor = rig.executor();

        let events = executor.run(&Command::ReadPlan);

        let values = PlanValues {
            lid_ac: 0,
            lid_dc: 2,
            sleep_dc: 900,
            ..user_values(BALANCED)
        };
        assert_eq!(
            events,
            [
                Event::Plan(Ok(values)),
                user_changed(BALANCED, SettingKey::LidDc),
                user_changed(BALANCED, SettingKey::SleepDc),
            ]
        );
        let calls = rig.calls();
        let read_values = calls.iter().position(|c| *c == Call::Values).unwrap();
        let check_load = calls.iter().rposition(|c| *c == Call::LoadJournal).unwrap();
        assert!(read_values < check_load, "{calls:?}");
        // `UserChanged` comes after the entry left the journal (`Event` doc).
        assert_eq!(
            rig.fake.state().known_entries(),
            [known(BALANCED, SettingKey::LidAc, false)]
        );

        // Nothing changed since: only the values.
        assert_eq!(executor.run(&Command::ReadPlan), [Event::Plan(Ok(values))]);
    }

    #[test]
    fn outcomes_carry_the_journal() {
        let rig = Rig::new("outcomes");
        let mut executor = rig.executor();

        let events = executor.run(&all_three());
        let journal = rig.fake.state().known_entries();
        assert_eq!(journal.len(), 3);
        assert_eq!(
            events,
            [Event::Done(Outcome::Applied {
                plan: BALANCED,
                written: KEYS.to_vec(),
                result: Ok(()),
                journal,
            })]
        );

        // Restore calls: load (the safety net check), set_run_once, ensure_guard, then the routine: load, active plan,
        // plan list, three reads, the marks' save, three writes, active plan, set_active.
        let at = rig.script_next(14, Action::Fail(31));
        let events = executor.run(&restore(RestoreWhy::WorkEnded));
        assert_eq!(rig.calls()[at], Call::SetActive(BALANCED));
        let journal = rig.fake.state().known_entries();
        assert_eq!(journal.len(), 3);
        assert!(journal.iter().all(|e| e.restored));
        assert_eq!(
            events,
            [restored(
                None,
                RestoreWhy::WorkEnded,
                Err(Failure {
                    call: "FakePlans::set_active",
                    code: 31,
                }),
                journal,
            )]
        );

        assert_eq!(
            executor.run(&restore(RestoreWhy::WorkEnded)),
            [restored(None, RestoreWhy::WorkEnded, Ok(()), Vec::new())]
        );
        let s = rig.fake.state();
        assert_eq!(s.journal, FakeJournal::Missing);
        assert!(s.held().is_empty());
        assert!(!s.run_once);
    }

    #[test]
    fn failed_plan_read_is_plan_err() {
        let rig = Rig::new("plan-err");
        // Calls: load (the guard check), values, load (the check).
        let at = rig.script_next(1, Action::Fail(5));
        let events = rig.executor().run(&Command::ReadPlan);
        assert_eq!(rig.calls()[at], Call::Values);
        let failed = Failure {
            call: "FakePlans::values",
            code: 5,
        };
        assert_eq!(events, [Event::Plan(Err(failed))]);
        assert!(rig.warned("plan read failed: FakePlans::values failed with 5"));

        // The check still runs, and a change it finds still reaches the core.
        let rig = Rig::new("plan-err-check");
        overridden(&rig.fake, ME, &ALL, vec![]);
        rig.fake.state().user_write(BALANCED, SettingKey::LidAc, 3);
        // Calls: load, set_run_once, ensure_guard, values.
        rig.script_next(3, Action::Fail(5));
        assert_eq!(
            rig.executor().run(&Command::ReadPlan),
            [
                Event::Plan(Err(failed)),
                user_changed(BALANCED, SettingKey::LidAc)
            ]
        );
    }

    #[test]
    fn failed_entry_read_keeps_the_entry_and_plan_is_ok() {
        let rig = Rig::new("entry-err");
        overridden(&rig.fake, ME, &[(BALANCED, SettingKey::LidDc)], vec![]);
        // Calls: load, set_run_once, ensure_guard, values, load, active plan, read of the entry.
        let at = rig.script_next(6, Action::Fail(5));
        let events = rig.executor().run(&Command::ReadPlan);
        assert_eq!(rig.calls()[at], Call::Read(BALANCED, SettingKey::LidDc));
        let values = PlanValues {
            lid_dc: 0,
            ..user_values(BALANCED)
        };
        assert_eq!(events, [Event::Plan(Ok(values))]);
        assert_eq!(
            rig.fake.state().known_entries(),
            [known(BALANCED, SettingKey::LidDc, false)]
        );
        assert!(rig.warned("FakePlans::read failed with 5"));
    }

    #[test]
    fn corrupt_journal_gives_event_once() {
        let rig = Rig::new("corrupt");
        let journal_path = rig.dir.data().file(DataFile::Journal);
        fs::write(&journal_path, b"{ not a journal").unwrap();
        // The dry-run net renames real files and touches no registry key.
        let mut executor = rig.executor_over(FileNet::dry_run(rig.dir.data(), rig.log.clone()));

        // Only a restore sets the file aside: a plan read and an apply leave it.
        let values = Ok(user_values(BALANCED));
        assert_eq!(executor.run(&Command::ReadPlan), [Event::Plan(values)]);
        let events = executor.run(&all_three());
        assert!(matches!(
            &events[..],
            [Event::Done(Outcome::Applied {
                result: Err(ApplyError::SafetyNet(JOURNAL_CORRUPT)),
                ..
            })]
        ));
        assert_eq!(names_in(&rig.dir.0), ["journal.json"]);

        let ended = restore(RestoreWhy::WorkEnded);
        let done = restored(None, RestoreWhy::WorkEnded, Ok(()), Vec::new());
        assert_eq!(executor.run(&ended), [done.clone(), Event::JournalCorrupt]);
        // Not seen before its reset ran: a tray that ends here leaves it to the next start.
        assert_eq!(names_in(&rig.dir.0), ["journal.json.corrupt"]);
        assert_eq!(executor.run(&ended), [done]);
        assert_eq!(executor.run(&LOST), [reset_answer(&[])]);
        assert_eq!(names_in(&rig.dir.0), ["journal.json.corrupt.seen"]);

        // A new corrupt file is a new notice, also for a leftover restore, which has no owner to check then.
        fs::write(&journal_path, b"[1, 2").unwrap();
        let leftover = restore(RestoreWhy::Leftover);
        let done = restored(None, RestoreWhy::Leftover, Ok(()), Vec::new());
        assert_eq!(
            executor.run(&leftover),
            [done.clone(), Event::JournalCorrupt]
        );
        assert_eq!(executor.run(&LOST), [reset_answer(&[])]);
        assert_eq!(names_in(&rig.dir.0), ["journal.json.corrupt.seen"]);
        assert_eq!(
            fs::read(rig.dir.data().file(DataFile::JournalCorruptSeen)).unwrap(),
            b"[1, 2"
        );
        assert_eq!(executor.run(&leftover), [done]);
        assert!(rig.liveness.checked.lock().unwrap().is_empty());

        // A move that fails leaves the file in place: a failed restore, and no notice yet.
        let rig = Rig::new("corrupt-stuck");
        rig.fake.state().journal = FakeJournal::Corrupt;
        // Calls: load (the guard check), the routine's load, the set-aside.
        let at = rig.script_next(2, Action::Fail(32));
        let failed = Failure {
            call: "FakePlans::set_aside_journal",
            code: 32,
        };
        assert_eq!(
            rig.executor().run(&ended),
            [restored(
                None,
                RestoreWhy::WorkEnded,
                Err(failed),
                Vec::new()
            )]
        );
        assert_eq!(rig.calls()[at], Call::SetAsideJournal);
        assert_eq!(rig.fake.state().journal, FakeJournal::Corrupt);
    }

    #[test]
    fn a_lost_journal_reset_answers_its_keys_and_marks_the_file_seen() {
        use wakeshot_core::ownership::fake::{FAKE_DEFAULT_LID, FAKE_DEFAULT_SLEEP_DC};

        let rig = Rig::new("reset");
        let ours = |key: SettingKey| {
            let mut state = rig.fake.state();
            state.set_stored(BALANCED, key, 0, SetBy::Override);
            state.set_in_force(BALANCED, key, 0, SetBy::Override);
        };
        // A crashed tray's battery lid action, and a damaged journal that names it.
        ours(SettingKey::LidDc);
        fs::write(rig.dir.data().file(DataFile::Journal), b"{ not a journal").unwrap();
        // The dry-run net renames real files and touches no registry key.
        let mut executor = rig.executor_over(FileNet::dry_run(rig.dir.data(), rig.log.clone()));
        let lost = Command::ResetLost { damaged: false };
        assert_eq!(executor.run(&lost), [reset_answer(&[SettingKey::LidDc])]);
        let state = rig.fake.state();
        assert_eq!(
            state.in_force(BALANCED, SettingKey::LidDc),
            Some(FAKE_DEFAULT_LID)
        );
        assert!(state.held().is_empty());
        drop(state);
        // Set aside and marked seen, so the next start reports no damaged journal and resets nothing again.
        assert_eq!(names_in(&rig.dir.0), ["journal.json.corrupt.seen"]);
        assert!(rig.warned("journal.json moved to journal.json.corrupt"));

        // The file is gone now: a journal that did not read was restored elsewhere, so nothing is reset.
        ours(SettingKey::SleepDc);
        assert_eq!(executor.run(&lost), [reset_answer(&[])]);
        assert_eq!(
            rig.fake.state().in_force(BALANCED, SettingKey::SleepDc),
            Some(0)
        );
        // After a damaged one was set aside, its values are still in force: reset.
        assert_eq!(executor.run(&LOST), [reset_answer(&[SettingKey::SleepDc])]);
        assert_eq!(
            rig.fake.state().in_force(BALANCED, SettingKey::SleepDc),
            Some(FAKE_DEFAULT_SLEEP_DC)
        );
        assert!(!rig.calls().contains(&Call::EnsureGuard));
    }

    #[test]
    fn leftover_runs_only_for_gone_or_own_owner() {
        let leftover = restore(RestoreWhy::Leftover);
        for (owner, alive, failure) in [
            (DEAD, Some(Alive::Gone), None),
            (DEAD, Some(Alive::Yes), Some(OWNER_ALIVE)),
            (DEAD, Some(Alive::Unknown), Some(OWNER_UNKNOWN)),
            (ME, None, None),
        ] {
            let case = format!("{owner:?} {alive:?}");
            let rig = Rig::new("leftover");
            overridden(&rig.fake, owner, &ALL, vec![]);
            if let Some(alive) = alive {
                rig.set_alive(owner, alive);
            }
            let entries = rig.fake.state().known_entries();

            let events = rig.executor().run(&leftover);

            let s = rig.fake.state();
            match failure {
                None => {
                    assert_eq!(
                        events,
                        [restored(None, RestoreWhy::Leftover, Ok(()), Vec::new())],
                        "{case}"
                    );
                    assert!(s.held().is_empty(), "{case}");
                    assert_eq!(s.journal, FakeJournal::Missing, "{case}");
                }
                Some(failure) => {
                    assert_eq!(
                        events,
                        [restored(
                            None,
                            RestoreWhy::Leftover,
                            Err(failure),
                            entries.clone()
                        )],
                        "{case}"
                    );
                    // The value for the next sign-in, and no guard: one would wait on this tray, not the owner.
                    assert_eq!(s.calls, [Call::LoadJournal, Call::SetRunOnce], "{case}");
                    assert!(s.run_once, "{case}");
                    assert_eq!(s.known_entries(), entries, "{case}");
                    assert_eq!(s.held().len(), 3, "{case}");
                }
            }
            let checked = rig.liveness.checked.lock().unwrap().clone();
            let asked = match owner == ME {
                true => vec![],
                false => vec![process_of(owner)],
            };
            assert_eq!(checked, asked, "{case}");
        }

        // A journal another tray took over between the owner check and the lock is left alone.
        let rig = Rig::new("leftover-taken");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        let taker = JournalOwner { pid: 777, ..ME };
        // Calls: load (the owner check), the RunOnce value, then the routine's load.
        rig.script_next(
            2,
            Action::Run(Box::new(move |s: &mut FakeState| {
                if let FakeJournal::File(file) = &mut s.journal {
                    file.owner = taker;
                }
            })),
        );
        let entries = rig.fake.state().known_entries();
        assert_eq!(
            rig.executor().run(&leftover),
            [restored(
                None,
                RestoreWhy::Leftover,
                Err(OWNER_ALIVE),
                entries
            )]
        );
        assert_eq!(
            rig.calls(),
            [Call::LoadJournal, Call::SetRunOnce, Call::LoadJournal]
        );
        assert_eq!(rig.fake.state().held().len(), 3);

        // No journal: answered without the routine, so no lock and no second read.
        let rig = Rig::new("leftover-missing");
        assert_eq!(
            rig.executor().run(&leftover),
            [restored(None, RestoreWhy::Leftover, Ok(()), Vec::new())]
        );
        assert_eq!(rig.calls(), [Call::LoadJournal]);

        // Any other reason runs whatever the owner: the core sends it for a restore it wants now.
        let rig = Rig::new("leftover-other-why");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        rig.set_alive(DEAD, Alive::Yes);
        assert_eq!(
            rig.executor().run(&restore(RestoreWhy::WorkEnded)),
            [restored(None, RestoreWhy::WorkEnded, Ok(()), Vec::new())]
        );
        assert!(rig.fake.state().held().is_empty());
        assert!(rig.liveness.checked.lock().unwrap().is_empty());
    }

    #[test]
    fn ensures_guard_while_owned() {
        let commands = [
            Command::ReadPlan,
            all_three(),
            restore(RestoreWhy::WorkEnded),
            restore(RestoreWhy::Leftover),
        ];
        for command in &commands {
            for (guard, started) in [
                (FakeGuard::None, 1),
                (FakeGuard::Stopping, 1),
                (FakeGuard::Running, 0),
            ] {
                let case = format!("{command:?} {guard:?}");
                let rig = Rig::new("guard");
                overridden(&rig.fake, ME, &ALL, vec![]);
                rig.fake.state().guard = guard;
                rig.executor().run(command);
                let s = rig.fake.state();
                assert_eq!(
                    s.calls[..3],
                    [Call::LoadJournal, Call::SetRunOnce, Call::EnsureGuard],
                    "{case}"
                );
                assert_eq!(s.guards_started, started, "{case}");
            }
        }

        // A failed start is logged, and the command still runs.
        let rig = Rig::new("guard-fails");
        overridden(&rig.fake, ME, &ALL, vec![]);
        rig.script_next(2, Action::Fail(1450));
        let values = PlanValues {
            lid_ac: 0,
            lid_dc: 0,
            sleep_dc: 0,
            ..user_values(BALANCED)
        };
        assert_eq!(
            rig.executor().run(&Command::ReadPlan),
            [Event::Plan(Ok(values))]
        );
        assert!(rig.warned("guard not started before the plan read"));
        assert_eq!(rig.fake.state().guard, FakeGuard::None);
    }

    /// Explorer's RunOnce pass of a sign-in ran restore mode while this tray lived, so Windows deleted the value. Each
    /// command sets it again before its own work, and says so only when it was missing.
    #[test]
    fn run_once_set_again_while_owned() {
        let commands = [
            ("plan read", Command::ReadPlan),
            ("apply", all_three()),
            ("restore", restore(RestoreWhy::WorkEnded)),
            ("restore", restore(RestoreWhy::Leftover)),
        ];
        for (what, command) in &commands {
            for present in [false, true] {
                let case = format!("{command:?}, value present {present}");
                let rig = Rig::new("run-once-again");
                overridden(&rig.fake, ME, &ALL, vec![]);
                {
                    let mut s = rig.fake.state();
                    s.run_once = present;
                    s.guard = FakeGuard::Running;
                }
                // Seen at the guard call, right after the value's: a restore removes it again in its clean-up.
                let seen = Arc::new(Mutex::new(None));
                let seen_in = seen.clone();
                rig.script_next(
                    2,
                    Action::Run(Box::new(move |s: &mut FakeState| {
                        *seen_in.lock().unwrap() = Some(s.run_once);
                    })),
                );

                rig.executor().run(command);

                assert_eq!(*seen.lock().unwrap(), Some(true), "{case}");
                assert_eq!(
                    rig.calls()[..3],
                    [Call::LoadJournal, Call::SetRunOnce, Call::EnsureGuard],
                    "{case}"
                );
                let said = format!(
                    "RunOnce value was missing while journal.json holds entries to restore; set again before the \
                     {what}"
                );
                assert_eq!(
                    rig.count(Level::Info, &said),
                    usize::from(!present),
                    "{case}"
                );
            }
        }

        // The plan read every 10 s of a hold keeps it: deleted at any time, it is back on the next read.
        let rig = Rig::new("run-once-reads");
        overridden(&rig.fake, ME, &ALL, vec![]);
        let mut executor = rig.executor();
        let values = PlanValues {
            lid_ac: 0,
            lid_dc: 0,
            sleep_dc: 0,
            ..user_values(BALANCED)
        };
        for _ in 0..2 {
            rig.fake.state().run_once = false;
            assert_eq!(executor.run(&Command::ReadPlan), [Event::Plan(Ok(values))]);
            assert!(rig.fake.state().run_once);
            assert_eq!(executor.run(&Command::ReadPlan), [Event::Plan(Ok(values))]);
            assert!(rig.fake.state().run_once);
        }
        assert_eq!(rig.count(Level::Info, "set again before the plan read"), 2);
        assert_eq!(rig.fake.state().known_entries().len(), 3);

        // A failed write is logged like a failed guard start: the guard is still started and the command still runs.
        let rig = Rig::new("run-once-fails");
        overridden(&rig.fake, ME, &ALL, vec![]);
        rig.fake.state().run_once = false;
        rig.script_next(1, Action::Fail(5));
        let mut executor = rig.executor();
        assert_eq!(executor.run(&Command::ReadPlan), [Event::Plan(Ok(values))]);
        assert!(rig.warned(
            "RunOnce value not set before the plan read: FakePlans::set_run_once failed with 5; it runs without one"
        ));
        let s = rig.fake.state();
        assert!(!s.run_once);
        assert_eq!((s.guard, s.guards_started), (FakeGuard::Running, 1));
        assert_eq!(s.known_entries().len(), 3);
        drop(s);
        // The next command tries again.
        assert_eq!(executor.run(&Command::ReadPlan), [Event::Plan(Ok(values))]);
        assert!(rig.fake.state().run_once);
    }

    /// The same with the tray's real safety net over a test RunOnce key, which Windows never runs: the value comes back
    /// as the tray writes it, a value that is there is not written again, and the restore's clean-up removes it for
    /// good.
    #[test]
    fn run_once_comes_back_with_the_real_net() {
        const EXE: &str = r"C:\Wakeshot executor test\wakeshot-tray.exe";
        let key = ScratchKey::new("power::executor::run_once_comes_back_with_the_real_net");
        let auto = AutoStart::at(key.path());
        let rig = Rig::new("run-once-real");
        let net = FileNet::tray(
            rig.dir.data(),
            auto.clone(),
            Path::new(EXE),
            RecordingGuard::default(),
            rig.log.clone(),
        );
        let mut executor = rig.executor_over(net);
        let value = || auto.get(StartKey::RunOnce, RUN_ONCE_NAME);
        let command = Some(format!("\"{EXE}\" --restore"));
        let written = || rig.count(Level::Info, "RunOnce value WakeshotRestore set to");

        let events = executor.run(&all_three());
        assert!(
            matches!(
                events.as_slice(),
                [Event::Done(Outcome::Applied { result: Ok(()), .. })]
            ),
            "{events:?}"
        );
        assert_eq!(value(), Ok(command.clone()));
        assert_eq!(written(), 1);

        // Explorer's RunOnce pass deletes it before it runs restore mode, which finds this tray alive and exits.
        assert_eq!(auto.remove(StartKey::RunOnce, RUN_ONCE_NAME), Ok(true));
        executor.run(&Command::ReadPlan);
        assert_eq!(value(), Ok(command.clone()));
        assert_eq!(written(), 2);
        assert_eq!(rig.count(Level::Info, "set again before the plan read"), 1);
        executor.run(&Command::ReadPlan);
        assert_eq!(value(), Ok(command));
        assert_eq!(written(), 2, "a value that is there is only read");

        executor.run(&restore(RestoreWhy::WorkEnded));
        assert_eq!(value(), Ok(None));
        assert!(!rig.dir.data().file(DataFile::Journal).exists());
        executor.run(&Command::ReadPlan);
        assert_eq!(value(), Ok(None), "nothing owned: no value");
        assert_eq!(written(), 2);
    }

    /// The plan read's safety net calls are stop points too. A stop at any call of a plan read, the RunOnce value
    /// deleted at sign-in, writes no plan value and leaves every value reachable through the journal; the value is back
    /// once its call ran; the next start restores every value.
    #[test]
    fn plan_read_stop_points() {
        let start = WalkStart {
            name: "this tray's three entries, RunOnce deleted at sign-in",
            set: |fake| {
                overridden(fake, ME, &ALL, vec![]);
                let mut s = fake.state();
                s.run_once = false;
                s.guard = FakeGuard::Running;
            },
            has_unknown: false,
        };
        let calls = {
            let rig = walk_rig(&start);
            rig.executor().run(&Command::ReadPlan);
            rig.calls()
        };
        assert_eq!(
            calls[..3],
            [Call::LoadJournal, Call::SetRunOnce, Call::EnsureGuard]
        );

        for (k, call) in calls.iter().enumerate() {
            let case = format!("{}: stop at call {k} ({call:?})", start.name);
            let rig = walk_rig(&start);
            rig.fake.script(k, Action::Stop);
            let mut executor = rig.executor();
            let ran = catch_unwind(AssertUnwindSafe(|| executor.run(&Command::ReadPlan)));
            assert!(ran.is_err(), "{case}: no stop");
            {
                let s = rig.fake.state();
                assert!(
                    !s.calls
                        .iter()
                        .any(|c| matches!(c, Call::Write(..) | Call::SetActive(_))),
                    "{case}: {:?}",
                    s.calls
                );
                assert!(s.held_without_entry().is_empty(), "{case}");
                let entries = s.known_entries();
                assert_eq!(entries.len(), 3, "{case}");
                for e in entries {
                    assert_eq!(e.original, user_value(e.key), "{case}: {e:?}");
                }
                // A stop panics before its call does anything, so the value is back only after call 1.
                assert_eq!(s.run_once, k > 1, "{case}");
            }

            // The tray is gone now: its next start restores.
            let next = rig.executor().startup();
            assert_restored(&rig, &start, &next, &format!("{case}, then a start"));
        }
    }

    /// Nothing this version can restore, or nothing known: no value and no guard. A journal that does not read is
    /// skipped too, so a value Windows deleted stays missing while reads fail (architecture section 5, "Gap left").
    #[test]
    fn no_safety_net_without_a_known_entry() {
        type Start = (&'static str, fn(&FakePlans));
        let starts: [Start; 5] = [
            ("no journal", |_| {}),
            ("corrupt journal", |fake| {
                fake.state().journal = FakeJournal::Corrupt;
            }),
            ("journal does not read", |fake| {
                // This tray's entries, held: a read that fails cannot know they are there.
                overridden(fake, ME, &ALL, vec![]);
                fake.state().journal = FakeJournal::Unreadable(32);
            }),
            ("only unknown entries, this tray's", |fake| {
                fake.state().journal = FakeJournal::File(journal_file(ME, vec![unknown_entry()]));
            }),
            ("only unknown entries, another owner's", |fake| {
                fake.state().journal = FakeJournal::File(journal_file(DEAD, vec![unknown_entry()]));
            }),
        ];
        let commands = [
            Command::ReadPlan,
            Command::Restore {
                plan: Some(OTHER),
                why: RestoreWhy::PlanSwitch,
            },
        ];
        for (name, start) in starts {
            for command in &commands {
                let rig = Rig::new("no-guard");
                start(&rig.fake);
                // Cleared first, so a value there after the command could only come from it.
                rig.fake.state().run_once = false;
                rig.set_alive(DEAD, Alive::Unknown);
                rig.executor().run(command);
                let s = rig.fake.state();
                assert!(
                    !s.calls.contains(&Call::EnsureGuard) && !s.calls.contains(&Call::SetRunOnce),
                    "{name} {command:?}: {:?}",
                    s.calls
                );
                assert_eq!(s.guards_started, 0, "{name} {command:?}");
                assert!(!s.run_once, "{name} {command:?}");
            }
        }

        // A fresh apply sets its RunOnce value and starts its guard in its own safety net step, not before it.
        let rig = Rig::new("no-guard-apply");
        rig.executor().run(&all_three());
        let calls = rig.calls();
        assert_eq!(calls[..2], [Call::LoadJournal, Call::LoadJournal]);
        assert_eq!(calls.iter().filter(|c| **c == Call::EnsureGuard).count(), 1);
        assert_eq!(calls.iter().filter(|c| **c == Call::SetRunOnce).count(), 1);
    }

    /// A leftover of another owner that this tray cannot restore yet (owner alive or of unknown liveness, or a restore
    /// that keeps failing) gets the RunOnce value back, so the next sign-in still restores it if this tray dies first.
    /// It gets no guard: a guard waits on this tray, not on the owner.
    #[test]
    fn another_owners_leftover_gets_the_value_not_a_guard() {
        let commands = [
            ("plan read", Command::ReadPlan),
            ("apply", all_three()),
            (
                "restore",
                Command::Restore {
                    plan: Some(OTHER),
                    why: RestoreWhy::PlanSwitch,
                },
            ),
            ("restore", restore(RestoreWhy::Leftover)),
        ];
        for (what, command) in &commands {
            for alive in [Alive::Yes, Alive::Unknown] {
                let case = format!("{command:?}, owner {alive:?}");
                let rig = Rig::new("other-owner");
                overridden(&rig.fake, DEAD, &ALL, vec![]);
                // Deleted by the sign-in's RunOnce pass.
                rig.fake.state().run_once = false;
                rig.set_alive(DEAD, alive);

                rig.executor().run(command);

                let s = rig.fake.state();
                assert_eq!(
                    s.calls[..2],
                    [Call::LoadJournal, Call::SetRunOnce],
                    "{case}"
                );
                assert_ne!(s.calls.get(2), Some(&Call::EnsureGuard), "{case}");
                let said = format!(
                    "RunOnce value was missing while journal.json holds entries to restore; set again before the \
                     {what}"
                );
                assert_eq!(rig.count(Level::Info, &said), 1, "{case}");
                // An apply that takes the journal over starts this tray's guard in its own step 3, after its own load.
                if !matches!(command, Command::Apply { .. }) {
                    assert!(
                        !s.calls.contains(&Call::EnsureGuard),
                        "{case}: {:?}",
                        s.calls
                    );
                    assert_eq!(s.guards_started, 0, "{case}");
                    assert_eq!(s.known_entries().len(), 3, "{case}");
                    assert!(s.run_once, "{case}");
                }
            }
        }

        // The value stays while the owner's liveness is unknown; once the owner is gone, the retry restores and its
        // clean-up removes the value. No guard at any point.
        let rig = Rig::new("other-owner-then-gone");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        rig.fake.state().run_once = false;
        rig.set_alive(DEAD, Alive::Unknown);
        let mut executor = rig.executor();
        executor.run(&Command::ReadPlan);
        assert!(rig.fake.state().run_once);
        executor.run(&restore(RestoreWhy::Leftover));
        assert!(rig.fake.state().run_once);
        assert_eq!(rig.fake.state().known_entries().len(), 3);
        rig.liveness.alive.lock().unwrap().clear();
        assert_eq!(
            executor.run(&restore(RestoreWhy::Leftover)),
            [restored(None, RestoreWhy::Leftover, Ok(()), Vec::new())]
        );
        let s = rig.fake.state();
        assert_eq!(s.journal, FakeJournal::Missing);
        assert!(s.held().is_empty());
        assert!(!s.run_once);
        assert_eq!(s.guards_started, 0);
    }

    #[test]
    fn other_commands_give_no_events() {
        let rig = Rig::new("other");
        overridden(&rig.fake, ME, &ALL, vec![]);
        let mut executor = rig.executor();
        for command in [
            Command::Requests {
                system: true,
                display: false,
            },
            Command::Retake,
            Command::Lock,
            Command::Notify(Notice::RestoreFailed),
            Command::Log("hold started".into()),
            Command::OpenLog,
            Command::Quit,
        ] {
            assert!(executor.run(&command).is_empty(), "{command:?}");
        }
        assert!(rig.calls().is_empty());
    }

    #[test]
    fn startup_restores_gone_owner() {
        let rig = Rig::new("start-gone");
        overridden(&rig.fake, DEAD, &ALL, vec![]);

        let startup = rig.executor().startup();

        assert_eq!(
            startup,
            Startup {
                journal: None,
                corrupt: false,
                unread: false,
            }
        );
        let s = rig.fake.state();
        assert!(s.held().is_empty());
        for key in KEYS {
            assert_eq!(s.stored(BALANCED, key), Some(user_value(key)));
            assert_eq!(s.in_force(BALANCED, key), Some(user_value(key)));
        }
        assert_eq!(s.journal, FakeJournal::Missing);
        assert!(!s.run_once);
        assert_eq!(s.guards_started, 0);
        assert_eq!(*rig.liveness.checked.lock().unwrap(), [process_of(DEAD)]);
    }

    fn assert_left_alone(alive: Alive) {
        let rig = Rig::new("start-left");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        rig.set_alive(DEAD, alive);
        let entries = rig.fake.state().known_entries();

        let startup = rig.executor().startup();

        assert_eq!(
            startup,
            Startup {
                journal: Some(Journal {
                    owner: DEAD,
                    entries
                }),
                corrupt: false,
                unread: false,
            }
        );
        let s = rig.fake.state();
        assert_eq!(s.calls, [Call::LoadJournal]);
        assert_eq!(s.held().len(), 3);
        assert!(s.run_once);
    }

    #[test]
    fn startup_leaves_unknown_owner() {
        assert_left_alone(Alive::Unknown);
    }

    #[test]
    fn startup_leaves_live_owner() {
        assert_left_alone(Alive::Yes);
    }

    /// A journal that does not read is left as it is and said so, for the core's `Leftover` retry; every other answer
    /// of the read is not `unread`.
    #[test]
    fn startup_says_when_the_journal_does_not_read() {
        let rig = Rig::new("start-not-read");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        rig.script_next(0, Action::Fail(32));

        let startup = rig.executor().startup();

        assert_eq!(
            startup,
            Startup {
                journal: None,
                corrupt: false,
                unread: true,
            }
        );
        let s = rig.fake.state();
        assert_eq!(s.calls, [Call::LoadJournal]);
        assert_eq!(s.held().len(), 3);
        assert!(s.run_once);
        drop(s);
        assert!(rig.warned("startup: journal.json does not read: "));

        // The first `Leftover` retry reads it again and restores, its owner being Gone.
        let mut executor = rig.executor();
        let events = executor.run(&Command::Restore {
            plan: None,
            why: RestoreWhy::Leftover,
        });
        assert!(
            matches!(
                events.as_slice(),
                [Event::Done(Outcome::Restored { result: Ok(()), journal, .. })] if journal.is_empty()
            ),
            "{events:?}"
        );
        assert!(rig.fake.state().held().is_empty());

        for journal in [
            FakeJournal::Missing,
            FakeJournal::Corrupt,
            FakeJournal::File(journal_file(DEAD, vec![])),
        ] {
            let rig = Rig::new("start-read");
            rig.fake.state().journal = journal.clone();
            assert!(!rig.executor().startup().unread, "{journal:?}");
        }
    }

    /// Left by restore mode, the CLI or a hook, set aside by a tray's own start, or left by 0.1.0: each start reports it
    /// until the reset it brings worked, then no start does. A `.seen` file, 0.1.0's too, is never reported.
    #[test]
    fn startup_reports_a_damaged_journal_until_its_reset_worked() {
        let none_found = Startup {
            journal: None,
            corrupt: false,
            unread: false,
        };
        let found = Startup {
            journal: None,
            corrupt: true,
            unread: false,
        };
        for file in [DataFile::JournalCorrupt, DataFile::Journal] {
            for store in [false, true] {
                let case = format!("{file:?}, store {store}");
                let rig = Rig::new("start-corrupt");
                let data = match store {
                    true => store_layout(&rig),
                    false => rig.dir.data(),
                };
                held_by_a_dead_tray(&rig.fake);
                fs::write(data.file(DataFile::JournalCorruptSeen), b"older").unwrap();
                fs::write(data.file(file), b"{ not a journal").unwrap();
                let start = || rig.executor_at(&data).startup();

                // The first start ends before its reset, as a crash, a failed window or a sign-out would end it.
                assert_eq!(start(), found, "{case}");
                assert_eq!(start(), found, "{case}");
                assert!(corrupt_left(&data), "{case}");
                let mut executor = rig.executor_at(&data);
                assert_eq!(executor.startup(), found, "{case}");
                assert_eq!(executor.run(&LOST), [reset_answer(&KEYS)], "{case}");
                assert!(all_back(&rig.fake), "{case}");
                assert_eq!(start(), none_found, "{case}");
                assert_eq!(
                    fs::read(data.file(DataFile::JournalCorruptSeen)).unwrap(),
                    b"{ not a journal",
                    "{case}"
                );
                assert_eq!(data.journal_dir().exists(), !store, "{case}");
            }
        }
    }

    /// A reset that could not take the journal mutex ran nothing, so its file stays for the next start.
    #[test]
    fn a_reset_without_the_journal_mutex_leaves_the_file_to_the_next_start() {
        let rig = Rig::new("reset-no-lock");
        let data = rig.dir.data();
        held_by_a_dead_tray(&rig.fake);
        fs::write(data.file(DataFile::JournalCorrupt), b"{ set aside").unwrap();
        let mut executor = rig.executor_without_lock(&data);
        let events = executor.run(&LOST);
        assert!(
            matches!(
                events.as_slice(),
                [Event::Done(Outcome::ResetLost { reset, result: Err(_), .. })] if reset.is_empty()
            ),
            "{events:?}"
        );
        assert_eq!(names_in(&rig.dir.0), ["journal.json.corrupt"]);

        let mut next = rig.executor_at(&data);
        assert!(next.startup().corrupt);
        assert_eq!(next.run(&LOST), [reset_answer(&KEYS)]);
        assert!(all_back(&rig.fake));
        assert!(!rig.executor_at(&data).startup().corrupt);
    }

    /// Each build's reset leaves alone what the other build's journal names: a tray's, here at its start and at its Quit,
    /// beside the other build's leftover that still waits for its own restore.
    #[test]
    fn a_reset_leaves_what_the_other_builds_journal_names() {
        for store in [false, true] {
            for quits in [false, true] {
                let case = format!("store {store}, quits {quits}");
                let rig = Rig::new("reset-beside");
                let other = rig.dir.0.join("other");
                let mine = match store {
                    true => store_layout(&rig),
                    false => DataDir::at(rig.dir.0.join("mine")),
                }
                .beside(Ok(other.clone()));
                fs::create_dir_all(mine.root()).unwrap();
                fs::create_dir_all(&other).unwrap();
                held_by_a_dead_tray(&rig.fake);
                fs::write(mine.file(DataFile::JournalCorrupt), b"{ damaged").unwrap();
                let entries = vec![file_entry(known(BALANCED, SettingKey::SleepDc, false))];
                let bytes = serde_json::to_vec(&journal_file(DEAD, entries)).unwrap();
                fs::write(other.join("journal.json"), &bytes).unwrap();

                let mut executor = rig.executor_at(&mine);
                let reset = reset_answer(&[SettingKey::LidAc, SettingKey::LidDc]);
                if quits {
                    let why = RestoreWhy::Quit;
                    assert_eq!(
                        executor.run(&restore(why)),
                        [restored(None, why, Ok(()), Vec::new()), reset],
                        "{case}"
                    );
                } else {
                    assert!(executor.startup().corrupt, "{case}");
                    assert_eq!(executor.run(&LOST), [reset], "{case}");
                }
                assert!(!corrupt_left(&mine), "{case}");
                assert_eq!(
                    fs::read(other.join("journal.json")).unwrap(),
                    bytes,
                    "{case}"
                );
                // The other build's restore still finds its value in force, so it gives the user's back.
                assert_eq!(
                    rig.fake.state().in_force(BALANCED, SettingKey::SleepDc),
                    Some(0),
                    "{case}"
                );
                let others = DataDir::at(other);
                assert_eq!(rig.executor_at(&others).startup().journal, None, "{case}");
                assert_eq!(
                    rig.fake.state().in_force(BALANCED, SettingKey::SleepDc),
                    Some(user_value(SettingKey::SleepDc)),
                    "{case}"
                );
            }
        }
    }

    /// A reset that can never work on one key, over two starts on real files: the user's own Do nothing and Never, set
    /// after the first, are not reset by the second.
    #[test]
    fn a_reset_that_keeps_failing_leaves_the_users_later_choice() {
        let rig = Rig::new("reset-keeps-failing");
        let data = rig.dir.data();
        held_by_a_dead_tray(&rig.fake);
        fs::write(data.file(DataFile::JournalCorrupt), b"{ damaged").unwrap();
        let failed = |events: &[Event], reset: &[SettingKey]| {
            matches!(
                events,
                [Event::Done(Outcome::ResetLost { reset: got, result: Err(_), .. })] if got == reset
            )
        };
        // The plan calls: the active plan, then the lid on AC's read, default and write.
        rig.script_next(3, Action::Fail(5));
        let events = rig.executor_at(&data).run(&LOST);
        assert!(
            failed(&events, &[SettingKey::LidDc, SettingKey::SleepDc]),
            "{events:?}"
        );
        {
            let mut s = rig.fake.state();
            s.user_write(BALANCED, SettingKey::LidDc, 0);
            s.user_write(BALANCED, SettingKey::SleepDc, 0);
        }
        for _ in 0..2 {
            let mut executor = rig.executor_at(&data);
            assert!(executor.startup().corrupt);
            // No read of the active plan first: the key is left on its plan.
            rig.script_next(2, Action::Fail(5));
            let events = executor.run(&LOST);
            assert!(failed(&events, &[]), "{events:?}");
        }
        let s = rig.fake.state();
        for key in [SettingKey::LidDc, SettingKey::SleepDc] {
            assert_eq!(s.in_force_by(BALANCED, key), Some(SetBy::User), "{key:?}");
        }
        drop(s);
        assert_eq!(
            rig.executor_at(&data).run(&LOST),
            [reset_answer(&[SettingKey::LidAc])]
        );
        assert!(!rig.executor_at(&data).startup().corrupt);
    }

    /// A damaged journal that cannot go aside, another program holding it open or the journal mutex not taken, is work
    /// this start left, so the core retries it; the retry sets it aside once it can.
    #[test]
    fn startup_says_when_a_damaged_journal_stays_in_place() {
        for held in [true, false] {
            let rig = Rig::new("start-corrupt-in-place");
            let data = rig.dir.data();
            held_by_a_dead_tray(&rig.fake);
            let journal = data.file(DataFile::Journal);
            fs::write(&journal, b"{ not a journal").unwrap();
            let holder = held.then(|| held_open(&journal));
            let mut executor = match held {
                true => rig.executor_at(&data),
                false => rig.executor_without_lock(&data),
            };
            assert_eq!(
                executor.startup(),
                Startup {
                    journal: None,
                    corrupt: false,
                    unread: true,
                },
                "held {held}"
            );
            assert!(rig.warned("startup: journal.json is damaged and not set aside"));
            let leftover = restore(RestoreWhy::Leftover);
            let retried = executor.run(&leftover);
            assert!(
                matches!(
                    retried.as_slice(),
                    [Event::Done(Outcome::Restored { result: Err(_), .. })]
                ),
                "held {held}: {retried:?}"
            );
            assert_eq!(names_in(&rig.dir.0), ["journal.json"], "held {held}");

            drop(holder);
            let mut executor = rig.executor_at(&data);
            assert_eq!(
                executor.run(&leftover),
                [
                    restored(None, RestoreWhy::Leftover, Ok(()), Vec::new()),
                    Event::JournalCorrupt
                ],
                "held {held}"
            );
            assert_eq!(executor.run(&LOST), [reset_answer(&KEYS)], "held {held}");
            assert!(all_back(&rig.fake), "held {held}");
        }

        // Damaged between the owner check's read and the routine's, and not set aside: the same.
        let rig = Rig::new("start-corrupt-between");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        rig.script_next(
            1,
            Action::Run(Box::new(|s: &mut FakeState| {
                s.journal = FakeJournal::Corrupt;
            })),
        );
        rig.script_next(2, Action::Fail(32));
        let startup = rig.executor().startup();
        assert_eq!(rig.calls()[2], Call::SetAsideJournal);
        assert_eq!((startup.journal, startup.unread), (None, true));
    }

    /// The core takes no event after Quit, and may take none after the end of the session, so their own restore resets,
    /// also a file whose reset an earlier event of this run never brought or that failed. Any other restore leaves the
    /// reset to the core.
    #[test]
    fn the_last_restore_resets_a_damaged_journal_itself() {
        for why in [RestoreWhy::Quit, RestoreWhy::SessionEnd] {
            for file in [DataFile::Journal, DataFile::JournalCorrupt] {
                let case = format!("{why:?} {file:?}");
                let rig = Rig::new("last-restore");
                let data = rig.dir.data();
                held_by_a_dead_tray(&rig.fake);
                fs::write(data.file(file), b"{ not a journal").unwrap();
                assert_eq!(
                    rig.executor_at(&data).run(&restore(why)),
                    [restored(None, why, Ok(()), Vec::new()), reset_answer(&KEYS)],
                    "{case}"
                );
                assert!(all_back(&rig.fake), "{case}");
                assert_eq!(
                    names_in(&rig.dir.0),
                    ["journal.json.corrupt.seen"],
                    "{case}"
                );
                assert!(!rig.executor_at(&data).startup().corrupt, "{case}");
            }
        }

        let rig = Rig::new("last-restore-none");
        let data = rig.dir.data();
        assert_eq!(
            rig.executor_at(&data).run(&restore(RestoreWhy::Quit)),
            [restored(None, RestoreWhy::Quit, Ok(()), Vec::new())]
        );
        assert!(
            !rig.calls().contains(&Call::ActivePlan),
            "nothing damaged: no reset"
        );

        // A restore that failed, here at the move: no reset, which would wait for the lock a second time or find the
        // entries the restore kept. The next start has the file.
        for why in [RestoreWhy::Quit, RestoreWhy::SessionEnd] {
            let rig = Rig::new("last-restore-failed");
            let data = rig.dir.data();
            held_by_a_dead_tray(&rig.fake);
            let journal = data.file(DataFile::Journal);
            fs::write(&journal, b"{ not a journal").unwrap();
            fs::write(data.file(DataFile::JournalCorrupt), b"{ an older one").unwrap();
            let holder = held_open(&journal);
            let events = rig.executor_at(&data).run(&restore(why));
            assert!(
                matches!(
                    events.as_slice(),
                    [Event::Done(Outcome::Restored { result: Err(_), .. })]
                ),
                "{why:?}: {events:?}"
            );
            drop(holder);
            assert!(rig.executor_at(&data).startup().corrupt, "{why:?}");
        }
    }

    #[test]
    fn a_corrupt_file_it_cannot_mark_seen_is_deleted_after_its_reset() {
        // Left there, it would be reset again at every start, by then maybe over the user's own values.
        let rig = Rig::new("corrupt-stuck");
        let data = rig.dir.data();
        let corrupt = data.file(DataFile::JournalCorrupt);
        let seen = data.file(DataFile::JournalCorruptSeen);
        held_by_a_dead_tray(&rig.fake);
        fs::write(&corrupt, b"{ set aside by restore mode").unwrap();
        fs::write(&seen, b"an older one").unwrap();
        // Held open without delete sharing, so the rename over it fails.
        let seen_held = held_open(&seen);
        let mut executor = rig.executor_at(&data);
        assert!(executor.startup().corrupt);
        assert_eq!(executor.run(&LOST), [reset_answer(&KEYS)]);
        assert!(rig.warned("deleted instead, so no later start resets again"));
        assert!(!corrupt.exists());
        assert!(!rig.executor_at(&data).startup().corrupt);
        drop(seen_held);

        // One that cannot be deleted either is reset again by each start, which answers nothing reset, so the core
        // shows no notice for it.
        fs::write(&corrupt, b"{ set aside by a hook").unwrap();
        let corrupt_held = held_open(&corrupt);
        for _ in 0..2 {
            let mut executor = rig.executor_at(&data);
            assert!(executor.startup().corrupt);
            assert_eq!(executor.run(&LOST), [reset_answer(&[])]);
        }
        assert!(rig.warned("not deleted either"));
        drop(corrupt_held);
        assert_eq!(rig.executor_at(&data).run(&LOST), [reset_answer(&[])]);
        assert_eq!(fs::read(&seen).unwrap(), b"{ set aside by a hook");
        assert!(!rig.executor_at(&data).startup().corrupt);
    }

    /// The Store layout: when the move to `.seen` fails and the corrupt file is deleted instead, the journal folder in
    /// the profile goes too once it is empty.
    #[test]
    fn the_corrupt_fallback_takes_the_empty_store_journal_folder() {
        let rig = Rig::new("corrupt-split");
        let data = store_layout(&rig);
        fs::write(data.file(DataFile::JournalCorrupt), b"{ set aside").unwrap();
        let seen = data.file(DataFile::JournalCorruptSeen);
        fs::write(&seen, b"an older one").unwrap();
        // Held open without delete sharing, so the move over it fails.
        let seen_held = held_open(&seen);
        rig.executor_at(&data).run(&LOST);
        drop(seen_held);
        assert!(rig.warned("deleted instead"));
        assert!(
            !data.journal_dir().exists(),
            "the emptied journal folder goes"
        );
        assert!(data.root().is_dir());
    }

    type Walked<'a> = PowerExecutor<StopAt<'a, FakePlans>, StopAt<'a, FileNet<NoGuard>>>;

    /// A tray's start, with the commands its core sends for what the start and each answer report.
    fn start_of_a_run(executor: &mut Walked<'_>) {
        let startup = executor.startup();
        let mut lost = startup.corrupt;
        if startup.unread {
            let events = executor.run(&restore(RestoreWhy::Leftover));
            lost |= events.contains(&Event::JournalCorrupt);
        }
        if lost {
            executor.run(&LOST);
        }
    }

    fn quit(executor: &mut Walked<'_>) {
        executor.run(&restore(RestoreWhy::Quit));
    }

    fn session_end(executor: &mut Walked<'_>) {
        executor.run(&restore(RestoreWhy::SessionEnd));
    }

    /// The hold ended and its `JournalCorrupt` is on its way to the core as the user quits.
    fn work_end_then_quit(executor: &mut Walked<'_>) {
        executor.run(&restore(RestoreWhy::WorkEnded));
        quit(executor);
    }

    /// A hold's apply waits on the IO queue as the damaged file goes aside, so it runs before the reset and journals
    /// values of the damaged one as the user's: the core sends its entries back and resets once more.
    fn apply_before_the_reset(executor: &mut Walked<'_>) {
        executor.run(&restore(RestoreWhy::WorkEnded));
        executor.run(&all_three());
        executor.run(&LOST);
        executor.run(&restore(RestoreWhy::WorkEnded));
        executor.run(&LOST);
    }

    /// A stop, or a failure, at each call of each part of a run that meets a damaged journal, on real files in both
    /// builds' layouts: until every value is back, stored and in force, a file leads back; the next start finishes, and
    /// the start after it reports nothing.
    #[test]
    fn damaged_journal_stop_points() {
        // One call of a run: the plan calls are the fake's, the journal's files are real.
        fn run(
            rig: &Rig,
            data: &DataDir,
            at: Option<(usize, Act)>,
            part: fn(&mut Walked<'_>),
        ) -> (bool, Vec<String>) {
            let (mut plans, mut net) = (
                rig.fake.clone(),
                FileNet::dry_run(data.clone(), rig.log.clone()),
            );
            let script = Script::new(at);
            let mut executor = PowerExecutor::new(
                StopAt::new(&mut plans, &script),
                StopAt::new(&mut net, &script),
                ME,
                rig.names.clone(),
                data.clone(),
                rig.liveness.clone(),
                rig.log.clone(),
            );
            let ended = until_stop(|| part(&mut executor)).is_some();
            (ended, script.calls())
        }
        type Part = (&'static str, fn(&mut Walked<'_>));
        let parts: [Part; 5] = [
            ("start", start_of_a_run),
            ("quit", quit),
            ("session end", session_end),
            ("work end, then quit", work_end_then_quit),
            ("an apply before the reset", apply_before_the_reset),
        ];
        let mut points = 0;
        for (name, part) in parts {
            for file in [DataFile::Journal, DataFile::JournalCorrupt] {
                for store in [false, true] {
                    let damaged = || {
                        let rig = Rig::new("damaged-walk");
                        let data = match store {
                            true => store_layout(&rig),
                            false => rig.dir.data(),
                        };
                        held_by_a_dead_tray(&rig.fake);
                        {
                            // Battery sleep at the sleep route's 1 minute, so an apply has a value to journal.
                            let mut s = rig.fake.state();
                            let (key, short) = (SettingKey::SleepDc, SHORT_TIMEOUT_S);
                            s.set_stored(BALANCED, key, short, SetBy::Override);
                            s.set_in_force(BALANCED, key, short, SetBy::Override);
                        }
                        fs::write(data.file(file), b"{ not a journal").unwrap();
                        (rig, data)
                    };
                    let calls = {
                        let (rig, data) = damaged();
                        let (ended, calls) = run(&rig, &data, None, part);
                        assert!(ended && all_back(&rig.fake), "{name} {file:?}: {calls:?}");
                        assert_eq!(calls.last().map(String::as_str), Some("mark_seen"));
                        let saves = calls.iter().any(|c| c.starts_with("save_journal"));
                        assert_eq!(saves, name == "an apply before the reset", "{name}");
                        calls
                    };
                    for (k, call) in calls.iter().enumerate() {
                        for act in [Act::Stop, Act::Fail] {
                            let case =
                                format!("{name} {file:?} store {store}: {act:?} at {k} ({call})");
                            let (rig, data) = damaged();
                            let (ended, _) = run(&rig, &data, Some((k, act)), part);
                            assert_eq!(ended, act == Act::Fail, "{case}");
                            let left = corrupt_left(&data) || data.file(DataFile::Journal).exists();
                            assert!(left || all_back(&rig.fake), "{case}");

                            run(&rig, &data, None, start_of_a_run);
                            assert!(all_back(&rig.fake), "{case}, then a start");
                            assert_eq!(
                                rig.executor_at(&data).startup(),
                                Startup {
                                    journal: None,
                                    corrupt: false,
                                    unread: false,
                                },
                                "{case}, then a start"
                            );
                            assert_eq!(names_in(data.root()), ["journal.json.corrupt.seen"]);
                            points += 1;
                        }
                    }
                }
            }
        }
        println!("{points} points of a damaged journal walked");
    }

    #[test]
    fn startup_journal_holds_known_entries_only() {
        // An owner alive: the known entries, never the newer version's.
        let rig = Rig::new("start-known");
        overridden(&rig.fake, DEAD, &ALL, vec![unknown_entry()]);
        rig.set_alive(DEAD, Alive::Yes);
        let startup = rig.executor().startup();
        let entries: Vec<JournalEntry> = ALL
            .iter()
            .map(|&(plan, key)| known(plan, key, false))
            .collect();
        assert_eq!(
            startup.journal,
            Some(Journal {
                owner: DEAD,
                entries
            })
        );

        // Only a newer version's entries: none to report, also when the owner is alive.
        let rig = Rig::new("start-unknown-only");
        rig.fake.state().journal = FakeJournal::File(journal_file(DEAD, vec![unknown_entry()]));
        rig.set_alive(DEAD, Alive::Yes);
        assert_eq!(rig.executor().startup().journal, None);

        // A failed restore: what it left, known entries only; the newer version's entry stays in the file.
        let rig = Rig::new("start-failed");
        overridden(&rig.fake, DEAD, &ALL, vec![unknown_entry()]);
        // Calls: load, the routine's load, active plan, plan list, three reads, the marks' save, three writes.
        let at = rig.script_next(9, Action::Fail(5));
        let startup = rig.executor().startup();
        assert_eq!(rig.calls()[at], Call::Write(BALANCED, SettingKey::LidDc, 1));
        let left = vec![known(BALANCED, SettingKey::LidDc, true)];
        assert_eq!(rig.fake.state().known_entries(), left);
        assert_eq!(
            startup.journal,
            Some(Journal {
                owner: DEAD,
                entries: left
            })
        );
        let s = rig.fake.state();
        let FakeJournal::File(file) = &s.journal else {
            panic!("the journal is gone: {:?}", s.journal);
        };
        assert!(file.entries.contains(&unknown_entry()));
        drop(s);

        // The routine could not read the file: it changed nothing, so the entries read first are reported.
        let rig = Rig::new("start-unread");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        let entries = rig.fake.state().known_entries();
        rig.script_next(1, Action::Fail(32));
        assert_eq!(
            rig.executor().startup().journal,
            Some(Journal {
                owner: DEAD,
                entries
            })
        );
        assert_eq!(rig.fake.state().held().len(), 3);

        // Another tray took the journal over between the first read and the lock: left alone, reported as its.
        let rig = Rig::new("start-taken");
        overridden(&rig.fake, DEAD, &ALL, vec![]);
        let entries = rig.fake.state().known_entries();
        let taker = JournalOwner { pid: 777, ..ME };
        rig.script_next(
            1,
            Action::Run(Box::new(move |s: &mut FakeState| {
                if let FakeJournal::File(file) = &mut s.journal {
                    file.owner = taker;
                }
            })),
        );
        assert_eq!(
            rig.executor().startup().journal,
            Some(Journal {
                owner: taker,
                entries
            })
        );
        assert_eq!(rig.calls(), [Call::LoadJournal, Call::LoadJournal]);
        assert_eq!(rig.fake.state().held().len(), 3);
    }

    /// A starting state for the stop walk: what a dead tray can leave.
    struct WalkStart {
        name: &'static str,
        set: fn(&FakePlans),
        has_unknown: bool,
    }

    const WALK_STARTS: [WalkStart; 3] = [
        WalkStart {
            name: "three entries and a newer version's",
            set: |fake| overridden(fake, DEAD, &ALL, vec![unknown_entry()]),
            has_unknown: true,
        },
        WalkStart {
            // A restore that stopped after writing the originals, before its `set_active`: stored back, ours in force.
            name: "marked, original stored, ours in force",
            set: |fake| {
                let mut s = fake.state();
                let mut entries = Vec::new();
                for key in KEYS {
                    s.set_stored(BALANCED, key, user_value(key), SetBy::Restore);
                    s.set_in_force(BALANCED, key, 0, SetBy::Override);
                    entries.push(file_entry(known(BALANCED, key, true)));
                }
                s.journal = FakeJournal::File(journal_file(DEAD, entries));
                s.run_once = true;
            },
            has_unknown: false,
        },
        WalkStart {
            // One entry alone on the active plan, so a dropped one cannot hide behind another's `set_active`; one more
            // on an inactive plan.
            name: "one entry on the active plan, one on another",
            set: |fake| {
                fake.add_plan(user_values(OTHER));
                overridden(
                    fake,
                    DEAD,
                    &[(BALANCED, SettingKey::LidDc), (OTHER, SettingKey::SleepDc)],
                    vec![],
                );
            },
            has_unknown: false,
        },
    ];

    fn walk_rig(start: &WalkStart) -> Rig {
        let rig = Rig::new("walk");
        (start.set)(&rig.fake);
        rig
    }

    /// The walk's first point: every value we wrote that is still stored or in force has an entry with the user's
    /// original, and RunOnce is set while a known entry exists. A startup never starts a guard.
    fn assert_reachable(rig: &Rig, start: &WalkStart, case: &str) {
        let s = rig.fake.state();
        assert!(
            s.held_without_entry().is_empty(),
            "{case}: held without an entry: {:?}",
            s.held_without_entry()
        );
        for e in s.known_entries() {
            assert_eq!(e.original, user_value(e.key), "{case}: {e:?}");
        }
        if !s.known_entries().is_empty() {
            assert!(s.run_once, "{case}: entries left without RunOnce");
        }
        assert_eq!(s.guards_started, 0, "{case}: a guard was started");
        if start.has_unknown {
            let FakeJournal::File(file) = &s.journal else {
                panic!("{case}: the newer version's entry is gone: {:?}", s.journal);
            };
            assert!(file.entries.contains(&unknown_entry()), "{case}");
        }
    }

    /// The walk's second point: after a restore that worked, every key equals the user's value, stored on every plan
    /// and in force on the active one; no known entry is left; RunOnce is gone unless a stop came between the journal's
    /// delete and its clear (harmless: the next start finds no journal).
    fn assert_restored(rig: &Rig, start: &WalkStart, startup: &Startup, case: &str) {
        assert_eq!(
            *startup,
            Startup {
                journal: None,
                corrupt: false,
                unread: false,
            },
            "{case}"
        );
        assert_reachable(rig, start, case);
        let s = rig.fake.state();
        assert!(s.held().is_empty(), "{case}: still held: {:?}", s.held());
        assert!(s.known_entries().is_empty(), "{case}");
        for (&plan, values) in &s.plans {
            for key in KEYS {
                assert_eq!(
                    s.stored(plan, key),
                    Some(user_value(key)),
                    "{case}: {plan} {key:?}"
                );
                if plan == s.active {
                    assert_eq!(
                        s.in_force(plan, key),
                        Some(user_value(key)),
                        "{case}: {plan} {key:?} {values:?}"
                    );
                }
            }
        }
        if s.run_once {
            assert_eq!(s.journal, FakeJournal::Missing, "{case}");
            assert!(s.calls.contains(&Call::DeleteJournal), "{case}");
        }
    }

    /// A fresh walk state, stopped at call `k` of a startup.
    fn stopped_at(start: &WalkStart, k: usize) -> Rig {
        let rig = walk_rig(start);
        rig.fake.script(k, Action::Stop);
        let mut executor = rig.executor();
        let ran = catch_unwind(AssertUnwindSafe(|| executor.startup()));
        assert!(ran.is_err(), "{}: no stop at call {k}", start.name);
        rig
    }

    #[test]
    fn startup_stop_points() {
        for start in &WALK_STARTS {
            let calls = {
                let rig = walk_rig(start);
                rig.executor().startup();
                rig.calls()
            };
            assert!(calls.contains(&Call::SetActive(BALANCED)), "{}", start.name);

            for (k, call) in calls.iter().enumerate() {
                let case = format!("{}: stop at call {k} ({call:?})", start.name);
                let rig = stopped_at(start, k);
                assert_reachable(&rig, start, &case);
                // The stop unwound through the journal lock and released it: another thread takes it at once.
                let names = rig.names.clone();
                let free = thread::spawn(move || {
                    NamedMutex::open(&names.journal)
                        .and_then(|m| m.take(0))
                        .map(|held| held.is_some())
                })
                .join()
                .unwrap();
                assert_eq!(free, Ok(true), "{case}");

                let base = rig.calls().len();
                let next = rig.executor().startup();
                assert_restored(&rig, start, &next, &format!("{case}, then a start"));
                let next_calls = rig.calls().len() - base;

                // The next start fails at each of its calls in turn: the first point still holds, its journal is what
                // the file keeps, and the start after it finishes.
                for j in 0..next_calls {
                    let case = format!("{case}, then a start failing at its call {j}");
                    let rig = stopped_at(start, k);
                    rig.script_next(j, Action::Fail(31));
                    let next = rig.executor().startup();
                    assert_reachable(&rig, start, &case);
                    let left = rig.fake.state().known_entries();
                    match (j, next.journal) {
                        // The first read failed: nothing is known, which the log says.
                        (0, journal) => {
                            assert_eq!(journal, None, "{case}");
                            assert!(rig.warned("startup: journal.json does not read"), "{case}");
                        }
                        (_, None) => assert!(left.is_empty(), "{case}: {left:?}"),
                        (_, Some(journal)) => {
                            assert_eq!(journal.owner, DEAD, "{case}");
                            assert_eq!(journal.entries, left, "{case}");
                        }
                    }
                    let last = rig.executor().startup();
                    assert_restored(&rig, start, &last, &format!("{case}, then a start"));
                }
            }
        }
    }
}
