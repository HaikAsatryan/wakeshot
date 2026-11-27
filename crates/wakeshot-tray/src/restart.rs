//! Store flavor only: Windows starts the tray again if it closes it for an update (architecture section 4, "Tray
//! startup", step 2).

use wakeshot_windows::WinError;
use wakeshot_windows::log::{Level, Log, LogWriter, Proc};
use wakeshot_windows::package;
use wakeshot_windows::store::DataDir;

/// The area of tray mode's start lines, so this line reads with them.
const AREA: &str = "tray";

/// Registers the restart, before tray mode starts. A failure loses only the restart after an update, and the startup
/// task still starts the tray at the next sign-in, so the tray goes on. The failure goes to the tray's log file.
pub fn register() {
    register_with(package::register_restart, || {
        let writer = LogWriter::open(&DataDir::real()?.logs(), Proc::Tray)?;
        Ok(Box::new(writer))
    });
}

/// `open_log` runs only after a failure, so a normal start opens no file before tray mode does.
fn register_with(
    register: impl FnOnce() -> Result<(), WinError>,
    open_log: impl FnOnce() -> Result<Box<dyn Log>, WinError>,
) {
    let Err(e) = register() else {
        return;
    };
    // No log, no one to tell: tray mode meets the same folder next and stops on it.
    let Ok(log) = open_log() else {
        return;
    };
    let text = format!(
        "restart after an update not registered: {}; the tray goes on",
        failed_text(&e)
    );
    log.line(Level::Warn, AREA, &text);
}

/// The house wording ("X failed with N"); an HRESULT, such as `E_FAIL`, reads better in hex.
fn failed_text(e: &WinError) -> String {
    if e.code >= 0x8000_0000 {
        format!("{} failed with 0x{:08X}", e.call, e.code)
    } else {
        format!("{} failed with {}", e.call, e.code)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;

    use wakeshot_windows::testing::MemoryLog;

    use super::*;

    /// A log the test keeps a handle to after `register_with` drops its box.
    struct Shared(Arc<MemoryLog>);

    impl Log for Shared {
        fn line(&self, level: Level, area: &'static str, text: &str) {
            self.0.line(level, area, text);
        }
    }

    fn lines(log: &MemoryLog) -> Vec<(Level, &'static str, String)> {
        log.lines.lock().unwrap().clone()
    }

    #[test]
    fn a_registered_restart_opens_no_log() {
        let opened = Cell::new(false);
        register_with(
            || Ok(()),
            || {
                opened.set(true);
                Ok(Box::new(Shared(Arc::new(MemoryLog::default()))))
            },
        );
        assert!(
            !opened.get(),
            "a normal start writes nothing before tray mode"
        );
    }

    #[test]
    fn a_failed_registration_is_one_warning_and_the_tray_goes_on() {
        let log = Arc::new(MemoryLog::default());
        let shared = Arc::clone(&log);
        register_with(
            || {
                Err(WinError {
                    call: "RegisterApplicationRestart",
                    code: 0x8000_4005,
                })
            },
            move || Ok(Box::new(Shared(shared))),
        );
        assert_eq!(
            lines(&log),
            vec![(
                Level::Warn,
                "tray",
                "restart after an update not registered: RegisterApplicationRestart failed with 0x80004005; the tray \
                 goes on"
                    .to_owned()
            )]
        );
    }

    #[test]
    fn a_win32_code_stays_decimal() {
        let e = WinError {
            call: "RegisterApplicationRestart",
            code: 87,
        };
        assert_eq!(failed_text(&e), "RegisterApplicationRestart failed with 87");
    }
}
