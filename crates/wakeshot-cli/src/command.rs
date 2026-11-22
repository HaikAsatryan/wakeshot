//! What the command line asks for, as `args::parse` gives it.

use std::ffi::OsString;

use wakeshot_core::view::KeepAwake;

/// Flags that come before any command. `dry_run`: use the dry-run data folder, as `wakeshot-tray --dry-run` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Global {
    pub dry_run: bool,
}

/// One command. `Bad` carries the reason, worded for the user. `Diagnostics`: the folder to save the bundle in, the
/// Desktop when `None`.
///
/// `Hook`: `wakeshot hook <agent> <event> [--checked <value>...]`, which an agent's hook runs (`docs/agent-hooks.md`,
/// "The hook command"); not in the help. Its form is frozen: every later version takes it, and any words after `hook`
/// give `Hook`, never `Bad` or `Help`, since an exit 2 would block the agent's prompt. `values`: the words after
/// `--checked`, empty without it. A missing word is empty; any other shape gives empty words. An agent no table knows
/// does nothing.
///
/// `RunHelper`: `wakeshot --run-helper <pid>:<start> <data folder> <journal folder> -- <command>`, which only the Store
/// build's `wakeshot run` writes, to start the command outside the package (`run::helper_main`); not in the help.
/// Unlike `hook` it is no promise to anyone: the outer process and its helper are the same exe, so the form may change
/// in any version. A user who types it gets the unknown option error, because the helper runs only for the process its
/// pid and start time name, and only when that process is its parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Run,
    RunHelper,
    KeepAwake {
        choice: KeepAwake,
        screen: bool,
    },
    Automatic(bool),
    Status,
    Restore,
    Log,
    Diagnostics(Option<OsString>),
    Hook {
        agent: String,
        event: String,
        values: Vec<String>,
    },
    Help,
    Bad(String),
}
