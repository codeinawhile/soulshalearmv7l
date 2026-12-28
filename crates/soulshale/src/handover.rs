//! `restart.keep-players`: the stopped server replaces this process with the server program,
//! which takes the players' connections over ([`soulshale_net::handover`]).

use std::ffi::OsString;
use std::path::Path;

use soulshale_net::handover::{self, Package};
use soulshale_protocol::text::{Component, style};

/// Replaces this process with `program`, after moving `<program>.new` over it if that one
/// runs (keeping the previous one as `<program>.old`). Returns only if starting it failed or, with
/// `true`, if a stop signal came meanwhile; the players got a message then.
pub fn exec(package: Package, program: Option<&Path>) -> bool {
    let Some(program) = program else {
        log::error!("Cannot keep the players: the server program's path is unknown");
        return false;
    };
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if !update(program) {
        // The new program cannot read the package: the players join again, the server
        // restarts in this process all the same.
        package.kick(&handover::update_message());
        if stop_signal_came(program) {
            return true;
        }
        log::info!("Starting {} without the players", program.display());
        log::logger().flush();
        let err = exec_plain(program, &args);
        #[cfg(unix)]
        crate::stop_signal::release();
        log::error!("Cannot start {}: {err}", program.display());
        return false;
    }
    if stop_signal_came(program) {
        package.kick(&Component::translatable_args(
            "multiplayer.disconnect.server_shutdown",
            vec![],
        ));
        return true;
    }
    log::info!(
        "Starting {} with {} players",
        program.display(),
        package.players()
    );
    log::logger().flush();
    let err = package.exec(program, &args);
    #[cfg(unix)]
    crate::stop_signal::release();
    log::error!(
        "Cannot start {}: {err}; the players were disconnected",
        program.display()
    );
    false
}

/// The last look for a stop signal before this process becomes `program`; from then on one ends
/// it at once.
#[cfg(unix)]
fn stop_signal_came(program: &Path) -> bool {
    // An updated program may be one that never lets a held signal through.
    let same = std::env::current_exe().is_ok_and(|running| running == program);
    !crate::stop_signal::hold(same)
}

#[cfg(not(unix))]
fn stop_signal_came(_program: &Path) -> bool {
    false
}

#[cfg(unix)]
fn exec_plain(program: &Path, args: &[OsString]) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(program).args(args).exec()
}

#[cfg(not(unix))]
fn exec_plain(_program: &Path, _args: &[OsString]) -> std::io::Error {
    std::io::ErrorKind::Unsupported.into()
}

/// Moves `<program>.new` over `program` if it runs (`version`), with the other builds next to
/// it ([`crate::update::swap`]); otherwise the program stays.
/// `false` when the program to start then cannot take the players over (an older or newer
/// package format).
fn update(program: &Path) -> bool {
    let new = handover::new_program(program);
    if !new.is_file() {
        return true;
    }
    let checked = match handover::check(&new) {
        Ok(checked) => checked,
        Err(e) => {
            log::error!("{e}; restarting the current program");
            return true;
        }
    };
    if let Err(e) = crate::update::swap(program) {
        log::error!("{e}; restarting the current program");
        return true;
    }
    let updated = format!(
        "Updated {}: {}; the previous program is kept as {}",
        program.display(),
        checked.version,
        handover::old_program(program).display()
    );
    log::info!("{}", style::console(style::SUCCESS, updated));
    if !checked.takes_players {
        log::warn!(
            "{} cannot take the players over (another handover format); they join again",
            checked.version
        );
    }
    checked.takes_players
}
