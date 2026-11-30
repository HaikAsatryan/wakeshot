//! The reset of a lost journal (product "User settings safety" 7; architecture section 3, "A journal that cannot be
//! read"): on the plan in use, each key Wakeshot writes that holds exactly a value Wakeshot writes goes to the plan's
//! Windows default, and the bad file is set aside. Those values are a hold's (lid Do nothing, battery sleep Never)
//! and the sleep route's (sleep and screen off after 1 minute, AC and battery): a journal lost while the 1-minute
//! timeouts were in force would leave them for good. The accepted cost: a user's own value equal to one of these goes
//! to the default, with the notice.
//!
//! A key the other build's journal names is not lost while that build's own restore would bring back a value of the
//! user's: its tray may hold the key right now. The reset leaves it alone. A journal of the other build that cannot say which
//! keys it names stops the whole reset until it can.
//!
//! `wakeshot-windows` calls it through `power::journal::reset_locked`, under the journal mutex, from the tray's
//! executor and the uninstall hook; `sim::World` calls it as that executor does.
//!
//! The file is loaded once more because the core decides "lost" from its own copy, which cannot tell a load that
//! failed from a failed clean-up, and the file may have come back since the core's last try: only this run, under the
//! mutex, sees the truth. The writes come before the set-aside, and the seen mark comes last, only after a reset whose
//! every call worked: a stop or a failure before it leaves the bad file or `journal.json.corrupt` for the next start,
//! whose reset finds the defaults already in place; any other order would leave Wakeshot's values with nothing that
//! ever looks at them again. After a failed call the file stays with what is left to do, so the next start's reset
//! takes only that: a reset that can never work must not put the keys that did work to the default again at each start,
//! over the user's own later choice. The mark is part of the routine, so the mutex keeps another process from setting
//! aside a newer damaged file between the reset and the mark.

use crate::command::Failure;
use crate::files::{JournalFile, ResetLeft};
use crate::ownership::io::{JournalRead, PlanIo, SafetyNet};
use crate::ownership::journal::JournalParts;
use crate::ownership::restore::leads_back;
use crate::settings::{Guid, JournalEntry, SHORT_TIMEOUT_S, SettingKey};

/// The keys Wakeshot writes, in the order the reset takes them.
const KEYS: [SettingKey; 6] = SettingKey::ALL;

/// Do nothing for the lid and Never for sleep are both 0: a hold's value (architecture section 5).
const TARGET: u32 = 0;

/// What a read of a setting this PC does not have answers, and of a plan that is gone: `ERROR_FILE_NOT_FOUND`
/// (research, "Reads of a setting or a plan that is not there").
const NOT_THERE: u32 = 2;

/// The other build's journal does not parse: what it names is not known, and that build's tray may hold it. 1392 is
/// `ERROR_FILE_CORRUPT`.
pub const OTHER_DAMAGED: Failure = Failure {
    call: "journal.json of the other build (does not parse)",
    code: 1392,
};

/// The other build's journal is a newer version's. 13 is `ERROR_INVALID_DATA`.
pub const OTHER_NEWER: Failure = Failure {
    call: "journal.json of the other build (newer version)",
    code: 13,
};

/// A value Wakeshot writes to `key`: a hold's 0 for the hold keys, the sleep route's 1 minute for the short ones.
/// Battery sleep is both.
fn is_wakeshots_value(key: SettingKey, value: u32) -> bool {
    (SettingKey::HOLD.contains(&key) && value == TARGET)
        || (SettingKey::SHORT.contains(&key) && value == SHORT_TIMEOUT_S)
}

/// What the reset found in `journal.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// A file with known entries: it read after all, so nothing was reset; `Reset::journal` holds them.
    Entries,
    /// No file, or one with no known entry, for a journal that did not read: someone else restored it and cleaned up
    /// (the guard, `wakeshot restore`), so nothing was reset.
    Nothing,
    /// The file still did not read or did not parse, or a damaged one was set aside right before: the reset ran.
    Lost,
}

/// One key on the plan in use, as the reset found and left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyReset {
    /// It held a value Wakeshot writes; the plan's default is written over `old`.
    Reset { old: u32, default: u32 },
    /// Another value: the user's own, left as it is.
    Theirs(u32),
    /// A value Wakeshot writes, which is also the plan's default (High performance sleeps Never): nothing to write.
    AlreadyDefault(u32),
    /// The other build's journal names it, and that build's restore brings the user's own value back: left to it.
    OtherBuilds,
    /// Windows does not have this setting, or the plan is gone: nothing to reset.
    NotThere,
    /// A read or the write failed: left as it is, for the next reset.
    Failed(Failure),
}

/// How one run of the reset went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reset {
    pub found: Found,
    /// The plan the reset ran on: the one in use, once its id read, or the one an earlier reset left keys of.
    pub plan: Option<Guid>,
    /// Each key the reset took, in [`SettingKey::ALL`] order; empty when it did not reach the keys, or only
    /// `set_active` was left.
    pub keys: Vec<(SettingKey, KeyReset)>,
    /// The bad file moved to `journal.json.corrupt`; `None` when there was no bad file to move.
    pub set_aside: Option<Result<(), Failure>>,
    /// `journal.json.corrupt` marked seen; `None` when the reset did not run or a call of it failed, so the file stays
    /// for the next start.
    pub seen: Option<Result<(), Failure>>,
    /// `journal.json.corrupt` kept with what this reset left; `None` when nothing is left, or when it reached no key
    /// and the file stays as it is.
    pub left: Option<Result<(), Failure>>,
    /// The first failed call of the reset itself. A failed set-aside is not one: the values are what matter, and the
    /// next save replaces the file.
    pub result: Result<(), Failure>,
    /// The known entries, when the file read after all.
    pub journal: Vec<JournalEntry>,
}

impl Reset {
    fn found(found: Found, journal: Vec<JournalEntry>) -> Self {
        Self {
            found,
            plan: None,
            keys: Vec::new(),
            set_aside: None,
            seen: None,
            left: None,
            result: Ok(()),
            journal,
        }
    }

    /// The keys set to the plan's default, for `Outcome::ResetLost`.
    pub fn reset_keys(&self) -> Vec<SettingKey> {
        self.keys
            .iter()
            .filter(|(_, k)| matches!(k, KeyReset::Reset { .. }))
            .map(|&(key, _)| key)
            .collect()
    }

    fn failed_keys(&self) -> Vec<SettingKey> {
        self.keys
            .iter()
            .filter(|(_, k)| matches!(k, KeyReset::Failed(_)))
            .map(|&(key, _)| key)
            .collect()
    }

    fn fail(&mut self, failure: Failure) {
        if self.result.is_ok() {
            self.result = Err(failure);
        }
    }
}

/// One run of the reset. `damaged`: the core heard that a corrupt file was set aside (`Event::JournalCorrupt`), so a
/// missing file is that one, and the values it named are still in force.
pub fn reset_lost(plans: &mut impl PlanIo, net: &mut impl SafetyNet, damaged: bool) -> Reset {
    let bad = match net.load_journal() {
        JournalRead::Read(file) => {
            let known = JournalParts::split(file).known.entries;
            if !known.is_empty() {
                return Reset::found(Found::Entries, known);
            }
            false
        }
        JournalRead::Missing => false,
        JournalRead::Corrupt | JournalRead::Failed(_) => true,
    };
    if !bad && !damaged {
        return Reset::found(Found::Nothing, Vec::new());
    }
    let mut done = Reset::found(Found::Lost, Vec::new());

    let facts = net.reset_facts();
    // A bad file still in place is newer than the one an earlier reset left something of: all its keys are lost.
    let what = named_by_the_other_build(facts.other).and_then(|named| {
        let (plan, keys) = match facts.left.filter(|_| !bad) {
            Some(left) => (left.plan, left.keys),
            None => (plans.active_plan()?, KEYS.to_vec()),
        };
        Ok((plan, keys, named))
    });
    match what {
        Ok((plan, keys, named)) => {
            done.plan = Some(plan);
            reset_plan(plans, plan, &keys, &named, &mut done);
        }
        Err(failure) => done.fail(failure),
    }

    if bad {
        done.set_aside = Some(net.set_aside_journal());
    }
    match (done.result, done.plan) {
        (Ok(()), _) => done.seen = Some(net.mark_seen()),
        (Err(_), Some(plan)) => {
            let keys = done.failed_keys();
            done.left = Some(net.mark_left(&ResetLeft { plan, keys }));
        }
        // It reached no key, so all that was lost still is, or what an earlier reset left.
        (Err(_), None) => {}
    }
    done
}

/// The entries of the other build's journal that may lead a key back ([`leads_back`] with its value decides). An entry
/// whose original is itself a value Wakeshot writes leads nowhere: that build took the lost value over as the user's, so
/// the key is reset. `Err`: the journal is there but does not say what it names.
fn named_by_the_other_build(other: JournalRead) -> Result<Vec<JournalEntry>, Failure> {
    match other {
        JournalRead::Missing => Ok(Vec::new()),
        JournalRead::Corrupt => Err(OTHER_DAMAGED),
        JournalRead::Failed(failure) => Err(failure),
        JournalRead::Read(file) if file.version > JournalFile::VERSION => Err(OTHER_NEWER),
        JournalRead::Read(file) => Ok(JournalParts::split(file)
            .known
            .entries
            .into_iter()
            .filter(|e| !is_wakeshots_value(e.key, e.original))
            .collect()),
    }
}

/// Each of `keys` of `plan` but those a `named` entry leads back, then `set_active`, since a stored value is in force only after it.
/// Also when this run wrote nothing: a run stopped between its writes and its `set_active` leaves the defaults stored
/// but not in force, and the run after it finds nothing at Wakeshot's value to write. The active plan is read again
/// right before, as in restore step 5, so a switch since is never undone; an inactive plan's stored values come into
/// force with it.
fn reset_plan(
    plans: &mut impl PlanIo,
    plan: Guid,
    keys: &[SettingKey],
    named: &[JournalEntry],
    done: &mut Reset,
) {
    for &key in keys {
        let others = |live| {
            named
                .iter()
                .any(|e| e.plan == plan && e.key == key && leads_back(e, live))
        };
        let outcome = match plans.read(plan, key) {
            Err(failure) if failure.code == NOT_THERE => KeyReset::NotThere,
            Err(failure) => KeyReset::Failed(failure),
            Ok(live) if others(live) => KeyReset::OtherBuilds,
            Ok(live) if !is_wakeshots_value(key, live) => KeyReset::Theirs(live),
            Ok(live) => match plans.read_default(plan, key) {
                Err(failure) => KeyReset::Failed(failure),
                Ok(default) if default == live => KeyReset::AlreadyDefault(live),
                Ok(default) => match plans.write(plan, key, default) {
                    Ok(()) => KeyReset::Reset { old: live, default },
                    Err(failure) => KeyReset::Failed(failure),
                },
            },
        };
        if let KeyReset::Failed(failure) = outcome {
            done.fail(failure);
        }
        done.keys.push((key, outcome));
    }
    let active = plans.active_plan().and_then(|active| match active == plan {
        true => plans.set_active(plan),
        false => Ok(()),
    });
    if let Err(failure) = active {
        done.fail(failure);
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;
    use crate::files::{JournalFile, JournalFileEntry, JournalKey};
    use crate::ownership::fake::{
        Action, Call, FAKE_DEFAULT_LID, FAKE_DEFAULT_OTHER, FAKE_DEFAULT_SLEEP_DC, FAKE_SCREEN_OFF,
        FakeJournal, FakePlans, FakeState, SetBy,
    };
    use crate::ownership::restore::restore;
    use crate::process::FileTime;
    use crate::settings::{JournalOwner, PlanValues};

    use SettingKey::{LidAc, LidDc, SleepAc, SleepDc, VideoIdleAc, VideoIdleDc};

    /// Balanced, the active plan.
    const P1: Guid = Guid(0x381b4222_f694_41f0_9685_ff5bb260df2e);
    /// High performance, inactive at the start.
    const P2: Guid = Guid(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
    const DEAD: JournalOwner = JournalOwner {
        pid: 9120,
        proc_start: FileTime(5),
        session: 1,
    };
    const READ_FAILED: u32 = 32;

    /// A crashed tray's lid on AC and battery sleep (both at Wakeshot's value), and the user's own Sleep on battery.
    fn crashed() -> PlanValues {
        PlanValues {
            active: P1,
            lid_ac: 0,
            lid_dc: 1,
            sleep_ac: 10_800,
            sleep_dc: 0,
            saver_threshold_dc: 20,
        }
    }

    fn rig(journal: FakeJournal) -> FakePlans {
        let fake = FakePlans::new(crashed());
        {
            let mut state = fake.state();
            for key in [LidAc, SleepDc] {
                state.set_stored(P1, key, 0, SetBy::Override);
                state.set_in_force(P1, key, 0, SetBy::Override);
            }
            state.journal = journal;
        }
        fake
    }

    fn run(fake: &FakePlans, damaged: bool) -> Reset {
        let (mut plans, mut net) = (fake.clone(), fake.clone());
        reset_lost(&mut plans, &mut net, damaged)
    }

    fn file(entries: Vec<JournalFileEntry>) -> JournalFile {
        JournalFile {
            version: JournalFile::VERSION,
            owner: DEAD,
            entries,
        }
    }

    fn known(key: SettingKey) -> JournalFileEntry {
        JournalFileEntry {
            plan: P1,
            key: JournalKey::Known(key),
            original: 1,
            written: 0,
            restored: false,
        }
    }

    fn wrote(fake: &FakePlans) -> bool {
        let state = fake.state();
        state.calls.iter().any(|c| matches!(c, Call::Write(..)))
    }

    /// What a tray start does with a damaged journal: the restore sets it aside, and while one is set aside the core
    /// sends the reset. `None`: none is, so nothing is reported.
    fn tray_start(fake: &FakePlans) -> Option<Reset> {
        let (mut plans, mut net) = (fake.clone(), fake.clone());
        let restored = restore(&mut plans, &mut net, None, None);
        assert!(restored.journal.is_empty());
        let corrupt = fake.state().corrupt;
        corrupt.then(|| run(fake, true))
    }

    /// Neither key the crashed tray held is at Wakeshot's value, stored or in force.
    fn all_back(fake: &FakePlans) -> bool {
        let state = fake.state();
        [LidAc, SleepDc]
            .iter()
            .all(|&key| state.stored(P1, key) != Some(0) && state.in_force(P1, key) != Some(0))
    }

    fn left(plan: Guid, keys: &[SettingKey]) -> ResetLeft {
        ResetLeft {
            plan,
            keys: keys.to_vec(),
        }
    }

    /// A damaged journal set aside, with both of the crashed tray's values in force.
    fn set_aside_rig() -> FakePlans {
        let fake = rig(FakeJournal::Missing);
        fake.state().corrupt = true;
        fake
    }

    fn in_force(fake: &FakePlans, key: SettingKey) -> (u32, SetBy) {
        let state = fake.state();
        (
            state.in_force(P1, key).unwrap(),
            state.in_force_by(P1, key).unwrap(),
        )
    }

    #[test]
    fn an_unreadable_journal_resets_only_wakeshots_values_then_sets_the_file_aside() {
        let fake = rig(FakeJournal::Unreadable(READ_FAILED));
        let done = run(&fake, false);
        assert_eq!(done.found, Found::Lost);
        assert_eq!(done.plan, Some(P1));
        assert_eq!(
            done.keys,
            [
                (
                    LidAc,
                    KeyReset::Reset {
                        old: 0,
                        default: FAKE_DEFAULT_LID
                    }
                ),
                (LidDc, KeyReset::Theirs(1)),
                (
                    SleepDc,
                    KeyReset::Reset {
                        old: 0,
                        default: FAKE_DEFAULT_SLEEP_DC
                    }
                ),
                (SleepAc, KeyReset::Theirs(10_800)),
                (VideoIdleAc, KeyReset::Theirs(FAKE_SCREEN_OFF[0])),
                (VideoIdleDc, KeyReset::Theirs(FAKE_SCREEN_OFF[1])),
            ]
        );
        assert_eq!(done.reset_keys(), [LidAc, SleepDc]);
        assert_eq!((done.set_aside, done.result), (Some(Ok(())), Ok(())));
        assert_eq!(done.seen, Some(Ok(())));
        // In force at once, labelled as neither the user's nor ours.
        assert_eq!(in_force(&fake, LidAc), (FAKE_DEFAULT_LID, SetBy::Default));
        assert_eq!(in_force(&fake, LidDc), (1, SetBy::User));
        assert_eq!(
            in_force(&fake, SleepDc),
            (FAKE_DEFAULT_SLEEP_DC, SetBy::Default)
        );
        let state = fake.state();
        assert!(state.held().is_empty(), "{:?}", state.held());
        assert_eq!(
            (state.set_aside, &state.journal),
            (1, &FakeJournal::Missing)
        );
        // The file goes aside only after the values are back, and the mark that ends its resets comes last.
        assert_eq!(
            state.calls,
            [
                Call::LoadJournal,
                Call::ResetFacts,
                Call::ActivePlan,
                Call::Read(P1, LidAc),
                Call::ReadDefault(P1, LidAc),
                Call::Write(P1, LidAc, FAKE_DEFAULT_LID),
                Call::Read(P1, LidDc),
                Call::Read(P1, SleepDc),
                Call::ReadDefault(P1, SleepDc),
                Call::Write(P1, SleepDc, FAKE_DEFAULT_SLEEP_DC),
                Call::Read(P1, SleepAc),
                Call::Read(P1, VideoIdleAc),
                Call::Read(P1, VideoIdleDc),
                Call::ActivePlan,
                Call::SetActive(P1),
                Call::SetAsideJournal,
                Call::MarkSeen,
            ]
        );
    }

    #[test]
    fn the_sleep_routes_one_minute_is_reset_on_each_short_key_and_no_other_value() {
        // A crash while the 1-minute timeouts were in force: every short key at exactly 60 s goes to the default,
        // battery sleep too, where a hold's Never would also go.
        let fake = FakePlans::new(PlanValues {
            lid_ac: 1,
            sleep_ac: SHORT_TIMEOUT_S,
            sleep_dc: SHORT_TIMEOUT_S,
            ..crashed()
        });
        {
            let mut state = fake.state();
            for key in SettingKey::SHORT {
                state.set_stored(P1, key, SHORT_TIMEOUT_S, SetBy::Override);
                state.set_in_force(P1, key, SHORT_TIMEOUT_S, SetBy::Override);
            }
            state.journal = FakeJournal::Unreadable(READ_FAILED);
        }
        let done = run(&fake, false);
        let reset = |old, default| KeyReset::Reset { old, default };
        assert_eq!(
            done.keys,
            [
                (LidAc, KeyReset::Theirs(1)),
                (LidDc, KeyReset::Theirs(1)),
                (SleepDc, reset(SHORT_TIMEOUT_S, FAKE_DEFAULT_SLEEP_DC)),
                (SleepAc, reset(SHORT_TIMEOUT_S, FAKE_DEFAULT_OTHER)),
                (VideoIdleAc, reset(SHORT_TIMEOUT_S, FAKE_DEFAULT_OTHER)),
                (VideoIdleDc, reset(SHORT_TIMEOUT_S, FAKE_DEFAULT_OTHER)),
            ]
        );
        assert_eq!(done.result, Ok(()));
        for key in SettingKey::SHORT {
            let want = match key {
                SleepDc => FAKE_DEFAULT_SLEEP_DC,
                _ => FAKE_DEFAULT_OTHER,
            };
            assert_eq!(in_force(&fake, key), (want, SetBy::Default), "{key:?}");
        }

        // Only exact values are Wakeshot's: a minute and a second, 59 s, and a user's own AC sleep or screen Never
        // stay; the lid keys never take the short value as Wakeshot's.
        let fake = FakePlans::new(PlanValues {
            lid_ac: SHORT_TIMEOUT_S,
            lid_dc: 1,
            sleep_ac: 0,
            sleep_dc: SHORT_TIMEOUT_S + 1,
            ..crashed()
        });
        {
            let mut state = fake.state();
            for (key, value) in [(VideoIdleAc, SHORT_TIMEOUT_S - 1), (VideoIdleDc, 0)] {
                state.set_stored(P1, key, value, SetBy::User);
                state.set_in_force(P1, key, value, SetBy::User);
            }
            state.journal = FakeJournal::Corrupt;
        }
        let done = run(&fake, false);
        assert_eq!(done.reset_keys(), Vec::<SettingKey>::new(), "{done:?}");
        assert!(!wrote(&fake));
    }

    #[test]
    fn a_corrupt_file_is_reset_and_set_aside_the_same_way() {
        let fake = rig(FakeJournal::Corrupt);
        let done = run(&fake, false);
        assert_eq!(done.found, Found::Lost);
        assert_eq!(done.reset_keys(), [LidAc, SleepDc]);
        assert_eq!((done.set_aside, done.seen), (Some(Ok(())), Some(Ok(()))));
        assert_eq!(fake.state().set_aside, 1);
        assert!(!fake.state().corrupt);
    }

    #[test]
    fn a_missing_file_is_reset_only_when_a_damaged_one_was_set_aside() {
        // Someone restored and deleted the file after the core's last try: nothing to reset.
        let fake = rig(FakeJournal::Missing);
        let done = run(&fake, false);
        assert_eq!(done, Reset::found(Found::Nothing, Vec::new()));
        assert_eq!(fake.state().calls, [Call::LoadJournal]);

        // The core heard the damaged file go aside: its values are still in force.
        let fake = rig(FakeJournal::Missing);
        fake.state().corrupt = true;
        let done = run(&fake, true);
        assert_eq!(done.found, Found::Lost);
        assert_eq!(done.reset_keys(), [LidAc, SleepDc]);
        assert_eq!(done.set_aside, None, "nothing left to move");
        assert_eq!(fake.state().set_aside, 0);
        assert_eq!(done.seen, Some(Ok(())));
        assert!(!fake.state().corrupt, "its reset ran");
    }

    #[test]
    fn a_file_that_reads_after_all_resets_nothing() {
        for damaged in [false, true] {
            // Known entries: the restore routine's to take, with its owner check.
            let fake = rig(FakeJournal::File(file(vec![known(LidAc)])));
            fake.state().corrupt = true;
            let done = run(&fake, damaged);
            let entries = vec![JournalEntry {
                plan: P1,
                key: LidAc,
                original: 1,
                written: 0,
                restored: false,
            }];
            assert_eq!(done, Reset::found(Found::Entries, entries), "{damaged}");
            assert_eq!(fake.state().calls, [Call::LoadJournal], "{damaged}");
            assert!(fake.state().corrupt, "{damaged}: its reset did not run");
        }

        // Only entries a newer version wrote: nothing of this version's is known, as with no file.
        let other = JournalFileEntry {
            key: JournalKey::Other("lidAcNew".to_owned()),
            ..known(LidAc)
        };
        let fake = rig(FakeJournal::File(file(vec![other.clone()])));
        assert_eq!(run(&fake, false).found, Found::Nothing);
        let fake = rig(FakeJournal::File(file(vec![other])));
        let done = run(&fake, true);
        assert_eq!(done.found, Found::Lost);
        assert_eq!(done.set_aside, None, "a file that reads is never set aside");
    }

    /// `set_active` runs all the same: the values stored may be a stopped run's, not yet in force.
    #[test]
    fn nothing_at_wakeshots_value_writes_nothing() {
        let fake = FakePlans::new(PlanValues {
            lid_ac: 1,
            sleep_dc: 600,
            ..crashed()
        });
        fake.state().journal = FakeJournal::Unreadable(READ_FAILED);
        let done = run(&fake, false);
        assert_eq!(done.reset_keys(), Vec::<SettingKey>::new());
        assert!(!wrote(&fake));
        assert!(fake.state().calls.contains(&Call::SetActive(P1)));
        assert_eq!((done.set_aside, done.seen), (Some(Ok(())), Some(Ok(()))));
    }

    #[test]
    fn a_default_that_is_wakeshots_value_is_left() {
        // High performance ships battery sleep Never.
        let fake = rig(FakeJournal::Unreadable(READ_FAILED));
        fake.state().defaults.insert((P1, SleepDc), 0);
        let done = run(&fake, false);
        assert_eq!(done.keys[2], (SleepDc, KeyReset::AlreadyDefault(0)));
        assert_eq!(done.reset_keys(), [LidAc]);
        assert!(
            !fake
                .state()
                .calls
                .iter()
                .any(|c| matches!(c, Call::Write(_, SleepDc, _)))
        );
    }

    #[test]
    fn a_failed_call_leaves_its_key_and_the_rest_go_on() {
        let failure = |code| Failure {
            call: match code {
                11 => "FakePlans::active_plan",
                12 => "FakePlans::read",
                13 => "FakePlans::read_default",
                14 => "FakePlans::write",
                _ => "FakePlans::set_active",
            },
            code,
        };
        // The active plan does not read: nothing reset, the file still goes aside.
        let fake = rig(FakeJournal::Unreadable(READ_FAILED));
        fake.script(2, Action::Fail(11));
        let done = run(&fake, false);
        assert_eq!(
            (done.plan, done.keys.len(), done.result),
            (None, 0, Err(failure(11)))
        );
        assert_eq!((done.set_aside, done.seen), (Some(Ok(())), None));
        assert_eq!((done.left, fake.state().left.clone()), (None, None));
        assert!(fake.state().corrupt, "left for the next start's reset");
        assert!(tray_start(&fake).is_some_and(|next| next.result.is_ok()));
        assert!(all_back(&fake));

        // The lid key's read, then its default read, then its write fail: battery sleep is still reset.
        for (at, code) in [(3, 12), (4, 13), (5, 14)] {
            let fake = rig(FakeJournal::Unreadable(READ_FAILED));
            fake.script(at, Action::Fail(code));
            let done = run(&fake, false);
            assert_eq!(done.keys[0], (LidAc, KeyReset::Failed(failure(code))));
            assert_eq!(done.reset_keys(), [SleepDc], "{code}");
            assert_eq!(done.result, Err(failure(code)));
            assert_eq!(in_force(&fake, LidAc), (0, SetBy::Override), "{code}");
            assert_eq!((done.seen, done.left), (None, Some(Ok(()))), "{code}");
            assert_eq!(fake.state().left, Some(left(P1, &[LidAc])), "{code}");
            assert!(tray_start(&fake).is_some(), "{code}");
            assert!(all_back(&fake), "{code}");
            assert_eq!(tray_start(&fake), None, "{code}");
        }

        // `set_active` fails: written, but not in force.
        let fake = rig(FakeJournal::Unreadable(READ_FAILED));
        fake.script(14, Action::Fail(5));
        let done = run(&fake, false);
        assert_eq!(done.reset_keys(), [LidAc, SleepDc]);
        assert_eq!((done.seen, done.result), (None, Err(failure(5))));
        assert_eq!(fake.state().left, Some(left(P1, &[])));
        assert_eq!(in_force(&fake, LidAc), (0, SetBy::Override));
        // The next start writes nothing, and its `set_active` brings the defaults into force.
        let next = tray_start(&fake).expect("the file is left for it");
        assert_eq!(next.reset_keys(), Vec::<SettingKey>::new());
        assert!(all_back(&fake));
    }

    #[test]
    fn a_failed_set_aside_is_logged_and_the_reset_still_counts() {
        let fake = rig(FakeJournal::Unreadable(READ_FAILED));
        fake.script(15, Action::Fail(5));
        let done = run(&fake, false);
        let failed = Failure {
            call: "FakePlans::set_aside_journal",
            code: 5,
        };
        assert_eq!((done.set_aside, done.result), (Some(Err(failed)), Ok(())));
        assert_eq!(done.seen, Some(Ok(())));
        assert_eq!(done.reset_keys(), [LidAc, SleepDc]);
        assert_eq!(fake.state().journal, FakeJournal::Unreadable(READ_FAILED));
    }

    #[test]
    fn a_stop_at_any_call_leaves_nothing_a_second_run_cannot_finish() {
        // Seventeen calls in a full run (see the first test).
        for at in 0..17 {
            let fake = rig(FakeJournal::Unreadable(READ_FAILED));
            fake.script(at, Action::Stop);
            let stopped = catch_unwind(AssertUnwindSafe(|| run(&fake, false)));
            assert!(stopped.is_err(), "the stop at call {at} ran");
            // The next start: the file still does not read, so the core's window ends in a second reset; once it is
            // set aside, that start reports it.
            let set_aside = fake.state().corrupt;
            let done = match set_aside {
                true => tray_start(&fake).expect("set aside"),
                false => run(&fake, false),
            };
            assert!(done.result.is_ok(), "{at}: {done:?}");
            assert!(all_back(&fake), "{at}");
            let state = fake.state();
            assert_eq!(state.journal, FakeJournal::Missing, "{at}");
            assert!(!state.corrupt, "{at}");
        }
    }

    /// A stop or a failure at any call of a start that meets a damaged journal, in place or set aside before: until the
    /// values are back, stored and in force, a file leads back; the next start finishes, and the one after it finds
    /// nothing to report.
    #[test]
    fn a_damaged_journal_stays_until_its_reset_worked() {
        type Start = (&'static str, fn(&FakePlans));
        let starts: [Start; 2] = [
            ("in place", |fake| {
                fake.state().journal = FakeJournal::Corrupt;
            }),
            ("set aside before", |fake| fake.state().corrupt = true),
        ];
        for (name, set) in starts {
            let damaged = || {
                let fake = rig(FakeJournal::Missing);
                set(&fake);
                fake
            };
            let calls = {
                let fake = damaged();
                assert!(tray_start(&fake).is_some());
                fake.state().calls.len()
            };
            for at in 0..calls {
                for stop in [true, false] {
                    let case = format!("{name}, call {at}, stop {stop}");
                    let fake = damaged();
                    fake.script(at, if stop { Action::Stop } else { Action::Fail(31) });
                    let ran = catch_unwind(AssertUnwindSafe(|| tray_start(&fake)));
                    assert_eq!(ran.is_err(), stop, "{case}");
                    let left = {
                        let state = fake.state();
                        state.corrupt || state.journal == FakeJournal::Corrupt
                    };
                    assert!(left || all_back(&fake), "{case}");

                    let next = tray_start(&fake);
                    assert_eq!(next.is_some(), left, "{case}");
                    assert!(next.is_none_or(|r| r.result.is_ok()), "{case}");
                    assert!(all_back(&fake), "{case}");
                    assert_eq!(tray_start(&fake), None, "{case}");
                }
            }
        }
    }

    /// The mark's own failure costs a second reset. It resets only what holds Wakeshot's value by then: the defaults of
    /// the first run stay, and a value the user set to exactly Wakeshot's since goes to the default, as at any reset.
    #[test]
    fn a_second_reset_takes_only_wakeshots_values() {
        let fake = rig(FakeJournal::Missing);
        fake.state().corrupt = true;
        // The last of the sixteen calls of a reset with nothing to set aside: the mark.
        fake.script(15, Action::Fail(32));
        let done = run(&fake, true);
        let failed = Failure {
            call: "FakePlans::mark_seen",
            code: 32,
        };
        assert_eq!((done.seen, done.result), (Some(Err(failed)), Ok(())));
        assert!(fake.state().corrupt);

        fake.state().user_write(P1, LidDc, 0);
        fake.state().user_write(P1, SleepDc, 900);
        let again = tray_start(&fake).expect("the file is still there");
        assert_eq!(again.reset_keys(), [LidDc], "{again:?}");
        assert_eq!(in_force(&fake, LidAc), (FAKE_DEFAULT_LID, SetBy::Default));
        assert_eq!(in_force(&fake, SleepDc), (900, SetBy::User));
        assert_eq!(tray_start(&fake), None);
    }

    /// A reset that fails on one key again and again: each start takes that key only, so what the user chose since for
    /// the others stays, and the key itself is reset once its call works.
    #[test]
    fn a_reset_that_failed_takes_only_its_failed_keys_again() {
        let fake = set_aside_rig();
        // The lid key's write.
        fake.script(5, Action::Fail(5));
        assert_eq!(run(&fake, true).reset_keys(), [SleepDc]);
        assert_eq!(fake.state().left, Some(left(P1, &[LidAc])));

        // The user's own later choices, exactly Wakeshot's values.
        fake.state().user_write(P1, LidDc, 0);
        fake.state().user_write(P1, SleepDc, 0);
        for _ in 0..2 {
            // Load, the facts, the key's read and default, then its write: still denied.
            let at = fake.state().calls.len() + 1 + 4;
            fake.script(at, Action::Fail(5));
            let again = tray_start(&fake).expect("the file is kept");
            assert_eq!(again.reset_keys(), Vec::<SettingKey>::new(), "{again:?}");
            assert!(matches!(
                &again.keys[..],
                [(LidAc, KeyReset::Failed(Failure { code: 5, .. }))]
            ));
            assert_eq!(fake.state().left, Some(left(P1, &[LidAc])));
            assert_eq!(in_force(&fake, SleepDc), (0, SetBy::User));
        }
        let last = tray_start(&fake).expect("the file is kept");
        assert_eq!(last.reset_keys(), [LidAc]);
        assert_eq!(in_force(&fake, LidAc), (FAKE_DEFAULT_LID, SetBy::Default));
        assert_eq!(in_force(&fake, LidDc), (0, SetBy::User));
        assert_eq!(in_force(&fake, SleepDc), (0, SetBy::User));
        assert_eq!(tray_start(&fake), None);
    }

    /// A failed `set_active` leaves only itself: a value the user chose since is not reset.
    #[test]
    fn a_failed_set_active_is_all_the_next_reset_does() {
        // The calls before `set_active`: the plan read that decides it, and itself.
        for at in [13, 14] {
            let fake = set_aside_rig();
            fake.script(at, Action::Fail(31));
            let done = run(&fake, true);
            assert_eq!(done.reset_keys(), [LidAc, SleepDc], "{at}");
            assert_eq!(fake.state().left, Some(left(P1, &[])), "{at}");
            assert_eq!(in_force(&fake, LidAc), (0, SetBy::Override), "{at}");
            // The user's own write brings the whole plan into force, as Settings does.
            fake.state().user_write(P1, LidDc, 0);
            let next = tray_start(&fake).expect("the file is kept");
            assert_eq!((next.keys.len(), next.result), (0, Ok(())), "{at}");
            assert!(all_back(&fake), "{at}");
            assert_eq!(in_force(&fake, LidDc), (0, SetBy::User), "{at}");
            assert_eq!(tray_start(&fake), None, "{at}");
        }
    }

    /// What was left belongs to its plan: written there, never made active; a plan deleted since leaves nothing.
    #[test]
    fn what_a_reset_left_stays_on_its_plan() {
        let fake = set_aside_rig();
        fake.add_plan(PlanValues {
            active: P2,
            ..crashed()
        });
        fake.script(5, Action::Fail(5));
        run(&fake, true);
        fake.state().switch_plan(P2);
        fake.state().user_write(P2, LidAc, 0);
        let calls = fake.state().calls.len();
        let next = tray_start(&fake).expect("the file is kept");
        assert_eq!((next.plan, next.reset_keys()), (Some(P1), vec![LidAc]));
        let state = fake.state();
        assert_eq!(state.stored(P1, LidAc), Some(FAKE_DEFAULT_LID));
        assert_eq!(state.in_force(P2, LidAc), Some(0), "the user's on P2");
        assert_eq!(state.active, P2);
        assert!(
            !state.calls[calls..]
                .iter()
                .any(|c| matches!(c, Call::SetActive(_)))
        );
        drop(state);
        assert_eq!(tray_start(&fake), None);

        let fake = set_aside_rig();
        fake.add_plan(PlanValues {
            active: P2,
            ..crashed()
        });
        fake.script(5, Action::Fail(5));
        run(&fake, true);
        fake.state().switch_plan(P2);
        fake.state().delete_plan(P1);
        let next = tray_start(&fake).expect("the file is kept");
        assert_eq!(next.keys, [(LidAc, KeyReset::NotThere)]);
        assert_eq!(next.result, Ok(()));
        assert_eq!(tray_start(&fake), None);
    }

    /// A newer damaged journal loses every key again, whatever the older one's reset left.
    #[test]
    fn a_newer_damaged_journal_takes_every_key() {
        for in_place in [false, true] {
            let fake = set_aside_rig();
            fake.script(5, Action::Fail(5));
            run(&fake, true);
            {
                let mut state = fake.state();
                state.set_stored(P1, LidDc, 0, SetBy::Override);
                state.set_in_force(P1, LidDc, 0, SetBy::Override);
                state.journal = FakeJournal::Corrupt;
            }
            // Met by the reset itself, as after two minutes of failed moves, or set aside by the start.
            let done = match in_place {
                true => run(&fake, false),
                false => tray_start(&fake).expect("set aside"),
            };
            assert_eq!(done.reset_keys(), [LidAc, LidDc], "{in_place}");
            assert_eq!(tray_start(&fake), None, "{in_place}");
        }
    }

    /// A setting this PC does not have was never overridden: nothing to reset, and no failure that would keep the file.
    #[test]
    fn a_setting_that_is_not_there_is_no_failure() {
        let fake = set_aside_rig();
        fake.script(3, Action::Fail(NOT_THERE));
        let done = run(&fake, true);
        assert_eq!(done.keys[0], (LidAc, KeyReset::NotThere));
        assert_eq!(done.reset_keys(), [SleepDc]);
        assert_eq!((done.result, done.seen), (Ok(()), Some(Ok(()))));
        assert_eq!(tray_start(&fake), None);
    }

    /// The user switches plans while the reset runs: the switch stays, and the old plan's stored defaults come into
    /// force with it.
    #[test]
    fn a_plan_switch_during_the_reset_is_not_undone() {
        let fake = set_aside_rig();
        fake.add_plan(PlanValues {
            active: P2,
            lid_ac: 1,
            sleep_dc: 600,
            ..crashed()
        });
        // Right before the second read of the active plan.
        fake.script(
            13,
            Action::Run(Box::new(|state: &mut FakeState| state.switch_plan(P2))),
        );
        let done = run(&fake, true);
        assert_eq!(done.reset_keys(), [LidAc, SleepDc]);
        assert_eq!((done.result, done.seen), (Ok(()), Some(Ok(()))));
        let state = fake.state();
        assert_eq!(state.active, P2);
        assert!(!state.calls.iter().any(|c| matches!(c, Call::SetActive(_))));
        assert_eq!(state.stored(P1, LidAc), Some(FAKE_DEFAULT_LID));
    }

    fn other_entry(plan: Guid, key: SettingKey, original: u32) -> JournalFileEntry {
        JournalFileEntry {
            plan,
            original,
            ..known(key)
        }
    }

    /// A key the other build's journal leads back is not lost; every other key is. Its entry counts on its own plan
    /// only, and only with a value of the user's own to go back to.
    #[test]
    fn a_key_in_the_other_builds_journal_is_left_to_it() {
        let cases: [(&str, Vec<JournalFileEntry>, &[SettingKey]); 6] = [
            (
                "both keys",
                vec![other_entry(P1, LidAc, 1), other_entry(P1, SleepDc, 14_400)],
                &[],
            ),
            ("one key", vec![other_entry(P1, SleepDc, 14_400)], &[LidAc]),
            (
                "another plan",
                vec![other_entry(P2, LidAc, 1), other_entry(P2, SleepDc, 14_400)],
                &[LidAc, SleepDc],
            ),
            (
                "taken over from the lost journal's 1 minute",
                vec![other_entry(P1, SleepDc, SHORT_TIMEOUT_S)],
                &[LidAc, SleepDc],
            ),
            ("no entry", vec![], &[LidAc, SleepDc]),
            (
                "only a newer version's key",
                vec![JournalFileEntry {
                    key: JournalKey::Other("lidAcNew".to_owned()),
                    ..known(LidAc)
                }],
                &[LidAc, SleepDc],
            ),
        ];
        for (name, entries, reset) in cases {
            let fake = set_aside_rig();
            let journal = FakeJournal::File(file(entries));
            fake.state().other = journal.clone();
            let done = run(&fake, true);
            assert_eq!(done.reset_keys(), reset, "{name}");
            for key in [LidAc, SleepDc] {
                let (value, by) = in_force(&fake, key);
                match reset.contains(&key) {
                    true => assert_eq!(by, SetBy::Default, "{name} {key:?}"),
                    false => assert_eq!((value, by), (0, SetBy::Override), "{name} {key:?}"),
                }
            }
            assert_eq!((done.result, done.seen), (Ok(()), Some(Ok(()))), "{name}");
            assert_eq!(fake.state().other, journal, "{name}: read only");
            assert_eq!(tray_start(&fake), None, "{name}");
        }
    }

    /// An entry counts only when that build's restore would take the value there is; one it would drop leads nowhere, so
    /// its key is reset. `stored`: battery sleep as it reads; Wakeshot's Never or 1 minute is in force in each case.
    #[test]
    fn an_entry_the_other_builds_restore_would_drop_does_not_count() {
        struct Case {
            name: &'static str,
            written: u32,
            restored: bool,
            stored: u32,
            in_force: u32,
            outcome: KeyReset,
        }
        const USERS: u32 = 14_400;
        let reset = |old| KeyReset::Reset {
            old,
            default: FAKE_DEFAULT_SLEEP_DC,
        };
        let case = |name, written, restored, stored, in_force, outcome| Case {
            name,
            written,
            restored,
            stored,
            in_force,
            outcome,
        };
        let short = SHORT_TIMEOUT_S;
        let cases = [
            case(
                "1 minute written, Never there",
                short,
                false,
                0,
                0,
                reset(0),
            ),
            case(
                "Never written, 1 minute there",
                0,
                false,
                short,
                short,
                reset(short),
            ),
            case(
                "being changed, the other value there",
                short,
                true,
                0,
                0,
                reset(0),
            ),
            case("written", 0, false, 0, 0, KeyReset::OtherBuilds),
            case(
                "the 1 minute written",
                short,
                false,
                short,
                short,
                KeyReset::OtherBuilds,
            ),
            case(
                "being changed, not yet",
                0,
                true,
                0,
                0,
                KeyReset::OtherBuilds,
            ),
            case(
                "being changed, stored back",
                0,
                true,
                USERS,
                0,
                KeyReset::OtherBuilds,
            ),
            case("never written", 0, false, USERS, 0, KeyReset::Theirs(USERS)),
        ];
        for c in cases {
            let fake = set_aside_rig();
            {
                let mut state = fake.state();
                let by = match c.stored == USERS {
                    true => SetBy::Restore,
                    false => SetBy::Override,
                };
                state.set_stored(P1, SleepDc, c.stored, by);
                state.set_in_force(P1, SleepDc, c.in_force, SetBy::Override);
                state.other = FakeJournal::File(file(vec![JournalFileEntry {
                    written: c.written,
                    restored: c.restored,
                    ..other_entry(P1, SleepDc, USERS)
                }]));
            }
            let done = run(&fake, true);
            assert_eq!(done.keys[2], (SleepDc, c.outcome), "{}", c.name);
            assert_eq!(
                (done.result, done.seen),
                (Ok(()), Some(Ok(()))),
                "{}",
                c.name
            );

            // The other build's own restore, last: the key never ends at Wakeshot's value.
            {
                let mut state = fake.state();
                state.journal = state.other.clone();
                state.other = FakeJournal::Missing;
            }
            let restored = restore(&mut fake.clone(), &mut fake.clone(), None, None);
            assert_eq!(
                (restored.result, restored.journal),
                (Ok(()), vec![]),
                "{}",
                c.name
            );
            let want = match c.outcome {
                KeyReset::Reset { default, .. } => default,
                _ => USERS,
            };
            assert_eq!(in_force(&fake, SleepDc).0, want, "{}", c.name);
        }
    }

    /// A journal of the other build that cannot say what it names stops the reset; the file stays as it was, with what
    /// an earlier reset left, until it can.
    #[test]
    fn an_other_journal_that_does_not_tell_stops_the_reset() {
        let newer = JournalFile {
            version: JournalFile::VERSION + 1,
            ..file(vec![])
        };
        for (other, failure) in [
            (FakeJournal::Corrupt, OTHER_DAMAGED),
            (FakeJournal::File(newer), OTHER_NEWER),
            (
                FakeJournal::Unreadable(READ_FAILED),
                Failure {
                    call: "FakePlans::reset_facts",
                    code: READ_FAILED,
                },
            ),
        ] {
            for earlier in [None, Some(left(P1, &[LidAc]))] {
                let case = format!("{other:?}, {earlier:?}");
                let fake = set_aside_rig();
                fake.state().other = other.clone();
                fake.state().left = earlier.clone();
                let done = run(&fake, true);
                assert_eq!(
                    (done.found, done.plan, done.keys.len(), done.result),
                    (Found::Lost, None, 0, Err(failure)),
                    "{case}"
                );
                assert_eq!((done.seen, done.left), (None, None), "{case}");
                let state = fake.state();
                assert!(state.corrupt, "{case}");
                assert_eq!(state.left, earlier, "{case}");
                assert_eq!(state.calls, [Call::LoadJournal, Call::ResetFacts], "{case}");
                drop(state);

                fake.state().other = FakeJournal::Missing;
                let next = tray_start(&fake).expect("the file is kept");
                let reset: &[SettingKey] = match earlier {
                    None => &[LidAc, SleepDc],
                    Some(_) => &[LidAc],
                };
                assert_eq!(next.reset_keys(), reset, "{case}");
                assert_eq!(tray_start(&fake), None, "{case}");
            }
        }
    }
}
