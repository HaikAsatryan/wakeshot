//! The `wakeshot` command (architecture section 4, "CLI"): one file per command.

mod args;
mod automatic;
mod command;
mod diagnostics;
mod hook;
mod keep_awake;
mod open_log;
mod restore;
mod run;
mod status;

use std::process::ExitCode;

use command::Command;

fn main() -> ExitCode {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    let (global, command) = args::parse(&argv);
    match command {
        Command::Run => run::main(&global),
        Command::RunHelper => run::helper_main(),
        Command::KeepAwake { choice, screen } => keep_awake::main(&global, choice, screen),
        Command::Automatic(on) => automatic::main(&global, on),
        Command::Status => status::main(&global),
        Command::Restore => restore::main(&global),
        Command::Log => open_log::main(&global),
        Command::Diagnostics(folder) => diagnostics::main(&global, folder.as_deref()),
        Command::Hook {
            agent,
            event,
            values,
        } => hook::main(&global, &agent, &event, &values),
        Command::Help => args::help(),
        Command::Bad(why) => args::bad(&why),
    }
}
