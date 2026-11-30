//! Which build runs, from the process's package identity: the Store build has one, the GitHub build has none. Also
//! whether a package family is installed, another process's family, the Store build's LocalState folder, its start
//! through Explorer and its restart registration (architecture section 2, "Two builds").
//!
//! The paths and rules follow the identity the process really has, so this crate needs no cargo feature per build,
//! and tests pass a `Flavor` value to try both.

use std::path::PathBuf;
use std::sync::OnceLock;

use windows::Win32::Foundation::{
    APPMODEL_ERROR_NO_PACKAGE, CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA,
    ERROR_SUCCESS, HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::Packaging::Appx::{
    GetCurrentPackageFamilyName, GetCurrentPackageFullName, GetPackageFamilyName,
    GetPackagesByPackageFamily, PackageFamilyNameFromFullName,
};
use windows::Win32::System::Recovery::{
    RESTART_NO_CRASH, RESTART_NO_HANG, RESTART_NO_REBOOT, RegisterApplicationRestart,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::core::{HSTRING, PWSTR};

use crate::WinError;
use crate::store;

/// The Store build's package family name, from Partner Center (architecture section 6, "The Store build's package").
pub const STORE_FAMILY: &str = "Haik.Wakeshot_ys8fx5e73rvh0";

/// The argument Windows passes when it starts the tray again after closing it for an update.
pub const RESTARTED_ARG: &str = "--restarted";

/// Which build this process is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// No package identity: the GitHub build, or any exe run from `target\`.
    Github,
    /// Any package identity, so a sideloaded test package acts the same as the Store's own.
    Store { family: String, full_name: String },
}

impl Flavor {
    /// This process's flavor, read once per process: the identity cannot change while it runs.
    pub fn detect() -> &'static Flavor {
        &detection().flavor
    }

    /// The package family; `None` for the GitHub build.
    pub fn family(&self) -> Option<&str> {
        match self {
            Self::Github => None,
            Self::Store { family, .. } => Some(family),
        }
    }

    pub fn is_store(&self) -> bool {
        matches!(self, Self::Store { .. })
    }

    /// The flavor as one command line argument, for a process that must follow its caller's build rather than its own
    /// identity (the guard); [`Flavor::from_arg`] takes it back.
    pub fn to_arg(&self) -> String {
        match self {
            Self::Github => GITHUB_ARG.to_owned(),
            Self::Store { full_name, .. } => format!("{STORE_ARG}{full_name}"),
        }
    }

    /// `None`: not `github`, and not `store:` with a package full name Windows takes.
    pub fn from_arg(arg: &str) -> Option<Self> {
        if arg == GITHUB_ARG {
            return Some(Self::Github);
        }
        let full_name = arg.strip_prefix(STORE_ARG)?;
        let family = family_of_full_name(full_name).ok()?;
        Some(Self::Store {
            family,
            full_name: full_name.to_owned(),
        })
    }
}

/// [`Flavor::to_arg`]'s text for the GitHub build.
const GITHUB_ARG: &str = "github";

/// [`Flavor::to_arg`]'s text for the Store build starts with this; the package full name follows.
const STORE_ARG: &str = "store:";

/// The family in a package full name (`PackageFamilyNameFromFullName`, which also checks the name's form).
fn family_of_full_name(full_name: &str) -> Result<String, WinError> {
    const CALL: &str = "PackageFamilyNameFromFullName";
    // The call would read a name with a NUL in it as a shorter one.
    if full_name.contains('\0') {
        return Err(win32(CALL, ERROR_INVALID_DATA));
    }
    let name = HSTRING::from(full_name);
    let family = read_name(CALL, |len, buf| {
        // SAFETY: the name is a live, NUL-terminated string; `len` and `buf` as `read_name` sizes them.
        unsafe { PackageFamilyNameFromFullName(&name, len, buf) }
    })?;
    family.ok_or_else(|| win32(CALL, APPMODEL_ERROR_NO_PACKAGE))
}

/// What the identity read found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detection {
    pub flavor: Flavor,
    /// A read that failed for another reason than "no package". The flavor is then `Github`, since without a package
    /// there is no package folder to use; the caller logs this (the start header names it).
    pub error: Option<WinError>,
}

/// The cached read behind [`Flavor::detect`], with its error for the log.
pub fn detection() -> &'static Detection {
    static DETECTED: OnceLock<Detection> = OnceLock::new();
    DETECTED.get_or_init(|| {
        let family = read_name("GetCurrentPackageFamilyName", |len, buf| {
            // SAFETY: `len` is a live local; `buf`, when given, holds `*len` units, as `read_name` sizes it.
            unsafe { GetCurrentPackageFamilyName(len, buf) }
        });
        // Read only when there is a family: an unpackaged process needs no second call.
        let full = || {
            read_name("GetCurrentPackageFullName", |len, buf| {
                // SAFETY: as above.
                unsafe { GetCurrentPackageFullName(len, buf) }
            })
        };
        detect_from(family, full)
    })
}

/// The two reads made into a flavor. Any failure counts as `Github`, with its error kept.
fn detect_from(
    family: Result<Option<String>, WinError>,
    full: impl FnOnce() -> Result<Option<String>, WinError>,
) -> Detection {
    let github = |error| Detection {
        flavor: Flavor::Github,
        error,
    };
    match family {
        Ok(None) => github(None),
        Err(e) => github(Some(e)),
        Ok(Some(family)) => match full() {
            Ok(Some(full_name)) => Detection {
                flavor: Flavor::Store { family, full_name },
                error: None,
            },
            // A family with no full name: the two reads disagree, so the identity is not to be trusted.
            Ok(None) => github(Some(win32(
                "GetCurrentPackageFullName",
                APPMODEL_ERROR_NO_PACKAGE,
            ))),
            Err(e) => github(Some(e)),
        },
    }
}

/// The package's LocalState folder, `%LOCALAPPDATA%\Packages\<family>\LocalState`; `None` for the GitHub build.
///
/// Built from the documented layout, not from `ApplicationData.Current.LocalFolder`: the two were equal on the test
/// laptop (`docs/research.md`, "MSIX: children, named objects, LocalState and reset"), and the API is WinRT, which
/// would bring the `Storage` bindings into both exes for one path. `%LOCALAPPDATA%` comes from its known folder id,
/// which a packaged process reads as the real path. Change it when a Windows build moves LocalState.
pub fn local_state(flavor: &Flavor) -> Result<Option<PathBuf>, WinError> {
    flavor.family().map(family_local_state).transpose()
}

/// The LocalState folder of any package family, by the same layout as [`local_state`]: the GitHub tray reads the Store
/// build's with it (`handover::store_tray_ran`).
pub fn family_local_state(family: &str) -> Result<PathBuf, WinError> {
    Ok(store::local_app_data()?
        .join("Packages")
        .join(family)
        .join("LocalState"))
}

/// The argument that makes Explorer start the tray of the package `family` (`explorer.exe <this>`), as Start does, so
/// the tray gets the package identity. Started by its path under Explorer, its token has no package (research "The
/// Store guard's identity, read from inside and from outside"). `App` is the tray's application id in the Store
/// package's manifest.
pub fn app_target(family: &str) -> String {
    format!(r"shell:AppsFolder\{family}!App")
}

/// Whether a package of `family` is installed for this user (`GetPackagesByPackageFamily`). The GitHub build asks
/// with [`STORE_FAMILY`]; the guard asks with the family its command line names.
pub fn family_registered(family: &str) -> Result<bool, WinError> {
    let name = HSTRING::from(family);
    let (mut count, mut length) = (0u32, 0u32);
    // SAFETY: a size query: no arrays are given, so only the two live counts are written.
    let read =
        unsafe { GetPackagesByPackageFamily(&name, &raw mut count, None, &raw mut length, None) };
    match read {
        // No package: the call succeeds and needs no buffer.
        ERROR_SUCCESS => Ok(count > 0),
        // At least one package, whose names would need the buffers this call leaves out.
        ERROR_INSUFFICIENT_BUFFER => Ok(true),
        other => Err(win32("GetPackagesByPackageFamily", other)),
    }
}

/// The package family of process `pid`; `None` for an unpackaged one. The handover tells a GitHub tray from a Store
/// tray with it.
pub fn process_family(pid: u32) -> Result<Option<String>, WinError> {
    // SAFETY: plain call; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map_err(|e| core_error("OpenProcess", &e))?;
    let process = Closing(process);
    read_name("GetPackageFamilyName", |len, buf| {
        // SAFETY: an open handle with the right the call needs; `len` and `buf` as `read_name` sizes them.
        unsafe { GetPackageFamilyName(process.0, len, buf) }
    })
}

/// Asks Windows to start the tray again with [`RESTARTED_ARG`] if it closes the tray to update it. Crash, hang and
/// reboot restarts stay off, as in the GitHub build; the startup task covers a reboot. Windows restarts only a process
/// that ran 60 s or more (Microsoft, RegisterApplicationRestart).
pub fn register_restart() -> Result<(), WinError> {
    let line = HSTRING::from(RESTARTED_ARG);
    // SAFETY: the line is a live, NUL-terminated wide string; Windows copies it.
    unsafe {
        RegisterApplicationRestart(
            &line,
            RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT,
        )
    }
    .map_err(|e| core_error("RegisterApplicationRestart", &e))
}

/// Closes the handle on drop.
struct Closing(HANDLE);

impl Drop for Closing {
    fn drop(&mut self) {
        // SAFETY: an open handle owned only here, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A package name from a call that takes a length in characters and a buffer: a size query first, then the read.
/// `None`: the process has no package (`APPMODEL_ERROR_NO_PACKAGE`).
fn read_name(
    call: &'static str,
    mut get: impl FnMut(*mut u32, Option<PWSTR>) -> WIN32_ERROR,
) -> Result<Option<String>, WinError> {
    let mut length = 0u32;
    match get(&raw mut length, None) {
        APPMODEL_ERROR_NO_PACKAGE => return Ok(None),
        ERROR_INSUFFICIENT_BUFFER => {}
        // Success with no buffer cannot hold a name, so it is as wrong as any other answer.
        other => return Err(win32(call, other)),
    }
    let mut buf = vec![0u16; length as usize];
    match get(&raw mut length, Some(PWSTR(buf.as_mut_ptr()))) {
        ERROR_SUCCESS => {}
        APPMODEL_ERROR_NO_PACKAGE => return Ok(None),
        other => return Err(win32(call, other)),
    }
    // The length on success counts the closing NUL.
    buf.truncate(length as usize);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf16(&buf)
        .map(Some)
        .map_err(|_| win32(call, ERROR_INVALID_DATA))
}

fn win32(call: &'static str, code: WIN32_ERROR) -> WinError {
    WinError { call, code: code.0 }
}

/// The Win32 code when the HRESULT wraps one, as `store` and `recovery` report codes.
fn core_error(call: &'static str, e: &windows::core::Error) -> WinError {
    let hresult = e.code().0 as u32;
    let code = match hresult & 0xFFFF_0000 == 0x8007_0000 {
        true => hresult & 0xFFFF,
        false => hresult,
    };
    WinError { call, code }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Recovery::{
        GetApplicationRestartSettings, UnregisterApplicationRestart,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    use super::*;
    use crate::process::{Liveness, SystemLiveness};

    const READ_FAILED: WinError = WinError {
        call: "GetCurrentPackageFamilyName",
        code: 31,
    };

    fn store(family: &str) -> Flavor {
        Flavor::Store {
            family: family.to_owned(),
            full_name: format!("{family}_1.0.0.0_x64__test"),
        }
    }

    /// The test exe has no package, so it is the GitHub build, with no error to log.
    #[test]
    fn the_test_process_is_the_github_build() {
        assert_eq!(
            detection(),
            &Detection {
                flavor: Flavor::Github,
                error: None
            }
        );
        assert_eq!(Flavor::detect(), &Flavor::Github);
        assert!(
            std::ptr::eq(Flavor::detect(), Flavor::detect()),
            "read once"
        );
        assert_eq!(Flavor::Github.family(), None);
        assert!(!Flavor::Github.is_store());
    }

    #[test]
    fn identity_reads_make_the_flavor() {
        let full = |name: &str| -> Result<Option<String>, WinError> { Ok(Some(name.to_owned())) };
        assert_eq!(
            detect_from(Ok(None), || panic!("no second read without a family")),
            Detection {
                flavor: Flavor::Github,
                error: None
            }
        );
        let want = Flavor::Store {
            family: STORE_FAMILY.to_owned(),
            full_name: "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0".to_owned(),
        };
        assert_eq!(
            detect_from(Ok(Some(STORE_FAMILY.to_owned())), || full(
                "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0"
            )),
            Detection {
                flavor: want.clone(),
                error: None
            }
        );
        assert_eq!(want.family(), Some(STORE_FAMILY));
        assert!(want.is_store());
        // A sideloaded test package is the Store flavor too, with its own family.
        let test = detect_from(
            Ok(Some("WakeshotMsixTest_ct5hw8sg3sqqm".to_owned())),
            || full("WakeshotMsixTest_1.0.0.0_x64__ct5hw8sg3sqqm"),
        );
        assert_eq!(test.flavor.family(), Some("WakeshotMsixTest_ct5hw8sg3sqqm"));
        // Any failure is the GitHub build, with the error kept for the log.
        assert_eq!(
            detect_from(Err(READ_FAILED), || panic!("no second read")),
            Detection {
                flavor: Flavor::Github,
                error: Some(READ_FAILED)
            }
        );
        let second = WinError {
            call: "GetCurrentPackageFullName",
            code: 87,
        };
        assert_eq!(
            detect_from(Ok(Some(STORE_FAMILY.to_owned())), || Err(second)),
            Detection {
                flavor: Flavor::Github,
                error: Some(second)
            }
        );
        let disagree = detect_from(Ok(Some(STORE_FAMILY.to_owned())), || Ok(None));
        assert_eq!(disagree.flavor, Flavor::Github);
        assert_eq!(
            disagree.error.map(|e| e.code),
            Some(APPMODEL_ERROR_NO_PACKAGE.0)
        );
    }

    /// What the guard's line carries: each build comes back as it was, and nothing else is taken.
    #[test]
    fn a_flavor_round_trips_as_one_argument() {
        assert_eq!(Flavor::Github.to_arg(), "github");
        assert_eq!(Flavor::from_arg("github"), Some(Flavor::Github));

        let full_name = "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0";
        let store = Flavor::Store {
            family: STORE_FAMILY.to_owned(),
            full_name: full_name.to_owned(),
        };
        assert_eq!(store.to_arg(), format!("store:{full_name}"));
        assert_eq!(Flavor::from_arg(&store.to_arg()), Some(store));

        // A sideloaded test package keeps its own family.
        let test = Flavor::from_arg("store:WakeshotMsixTest_1.2.3.4_arm64__ct5hw8sg3sqqm").unwrap();
        assert_eq!(test.family(), Some("WakeshotMsixTest_ct5hw8sg3sqqm"));

        for bad in [
            "",
            "GitHub",
            "github ",
            "store",
            "store:",
            "Store:Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0",
            "store:Haik.Wakeshot_ys8fx5e73rvh0",
            "store:Haik.Wakeshot_1.0.0.0_x64__",
            "store:Haik.Wakeshot_1.0.0_x64__ys8fx5e73rvh0",
            r"store:..\Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0",
            "store:Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0 x",
            "store:Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0\0x",
            "winget",
        ] {
            assert_eq!(Flavor::from_arg(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn explorer_starts_the_tray_by_its_family() {
        assert_eq!(
            app_target(STORE_FAMILY),
            r"shell:AppsFolder\Haik.Wakeshot_ys8fx5e73rvh0!App"
        );
        // The handover's form, for the Store build's own family.
        assert_eq!(
            app_target(STORE_FAMILY),
            crate::handover::store_app_target()
        );
    }

    #[test]
    fn read_name_sizes_then_reads() {
        // As Windows answers: the size with the NUL first, then the name and the same size.
        let text: Vec<u16> = "Haik.Wakeshot_ys8fx5e73rvh0\0".encode_utf16().collect();
        let mut calls = 0;
        let read = read_name("Test", |len, buf| {
            calls += 1;
            // SAFETY: `read_name` passes a live length, and a buffer of that many units.
            unsafe {
                match buf {
                    None => {
                        *len = text.len() as u32;
                        ERROR_INSUFFICIENT_BUFFER
                    }
                    Some(buf) => {
                        assert_eq!(*len as usize, text.len());
                        buf.0.copy_from_nonoverlapping(text.as_ptr(), text.len());
                        ERROR_SUCCESS
                    }
                }
            }
        });
        assert_eq!(read, Ok(Some(STORE_FAMILY.to_owned())));
        assert_eq!(calls, 2);
        assert_eq!(
            read_name("Test", |_, _| APPMODEL_ERROR_NO_PACKAGE),
            Ok(None)
        );
        assert_eq!(
            read_name("Test", |_, _| WIN32_ERROR(87)),
            Err(WinError {
                call: "Test",
                code: 87
            })
        );
        assert_eq!(
            read_name("Test", |_, _| ERROR_SUCCESS),
            Err(WinError {
                call: "Test",
                code: 0
            })
        );
    }

    #[test]
    fn local_state_is_under_the_family_folder() {
        assert_eq!(local_state(&Flavor::Github), Ok(None));
        let path = local_state(&store(STORE_FAMILY)).unwrap().unwrap();
        assert_eq!(
            path,
            store::local_app_data()
                .unwrap()
                .join(r"Packages\Haik.Wakeshot_ys8fx5e73rvh0\LocalState")
        );
        assert!(path.is_absolute());
        assert_eq!(family_local_state(STORE_FAMILY), Ok(path));
    }

    /// A family no package has reads as not installed, never as an error.
    #[test]
    fn a_family_nobody_installed_is_not_registered() {
        assert_eq!(
            family_registered("Wakeshot.NoSuchPackage_0000000000000"),
            Ok(false)
        );
        // A name that is no family name is an error, never "not installed", so a bad read cannot look like a removal.
        // Seen 2026-11-21: 87 for both names, 234 for the empty one.
        for odd in ["", "no family here", "Haik.Wakeshot"] {
            assert!(family_registered(odd).is_err(), "{odd:?}");
        }
    }

    /// Run with `cargo test --locked -p wakeshot-windows -- --ignored package::`. Needs a signed-in desktop, where
    /// Windows runs packaged processes of its own (Start, the shell host, the input host).
    #[test]
    #[ignore = "needs a signed-in desktop with packaged processes running"]
    fn a_running_packaged_process_names_its_registered_family() {
        let mut found = Vec::new();
        for entry in SystemLiveness.list().unwrap() {
            if let Ok(Some(family)) = process_family(entry.pid) {
                found.push((entry.image, family));
            }
        }
        println!("packaged processes: {found:?}");
        let (image, family) = found.first().expect("a packaged process runs");
        assert!(family.contains('_'), "{image}: {family}");
        assert_eq!(family_registered(family), Ok(true), "{image}: {family}");
    }

    #[test]
    fn this_process_has_no_family() {
        assert_eq!(process_family(std::process::id()), Ok(None));
        // No process has pid 0 to open with these rights.
        assert!(process_family(0).is_err());
    }

    /// Registers this test process, reads the registration back, then takes it away again.
    #[test]
    fn restart_registration_has_the_argument_and_flags() {
        register_restart().unwrap();
        let mut line = vec![0u16; 64];
        let mut size = line.len() as u32;
        let mut flags = 0u32;
        // SAFETY: the pseudo handle needs no close; `line` holds `size` units; the out values are live locals.
        let read = unsafe {
            GetApplicationRestartSettings(
                GetCurrentProcess(),
                Some(PWSTR(line.as_mut_ptr())),
                &raw mut size,
                Some(&raw mut flags),
            )
        };
        // SAFETY: plain call; it removes this process's registration.
        unsafe { UnregisterApplicationRestart() }.unwrap();
        read.unwrap();
        line.truncate(size as usize);
        while line.last() == Some(&0) {
            line.pop();
        }
        assert_eq!(String::from_utf16(&line).unwrap(), RESTARTED_ARG);
        assert_eq!(flags, 1 | 2 | 8);
    }
}
