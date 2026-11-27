//! Process identity and liveness, exit waits, the system process list, spawns outside the tray's process tree
//! (architecture section 5, "Liveness" and "Guard"), and starts outside the Store build's package
//! (architecture section 4, "CLI").
//!
//! `Liveness` and `FakeLiveness` are a seam: the watch thread, the hooks and the CLI check processes through them.

use std::ffi::{OsStr, OsString, c_void};
use std::mem::offset_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use wakeshot_core::process::{Alive, FileTime, Lookup, ProcessRef};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, E_INVALIDARG, ERROR_FILE_NOT_FOUND,
    ERROR_TIMEOUT, FILETIME, HANDLE, INVALID_HANDLE_VALUE, STATUS_BUFFER_OVERFLOW,
    STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider,
};
use windows::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess, GetProcessTimes, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_ACCESS_RIGHTS, PROCESS_CREATE_PROCESS,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    RegisterWaitForSingleObject, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    TerminateProcess, UnregisterWaitEx, UpdateProcThreadAttribute, WT_EXECUTEONLYONCE,
    WaitForSingleObject,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
    SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetWindowThreadProcessId, SHOW_WINDOW_CMD, SW_SHOWNORMAL,
};
use windows::core::{BSTR, Interface, PCWSTR, PWSTR};

use crate::WinError;
use crate::package::Flavor;

/// One process from the system process list. `image` is the exe file name only, never a path. `parent` is the pid of
/// the process that started it, as the list keeps it: that process may have ended since and its pid been reused, so a
/// walk up the tree takes a parent only if it is listed and started at or before its child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent: u32,
    pub start: FileTime,
    pub image: String,
}

/// Liveness checks behind one trait, so the watch thread and the hooks test with `FakeLiveness`.
///
/// Callers may rely on: `check` answers `Unknown` only when the check itself failed; `start_of_pid` is for hold files
/// that give only a pid; `list` is the whole list or an error.
pub trait Liveness: Send + Sync {
    fn check(&self, process: ProcessRef) -> Alive;
    fn start_of_pid(&self, pid: u32) -> Lookup;
    fn list(&self) -> Result<Vec<ProcessEntry>, WinError>;
}

/// The real checks.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemLiveness;

impl Liveness for SystemLiveness {
    fn check(&self, process: ProcessRef) -> Alive {
        liveness(process)
    }

    /// Any failed open goes to the system list, like `liveness`: the list needs no rights, so an elevated or
    /// otherwise closed process is still found.
    fn start_of_pid(&self, pid: u32) -> Lookup {
        match open_pid(pid) {
            Ok(Opened::Running(_, start)) => Lookup::Running(start),
            Ok(Opened::Ended) => Lookup::NotRunning,
            Err(_) => match system_list() {
                Ok(list) => list
                    .iter()
                    .find(|e| e.pid == pid)
                    .map_or(Lookup::NotRunning, |e| Lookup::Running(e.start)),
                Err(_) => Lookup::Unknown,
            },
        }
    }

    fn list(&self) -> Result<Vec<ProcessEntry>, WinError> {
        Ok(system_list()?
            .into_iter()
            .map(|e| ProcessEntry {
                pid: e.pid,
                parent: e.parent,
                start: e.start,
                image: e.image,
            })
            .collect())
    }
}

/// One liveness check of a pid and its start time.
///
/// A failed call on an opened handle falls back to the list too, so only a failed list gives `Unknown`.
pub fn liveness(process: ProcessRef) -> Alive {
    match open_pid(process.pid) {
        Ok(Opened::Running(_, start)) if start == process.start => Alive::Yes,
        Ok(_) => Alive::Gone,
        Err(_) => listed(process),
    }
}

pub fn current() -> Result<ProcessRef, WinError> {
    // SAFETY: plain calls; the pseudo handle needs no close.
    let (pid, me) = unsafe { (GetCurrentProcessId(), GetCurrentProcess()) };
    Ok(ProcessRef {
        pid,
        start: creation_time(me)?,
    })
}

pub fn current_session() -> Result<u32, WinError> {
    let mut session = 0;
    // SAFETY: plain call with a local out value.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }
        .map_err(|e| failed("ProcessIdToSessionId", &e))?;
    Ok(session)
}

/// The start time of a child this process started.
pub fn start_of(child: &std::process::Child) -> Result<FileTime, WinError> {
    creation_time(HANDLE(child.as_raw_handle()))
}

/// The full path of the exe `process` runs, in Win32 form (`QueryFullProcessImageNameW`). `None`: no process with
/// that pid and start time runs, so a reused pid never answers for another process.
///
/// The open asks for `SYNCHRONIZE` and `PROCESS_QUERY_LIMITED_INFORMATION` only, the rights an elevated process
/// still grants a Medium caller (research, "Reading elevated Claude Code sessions").
pub fn image_path(process: ProcessRef) -> Result<Option<PathBuf>, WinError> {
    let Some(handle) = ProcessHandle::open(process)? else {
        return Ok(None);
    };
    // The longest path Windows takes, so one call always fits.
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` units and the call writes at most that many, its NUL included.
    unsafe {
        QueryFullProcessImageNameW(
            handle.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .map_err(|e| failed("QueryFullProcessImageNameW", &e))?;
    buf.truncate(len as usize);
    Ok(Some(PathBuf::from(OsString::from_wide(&buf))))
}

/// Whether `process` runs with its command line holding `needle` (case as given). `false` also when no process with
/// that pid and start time runs.
///
/// The text is read (`NtQueryInformationProcess`, `ProcessCommandLineInformation`), searched and dropped here, so no
/// caller holds or logs it: a command line can hold a prompt (`docs/agent-hooks.md`, "Privacy"). The open asks for
/// the rights of [`image_path`] only.
pub fn command_line_contains(process: ProcessRef, needle: &str) -> Result<bool, WinError> {
    let Some(handle) = ProcessHandle::open(process)? else {
        return Ok(false);
    };
    let needle: Vec<u16> = needle.encode_utf16().collect();
    read_command_line(handle.raw(), |line| {
        needle.is_empty() || line.windows(needle.len()).any(|part| part == needle)
    })
}

/// Runs `search` on the command line of `process`, which needs `PROCESS_QUERY_LIMITED_INFORMATION`. The buffer never
/// leaves this call.
fn read_command_line(process: HANDLE, search: impl Fn(&[u16]) -> bool) -> Result<bool, WinError> {
    const CALL: &str = "NtQueryInformationProcess";
    // A `UNICODE_STRING` and its text, which is at most `u16::MAX` bytes: one call fits any command line.
    let mut size = size_of::<UNICODE_STRING>() + usize::from(u16::MAX) + 1;
    for _ in 0..2 {
        // u64 items keep the header's pointer aligned.
        let mut buf = vec![0u64; size.div_ceil(8)];
        let bytes = buf.len() * 8;
        let mut needed = 0u32;
        // SAFETY: the buffer holds `bytes` bytes and the call writes at most the length it is given.
        let status = unsafe {
            NtQueryInformationProcess(
                process,
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                u32::try_from(bytes).unwrap_or(u32::MAX),
                &mut needed,
            )
        };
        if [
            STATUS_INFO_LENGTH_MISMATCH,
            STATUS_BUFFER_TOO_SMALL,
            STATUS_BUFFER_OVERFLOW,
        ]
        .contains(&status)
        {
            size = (needed as usize).max(bytes + 1);
            continue;
        }
        if status.is_err() {
            return Err(WinError {
                call: CALL,
                code: status.0 as u32,
            });
        }
        // SAFETY: the same buffer, viewed as bytes.
        let view = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
        let len = usize::from(u16::from_le_bytes(field(
            view,
            offset_of!(UNICODE_STRING, Length),
        )));
        let text_ptr = usize::from_le_bytes(field(view, offset_of!(UNICODE_STRING, Buffer)));
        // The text sits in the same buffer; one that does not is not read.
        let at = text_ptr.wrapping_sub(view.as_ptr() as usize);
        let Some(raw) = at.checked_add(len).and_then(|end| view.get(at..end)) else {
            return Err(WinError {
                call: CALL,
                code: win32_code(E_INVALIDARG),
            });
        };
        let (pairs, _) = raw.as_chunks::<2>();
        let line: Vec<u16> = pairs.iter().map(|&c| u16::from_le_bytes(c)).collect();
        return Ok(search(&line));
    }
    Err(WinError {
        call: CALL,
        code: STATUS_INFO_LENGTH_MISMATCH.0 as u32,
    })
}

/// Whether this process's token is above Medium integrity (`TokenIntegrityLevel`): High, as in an admin terminal,
/// System, or Medium Plus. File work in folders a Medium process can change runs only at Medium or lower
/// (`docs/agent-hooks.md`, step 4).
pub fn current_above_medium() -> Result<bool, WinError> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle needs no close; the token is closed by `Owned`.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(|e| failed("OpenProcessToken", &e))?;
    let token = Owned(token);
    let rid = integrity_rid(token.0)?;
    Ok(rid > SECURITY_MANDATORY_MEDIUM_RID as u32)
}

/// The last sub-authority of the token's mandatory label: 0x2000 Medium, 0x3000 High.
fn integrity_rid(token: HANDLE) -> Result<u32, WinError> {
    const CALL: &str = "GetTokenInformation";
    let mut len = 0u32;
    // SAFETY: a size query with no buffer; it fails by design and only sets `len`.
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len) };
    // u64 items: the label holds a pointer into the same buffer.
    let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
    // SAFETY: the buffer holds at least `len` bytes.
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            len,
            &mut len,
        )
    }
    .map_err(|e| failed(CALL, &e))?;
    // SAFETY: the call filled `buf` with a TOKEN_MANDATORY_LABEL whose SID lives inside `buf`.
    unsafe {
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        match *GetSidSubAuthorityCount(sid) {
            0 => Err(WinError {
                call: CALL,
                code: win32_code(E_INVALIDARG),
            }),
            count => Ok(*GetSidSubAuthority(sid, u32::from(count) - 1)),
        }
    }
}

/// From here on this process loads DLLs from System32 only (`SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`),
/// never from its working folder or `PATH`: an agent's hook runs with a repo the user may not trust as its working
/// folder.
pub fn harden_dll_search() -> Result<(), WinError> {
    // SAFETY: plain call; it changes only this process's search path.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|e| failed("SetDefaultDllDirectories", &e))
}

/// An open process handle with the rights to wait on it and read its start time.
#[derive(Debug)]
pub struct ProcessHandle {
    handle: Owned,
    process: ProcessRef,
}

// SAFETY: a process handle is a kernel handle that any thread of this process may use or close.
unsafe impl Send for ProcessHandle {}
// SAFETY: every method takes `&self` and only passes the handle to thread-safe kernel calls.
unsafe impl Sync for ProcessHandle {}

impl ProcessHandle {
    /// `None`: no process with that pid and start time.
    ///
    /// A denied open is an error, not `None`: the process may well run, and only the list can tell (`liveness`).
    pub fn open(process: ProcessRef) -> Result<Option<Self>, WinError> {
        match open_pid(process.pid) {
            Ok(Opened::Running(handle, start)) if start == process.start => {
                Ok(Some(Self { handle, process }))
            }
            Ok(_) => Ok(None),
            Err(e) if e.call == "OpenProcess" && e.code == win32_code(E_INVALIDARG) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn process(&self) -> ProcessRef {
        self.process
    }

    /// `true`: the process ended within `timeout_ms`.
    pub fn wait(&self, timeout_ms: u32) -> Result<bool, WinError> {
        signaled(self.handle.0, timeout_ms)
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.0
    }

    /// Waits until the process ends and gives its exit code, all 32 bits, such as 0xC000013A for an end by Ctrl+C.
    pub fn wait_exit_code(&self) -> Result<u32, WinError> {
        signaled(self.handle.0, INFINITE)?;
        let mut code = 0u32;
        // SAFETY: the handle has at least QUERY_LIMITED_INFORMATION; `code` is a live local.
        unsafe { GetExitCodeProcess(self.handle.0, &raw mut code) }
            .map_err(|e| failed("GetExitCodeProcess", &e))?;
        Ok(code)
    }
}

/// A process exit wait on the thread pool (`RegisterWaitForSingleObject`). The callback only wakes its owner; the
/// wait ends on drop.
///
/// Drop waits until no callback runs, so after it the callback never runs again. Never drop it inside its own
/// callback: that drop would wait for itself. The callback runs on a pool thread behind a system call frame, so a
/// panic in it ends the process.
#[derive(Debug)]
pub struct ExitWait {
    wait: HANDLE,
    on_exit: *mut OnExit,
    // A handle of its own: the pool must not see the waited handle close while the wait is registered (Microsoft,
    // RegisterWaitForSingleObject), whatever the caller does with theirs.
    process: HANDLE,
}

type OnExit = Box<dyn Fn() + Send + Sync>;

// SAFETY: the wait and the process handle are kernel handles any thread may unregister or close, and the callback
// is `Send + Sync`.
unsafe impl Send for ExitWait {}
// SAFETY: there is no method that takes `&self`.
unsafe impl Sync for ExitWait {}

impl ExitWait {
    pub fn register(
        process: &ProcessHandle,
        on_exit: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self, WinError> {
        let process = duplicate(process.raw())?;
        let mut this = Self {
            wait: HANDLE::default(),
            on_exit: Box::into_raw(Box::new(on_exit)),
            process,
        };
        // SAFETY: `fire` reads `on_exit` only while the wait is registered, and drop unregisters before freeing it.
        // Once: a process handle stays signaled, so a repeating wait would call back without end.
        unsafe {
            RegisterWaitForSingleObject(
                &mut this.wait,
                this.process,
                Some(fire),
                Some(this.on_exit.cast_const().cast()),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        }
        .map_err(|e| failed("RegisterWaitForSingleObject", &e))?;
        Ok(this)
    }
}

impl Drop for ExitWait {
    fn drop(&mut self) {
        if !self.wait.is_invalid() {
            // INVALID_HANDLE_VALUE: return only once no callback runs, so `on_exit` may be freed.
            // SAFETY: `wait` came from RegisterWaitForSingleObject and is unregistered once.
            if unsafe { UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE)) }.is_err() {
                // A callback may still come, so leak what it reads rather than free it.
                return;
            }
        }
        // SAFETY: `on_exit` came from Box::into_raw in `register`, and no callback can run now; the duplicate is
        // closed once.
        unsafe {
            drop(Box::from_raw(self.on_exit));
            let _ = CloseHandle(self.process);
        }
    }
}

unsafe extern "system" fn fire(context: *mut c_void, _timed_out: bool) {
    // SAFETY: `context` is the `OnExit` boxed in `register`, alive until drop has unregistered the wait.
    let on_exit = unsafe { &*context.cast_const().cast::<OnExit>() };
    on_exit();
}

/// A started process. `outside_tree`: it was started outside this process's tree, so ending this process's tree
/// does not end it (architecture section 5, "Guard").
#[derive(Debug)]
pub struct Spawned {
    pub handle: ProcessHandle,
    pub outside_tree: bool,
}

/// Starts `exe` with `args` outside this process's tree (the guard), or as its own child when that is not possible.
///
/// `exe` is a full path: it is passed as the application name too, so a space in it never runs another exe. The
/// parent is the shell's Explorer (`GetShellWindow`); the child then also takes Explorer's token (checked: an
/// elevated caller gets a Medium child) and job (Microsoft docs; not tested). No shell window, a failed open of
/// Explorer, or a failed start under it: a normal child, `outside_tree: false`, so the caller logs it. The child gets
/// no console window and inherits no handles.
pub fn spawn_outside_tree(exe: &Path, args: &[OsString]) -> Result<Spawned, WinError> {
    let line = command_line(exe.as_os_str(), args)?;
    if let Some(shell) = shell_process()
        && let Ok(handle) = create(exe, line.clone(), Some(&shell))
    {
        return Ok(Spawned {
            handle,
            outside_tree: true,
        });
    }
    Ok(Spawned {
        handle: create(exe, line, None)?,
        outside_tree: false,
    })
}

/// `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE`: "The process being created will create any child
/// processes outside of the desktop app runtime environment" (Microsoft, UpdateProcThreadAttribute).
const BREAKAWAY_ENABLE_PROCESS_TREE: u32 = 0x1;

/// Starts `exe` with the argument text `args`, exactly as given, on this console with this process's standard
/// handles, and gives its handle, pid and start time, so the caller waits for it and passes on its exit code
/// ([`ProcessHandle::wait_exit_code`]). The `wakeshot run` form.
///
/// In the Store build the new process gets desktop app policy `BREAKAWAY_ENABLE_PROCESS_TREE` (0x1), so every process
/// it starts runs outside the package: no package identity and real `AppData` and `HKCU` writes. `exe` itself, a file
/// of the package, still runs inside. So `wakeshot run` passes its own exe as a helper that starts the command: two
/// hops, the one way that got out in every case tried in a test package, also when the CLI itself was started with
/// policy 0x2 (research "MSIX: children, named objects, LocalState and reset"). In the GitHub build it is a plain
/// start. Change it when a plain child is seen outside in every case on the Store build's floor (build 26100): then a
/// plain start does it in one hop.
///
/// No new console, no new process group (that would turn Ctrl+C off in the child), no hidden window. Only the three
/// standard handles are inherited (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`), so a pipe this process got from its own
/// parent never stays open in the child by accident. The caller turns its own Ctrl+C off only after this returns: a
/// child inherits that state when it is set the NULL way.
pub fn spawn_outside_package(
    flavor: &Flavor,
    exe: &Path,
    args: &OsStr,
) -> Result<ProcessHandle, WinError> {
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut line = raw_command_line(exe.as_os_str(), args)?;
    let std = StdHandles::duplicate()?;
    let policy = flavor.is_store().then_some(BREAKAWAY_ENABLE_PROCESS_TREE);
    let attributes = SpawnAttributes::new(policy, &std.handles)?;
    let mut info = STARTUPINFOEXW::default();
    let mut flags = PROCESS_CREATION_FLAGS(0);
    match &attributes {
        Some(attributes) => {
            info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            info.lpAttributeList = attributes.list;
            flags |= EXTENDED_STARTUPINFO_PRESENT;
        }
        None => info.StartupInfo.cb = size_of::<STARTUPINFOW>() as u32,
    }
    let inherit = !std.handles.is_empty();
    if inherit {
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.StartupInfo.hStdInput = std.input;
        info.StartupInfo.hStdOutput = std.output;
        info.StartupInfo.hStdError = std.error;
    }
    let mut created = PROCESS_INFORMATION::default();
    // SAFETY: every buffer outlives the call, `line` is writable as the call requires, `cb` says which startup struct
    // `info` is, and the attribute list names only handles and a value that live in `std` and `attributes`.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            inherit,
            flags,
            None,
            PCWSTR::null(),
            std::ptr::from_ref(&info).cast::<STARTUPINFOW>(),
            &mut created,
        )
    }
    .map_err(|e| failed("CreateProcessW", &e))?;
    drop(attributes);
    drop(std);
    created_handle(created)
}

/// How [`start_outside_package`] started its process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    /// Explorer started it, so no rule of this process's package applies to it.
    ByExplorer,
    /// This process started it. `explorer`: why Explorer did not, in the Store build; `None` in the GitHub build,
    /// which never asks Explorer.
    Plain {
        pid: u32,
        explorer: Option<WinError>,
    },
}

/// How long [`start_outside_package`] waits for Explorer. A shell that takes longer may still start the process, so
/// the call then fails rather than start it a second time.
pub const EXPLORER_WAIT_MS: u64 = 10_000;

/// Starts `exe` with the argument text `args` and lets it go: no handle, console or exit code comes back. The form
/// for another app's uninstaller, such as the GitHub build's `Update.exe --uninstall`, whose hooks must write the
/// real `HKCU` and `AppData`.
///
/// In the Store build Explorer starts it (`IShellDispatch2::ShellExecute` on the desktop's shell view), so no package
/// rule and no policy of this process decides; a test package saw no package identity and real writes that way
/// (research "MSIX: children, named objects, LocalState and reset"). When Explorer cannot be asked (no shell, a COM
/// error), this process starts it plainly, which also runs an exe outside the package outside it unless this process
/// was started with desktop app policy 0x2. The GitHub build always starts it plainly. Change it when the Explorer call fails in the field; the plain start is the fallback already.
///
/// A missing `exe` is an error before anything starts, so Explorer never shows its own error dialog for it.
pub fn start_outside_package(
    flavor: &Flavor,
    exe: &Path,
    args: &OsStr,
) -> Result<Started, WinError> {
    start_outside_package_shown(flavor, exe, args, SW_SHOWNORMAL)
}

/// [`start_outside_package`] with the window state, so a test can start its process hidden.
fn start_outside_package_shown(
    flavor: &Flavor,
    exe: &Path,
    args: &OsStr,
    show: SHOW_WINDOW_CMD,
) -> Result<Started, WinError> {
    if !exe.is_file() {
        return Err(WinError {
            call: "GetFileAttributesW",
            code: ERROR_FILE_NOT_FOUND.0,
        });
    }
    let explorer = match flavor {
        Flavor::Github => None,
        Flavor::Store { .. } => match start_through_explorer(exe, args, show) {
            Ok(()) => return Ok(Started::ByExplorer),
            Err(e) if e.code == ERROR_TIMEOUT.0 => return Err(e),
            Err(e) => Some(e),
        },
    };
    let pid = start_plain(exe, args)?;
    Ok(Started::Plain { pid, explorer })
}

/// A plain start that is let go: no handle is inherited and no console is made here, so a console exe gets its own
/// window, as Explorer would give it.
fn start_plain(exe: &Path, args: &OsStr) -> Result<u32, WinError> {
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut line = raw_command_line(exe.as_os_str(), args)?;
    let info = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..STARTUPINFOW::default()
    };
    let mut created = PROCESS_INFORMATION::default();
    // SAFETY: every buffer outlives the call and `line` is writable as the call requires.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &info,
            &mut created,
        )
    }
    .map_err(|e| failed("CreateProcessW", &e))?;
    drop(Owned(created.hThread));
    drop(Owned(created.hProcess));
    Ok(created.dwProcessId)
}

/// Explorer's `ShellExecute`, on a thread of its own with COM initialized apartment-threaded, as the shell asks; the
/// caller waits up to [`EXPLORER_WAIT_MS`]. The working folder is left to Explorer, as a start from the Start menu
/// would.
fn start_through_explorer(exe: &Path, args: &OsStr, show: SHOW_WINDOW_CMD) -> Result<(), WinError> {
    let file: Vec<u16> = exe.as_os_str().encode_wide().collect();
    let args: Vec<u16> = args.encode_wide().collect();
    if file.contains(&0) || args.contains(&0) {
        return Err(WinError {
            call: "ShellExecute",
            code: win32_code(E_INVALIDARG),
        });
    }
    let (answer, wait) = mpsc::channel();
    std::thread::Builder::new()
        .name("explorer start".into())
        .spawn(move || {
            let _ = answer.send(explorer_shell_execute(&file, &args, show.0));
        })
        .map_err(|_| WinError {
            call: "CreateThread",
            code: win32_code(E_INVALIDARG),
        })?;
    match wait.recv_timeout(Duration::from_millis(EXPLORER_WAIT_MS)) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(WinError {
            call: "ShellExecute",
            code: ERROR_TIMEOUT.0,
        }),
        Err(RecvTimeoutError::Disconnected) => Err(WinError {
            call: "ShellExecute",
            code: win32_code(E_INVALIDARG),
        }),
    }
}

/// The steps that worked in a test package: the desktop's shell window, its top-level browser, the active view's
/// background object, its `Application`, then `ShellExecute`. Every interface is released before `CoUninitialize`.
fn explorer_shell_execute(file: &[u16], args: &[u16], show: i32) -> Result<(), WinError> {
    // SAFETY: plain call on this new thread; paired with `CoUninitialize` below when it succeeds.
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    if init.is_err() {
        return Err(WinError {
            call: "CoInitializeEx",
            code: win32_code(init),
        });
    }
    let result = (|| -> Result<(), WinError> {
        let step = |call: &'static str| move |e: windows::core::Error| failed(call, &e);
        // SAFETY: COM calls on this thread's apartment with live arguments; each result is an owned interface.
        unsafe {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)
                .map_err(step("CoCreateInstance"))?;
            let desktop = VARIANT::from(CSIDL_DESKTOP as i32);
            let root = VARIANT::default();
            let mut window = 0i32;
            let found: IDispatch = windows
                .FindWindowSW(&desktop, &root, SWC_DESKTOP, &mut window, SWFO_NEEDDISPATCH)
                .map_err(step("FindWindowSW"))?;
            let provider: IServiceProvider = found.cast().map_err(step("QueryInterface"))?;
            let browser: IShellBrowser = provider
                .QueryService(&SID_STopLevelBrowser)
                .map_err(step("QueryService"))?;
            let view = browser
                .QueryActiveShellView()
                .map_err(step("QueryActiveShellView"))?;
            let background: IDispatch = view
                .GetItemObject(SVGIO_BACKGROUND)
                .map_err(step("GetItemObject"))?;
            let folder: IShellFolderViewDual = background.cast().map_err(step("QueryInterface"))?;
            let shell: IShellDispatch2 = folder
                .Application()
                .and_then(|app| app.cast())
                .map_err(step("Application"))?;
            shell
                .ShellExecute(
                    &BSTR::from_wide(file),
                    &VARIANT::from(BSTR::from_wide(args)),
                    &VARIANT::from(BSTR::new()),
                    &VARIANT::from(BSTR::new()),
                    &VARIANT::from(show),
                )
                .map_err(step("ShellExecute"))
        }
    })();
    // SAFETY: pairs the successful `CoInitializeEx` above, on the same thread, after every interface is released.
    unsafe { CoUninitialize() };
    result
}

/// Inheritable copies of this process's standard handles, for one child. A missing one (a process with no console)
/// stays null and is not inherited. The copies are closed on drop.
struct StdHandles {
    input: HANDLE,
    output: HANDLE,
    error: HANDLE,
    /// The copies that exist, for the handle list.
    handles: Vec<HANDLE>,
}

impl StdHandles {
    fn duplicate() -> Result<Self, WinError> {
        let mut this = Self {
            input: HANDLE::default(),
            output: HANDLE::default(),
            error: HANDLE::default(),
            handles: Vec::new(),
        };
        // Each copied apart, so the list never names one handle twice, which CreateProcessW refuses.
        this.input = this.copy(STD_INPUT_HANDLE)?;
        this.output = this.copy(STD_OUTPUT_HANDLE)?;
        this.error = this.copy(STD_ERROR_HANDLE)?;
        Ok(this)
    }

    fn copy(&mut self, which: STD_HANDLE) -> Result<HANDLE, WinError> {
        // SAFETY: plain call; the handle is borrowed, never closed here.
        let Ok(handle) = (unsafe { GetStdHandle(which) }) else {
            return Ok(HANDLE::default());
        };
        if handle.is_invalid() {
            return Ok(HANDLE::default());
        }
        let mut copy = HANDLE::default();
        // SAFETY: both process arguments are this process's pseudo handle; `copy` is owned by `self` from here on.
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle,
                GetCurrentProcess(),
                &mut copy,
                0,
                true,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(|e| failed("DuplicateHandle", &e))?;
        self.handles.push(copy);
        Ok(copy)
    }
}

impl Drop for StdHandles {
    fn drop(&mut self) {
        for &handle in &self.handles {
            // SAFETY: a copy made in `copy` for this value, closed once.
            let _ = unsafe { CloseHandle(handle) };
        }
    }
}

/// The attribute list of [`spawn_outside_package`]: the desktop app policy and the handles to inherit, each only when
/// there is one. The list, the policy value and the handle array must outlive CreateProcessW (Microsoft,
/// UpdateProcThreadAttribute), so all live here; the boxes keep their heap places when the value moves.
struct SpawnAttributes {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _buffer: Vec<u64>,
    _policy: Box<u32>,
    _handles: Box<[HANDLE]>,
}

impl SpawnAttributes {
    /// `None`: neither, so the start needs no list.
    fn new(policy: Option<u32>, handles: &[HANDLE]) -> Result<Option<Self>, WinError> {
        const INIT: &str = "InitializeProcThreadAttributeList";
        let count = u32::from(policy.is_some()) + u32::from(!handles.is_empty());
        if count == 0 {
            return Ok(None);
        }
        let mut size = 0usize;
        // SAFETY: a size query; it fails by design and only sets `size`.
        let query = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut size) };
        if size == 0 {
            return Err(query.err().map_or(
                WinError {
                    call: INIT,
                    code: 0,
                },
                |e| failed(INIT, &e),
            ));
        }
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
        // SAFETY: `buffer` holds at least `size` bytes.
        unsafe { InitializeProcThreadAttributeList(Some(list), count, None, &mut size) }
            .map_err(|e| failed(INIT, &e))?;
        // From here on drop deletes the list.
        let this = Self {
            list,
            _buffer: buffer,
            _policy: Box::new(policy.unwrap_or(0)),
            _handles: handles.into(),
        };
        if policy.is_some() {
            // SAFETY: the value points at the boxed DWORD, which lives as long as the list.
            unsafe {
                UpdateProcThreadAttribute(
                    this.list,
                    0,
                    PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY as usize,
                    Some(std::ptr::from_ref::<u32>(&*this._policy).cast()),
                    size_of::<u32>(),
                    None,
                    None,
                )
            }
            .map_err(|e| failed("UpdateProcThreadAttribute", &e))?;
        }
        if !this._handles.is_empty() {
            // SAFETY: the value points at the boxed handle array, which lives as long as the list.
            unsafe {
                UpdateProcThreadAttribute(
                    this.list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(this._handles.as_ptr().cast()),
                    size_of_val::<[HANDLE]>(&this._handles),
                    None,
                    None,
                )
            }
            .map_err(|e| failed("UpdateProcThreadAttribute", &e))?;
        }
        Ok(Some(this))
    }
}

impl Drop for SpawnAttributes {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` and deleted once; the buffer is freed after this, with the fields.
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

/// Exactly these rights: an elevated process denies a Medium caller every read right beyond them, and one extra right
/// fails the whole open (research, "Reading elevated Claude Code sessions").
const RIGHTS: PROCESS_ACCESS_RIGHTS =
    PROCESS_ACCESS_RIGHTS(PROCESS_SYNCHRONIZE.0 | PROCESS_QUERY_LIMITED_INFORMATION.0);

/// Closes the handle on drop.
#[derive(Debug)]
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened for this value and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// What one open with `RIGHTS` found.
#[derive(Debug)]
enum Opened {
    Running(Owned, FileTime),
    /// Open, but already ended: an ended process stays open while anyone holds a handle to it.
    Ended,
}

/// An error from the open or from a call on its handle.
fn open_pid(pid: u32) -> Result<Opened, WinError> {
    // SAFETY: plain call; the handle is owned from here on.
    let handle =
        Owned(unsafe { OpenProcess(RIGHTS, false, pid) }.map_err(|e| failed("OpenProcess", &e))?);
    let start = creation_time(handle.0)?;
    if signaled(handle.0, 0)? {
        return Ok(Opened::Ended);
    }
    Ok(Opened::Running(handle, start))
}

/// The list path of `liveness`.
fn listed(process: ProcessRef) -> Alive {
    let Ok(list) = system_list() else {
        return Alive::Unknown;
    };
    let found = list
        .iter()
        .any(|e| e.pid == process.pid && e.start == process.start);
    if found { Alive::Yes } else { Alive::Gone }
}

fn creation_time(process: HANDLE) -> Result<FileTime, WinError> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: `process` has at least QUERY_LIMITED_INFORMATION; the out values are local.
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }
        .map_err(|e| failed("GetProcessTimes", &e))?;
    Ok(FileTime(
        (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
    ))
}

fn signaled(process: HANDLE, timeout_ms: u32) -> Result<bool, WinError> {
    // SAFETY: `process` has SYNCHRONIZE.
    let waited = unsafe { WaitForSingleObject(process, timeout_ms) };
    if waited == WAIT_OBJECT_0 {
        Ok(true)
    } else if waited == WAIT_TIMEOUT {
        Ok(false)
    } else {
        Err(failed(
            "WaitForSingleObject",
            &windows::core::Error::from_thread(),
        ))
    }
}

fn duplicate(handle: HANDLE) -> Result<HANDLE, WinError> {
    let mut copy = HANDLE::default();
    // SAFETY: both process arguments are this process's pseudo handle; the caller owns `copy`.
    unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle,
            GetCurrentProcess(),
            &mut copy,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
    }
    .map_err(|e| failed("DuplicateHandle", &e))?;
    Ok(copy)
}

fn failed(call: &'static str, e: &windows::core::Error) -> WinError {
    WinError {
        call,
        code: win32_code(e.code()),
    }
}

/// The Win32 code when the HRESULT wraps one (0x8007xxxx), as `store`, `recovery` and `package` report codes, so a log
/// line says 2 for a missing file, not 2147942402; any other HRESULT whole.
fn win32_code(code: windows::core::HRESULT) -> u32 {
    let hresult = code.0 as u32;
    match hresult & 0xFFFF_0000 == 0x8007_0000 {
        true => hresult & 0xFFFF,
        false => hresult,
    }
}

/// One record of the system process list, with the fields this module reads. An open handle does not keep an ended
/// process listed, but under load the list can lag its exit by tens of milliseconds (`docs/research.md`, "Process
/// opens, the system process list and exit waits"), so a listed pid runs, or ended a moment ago.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Listed {
    pid: u32,
    parent: u32,
    start: FileTime,
    image: String,
}

/// How often the list call may say "too small" before the answer is an error.
const LIST_TRIES: usize = 8;

/// Every process, from `NtQuerySystemInformation(SystemProcessInformation)`: it needs no process handle or right.
/// The error code is the call's NTSTATUS.
fn system_list() -> Result<Vec<Listed>, WinError> {
    const CALL: &str = "NtQuerySystemInformation";
    // Room for a few hundred processes; the call says when it needs more.
    let mut size = 1usize << 20;
    for _ in 0..LIST_TRIES {
        // u64 items keep every record's 8 byte fields aligned.
        let mut buf = vec![0u64; size.div_ceil(8)];
        let bytes = buf.len() * 8;
        let mut needed = 0u32;
        // SAFETY: the buffer holds `bytes` bytes and the call writes at most the length it is given.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                u32::try_from(bytes).unwrap_or(u32::MAX),
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            // The list can grow between two calls.
            size = (needed as usize).max(bytes) + (64 << 10);
            continue;
        }
        if status.is_err() {
            return Err(WinError {
                call: CALL,
                code: status.0 as u32,
            });
        }
        // SAFETY: the same buffer, viewed as bytes.
        let view = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
        return Ok(parse_list(view));
    }
    Err(WinError {
        call: CALL,
        code: STATUS_INFO_LENGTH_MISMATCH.0 as u32,
    })
}

/// winternl.h hides `CreateTime` in `Reserved1`, 24 bytes in (after WorkingSetPrivateSize, HardFaultCount,
/// NumberOfThreadsHighWatermark and CycleTime in the NT layout), and the parent pid in `Reserved2`
/// (`InheritedFromUniqueProcessId`). Tests check both against `GetProcessTimes` and a child's real parent.
const CREATE_TIME_IN_RESERVED1: usize = 24;

/// Reads records by bounds-checked offsets, never by casting pointers into the buffer: a record or a name that does
/// not fit ends the list or gives an empty name.
fn parse_list(bytes: &[u8]) -> Vec<Listed> {
    const RECORD: usize = size_of::<SYSTEM_PROCESS_INFORMATION>();
    let start_at = offset_of!(SYSTEM_PROCESS_INFORMATION, Reserved1) + CREATE_TIME_IN_RESERVED1;
    let name_at = offset_of!(SYSTEM_PROCESS_INFORMATION, ImageName);
    let name_len_at = name_at + offset_of!(UNICODE_STRING, Length);
    let name_ptr_at = name_at + offset_of!(UNICODE_STRING, Buffer);
    let pid_at = offset_of!(SYSTEM_PROCESS_INFORMATION, UniqueProcessId);
    let parent_at = offset_of!(SYSTEM_PROCESS_INFORMATION, Reserved2);
    let base = bytes.as_ptr() as usize;

    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(record) = bytes.get(at..).and_then(|rest| rest.get(..RECORD)) {
        let name_ptr = usize::from_le_bytes(field(record, name_ptr_at));
        let name_len = usize::from(u16::from_le_bytes(field(record, name_len_at)));
        out.push(Listed {
            pid: usize::from_le_bytes(field(record, pid_at)) as u32,
            parent: usize::from_le_bytes(field(record, parent_at)) as u32,
            start: FileTime(u64::from_le_bytes(field(record, start_at))),
            image: image_name(bytes, name_ptr.wrapping_sub(base), name_len),
        });
        let next = u32::from_le_bytes(field(record, 0)) as usize;
        if next == 0 {
            break;
        }
        at += next;
    }
    out
}

fn field<const N: usize>(record: &[u8], at: usize) -> [u8; N] {
    record
        .get(at..at + N)
        .and_then(|b| b.try_into().ok())
        .unwrap_or([0; N])
}

/// The name's text is in the same buffer; `at` is its offset there.
fn image_name(bytes: &[u8], at: usize, len: usize) -> String {
    let Some(raw) = at.checked_add(len).and_then(|end| bytes.get(at..end)) else {
        return String::new();
    };
    let (pairs, _) = raw.as_chunks::<2>();
    let wide: Vec<u16> = pairs.iter().map(|&c| u16::from_le_bytes(c)).collect();
    String::from_utf16_lossy(&wide)
}

/// Explorer, the shell of this desktop, opened to be a parent: `PROCESS_CREATE_PROCESS` is the right the parent
/// attribute needs (Microsoft, UpdateProcThreadAttribute).
fn shell_process() -> Option<Owned> {
    let pid = shell_pid()?;
    // SAFETY: plain call; the handle is owned from here on.
    unsafe { OpenProcess(PROCESS_CREATE_PROCESS, false, pid) }
        .ok()
        .map(Owned)
}

fn shell_pid() -> Option<u32> {
    // SAFETY: plain call; no shell gives a null window.
    let window = unsafe { GetShellWindow() };
    if window.is_invalid() {
        return None;
    }
    let mut pid = 0;
    // SAFETY: `pid` is a local out value; a window that is gone leaves it 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// `line` from `command_line`. The end is [`created_handle`]'s.
fn create(
    exe: &Path,
    mut line: Vec<u16>,
    parent: Option<&Owned>,
) -> Result<ProcessHandle, WinError> {
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let attribute = parent.map(|p| ParentAttribute::new(p.0)).transpose()?;
    let mut info = STARTUPINFOEXW::default();
    let mut flags = CREATE_NO_WINDOW;
    if let Some(attribute) = &attribute {
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        info.lpAttributeList = attribute.list;
        flags |= EXTENDED_STARTUPINFO_PRESENT;
    } else {
        info.StartupInfo.cb = size_of::<STARTUPINFOW>() as u32;
    }
    let mut created = PROCESS_INFORMATION::default();
    // SAFETY: every buffer outlives the call, `line` is writable as the call requires, and `cb` says which startup
    // struct `info` is.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            None,
            PCWSTR::null(),
            std::ptr::from_ref(&info).cast::<STARTUPINFOW>(),
            &mut created,
        )
    }
    .map_err(|e| failed("CreateProcessW", &e))?;
    created_handle(created)
}

/// The handle of a process CreateProcessW just made, with its start time. A process whose start time cannot be read
/// is ended again: the caller could never check it.
fn created_handle(created: PROCESS_INFORMATION) -> Result<ProcessHandle, WinError> {
    let handle = Owned(created.hProcess);
    drop(Owned(created.hThread));
    match creation_time(handle.0) {
        Ok(start) => Ok(ProcessHandle {
            handle,
            process: ProcessRef {
                pid: created.dwProcessId,
                start,
            },
        }),
        Err(e) => {
            // SAFETY: the handle from CreateProcessW has every right.
            unsafe {
                let _ = TerminateProcess(handle.0, 1);
            }
            Err(e)
        }
    }
}

/// A one-entry attribute list that names the parent. The list and the handle value it points to must outlive
/// CreateProcessW (Microsoft, UpdateProcThreadAttribute), so both live here.
struct ParentAttribute {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _buffer: Vec<u64>,
    parent: Box<HANDLE>,
}

impl ParentAttribute {
    fn new(parent: HANDLE) -> Result<Self, WinError> {
        const INIT: &str = "InitializeProcThreadAttributeList";
        let mut size = 0usize;
        // SAFETY: a size query; it fails by design and only sets `size`.
        let query = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
        if size == 0 {
            return Err(query.err().map_or(
                WinError {
                    call: INIT,
                    code: 0,
                },
                |e| failed(INIT, &e),
            ));
        }
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
        // SAFETY: `buffer` holds at least `size` bytes.
        unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut size) }
            .map_err(|e| failed(INIT, &e))?;
        // From here on drop deletes the list.
        let this = Self {
            list,
            _buffer: buffer,
            parent: Box::new(parent),
        };
        // SAFETY: the value points at the boxed handle, which lives as long as the list.
        unsafe {
            UpdateProcThreadAttribute(
                this.list,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                Some(std::ptr::from_ref::<HANDLE>(&*this.parent).cast()),
                size_of::<HANDLE>(),
                None,
                None,
            )
        }
        .map_err(|e| failed("UpdateProcThreadAttribute", &e))?;
        Ok(this)
    }
}

impl Drop for ParentAttribute {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` and deleted once; the buffer is freed after this, with the fields.
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;

/// The command line for CreateProcessW, with its closing NUL: the exe in quotes (a path holds no quote), then `args`
/// as given, after one space, so text the user typed reaches the child unchanged. A NUL inside is refused.
fn raw_command_line(exe: &OsStr, args: &OsStr) -> Result<Vec<u16>, WinError> {
    let mut line = vec![QUOTE];
    line.extend(exe.encode_wide());
    line.push(QUOTE);
    if !args.is_empty() {
        line.push(u16::from(b' '));
        line.extend(args.encode_wide());
    }
    if line.contains(&0) {
        return Err(WinError {
            call: "CreateProcessW",
            code: win32_code(E_INVALIDARG),
        });
    }
    line.push(0);
    Ok(line)
}

/// The command line for CreateProcessW, with its closing NUL: the exe in quotes (a path holds no quote), then each
/// argument quoted so the C runtime splits it back to the same text (Microsoft, "Parsing C command-line
/// arguments"). A NUL inside would cut the line short, so it is refused.
fn command_line(exe: &OsStr, args: &[OsString]) -> Result<Vec<u16>, WinError> {
    let mut line = vec![QUOTE];
    line.extend(exe.encode_wide());
    line.push(QUOTE);
    for arg in args {
        line.push(u16::from(b' '));
        push_arg(&mut line, arg);
    }
    if line.contains(&0) {
        return Err(WinError {
            call: "CreateProcessW",
            code: win32_code(E_INVALIDARG),
        });
    }
    line.push(0);
    Ok(line)
}

fn push_arg(line: &mut Vec<u16>, arg: &OsStr) {
    let wide: Vec<u16> = arg.encode_wide().collect();
    let plain = !wide.is_empty()
        && !wide
            .iter()
            .any(|&c| matches!(c, 0x09..=0x0B | 0x20 | QUOTE));
    if plain {
        line.extend(wide);
        return;
    }
    line.push(QUOTE);
    let mut backslashes = 0;
    for c in wide {
        if c == BACKSLASH {
            backslashes += 1;
        } else {
            if c == QUOTE {
                // Backslashes before a quote escape, so double them and escape the quote.
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = 0;
        }
        line.push(c);
    }
    // The same for the closing quote.
    line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    line.push(QUOTE);
}

/// Liveness answers the test sets, and a record of every check. A process not in `alive` is `Gone`; a pid not in
/// `starts` is `NotRunning`; `list` returns `processes`, or `list_error` when it is set.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub struct FakeLiveness {
    pub alive: Mutex<Vec<(ProcessRef, Alive)>>,
    pub starts: Mutex<Vec<(u32, Lookup)>>,
    pub processes: Mutex<Vec<ProcessEntry>>,
    pub list_error: Mutex<Option<WinError>>,
    pub checked: Mutex<Vec<ProcessRef>>,
}

#[cfg(any(test, feature = "test-support"))]
fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(any(test, feature = "test-support"))]
impl Liveness for FakeLiveness {
    fn check(&self, process: ProcessRef) -> Alive {
        locked(&self.checked).push(process);
        locked(&self.alive)
            .iter()
            .find(|(p, _)| *p == process)
            .map_or(Alive::Gone, |&(_, a)| a)
    }

    fn start_of_pid(&self, pid: u32) -> Lookup {
        locked(&self.starts)
            .iter()
            .find(|(p, _)| *p == pid)
            .map_or(Lookup::NotRunning, |&(_, l)| l)
    }

    fn list(&self) -> Result<Vec<ProcessEntry>, WinError> {
        match *locked(&self.list_error) {
            Some(e) => Err(e),
            None => Ok(locked(&self.processes).clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{E_ACCESSDENIED, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, ImpersonateLoggedOnUser,
        PSECURITY_DESCRIPTOR, RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_DUPLICATE,
        TOKEN_IMPERSONATE, TOKEN_INFORMATION_CLASS, TokenElevationType,
    };
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::Win32::System::Threading::GetExitCodeProcess;
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    use windows::core::w;

    use super::*;

    const SLEEP_ARG: &str = "wakeshot-test-sleep-ms=";
    /// A child that outlives its test (a crashed run) ends on its own after this.
    const SLEEP_MAX_MS: u64 = 120_000;

    /// The child role. Started as `<this exe> process::tests::sleep_role --exact --ignored wakeshot-test-sleep-ms=<ms>`
    /// it sleeps; started any other way it ends at once. The last argument is a test filter that matches nothing, so
    /// the harness takes it.
    #[test]
    #[ignore = "a child role for the other tests of this module"]
    fn sleep_role() {
        let ms = std::env::args().find_map(|a| a.strip_prefix(SLEEP_ARG)?.parse::<u64>().ok());
        if let Some(ms) = ms {
            std::thread::sleep(Duration::from_millis(ms.min(SLEEP_MAX_MS)));
        }
    }

    fn role_args(sleep_ms: Option<u64>) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "process::tests::sleep_role",
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--quiet",
        ]
        .map(OsString::from)
        .into();
        if let Some(ms) = sleep_ms {
            args.push(format!("{SLEEP_ARG}{ms}").into());
        }
        args
    }

    fn this_exe() -> std::path::PathBuf {
        std::env::current_exe().expect("test exe path")
    }

    /// A child from `std::process::Command`, ended and reaped on drop, so a failed assert leaves no process.
    struct Kid(Child);

    impl Kid {
        fn start(sleep_ms: Option<u64>) -> Self {
            let child = Command::new(this_exe())
                .args(role_args(sleep_ms))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start child");
            println!("child pid {}", child.id());
            Self(child)
        }

        fn process(&self) -> ProcessRef {
            ProcessRef {
                pid: self.0.id(),
                start: start_of(&self.0).expect("child start"),
            }
        }

        /// Ends it and keeps its handle open.
        fn end(&mut self) {
            let _ = self.0.kill();
            self.0.wait().expect("reap child");
        }

        /// Ends it and closes its handle, so the pid may be reused.
        fn end_and_close(mut self) -> ProcessRef {
            let process = self.process();
            self.end();
            process
        }
    }

    impl Drop for Kid {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A child from CreateProcessW, ended through its handle on drop.
    struct Created(ProcessHandle);

    impl Created {
        fn end_and_close(self) -> ProcessRef {
            self.0.process()
        }
    }

    impl Drop for Created {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateProcessW, so it has PROCESS_TERMINATE.
            unsafe {
                let _ = TerminateProcess(self.0.raw(), 1);
            }
            // No assert: a panic here, during a failed test's unwind, would abort the run.
            let _ = self.0.wait(10_000);
        }
    }

    /// A sleeping child whose security descriptor grants nobody anything, so an open by pid is denied to any caller
    /// without SeDebugPrivilege (`without_privileges`). The handle from CreateProcessW still has every right.
    fn start_locked() -> Created {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a constant string; `sd` is freed below with LocalFree, as the call documents.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:"),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .expect("empty DACL");
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let exe = this_exe();
        let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        let mut line = command_line(exe.as_os_str(), &role_args(Some(SLEEP_MAX_MS))).unwrap();
        let info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut created = PROCESS_INFORMATION::default();
        // SAFETY: every buffer outlives the call.
        let result = unsafe {
            CreateProcessW(
                PCWSTR(app.as_ptr()),
                Some(PWSTR(line.as_mut_ptr())),
                Some(std::ptr::from_ref(&security)),
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &info,
                &mut created,
            )
        };
        // SAFETY: allocated by the conversion above, freed once.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        result.expect("start the locked child");
        drop(Owned(created.hThread));
        let handle = Owned(created.hProcess);
        let start = creation_time(handle.0).expect("locked child start");
        println!("locked child pid {}", created.dwProcessId);
        Created(ProcessHandle {
            handle,
            process: ProcessRef {
                pid: created.dwProcessId,
                start,
            },
        })
    }

    /// Runs `f` with this thread on this process's token minus every privilege but SeChangeNotify, so the opens in
    /// `f` meet the DACL as an ordinary caller's do: a runner may hold SeDebugPrivilege turned on (an elevated shell
    /// does), and that passes any DACL.
    fn without_privileges<T>(f: impl FnOnce() -> T) -> T {
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                // SAFETY: plain call; it ends this thread's impersonation.
                let _ = unsafe { RevertToSelf() };
            }
        }
        let mut token = HANDLE::default();
        // SAFETY: the pseudo handle needs no close; the token is closed by `Owned`.
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_IMPERSONATE,
                &mut token,
            )
        }
        .expect("own token");
        let token = Owned(token);
        let mut bare = HANDLE::default();
        // SAFETY: `token` has TOKEN_DUPLICATE; the new token is closed by `Owned`.
        unsafe {
            CreateRestrictedToken(token.0, DISABLE_MAX_PRIVILEGE, None, None, None, &mut bare)
        }
        .expect("token without privileges");
        let bare = Owned(bare);
        // SAFETY: a token of this same user; `Revert` ends the impersonation even if `f` panics.
        unsafe { ImpersonateLoggedOnUser(bare.0) }.expect("impersonate");
        let _revert = Revert;
        f()
    }

    /// The exit wait can return while the system list still has the ended process, its record counting one thread.
    /// Seen here once in about 16,000 ends under full CPU load, for 62 ms; CI runs every test at once on few cores.
    /// The bound is far above that, so only a process that really stays listed fails.
    const LIST_LAG_MAX: Duration = Duration::from_secs(5);

    /// The first answer of `check` that is not `Yes`, or `Yes` once `LIST_LAG_MAX` has passed.
    fn until_not_yes(check: impl Fn() -> Alive) -> Alive {
        let deadline = Instant::now() + LIST_LAG_MAX;
        loop {
            let alive = check();
            if alive != Alive::Yes || Instant::now() >= deadline {
                return alive;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn token_info(process: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Vec<u64> {
        let mut token = HANDLE::default();
        // SAFETY: `process` is a live handle; the token is closed by `Owned`.
        unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.expect("open token");
        let token = Owned(token);
        let mut len = 0u32;
        // SAFETY: a size query; it fails by design and only sets `len`.
        let _ = unsafe { GetTokenInformation(token.0, class, None, 0, &mut len) };
        // u64 items: the answer holds pointers into itself.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: the buffer holds at least `len` bytes.
        unsafe {
            GetTokenInformation(token.0, class, Some(buf.as_mut_ptr().cast()), len, &mut len)
        }
        .expect("token information");
        buf
    }

    /// The token's integrity level and elevation type, as text for the record.
    fn token_level(process: HANDLE) -> String {
        let label = token_info(process, TokenIntegrityLevel);
        // SAFETY: the buffer holds a TOKEN_MANDATORY_LABEL whose SID points into the same buffer.
        let rid = unsafe {
            let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            *GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1)
        };
        let level = match rid {
            0x1000 => "Low",
            0x2000 => "Medium",
            0x2100 => "Medium Plus",
            0x3000 => "High",
            0x4000 => "System",
            _ => "other",
        };
        let elevation = match token_info(process, TokenElevationType)[0] as u32 {
            1 => "Default",
            2 => "Full",
            3 => "Limited",
            _ => "other",
        };
        format!("{level} (S-1-16-{rid}), elevation type {elevation}")
    }

    fn opened_text(opened: &Result<Opened, WinError>) -> String {
        match opened {
            Ok(Opened::Running(_, start)) => format!("ok, running, start {start}"),
            Ok(Opened::Ended) => "ok, ended".to_string(),
            Err(e) => format!("{} 0x{:08X}", e.call, e.code),
        }
    }

    #[test]
    fn own_process_is_alive() {
        let me = current().unwrap();
        assert_eq!(me.pid, std::process::id());
        assert_eq!(liveness(me), Alive::Yes);
        assert_eq!(SystemLiveness.check(me), Alive::Yes);
    }

    #[test]
    fn killed_child_is_gone() {
        let kid = Kid::start(Some(SLEEP_MAX_MS));
        assert_eq!(liveness(kid.process()), Alive::Yes);
        let child = kid.end_and_close();
        assert_eq!(liveness(child), Alive::Gone);
        assert!(ProcessHandle::open(child).unwrap().is_none());
    }

    #[test]
    fn wrong_start_time_is_gone() {
        let me = current().unwrap();
        let other = ProcessRef {
            start: FileTime(me.start.0 + 1),
            ..me
        };
        assert_eq!(liveness(other), Alive::Gone);
        assert_eq!(listed(other), Alive::Gone);
        assert!(ProcessHandle::open(other).unwrap().is_none());
    }

    #[test]
    fn exited_child_with_open_handle_is_gone() {
        let mut kid = Kid::start(None);
        let child = kid.process();
        kid.0.wait().unwrap();
        // The open works while `kid` holds its handle, so this is the wait, not the list.
        assert!(matches!(open_pid(child.pid), Ok(Opened::Ended)));
        assert_eq!(liveness(child), Alive::Gone);
        assert!(ProcessHandle::open(child).unwrap().is_none());
        assert_eq!(SystemLiveness.start_of_pid(child.pid), Lookup::NotRunning);
    }

    #[test]
    fn process_list_agrees_with_open() {
        let me = current().unwrap();
        assert_eq!(listed(me), liveness(me));
        assert_eq!(listed(me), Alive::Yes);

        let mut kid = Kid::start(Some(SLEEP_MAX_MS));
        let child = kid.process();
        assert_eq!(listed(child), Alive::Yes);
        assert_eq!(liveness(child), Alive::Yes);

        kid.end();
        let held = system_list()
            .unwrap()
            .into_iter()
            .find(|e| e.pid == child.pid);
        println!("ended child, its handle still open, in the list right after the wait: {held:?}");
        // `Listed` relies on this: an open handle does not keep an ended process listed. `kid` keeps its handle open
        // while the list catches up with the exit wait.
        assert_eq!(
            until_not_yes(|| listed(child)),
            Alive::Gone,
            "the ended child still listed {LIST_LAG_MAX:?} after its exit wait returned"
        );
        assert_eq!(liveness(child), Alive::Gone);

        let child = kid.end_and_close();
        assert_eq!(listed(child), Alive::Gone);
        assert_eq!(liveness(child), Alive::Gone);
    }

    #[test]
    fn process_list_has_start_and_parent() {
        let me = current().unwrap();
        let kid = Kid::start(Some(SLEEP_MAX_MS));
        let child = kid.process();
        let list = system_list().unwrap();
        let entry = list
            .iter()
            .find(|e| e.pid == child.pid)
            .expect("child listed");
        assert_eq!(entry.start, child.start);
        assert_eq!(entry.parent, me.pid);
        let own = list.iter().find(|e| e.pid == me.pid).expect("self listed");
        assert_eq!(own.start, me.start);
    }

    #[test]
    fn denied_open_falls_back_to_list() {
        let denied = WinError {
            call: "OpenProcess",
            code: win32_code(E_ACCESSDENIED),
        };
        let locked = start_locked();
        let child = locked.0.process();
        println!(
            "locked child open, runner's token: {}",
            opened_text(&open_pid(child.pid))
        );
        without_privileges(|| {
            let opened = open_pid(child.pid);
            println!("locked child open, no privileges: {}", opened_text(&opened));
            assert!(matches!(opened, Err(e) if e == denied));
            assert_eq!(liveness(child), Alive::Yes);
            assert_eq!(
                SystemLiveness.start_of_pid(child.pid),
                Lookup::Running(child.start)
            );
            assert_eq!(ProcessHandle::open(child).unwrap_err(), denied);
        });
        let child = locked.end_and_close();
        // No open works under this token, so each answer comes from the list, which may trail the exit wait.
        assert_eq!(
            without_privileges(|| until_not_yes(|| liveness(child))),
            Alive::Gone,
            "the ended locked child still listed {LIST_LAG_MAX:?} after its exit wait returned"
        );

        // csrss.exe, a System process: recorded with both tokens; alive either way.
        let csrss: Vec<Listed> = system_list()
            .unwrap()
            .into_iter()
            .filter(|e| e.image.eq_ignore_ascii_case("csrss.exe"))
            .collect();
        assert!(!csrss.is_empty());
        for e in csrss {
            let process = ProcessRef {
                pid: e.pid,
                start: e.start,
            };
            let bare = without_privileges(|| opened_text(&open_pid(e.pid)));
            println!(
                "csrss.exe pid {} open, runner's token: {}; no privileges: {bare}",
                e.pid,
                opened_text(&open_pid(e.pid))
            );
            assert_eq!(liveness(process), Alive::Yes);
            assert_eq!(without_privileges(|| liveness(process)), Alive::Yes);
        }
    }

    #[test]
    fn exit_wait_fires_once() {
        let mut kid = Kid::start(Some(SLEEP_MAX_MS));
        let handle = ProcessHandle::open(kid.process()).unwrap().unwrap();
        let fired = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&fired);
        let (tx, rx) = mpsc::channel();
        let wait = ExitWait::register(
            &handle,
            Box::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                let _ = tx.send(());
            }),
        )
        .unwrap();
        // The wait keeps its own handle, so the caller's may close first.
        drop(handle);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(fired.load(Ordering::SeqCst), 0);

        kid.end();
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the exit wait fired");
        std::thread::sleep(Duration::from_millis(300));
        drop(wait);
        assert_eq!(fired.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn exit_wait_dropped_never_fires() {
        let mut kid = Kid::start(Some(SLEEP_MAX_MS));
        let handle = ProcessHandle::open(kid.process()).unwrap().unwrap();
        let fired = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&fired);
        let wait = ExitWait::register(
            &handle,
            Box::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
        drop(wait);
        kid.end();
        assert!(handle.wait(10_000).unwrap());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(fired.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn exit_wait_drop_waits_for_a_running_callback() {
        let mut kid = Kid::start(Some(SLEEP_MAX_MS));
        let handle = ProcessHandle::open(kid.process()).unwrap().unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let (tx, rx) = mpsc::channel();
        let wait = ExitWait::register(
            &handle,
            Box::new(move || {
                let _ = tx.send(());
                std::thread::sleep(Duration::from_millis(300));
                finished.store(true, Ordering::SeqCst);
            }),
        )
        .unwrap();
        kid.end();
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the callback started");
        drop(wait);
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn process_handle_waits_for_its_process() {
        let me = current().unwrap();
        let own = ProcessHandle::open(me).unwrap().unwrap();
        assert_eq!(own.process(), me);
        assert!(!own.raw().is_invalid());
        assert!(!own.wait(0).unwrap());

        let mut kid = Kid::start(Some(SLEEP_MAX_MS));
        let child = kid.process();
        let handle = ProcessHandle::open(child).unwrap().unwrap();
        assert!(!handle.wait(50).unwrap());
        kid.end();
        assert!(handle.wait(10_000).unwrap());
    }

    #[test]
    fn start_of_pid_self() {
        assert_eq!(
            SystemLiveness.start_of_pid(std::process::id()),
            Lookup::Running(current().unwrap().start)
        );
    }

    #[test]
    fn start_of_pid_ended_child() {
        let child = Kid::start(Some(SLEEP_MAX_MS)).end_and_close();
        match SystemLiveness.start_of_pid(child.pid) {
            Lookup::NotRunning => {}
            // The pid was taken again at once: still not the child.
            Lookup::Running(start) => assert_ne!(start, child.start),
            Lookup::Unknown => panic!("the lookup failed"),
        }
    }

    #[test]
    fn list_has_self_with_image() {
        let me = current().unwrap();
        let exe = this_exe();
        let image = exe.file_name().unwrap().to_string_lossy().into_owned();
        let list = SystemLiveness.list().unwrap();
        let own = list.iter().find(|e| e.pid == me.pid).expect("self listed");
        assert_eq!((own.start, own.image.as_str()), (me.start, image.as_str()));
    }

    #[test]
    fn the_public_list_names_a_childs_parent() {
        let me = current().unwrap();
        let kid = Kid::start(Some(SLEEP_MAX_MS));
        let child = kid.process();
        let image = this_exe()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let list = SystemLiveness.list().unwrap();
        assert!(
            list.contains(&ProcessEntry {
                pid: child.pid,
                parent: me.pid,
                start: child.start,
                image,
            }),
            "{:?}",
            list.iter().find(|e| e.pid == child.pid)
        );
    }

    #[test]
    fn image_path_names_the_exe_of_that_very_process() {
        let me = current().unwrap();
        let exe = this_exe();
        let same = |path: Option<PathBuf>| {
            path.is_some_and(|p| {
                p.to_string_lossy()
                    .eq_ignore_ascii_case(&exe.to_string_lossy())
            })
        };
        assert!(same(image_path(me).unwrap()));

        let kid = Kid::start(Some(SLEEP_MAX_MS));
        let child = kid.process();
        assert!(same(image_path(child).unwrap()));
        let reused = ProcessRef {
            start: FileTime(child.start.0 + 1),
            ..child
        };
        assert_eq!(
            image_path(reused),
            Ok(None),
            "another start is another process"
        );
        let child = kid.end_and_close();
        assert_eq!(image_path(child), Ok(None));
    }

    /// A child whose command line ends in `raw`, as typed: no quoting added, as a here-string in a PowerShell command
    /// line would stand. The test harness takes it as one more filter.
    fn kid_with(raw: &str) -> Kid {
        use std::os::windows::process::CommandExt;
        let child = Command::new(this_exe())
            .args(role_args(Some(SLEEP_MAX_MS)))
            .raw_arg(raw)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start child");
        println!("child pid {}", child.id());
        Kid(child)
    }

    #[test]
    fn command_line_contains_searches_that_very_process() {
        // A payload in a here-string, as the hook looks for its key, with non-ASCII text in the same line.
        let kid = kid_with(r#"@'{"conversation_id":"x","prompt":"բարև ёж"}'@"#);
        let child = kid.process();
        assert_eq!(
            command_line_contains(child, r#""conversation_id""#),
            Ok(true)
        );
        assert_eq!(command_line_contains(child, "բարև ёж"), Ok(true));
        assert_eq!(command_line_contains(child, SLEEP_ARG), Ok(true));
        assert_eq!(
            command_line_contains(child, r#""conversationId""#),
            Ok(false)
        );
        assert_eq!(command_line_contains(child, "CONVERSATION_ID"), Ok(false));
        let reused = ProcessRef {
            start: FileTime(child.start.0 + 1),
            ..child
        };
        assert_eq!(command_line_contains(reused, "conversation_id"), Ok(false));
        let child = kid.end_and_close();
        assert_eq!(command_line_contains(child, "conversation_id"), Ok(false));

        // This test's own line holds the test filter it was started with, if any; it never holds the needle above.
        let me = current().unwrap();
        assert_eq!(command_line_contains(me, "բարև ёж"), Ok(false));
    }

    #[test]
    fn the_command_line_reads_with_query_limited_rights_alone() {
        let kid = kid_with("wakeshot-test-needle");
        // SAFETY: plain call; the handle is owned from here on.
        let limited = Owned(
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, kid.0.id()) }
                .expect("open with QUERY_LIMITED"),
        );
        let found = read_command_line(limited.0, |line| {
            String::from_utf16_lossy(line).ends_with(" wakeshot-test-needle")
        });
        assert_eq!(found, Ok(true));
    }

    #[test]
    fn current_above_medium_reads_this_processs_integrity() {
        // SAFETY: the pseudo handle needs no close.
        let level = token_level(unsafe { GetCurrentProcess() });
        println!("runner token: {level}");
        let above = !(level.starts_with("Low") || level.starts_with("Medium ("));
        assert_eq!(current_above_medium(), Ok(above), "{level}");
    }

    const DLL_ARG: &str = "wakeshot-test-dll=";
    const PLANTED_DLL: &str = "wakeshot-planted-test.dll";
    const LOADED: i32 = 10;
    const NOT_LOADED: i32 = 11;

    /// The child role of the test below: with `wakeshot-test-dll=harden` it hardens the search first, then it loads
    /// the planted DLL by name and exits with whether that worked. Any other start ends at once.
    #[test]
    #[ignore = "a child role for the other tests of this module"]
    fn dll_role() {
        let Some(harden) =
            std::env::args().find_map(|a| a.strip_prefix(DLL_ARG).map(|v| v == "harden"))
        else {
            return;
        };
        if harden {
            harden_dll_search().expect("harden");
        }
        let name: Vec<u16> = PLANTED_DLL.encode_utf16().chain([0]).collect();
        // SAFETY: `name` is NUL-terminated; the module stays loaded until the process exits.
        let loaded = unsafe { LoadLibraryW(PCWSTR(name.as_ptr())) };
        std::process::exit(if loaded.is_ok() { LOADED } else { NOT_LOADED });
    }

    #[test]
    fn harden_dll_search_keeps_a_dll_in_the_working_folder_out() {
        let dir = std::env::temp_dir().join(format!("wakeshot-dll-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Any small System32 DLL under a name no system folder has.
        std::fs::copy(r"C:\Windows\System32\version.dll", dir.join(PLANTED_DLL)).unwrap();
        let run = |mode: &str| {
            let status = Command::new(this_exe())
                .args([
                    "process::tests::dll_role",
                    "--exact",
                    "--ignored",
                    "--test-threads=1",
                    "--quiet",
                ])
                .arg(format!("{DLL_ARG}{mode}"))
                .current_dir(&dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("run the child");
            status.code()
        };
        let plain = run("plain");
        let hardened = run("harden");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            plain,
            Some(LOADED),
            "without it the working folder is searched"
        );
        assert_eq!(hardened, Some(NOT_LOADED));
    }

    #[test]
    fn current_session_is_inherited_by_a_child() {
        let session = current_session().unwrap();
        let kid = Kid::start(Some(SLEEP_MAX_MS));
        let mut child_session = u32::MAX;
        // SAFETY: plain call with a local out value.
        unsafe { ProcessIdToSessionId(kid.0.id(), &mut child_session) }.unwrap();
        assert_eq!(child_session, session);
    }

    #[test]
    fn normal_child_has_this_process_as_parent() {
        let me = current().unwrap();
        let line = command_line(this_exe().as_os_str(), &role_args(Some(SLEEP_MAX_MS))).unwrap();
        let created = Created(create(&this_exe(), line, None).unwrap());
        let child = created.0.process();
        println!("normal child pid {}", child.pid);
        let entry = system_list()
            .unwrap()
            .into_iter()
            .find(|e| e.pid == child.pid)
            .expect("child listed");
        assert_eq!(entry.parent, me.pid);
        assert_eq!(entry.start, child.start);
        assert_eq!(liveness(child), Alive::Yes);
        let child = created.end_and_close();
        assert_eq!(liveness(child), Alive::Gone);
    }

    /// Run with `cargo test --locked -p wakeshot-windows -- --ignored process::`. Needs Explorer as the shell.
    #[test]
    #[ignore = "needs Explorer as the shell"]
    fn real_spawn_outside_tree_has_explorer_as_parent() {
        let explorer = shell_pid().expect("a shell window");
        let me = current().unwrap();
        let spawned = spawn_outside_tree(&this_exe(), &role_args(Some(SLEEP_MAX_MS))).unwrap();
        let outside = spawned.outside_tree;
        let created = Created(spawned.handle);
        let child = created.0.process();
        println!(
            "outside-tree child pid {}, explorer pid {explorer}",
            child.pid
        );
        // SAFETY: the pseudo handle needs no close.
        let runner = token_level(unsafe { GetCurrentProcess() });
        let level = token_level(created.0.raw());
        println!("runner token: {runner}; child token: {level}");
        assert!(outside);
        let entry = system_list()
            .unwrap()
            .into_iter()
            .find(|e| e.pid == child.pid)
            .expect("child listed");
        assert_eq!(entry.parent, explorer);
        assert_ne!(entry.parent, me.pid);
        assert_eq!(entry.start, child.start);
        assert_eq!(liveness(child), Alive::Yes);
        let child = created.end_and_close();
        assert_eq!(liveness(child), Alive::Gone);
        if let Some(path) =
            std::env::args().find_map(|a| a.strip_prefix(REPORT_ARG).map(String::from))
        {
            // The nested run has Explorer's token: the Medium the hook's hand-off relies on.
            let above = current_above_medium().unwrap();
            assert!(!above, "{runner}");
            let report = format!(
                "passed; runner token: {runner}, above Medium {above}; child token: {level}"
            );
            std::fs::write(path, report).expect("write the report");
        }
    }

    /// The nested run of the test above writes its result to this file, so the outer run knows it ran and passed.
    const REPORT_ARG: &str = "wakeshot-test-report=";

    /// The test above, run by a process with Explorer's token (Medium, as the tray normally runs): this test exe,
    /// started under Explorer, runs it, and its exit code is the answer.
    #[test]
    #[ignore = "needs Explorer as the shell"]
    fn real_spawn_outside_tree_works_with_explorers_token() {
        let report =
            std::env::temp_dir().join(format!("wakeshot-process-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&report);
        let mut args: Vec<OsString> = [
            "process::tests::real_spawn_outside_tree_has_explorer_as_parent",
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--quiet",
        ]
        .map(OsString::from)
        .into();
        let mut report_arg = OsString::from(REPORT_ARG);
        report_arg.push(&report);
        args.push(report_arg);
        let spawned = spawn_outside_tree(&this_exe(), &args).unwrap();
        assert!(spawned.outside_tree);
        let nested = Created(spawned.handle);
        println!(
            "nested runner pid {}, token: {}",
            nested.0.process().pid,
            token_level(nested.0.raw())
        );
        assert!(nested.0.wait(60_000).unwrap(), "the nested run ended");
        let mut code = 0;
        // SAFETY: a live handle with every right, from CreateProcessW.
        unsafe { GetExitCodeProcess(nested.0.raw(), &mut code) }.unwrap();
        // A filter that matched no test would also exit 0, so the report is the proof.
        let text = std::fs::read_to_string(&report).expect("the nested run wrote its report");
        let _ = std::fs::remove_file(&report);
        println!("nested run exit code {code}, report: {text}");
        assert_eq!(code, 0, "the nested run passed");
        assert!(text.starts_with("passed"));
    }

    const EXIT_ARG: &str = "wakeshot-test-exit=";
    const SAY_ARG: &str = "wakeshot-test-say=";
    const MARK_ARG: &str = "wakeshot-test-mark=";
    const RELAY_ARG: &str = "wakeshot-test-relay=";
    const OUT_ARG: &str = "wakeshot-test-out=";
    const PID_ARG: &str = "wakeshot-test-pid=";

    /// This test exe's own argument `<prefix><value>`.
    fn role_arg(prefix: &str) -> Option<String> {
        std::env::args().find_map(|a| a.strip_prefix(prefix).map(String::from))
    }

    /// The text that starts this test exe as `role`, a test filter that matches only that ignored test.
    fn role_tail(role: &str) -> String {
        format!("process::tests::{role} --exact --ignored --test-threads=1 --quiet")
    }

    /// The child role of the start tests: prints its `SAY_ARG` text on its standard output, writes its pid to the
    /// `MARK_ARG` file, sleeps `SLEEP_ARG` ms, then exits with its `EXIT_ARG` code. Started any other way it ends at
    /// once.
    #[test]
    #[ignore = "a child role for the other tests of this module"]
    fn exit_role() {
        use std::io::Write;
        if let Some(text) = role_arg(SAY_ARG) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{text}");
            let _ = out.flush();
        }
        if let Some(path) = role_arg(MARK_ARG) {
            let _ = std::fs::write(path, std::process::id().to_string());
        }
        if let Some(ms) = role_arg(SLEEP_ARG).and_then(|ms| ms.parse::<u64>().ok()) {
            std::thread::sleep(Duration::from_millis(ms.min(SLEEP_MAX_MS)));
        }
        if let Some(code) = role_arg(EXIT_ARG).and_then(|c| c.parse::<u32>().ok()) {
            // `exit` takes an i32, and Windows keeps all 32 bits of it.
            std::process::exit(code as i32);
        }
    }

    /// The `wakeshot run` shape, as a role: its standard output becomes the `OUT_ARG` file, it starts `exit_role`
    /// with `spawn_outside_package` in the flavor its `RELAY_ARG` names, writes the pid the handle names to the
    /// `PID_ARG` file, waits, and exits with the child's code.
    #[test]
    #[ignore = "a child role for the other tests of this module"]
    fn relay_role() {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::System::Console::SetStdHandle;

        let Some(flavor) = role_arg(RELAY_ARG) else {
            return;
        };
        let out = std::fs::File::create(role_arg(OUT_ARG).unwrap()).unwrap();
        // SAFETY: the file stays open until this process exits, which is the last thing this role does.
        unsafe { SetStdHandle(STD_OUTPUT_HANDLE, HANDLE(out.as_raw_handle())) }.unwrap();
        let flavor = match flavor.as_str() {
            "store" => Flavor::Store {
                family: crate::package::STORE_FAMILY.to_owned(),
                full_name: "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0".to_owned(),
            },
            _ => Flavor::Github,
        };
        let args = format!(
            "{} {EXIT_ARG}{} {SAY_ARG}{} {MARK_ARG}{}",
            role_tail("exit_role"),
            role_arg(EXIT_ARG).unwrap(),
            role_arg(SAY_ARG).unwrap(),
            role_arg(MARK_ARG).unwrap()
        );
        let child = spawn_outside_package(&flavor, &this_exe(), OsStr::new(&args)).unwrap();
        std::fs::write(role_arg(PID_ARG).unwrap(), child.process().pid.to_string()).unwrap();
        let code = child.wait_exit_code().unwrap();
        std::process::exit(code as i32);
    }

    /// A fresh folder under `%TEMP%`, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("wakeshot-process-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The child's whole exit code reaches the caller, above 255 too, through `wakeshot run`'s two steps; the child
    /// writes to the caller's standard output; the handle names the child. In both flavors: the Store form only adds
    /// the desktop app policy, which an unpackaged process may set too.
    #[test]
    fn spawn_outside_package_passes_the_exit_code_and_stdout() {
        for flavor in ["github", "store"] {
            for code in [0u32, 1, 300, 0xC000_013A] {
                let scratch = Scratch::new("relay");
                let out = scratch.0.join("out.txt");
                let mark = scratch.0.join("mark.txt");
                let pid = scratch.0.join("pid.txt");
                let say = format!("said-by-the-child-{code}");
                let status = Command::new(this_exe())
                    .args(role_tail("relay_role").split(' '))
                    .arg(format!("{RELAY_ARG}{flavor}"))
                    .arg(format!("{EXIT_ARG}{code}"))
                    .arg(format!("{SAY_ARG}{say}"))
                    .arg(format!("{MARK_ARG}{}", mark.display()))
                    .arg(format!("{OUT_ARG}{}", out.display()))
                    .arg(format!("{PID_ARG}{}", pid.display()))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .unwrap();
                let case = format!("{flavor}, exit code {code}");
                assert_eq!(status.code().map(|c| c as u32), Some(code), "{case}");
                let printed = std::fs::read_to_string(&out).unwrap();
                assert!(printed.contains(&say), "{case}: {printed:?}");
                let child = std::fs::read_to_string(&mark).unwrap();
                assert_eq!(std::fs::read_to_string(&pid).unwrap(), child, "{case}");
            }
        }
    }

    /// A failed start says the Win32 code, 2 for a missing file, as the other modules' errors do, never the HRESULT
    /// that wraps it (2147942402).
    #[test]
    fn a_failed_start_gives_the_win32_code() {
        let missing = std::env::temp_dir().join(format!(
            "wakeshot-process-missing-{}.exe",
            std::process::id()
        ));
        for flavor in [Flavor::Github, store_flavor()] {
            assert_eq!(
                spawn_outside_package(&flavor, &missing, OsStr::new("")).map(|h| h.process()),
                Err(WinError {
                    call: "CreateProcessW",
                    code: ERROR_FILE_NOT_FOUND.0
                })
            );
        }
        assert_eq!(
            spawn_outside_tree(&missing, &[]).map(|s| s.outside_tree),
            Err(WinError {
                call: "CreateProcessW",
                code: ERROR_FILE_NOT_FOUND.0
            })
        );
    }

    #[test]
    fn raw_command_line_keeps_the_text_as_typed() {
        let line = |exe: &str, args: &str| {
            raw_command_line(OsStr::new(exe), OsStr::new(args))
                .map(|w| String::from_utf16(&w[..w.len() - 1]).unwrap())
        };
        assert_eq!(
            line(r"C:\a b\wakeshot.exe", r#"run -- git commit -m "a  b""#),
            Ok(r#""C:\a b\wakeshot.exe" run -- git commit -m "a  b""#.to_owned())
        );
        assert_eq!(line(r"C:\x.exe", ""), Ok(r#""C:\x.exe""#.to_owned()));
        assert!(line(r"C:\x.exe", "a\0b").is_err());
    }

    /// The GitHub build starts the uninstaller form plainly, and says Explorer was not asked.
    #[test]
    fn start_outside_package_starts_plainly_in_the_github_build() {
        let scratch = Scratch::new("start");
        let mark = scratch.0.join("mark.txt");
        // The exit code ends the child before its test harness prints a summary into this run's output.
        let args = format!(
            "{} {MARK_ARG}{} {EXIT_ARG}0",
            role_tail("exit_role"),
            mark.display()
        );
        let started =
            start_outside_package(&Flavor::Github, &this_exe(), OsStr::new(&args)).unwrap();
        let Started::Plain { pid, explorer } = started else {
            panic!("{started:?}");
        };
        assert_eq!(explorer, None);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !mark.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        // The file may exist before its text is written.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), pid.to_string());

        let missing = scratch.0.join("missing.exe");
        for flavor in [Flavor::Github, store_flavor()] {
            assert_eq!(
                start_outside_package(&flavor, &missing, OsStr::new("")),
                Err(WinError {
                    call: "GetFileAttributesW",
                    code: ERROR_FILE_NOT_FOUND.0
                })
            );
        }
    }

    fn store_flavor() -> Flavor {
        Flavor::Store {
            family: crate::package::STORE_FAMILY.to_owned(),
            full_name: "Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0".to_owned(),
        }
    }

    /// Run with `cargo test --locked -p wakeshot-windows -- --ignored process::`. Needs Explorer as the shell. The
    /// Store form asks Explorer to start this test exe, hidden; the child's parent is Explorer, not this process.
    #[test]
    #[ignore = "needs Explorer as the shell"]
    fn real_start_outside_package_goes_through_explorer() {
        let explorer = shell_pid().expect("a shell window");
        let scratch = Scratch::new("explorer");
        let mark = scratch.0.join("mark.txt");
        // The exit code ends the child before its test harness prints a summary into this run's output.
        // The child lingers, so its parent can be read while it runs.
        let args = format!(
            "{} {MARK_ARG}{} {SLEEP_ARG}5000 {EXIT_ARG}0",
            role_tail("exit_role"),
            mark.display()
        );
        let started = start_outside_package_shown(
            &store_flavor(),
            &this_exe(),
            OsStr::new(&args),
            windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
        )
        .unwrap();
        assert_eq!(started, Started::ByExplorer);
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut child = None;
        while child.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            child = std::fs::read_to_string(&mark)
                .ok()
                .and_then(|t| t.parse::<u32>().ok());
        }
        let child = child.expect("the child wrote its pid");
        let parent = system_list()
            .unwrap()
            .into_iter()
            .find(|e| e.pid == child)
            .map(|e| e.parent);
        println!("child pid {child}, parent {parent:?}, explorer {explorer}");
        assert_eq!(parent, Some(explorer));
    }

    #[test]
    fn command_line_quotes_as_the_runtime_splits() {
        let args: Vec<OsString> = [
            "--guard",
            "a b",
            "",
            "say \"hi\"",
            r"C:\dir\",
            r"C:\my dir\",
            "tab\there",
            r#"back\\"quote"#,
        ]
        .map(OsString::from)
        .into();
        let exe = OsStr::new(r"C:\Program Files\Wakeshot\wakeshot-tray.exe");
        let line = command_line(exe, &args).unwrap();
        let text = String::from_utf16(&line[..line.len() - 1]).unwrap();
        assert_eq!(
            text,
            r#""C:\Program Files\Wakeshot\wakeshot-tray.exe" --guard "a b" "" "say \"hi\"" C:\dir\ "C:\my dir\\" "tab	here" "back\\\\\"quote""#
        );

        let mut count = 0;
        // SAFETY: `line` ends in NUL; the result is freed with LocalFree, as the call documents.
        let split: Vec<String> = unsafe {
            let argv = CommandLineToArgvW(PCWSTR(line.as_ptr()), &mut count);
            assert!(!argv.is_null());
            let out = (0..count as usize)
                .map(|i| (*argv.add(i)).to_string().unwrap())
                .collect();
            let _ = LocalFree(Some(HLOCAL(argv.cast())));
            out
        };
        let mut expected = vec![exe.to_string_lossy().into_owned()];
        expected.extend(args.iter().map(|a| a.to_string_lossy().into_owned()));
        assert_eq!(split, expected);

        let nul = [OsString::from("a\0b")];
        assert_eq!(
            command_line(exe, &nul).unwrap_err().code,
            win32_code(E_INVALIDARG)
        );
    }

    #[test]
    fn parse_list_stops_at_a_short_record_and_drops_a_name_outside() {
        const RECORD: usize = size_of::<SYSTEM_PROCESS_INFORMATION>();
        let pid_at = offset_of!(SYSTEM_PROCESS_INFORMATION, UniqueProcessId);
        let name_at = offset_of!(SYSTEM_PROCESS_INFORMATION, ImageName);
        let name_ptr_at = name_at + offset_of!(UNICODE_STRING, Buffer);
        let name: Vec<u8> = "a.exe".encode_utf16().flat_map(u16::to_le_bytes).collect();
        // Record one, its name after it, then record two, whose name points outside, then half a record three.
        let second = (RECORD + name.len()).next_multiple_of(8);
        let mut buf = vec![0u8; second + RECORD + RECORD / 2];
        let base = buf.as_ptr() as usize;
        buf[0..4].copy_from_slice(&(second as u32).to_le_bytes());
        buf[pid_at..pid_at + 8].copy_from_slice(&7usize.to_le_bytes());
        buf[name_at..name_at + 2].copy_from_slice(&(name.len() as u16).to_le_bytes());
        buf[name_ptr_at..name_ptr_at + 8].copy_from_slice(&(base + RECORD).to_le_bytes());
        buf[RECORD..RECORD + name.len()].copy_from_slice(&name);
        let two = second;
        buf[two..two + 4].copy_from_slice(&(RECORD as u32).to_le_bytes());
        buf[two + pid_at..two + pid_at + 8].copy_from_slice(&9usize.to_le_bytes());
        buf[two + name_at..two + name_at + 2].copy_from_slice(&64u16.to_le_bytes());
        buf[two + name_ptr_at..two + name_ptr_at + 8].copy_from_slice(&1usize.to_le_bytes());

        let list = parse_list(&buf);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].pid, list[0].image.as_str()), (7, "a.exe"));
        assert_eq!((list[1].pid, list[1].image.as_str()), (9, ""));
    }

    #[test]
    fn fake_liveness_answers_as_scripted() {
        let tray = ProcessRef {
            pid: 9120,
            start: FileTime(5),
        };
        let fake = FakeLiveness::default();
        let live: &dyn Liveness = &fake;
        assert_eq!(live.check(tray), Alive::Gone);
        fake.alive.lock().unwrap().push((tray, Alive::Unknown));
        assert_eq!(live.check(tray), Alive::Unknown);
        assert_eq!(*fake.checked.lock().unwrap(), [tray, tray]);

        assert_eq!(live.start_of_pid(7), Lookup::NotRunning);
        fake.starts
            .lock()
            .unwrap()
            .push((7, Lookup::Running(FileTime(9))));
        assert_eq!(live.start_of_pid(7), Lookup::Running(FileTime(9)));

        assert_eq!(live.list(), Ok(vec![]));
        let error = WinError {
            call: "CreateToolhelp32Snapshot",
            code: 5,
        };
        *fake.list_error.lock().unwrap() = Some(error);
        assert_eq!(live.list(), Err(error));
    }
}
