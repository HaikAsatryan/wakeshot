//! How the tray exe was started (architecture section 4, "Processes" and "Tray startup").

use std::ffi::OsString;

use wakeshot_windows::package::RESTARTED_ARG;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Tray,
    Guard,
    Restore,
    DryRun,
}

/// `None` for a command line no mode accepts.
pub fn parse(args: &[OsString]) -> Option<Mode> {
    let first = args.first().map(|a| a.to_str());
    match first {
        None => Some(Mode::Tray),
        // `guard::run` parses the rest (pid, start time, stop event).
        Some(Some("--guard")) => Some(Mode::Guard),
        Some(Some("--restore")) if args.len() == 1 => Some(Mode::Restore),
        // Windows starts the Store build with it after closing it for an update (`package::register_restart`). Both
        // flavors take it, so the parse needs no flavor; nothing passes it to a GitHub tray.
        Some(Some(RESTARTED_ARG)) if args.len() == 1 => Some(Mode::Tray),
        Some(Some("--dry-run")) if args.len() == 1 => Some(Mode::DryRun),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_each_mode() {
        assert_eq!(parse(&args(&[])), Some(Mode::Tray));
        assert_eq!(
            parse(&args(&["--guard", "1", "2", "ev"])),
            Some(Mode::Guard)
        );
        assert_eq!(parse(&args(&["--restore"])), Some(Mode::Restore));
        assert_eq!(parse(&args(&["--dry-run"])), Some(Mode::DryRun));
        assert_eq!(parse(&args(&["--restore", "x"])), None);
        assert_eq!(parse(&args(&["--nope"])), None);
    }

    #[test]
    fn restarted_alone_is_tray_mode() {
        // The literal, not the constant: this is the line Windows passed in the spike (research, "MSIX: startup task,
        // alias, deferred updates, restart, bundle and tray icon").
        assert_eq!(parse(&args(&["--restarted"])), Some(Mode::Tray));
        assert_eq!(parse(&args(&["--restarted", "x"])), None);
        assert_eq!(parse(&args(&["--restarted", "--dry-run"])), None);
    }
}
