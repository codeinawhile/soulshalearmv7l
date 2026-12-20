//! What a build run shares with the window: the steps, the tools of the setup, the progress, the
//! log and how it ended. The worker writes it, the window reads it every frame.

use crate::theme::St;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Lines of the log kept for "Details" and "Copy log".
const LOG_LINES: usize = 4000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StepId {
    Source,
    Setup,
    Server,
    Layer,
    Install,
}

pub const STEPS: [(StepId, &str); 5] = [
    (StepId::Source, "Source"),
    (StepId::Setup, "Setup"),
    (StepId::Server, "Server"),
    (StepId::Layer, "Layer"),
    (StepId::Install, "Install"),
];

/// A tool of the setup (Rust, C compiler, Java, ...).
#[derive(Clone, Debug)]
pub struct Tool {
    pub name: String,
    pub detail: String,
    pub st: St,
}

/// What went wrong, in words for the person in front of the window.
#[derive(Clone, Debug)]
pub struct Failure {
    pub title: String,
    pub detail: String,
    pub hints: Vec<String>,
}

impl Failure {
    pub fn new(title: impl Into<String>, detail: impl Into<String>, hints: &[&str]) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            hints: hints.iter().map(|h| (*h).to_owned()).collect(),
        }
    }
}

/// What a successful run put where.
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub seconds: u64,
    pub version: String,
    pub placed: Vec<(String, String)>,
    pub backup: Option<String>,
    pub binary: PathBuf,
    /// What was built: "dev@abc1234 + layer main@def5678".
    pub built: String,
    /// The compile, for later time estimates.
    pub record: Option<crate::estimate::Record>,
}

#[derive(Clone, Debug, Default)]
pub enum Outcome {
    #[default]
    Running,
    Done(Summary),
    Failed(Failure),
    Cancelled,
}

#[derive(Debug)]
pub struct Progress {
    pub steps: Vec<St>,
    pub step_detail: Vec<String>,
    pub current: StepId,
    pub tools: Vec<Tool>,
    /// Something is being installed: the window shows the setup card.
    pub installing: bool,
    pub frac: f32,
    pub status: String,
    /// When the current step is expected to end.
    pub eta: Option<Instant>,
    /// Shown instead of a time when there is no estimate.
    pub eta_note: &'static str,
    pub log: VecDeque<String>,
    pub outcome: Outcome,
    /// The worker waits for "Stop & install" or "Cancel" on the running server.
    pub asking: bool,
    pub answer: Option<bool>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            steps: vec![St::Wait; STEPS.len()],
            step_detail: vec![String::new(); STEPS.len()],
            current: StepId::Source,
            tools: Vec::new(),
            installing: false,
            frac: 0.0,
            status: String::new(),
            eta: None,
            eta_note: "",
            log: VecDeque::new(),
            outcome: Outcome::Running,
            asking: false,
            answer: None,
        }
    }
}

/// The handle the worker reports through.
#[derive(Clone)]
pub struct Reporter {
    shared: Arc<Mutex<Progress>>,
    ctx: eframe::egui::Context,
    cancel: Arc<AtomicBool>,
}

fn index(id: StepId) -> usize {
    STEPS.iter().position(|(s, _)| *s == id).unwrap_or(0)
}

impl Reporter {
    pub fn new(
        shared: Arc<Mutex<Progress>>,
        ctx: eframe::egui::Context,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            shared,
            ctx,
            cancel,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Progress> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with(&self, f: impl FnOnce(&mut Progress)) {
        f(&mut self.lock());
        self.ctx.request_repaint();
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn step(&self, id: StepId, st: St) {
        self.with(|p| {
            p.steps[index(id)] = st;
            if st == St::Run {
                p.current = id;
                p.status.clear();
                p.eta = None;
                p.eta_note = "";
            }
        });
    }

    pub fn step_detail(&self, id: StepId, detail: &str) {
        self.with(|p| p.step_detail[index(id)] = detail.to_owned());
    }

    pub fn status(&self, s: &str) {
        self.with(|p| p.status = s.to_owned());
    }

    pub fn eta(&self, end: Instant) {
        self.with(|p| {
            p.eta = Some(end);
            p.eta_note = "";
        });
    }

    /// No time estimate; `note` (may be empty) says why.
    pub fn eta_note(&self, note: &'static str) {
        self.with(|p| {
            p.eta = None;
            p.eta_note = note;
        });
    }

    /// Overall progress, 0 to 1.
    pub fn frac(&self, f: f32) {
        self.with(|p| p.frac = f.clamp(0.0, 1.0));
    }

    pub fn log(&self, line: &str) {
        self.with(|p| {
            if p.log.len() >= LOG_LINES {
                p.log.pop_front();
            }
            p.log.push_back(line.to_owned());
        });
    }

    pub fn tool(&self, name: &str, detail: &str, st: St) {
        self.with(|p| {
            if st == St::Run
                && ["download", "install", "unpack"]
                    .iter()
                    .any(|w| detail.contains(w))
            {
                p.installing = true;
            }
            match p.tools.iter_mut().find(|t| t.name == name) {
                Some(t) => {
                    t.detail = detail.to_owned();
                    t.st = st;
                }
                None => p.tools.push(Tool {
                    name: name.to_owned(),
                    detail: detail.to_owned(),
                    st,
                }),
            }
        });
    }

    /// Asks whether to stop the running server and waits for the click: true for "Stop &
    /// install", false for "Cancel".
    pub fn ask(&self) -> bool {
        self.with(|p| {
            p.asking = true;
            p.answer = None;
        });
        loop {
            let answer = self.lock().answer;
            if let Some(yes) = answer.filter(|_| !self.cancelled()) {
                self.with(|p| p.asking = false);
                return yes;
            }
            if self.cancelled() {
                self.with(|p| p.asking = false);
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    pub fn finish(&self, outcome: Outcome) {
        self.with(|p| {
            if let Outcome::Failed(_) = outcome {
                let i = index(p.current);
                if p.steps[i] == St::Run {
                    p.steps[i] = St::Fail;
                }
            }
            p.outcome = outcome;
        });
    }
}
