//! The tray exe: tray, guard and restore modes (architecture section 4). One flavor per exe: `github`, the default,
//! with Velopack, or `store`, which the Store installs and updates (`docs/phases/09-store.md`, "How the flavor is made").

// A console exe would flash a window at every login.
#![windows_subsystem = "windows"]

// Both would link the updater into the Store exe; neither would leave an exe that no channel updates.
#[cfg(all(feature = "github", feature = "store"))]
compile_error!(
    "wakeshot-tray builds one flavor per exe: the default `github`, or `--no-default-features --features store`, \
     not both"
);
#[cfg(not(any(feature = "github", feature = "store")))]
compile_error!(
    "wakeshot-tray needs a flavor: the default `github`, or `--no-default-features --features store`"
);

mod guard;
mod mode;
#[cfg(feature = "store")]
mod restart;
mod restore;
#[cfg(feature = "github")]
mod velo;

use std::process::ExitCode;

use mode::Mode;
use wakeshot_windows::app::tray_mode::{self, Updates};
use wakeshot_windows::handover::Start;

fn main() -> ExitCode {
    // Tray startup step 1: Velopack runs a hook and exits before anything else starts.
    #[cfg(feature = "github")]
    velo::startup();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match mode::parse(&args) {
        Some(Mode::Guard) => guard::run(&args[1..]),
        Some(Mode::Restore) => restore::run(),
        // The wiring lives in the lib, where it is tested with fakes. Only tray mode updates.
        Some(Mode::Tray(start)) => tray(start),
        // Run from an installed copy, an update would end that copy's real tray and run its hooks.
        Some(Mode::DryRun) => tray_mode::run(true, Start::Other, Updates::default()),
        // A GUI exe has no console to print to, so a bad command line shows only in the exit code.
        None => ExitCode::from(2),
    }
}

/// Velopack's feed, and the version it restarted the tray with.
#[cfg(feature = "github")]
fn tray(start: Start) -> ExitCode {
    tray_mode::run(false, start, velo::updates())
}

/// The Store updates this exe and sends no message for it, so tray mode gets no feed. Only tray mode registers the
/// restart: the restarted tray starts its own guard, and a restore runs once.
// `not(github)`: with both features on, the flavor `compile_error!` is then the only error.
#[cfg(all(feature = "store", not(feature = "github")))]
fn tray(start: Start) -> ExitCode {
    restart::register();
    tray_mode::run(false, start, Updates::default())
}
