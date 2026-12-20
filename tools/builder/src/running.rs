//! The server still running from the chosen folder. Installing replaces its program and its
//! Bukkit layer, so it is stopped first, after the person agreed, and only the way Ctrl+C in
//! its window stops it: the server's handler for Ctrl+C and SIGTERM stops it exactly like
//! `/stop`, which saves every world and the player data before the process ends. It is never
//! killed: one that does not end in time is left running and nothing is installed.

use crate::proc::{StepError, StepResult};
use crate::progress::{Failure, Reporter};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a stop may take: saving a large world after a long session takes a while.
const STOP_WAIT: Duration = Duration::from_secs(300);

/// Stops the server running from `dir` (after asking) so its files can be replaced; returns
/// at once when none runs.
pub fn make_way(rep: &Reporter, dir: &Path) -> StepResult<()> {
    let exe = canonical(&dir.join(crate::tools::exe("soulshale")));
    let found = find(&exe);
    if found.is_empty() {
        return Ok(());
    }
    rep.log(&format!(
        "running from the server folder: process {found:?}"
    ));
    // Only the server answers Ctrl+C with a save; a world conversion or backup would end
    // half done, so those are waited for by the person.
    if let Some(pid) = found.iter().find(|pid| !is_server(dir, **pid)) {
        return Err(Failure::new(
            "Another Soulshale program is running",
            format!(
                "Process {pid} uses the server program, but it is not the server started in \
                 this folder (a world conversion or backup, for example). Nothing was installed."
            ),
            &[
                "Let it finish or stop it, then click Build again",
                "A server started elsewhere: type stop in its window",
            ],
        )
        .into());
    }
    rep.status("Server is running in this folder");
    if !rep.ask() {
        return Err(StepError::Cancelled);
    }
    rep.status("Stopping server – saving worlds…");
    let asked = std::time::SystemTime::now();
    for &pid in &found {
        rep.log(&format!("stopping process {pid} like Ctrl+C in its window"));
        if let Err(e) = request_stop(pid) {
            return Err(Failure::new(
                "Cannot stop the server",
                format!("It could not be asked to stop ({e}). Nothing was installed."),
                &["Type stop in the server's window, then click Build again"],
            )
            .into());
        }
    }
    let t0 = Instant::now();
    loop {
        if rep.cancelled() {
            return Err(StepError::Cancelled);
        }
        if find(&exe).is_empty() {
            break;
        }
        if t0.elapsed() > STOP_WAIT {
            return Err(Failure::new(
                "The server did not stop",
                format!(
                    "It still runs {} minutes after it was asked to stop; it may still be \
                     saving. Nothing was installed, the old version is still in place.",
                    STOP_WAIT.as_secs() / 60
                ),
                &[
                    "Wait until its window closed, then click Build again",
                    "If it hangs, look at logs/latest.log in the server folder",
                ],
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if let Some(problem) = save_problem(dir, asked) {
        return Err(Failure::new(
            "The server reported unsaved data",
            format!("Its log says: {problem}. Nothing was installed."),
            &[
                "Look at logs/latest.log in the server folder",
                "Start the server to check its worlds, then build again",
            ],
        )
        .into());
    }
    // A clean end removes the marker; one still naming the process ended without its stop.
    if let Some(pid) = marker(dir).filter(|pid| found.contains(pid)) {
        return Err(Failure::new(
            "The server did not end cleanly",
            format!(
                "Process {pid} ended without finishing its stop. Nothing was installed, the \
                 old version is still in place."
            ),
            &[
                "Look at logs/latest.log in the server folder",
                "Start the server to check its worlds, then build again",
            ],
        )
        .into());
    }
    rep.log(&format!(
        "the server stopped in {:.1} s",
        t0.elapsed().as_secs_f32()
    ));
    rep.status("Putting the files into the server folder");
    Ok(())
}

/// A path with its links resolved, as the system reports a program's path.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The line of the stop in `logs/latest.log` (written since `since`) that says something was
/// not saved.
fn save_problem(dir: &Path, since: std::time::SystemTime) -> Option<String> {
    let path = dir.join("logs").join("latest.log");
    if std::fs::metadata(&path).and_then(|m| m.modified()).ok()? < since {
        return None;
    }
    let log = std::fs::read_to_string(path).ok()?;
    let stop = &log[log.rfind("Stopping server")?..];
    stop.lines()
        .find(|l| l.contains("Not saved") || l.contains("unsaved records"))
        .map(|l| l.trim().to_owned())
}

/// The process the server's `logs/.running` marker names: written by the server at its start
/// and removed when it ended on purpose.
fn marker(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join("logs").join(".running"))
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

/// The server of this folder: the process its marker names, or one asleep in sleep mode
/// (Unix), which removed its marker and ends with a save on SIGTERM, too.
fn is_server(dir: &Path, pid: u32) -> bool {
    marker(dir) == Some(pid)
        || processes(true).iter().any(|(p, _, env)| {
            *p == pid
                && env
                    .iter()
                    .any(|v| v.to_string_lossy().starts_with("SOULSHALE_SLEEP="))
        })
}

/// Every process with its program and (with `environ`) its environment.
fn processes(environ: bool) -> Vec<(u32, PathBuf, Vec<std::ffi::OsString>)> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let Ok(mut sys) = System::new() else {
        return Vec::new();
    };
    let mut kind = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
    if environ {
        kind = kind.with_environ(UpdateKind::Always);
    }
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    // Linux lists a process's threads as processes, too.
    sys.processes()
        .iter()
        .filter(|(_, p)| p.thread_kind().is_none())
        .filter_map(|(pid, p)| Some((pid.as_u32(), p.exe()?.to_owned(), p.environ().to_vec())))
        .collect()
}

/// The processes whose program is `exe` (canonical).
fn find(exe: &Path) -> Vec<u32> {
    processes(false)
        .into_iter()
        .filter(|(_, path, _)| {
            // Linux reads a program replaced while it runs as "<path> (deleted)".
            let text = path.to_string_lossy();
            same(
                &canonical(Path::new(text.strip_suffix(" (deleted)").unwrap_or(&text))),
                exe,
            )
        })
        .map(|(pid, ..)| pid)
        .collect()
}

/// Windows paths compare without case.
fn same(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// SIGTERM: the server's handler stops it like `/stop`.
#[cfg(unix)]
fn request_stop(pid: u32) -> Result<(), String> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
    let mut sys = System::new().map_err(|e| e.to_string())?;
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    match sys.process(pid).and_then(|p| p.kill_with(Signal::Term)) {
        Some(true) => Ok(()),
        _ => Err("the stop signal could not be sent".to_owned()),
    }
}

/// The builder ignores the Ctrl+C it sends into the server's console (a handler, not the
/// inherited "ignore Ctrl+C" flag, which programs started later would keep). No safe wrapper
/// for the console's Ctrl+C exists: this and the block below are the builder's only unsafe
/// code.
#[cfg(windows)]
unsafe extern "system" fn ignore(_: u32) -> windows_sys::core::BOOL {
    1
}

/// Ctrl+C into the server's console, as if pressed in its window: the server's handler stops
/// it like `/stop`. Closing the window instead would end it without its save.
#[cfg(windows)]
fn request_stop(pid: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Console::{
        AttachConsole, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };
    // SAFETY: plain console calls with no pointers; the builder has no console of its own to
    // lose, and the handler only returns.
    unsafe {
        SetConsoleCtrlHandler(Some(ignore), 1);
        FreeConsole();
        if AttachConsole(pid) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let sent = GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0;
        let err = std::io::Error::last_os_error();
        FreeConsole();
        if sent { Ok(()) } else { Err(err.to_string()) }
    }
}
