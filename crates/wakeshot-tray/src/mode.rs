//! How the tray exe was started (architecture section 4, "Processes" and "Tray startup").

use std::ffi::OsString;

use wakeshot_windows::handover::Start;
use wakeshot_windows::hooks::SIGNIN_ARG;
use wakeshot_windows::package::RESTARTED_ARG;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Tray mode. The start rides along, so the parse alone decides it and `main` only passes it on: `Start::SignIn`
    /// only for the GitHub build's Run value.
    Tray(Start),
    Guard,
    Restore,
    DryRun,
}

/// `None` for a command line no mode accepts.
pub fn parse(args: &[OsString]) -> Option<Mode> {
    let first = args.first().map(|a| a.to_str());
    match first {
        None => Some(Mode::Tray(Start::Other)),
        // `guard::run` parses the rest (pid, start time, stop event, folders, build).
        Some(Some("--guard")) => Some(Mode::Guard),
        Some(Some("--restore")) if args.len() == 1 => Some(Mode::Restore),
        // Windows starts the Store build with it after closing it for an update (`package::register_restart`). Both
        // flavors take it, so the parse needs no flavor; nothing passes it to a GitHub tray.
        Some(Some(RESTARTED_ARG)) if args.len() == 1 => Some(Mode::Tray(Start::Other)),
        // The install and updated hooks write it into the Run value (`hooks::SIGNIN_ARG`). The Store flavor takes it
        // too, with no effect, so the parse needs no flavor.
        Some(Some(SIGNIN_ARG)) if args.len() == 1 => Some(Mode::Tray(Start::SignIn)),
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
        assert_eq!(parse(&args(&[])), Some(Mode::Tray(Start::Other)));
        assert_eq!(
            parse(&args(&["--guard", "1", "2", "ev"])),
            Some(Mode::Guard)
        );
        assert_eq!(parse(&args(&["--restore"])), Some(Mode::Restore));
        assert_eq!(parse(&args(&["--dry-run"])), Some(Mode::DryRun));
        assert_eq!(parse(&args(&["--restore", "x"])), None);
        assert_eq!(parse(&args(&["--nope"])), None);
    }

    /// The literal, not the constant: it is the text the hooks write into the Run value of every install, so it can
    /// never change.
    #[test]
    fn signin_alone_is_the_sign_in_start() {
        assert_eq!(parse(&args(&["--signin"])), Some(Mode::Tray(Start::SignIn)));
        assert_eq!(SIGNIN_ARG, "--signin");
        assert_eq!(parse(&args(&["--signin", "x"])), None);
        assert_eq!(parse(&args(&["--signin", "--dry-run"])), None);
        assert_eq!(parse(&args(&["--dry-run", "--signin"])), None);
    }

    #[test]
    fn restarted_alone_is_tray_mode() {
        // The literal, not the constant: this is the line Windows passed in the spike (research, "MSIX: startup task,
        // alias, deferred updates, restart, bundle and tray icon").
        assert_eq!(
            parse(&args(&["--restarted"])),
            Some(Mode::Tray(Start::Other))
        );
        assert_eq!(parse(&args(&["--restarted", "x"])), None);
        assert_eq!(parse(&args(&["--restarted", "--dry-run"])), None);
    }

    /// `guard::run` waits on a real tray and restores real plans, so its text is checked: everything in it that depends
    /// on the build takes the one on the guard's line, and nothing asks this process's own identity. `main` reaches
    /// nothing else before it in the Store flavor.
    #[test]
    fn guard_mode_takes_the_build_from_its_line() {
        let guard = include_str!("guard.rs");
        for wired in [
            "recovery::guard_data_dir(args)",
            "Win32Recovery::for_build(args.build.clone())",
            "FileNet::restore_only(dir, args.build.auto_start(), log.clone())",
        ] {
            assert_eq!(guard.matches(wired).count(), 1, "{wired}");
        }
        for own in ["Flavor", "detect", "AutoStart", "::real()", "::own()"] {
            let reads = guard.matches(own).count();
            // `Names::real`: the mutex names, the same in both builds.
            let allowed = guard.matches("Names::real()").count();
            let want = if own == "::real()" { allowed } else { 0 };
            assert_eq!(reads, want, "{own}");
        }
    }

    /// `main` has no test of its own, so its text is checked: the start the parse gave reaches `tray_mode::run` in
    /// both flavors, and only the dry run fixes its own.
    #[test]
    fn main_passes_the_parsed_start_to_the_tray() {
        let main = include_str!("main.rs");
        assert_eq!(
            main.matches("Some(Mode::Tray(start)) => tray(start),")
                .count(),
            1
        );
        assert_eq!(
            main.matches("fn tray(start: Start) -> ExitCode {").count(),
            2
        );
        assert_eq!(main.matches("tray_mode::run(false, start, ").count(), 2);
        assert_eq!(main.matches("tray_mode::run(").count(), 3);
        assert_eq!(main.matches("Start::SignIn").count(), 0);
    }
}
