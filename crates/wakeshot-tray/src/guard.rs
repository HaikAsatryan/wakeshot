//! Guard mode: wait on the tray and restore if it dies (architecture section 5, "Guard"). Wiring only: the logic and
//! its tests are in `wakeshot_windows::recovery`.

use std::ffi::OsString;
use std::process::ExitCode;

use wakeshot_windows::log::{Level, Proc};
use wakeshot_windows::power::journal::FileNet;
use wakeshot_windows::power::plan::Win32Power;
use wakeshot_windows::process::SystemLiveness;
use wakeshot_windows::recovery::{self, GuardArgs, RecoveryDeps, Win32Recovery};
use wakeshot_windows::store::Names;

/// `args`: what follows `--guard` (the tray's pid, start time and the stop event, the tray's folders, its build).
pub fn run(args: &[OsString]) -> ExitCode {
    // The tray's folders, never this process's own identity, decide where the journal is.
    let Ok(dir) = recovery::guard_data_dir(args) else {
        return ExitCode::from(recovery::EXIT_FAILED);
    };
    let log = recovery::open_log(&dir, Proc::Guard);
    let args = match GuardArgs::parse(args) {
        Ok(args) => args,
        Err(why) => {
            let text = format!("guard: bad command line: {why}");
            log.line(Level::Error, "recovery", &text);
            return ExitCode::from(recovery::EXIT_BAD_ARGS);
        }
    };
    let names = Names::real();
    // The tray's build too, for every rule that depends on it: nothing below reads this process's identity.
    let os = Win32Recovery::for_build(args.build.clone());
    let mut deps = RecoveryDeps {
        plans: Win32Power::new(log.clone()),
        // The GitHub build's real RunOnce value: the restore's clean-up only ever clears it. None in the Store build.
        net: FileNet::restore_only(dir, args.build.auto_start(), log.clone()),
        names: &names,
        log: &*log,
        liveness: &SystemLiveness,
        os: &os,
    };
    ExitCode::from(recovery::run_guard(&args, &mut deps).exit_code())
}
