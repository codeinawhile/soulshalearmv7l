//! Running the build tools: their output goes line by line to a callback (and the log), and a
//! cancel stops them.

use crate::progress::{Failure, Reporter};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// A background thread. The server's rule for its threads (clippy.toml: every one through
/// soulshale_platform with a fixed stack) is not for this desktop app.
#[allow(clippy::disallowed_methods)]
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

/// A command that opens no console window on Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// The first line of a program's output, if it runs and succeeds.
pub fn output_line(program: &Path, args: &[&str]) -> Option<String> {
    let out = command(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = if out.stdout.is_empty() {
        out.stderr
    } else {
        out.stdout
    };
    String::from_utf8_lossy(&text)
        .lines()
        .next()
        .map(|l| l.trim().to_owned())
}

/// A program on the PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&exe))
        .find(|p| p.is_file())
}

/// Which stream a line came from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

fn pump(stream: impl Read + Send + 'static, kind: Stream, tx: mpsc::Sender<(Stream, String)>) {
    spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        // Lines end in \n; cargo's progress bar rewrites one line with \r, which is split too.
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buf);
                    for part in text.split('\r') {
                        let line = part.trim_end_matches(['\n', '\r']);
                        if !line.is_empty() && tx.send((kind, line.to_owned())).is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });
}

/// Runs `cmd`, hands every output line to `on_line` and puts stderr lines (and stdout lines
/// `on_line` returns true for) into the log. Fails with `what` when it exits unsuccessfully.
pub fn run(
    rep: &Reporter,
    mut cmd: Command,
    what: &str,
    mut on_line: impl FnMut(Stream, &str) -> bool,
) -> Result<(), RunError> {
    rep.log(&format!("$ {}", describe(&cmd)));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| RunError::Start(e.to_string()))?;
    let (tx, rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        pump(out, Stream::Out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, Stream::Err, tx);
    }
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((kind, line)) => {
                let keep = on_line(kind, &line);
                if kind == Stream::Err || keep {
                    rep.log(&line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if rep.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Cancelled);
        }
    }
    let status = child.wait().map_err(|e| RunError::Start(e.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(RunError::Failed(format!("{what} ended with {status}")))
    }
}

fn describe(cmd: &Command) -> String {
    let mut s = cmd.get_program().to_string_lossy().into_owned();
    for a in cmd.get_args() {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}

#[derive(Debug)]
pub enum RunError {
    Start(String),
    Failed(String),
    Cancelled,
}

/// The error of a step: something the person can act on, or a cancel.
#[derive(Debug)]
pub enum StepError {
    Fail(Failure),
    Cancelled,
}

impl From<Failure> for StepError {
    fn from(f: Failure) -> Self {
        StepError::Fail(f)
    }
}

pub type StepResult<T> = Result<T, StepError>;

/// A tool that could not start or failed, with generic advice.
pub fn tool_failure(err: RunError, title: &str, hints: &[&str]) -> StepError {
    match err {
        RunError::Cancelled => StepError::Cancelled,
        RunError::Start(e) => StepError::Fail(Failure::new(
            title,
            format!("It could not be started: {e}"),
            hints,
        )),
        RunError::Failed(e) => StepError::Fail(Failure::new(title, e, hints)),
    }
}
