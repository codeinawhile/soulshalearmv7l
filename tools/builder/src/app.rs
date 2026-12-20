//! The window: the form (version, server folder, layer, build kind, more options), and below it
//! what the run is doing (view.rs). The choices are remembered between starts.

use crate::layer::{self, LayerSource, Pin};
use crate::net;
use crate::progress::{Outcome, Progress, Reporter};
use crate::source::{LAYER_REPO, SERVER_REPO};
use crate::theme::{self, *};
use crate::worker::{self, Job, Profile};
use eframe::egui::{self, Align2, Rect, Stroke, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub const WIDTH: f32 = 460.0;
pub const PAD: f32 = 22.0;
const SETTINGS_KEY: &str = "settings";

/// What is remembered between starts.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub branch: String,
    pub commit: String,
    pub target: String,
    pub layer: bool,
    pub layer_source: LayerSource,
    pub profile: Profile,
    pub keep_backup: bool,
    pub details: bool,
    /// Compile units of the last successful build per profile (for the progress bar).
    pub units: HashMap<String, usize>,
    /// The last successful build, in words.
    pub last: String,
}

impl Default for Settings {
    fn default() -> Self {
        let target = dirs::home_dir()
            .map(|h| h.join("soulshale-server"))
            .unwrap_or_default();
        Self {
            branch: "dev".to_owned(),
            commit: String::new(),
            target: target.display().to_string(),
            layer: false,
            layer_source: LayerSource::Pinned,
            profile: Profile::Release,
            keep_backup: true,
            details: false,
            units: HashMap::new(),
            last: String::new(),
        }
    }
}

/// A value fetched in the background.
pub enum Fetch<T> {
    Loading,
    Ready(T),
    Failed(String),
}

type Shared<T> = Arc<Mutex<T>>;
/// The branches of a repository: (name, commit).
type BranchList = Fetch<Vec<(String, String)>>;

/// A run in progress or finished.
pub struct Run {
    pub progress: Shared<Progress>,
    pub cancel: Arc<AtomicBool>,
    pub job: Job,
}

pub struct App {
    pub s: Settings,
    pub branches: Shared<Option<BranchList>>,
    pub layer_branches: Shared<Option<HashSet<String>>>,
    /// commit → (first line of the message, date)
    pub commits: Shared<HashMap<String, Option<(String, String)>>>,
    /// revision → the layer pin of that version
    pub pins: Shared<HashMap<String, Option<Pin>>>,
    pub popup: bool,
    pub search: String,
    pub more: bool,
    pub run: Option<Run>,
    pub logo: egui::TextureHandle,
    pub notice: String,
    /// The tallest the window may get on this screen.
    pub max_height: f32,
    /// When the commit field last changed; lookups wait until typing pauses.
    commit_edited: f64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, SETTINGS_KEY))
            .unwrap_or_default();
        let logo =
            cc.egui_ctx
                .load_texture("logo", crate::logo_image(96), egui::TextureOptions::LINEAR);
        let app = Self {
            s,
            branches: Arc::new(Mutex::new(None)),
            layer_branches: Arc::new(Mutex::new(None)),
            commits: Arc::default(),
            pins: Arc::default(),
            popup: false,
            search: String::new(),
            more: false,
            run: None,
            logo,
            notice: String::new(),
            max_height: f32::INFINITY,
            commit_edited: f64::NEG_INFINITY,
        };
        app.refresh_branches(&cc.egui_ctx);
        app
    }

    pub fn refresh_branches(&self, ctx: &egui::Context) {
        *self.branches.lock().unwrap_or_else(|e| e.into_inner()) = Some(Fetch::Loading);
        let (list, layers, ctx) = (
            self.branches.clone(),
            self.layer_branches.clone(),
            ctx.clone(),
        );
        crate::proc::spawn(move || {
            let result = match net::branches(SERVER_REPO) {
                Ok(b) => Fetch::Ready(b),
                Err(f) => Fetch::Failed(f.title),
            };
            *list.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            ctx.request_repaint();
            if let Ok(b) = net::branches(LAYER_REPO) {
                *layers.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(b.into_iter().map(|(n, _)| n).collect());
                ctx.request_repaint();
            }
        });
    }

    /// The commit the form points at: the commit field, else the branch's newest commit.
    pub fn revision(&self) -> Option<String> {
        if !self.s.commit.trim().is_empty() {
            return Some(self.s.commit.trim().to_owned());
        }
        self.branch_sha(&self.s.branch)
    }

    /// The revision once typing in the commit field has paused, so lookups do not run per key.
    fn settled_revision(&self, ctx: &egui::Context) -> Option<String> {
        let typing = ctx.input(|i| i.time) - self.commit_edited < 0.6;
        if typing { None } else { self.revision() }
    }

    pub fn branch_sha(&self, branch: &str) -> Option<String> {
        let guard = self.branches.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(Fetch::Ready(list)) => list
                .iter()
                .find(|(b, _)| b == branch)
                .map(|(_, s)| s.clone()),
            _ => None,
        }
    }

    /// The message of a commit (fetched once in the background).
    pub fn commit_title(&self, ctx: &egui::Context, sha: &str) -> Option<(String, String)> {
        let mut map = self.commits.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = map.get(sha) {
            return v.clone();
        }
        map.insert(sha.to_owned(), None);
        let (commits, sha, ctx) = (self.commits.clone(), sha.to_owned(), ctx.clone());
        crate::proc::spawn(move || {
            let title = net::commit_title(SERVER_REPO, &sha);
            commits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(sha, title);
            ctx.request_repaint();
        });
        None
    }

    /// The layer pin of a version (fetched once in the background).
    pub fn pin(&self, ctx: &egui::Context, rev: &str) -> Option<Pin> {
        let mut map = self.pins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = map.get(rev) {
            return v.clone();
        }
        map.insert(rev.to_owned(), None);
        let (pins, rev, ctx) = (self.pins.clone(), rev.to_owned(), ctx.clone());
        crate::proc::spawn(move || {
            let url = format!(
                "https://raw.githubusercontent.com/{SERVER_REPO}/{rev}/{}",
                layer::PIN_FILE
            );
            let pin = net::get_text(&url).ok().and_then(|t| layer::parse_pin(&t));
            pins.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(rev, pin);
            ctx.request_repaint();
        });
        None
    }

    pub fn running(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| matches!(get_outcome(&r.progress), Outcome::Running))
    }

    pub fn start(&mut self, ctx: &egui::Context) {
        self.notice.clear();
        if self.s.target.trim().is_empty() {
            self.notice = "Choose a server folder first.".to_owned();
            return;
        }
        let job = Job {
            branch: self.s.branch.clone(),
            commit: self.s.commit.trim().to_owned(),
            target: self.s.target.trim().into(),
            profile: self.s.profile,
            layer: self.s.layer.then_some(self.s.layer_source),
            keep_backup: self.s.keep_backup,
            units_hint: self
                .s
                .units
                .get(self.s.profile.label())
                .copied()
                .unwrap_or(0),
        };
        let progress: Shared<Progress> = Arc::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let rep = Reporter::new(progress.clone(), ctx.clone(), cancel.clone());
        let thread_job = job.clone();
        crate::proc::spawn(move || worker::run(thread_job, rep));
        self.run = Some(Run {
            progress,
            cancel,
            job,
        });
        self.popup = false;
        self.more = false;
    }

    /// Remembers what a finished run tells for the next one.
    fn note_finished(&mut self) {
        let Some(run) = &self.run else { return };
        if let Outcome::Done(sum) = get_outcome(&run.progress)
            && sum.units > 0
            && self.s.units.get(run.job.profile.label()) != Some(&sum.units)
        {
            self.s
                .units
                .insert(run.job.profile.label().to_owned(), sum.units);
            let rev = if run.job.commit.is_empty() {
                run.job.branch.clone()
            } else {
                run.job.commit.clone()
            };
            self.s.last = format!(
                "Last build: {rev} · {} · {}",
                run.job.profile.label(),
                crate::view::duration(sum.seconds)
            );
        }
    }
}

pub fn get_outcome(p: &Shared<Progress>) -> Outcome {
    p.lock().unwrap_or_else(|e| e.into_inner()).outcome.clone()
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.s);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.note_finished();
        let screen = ui.ctx().content_rect();
        // Leaves room for the title bar and the task bar.
        self.max_height = ui
            .ctx()
            .input(|i| i.viewport().monitor_size)
            .map_or(f32::INFINITY, |m| m.y - 100.0);
        ui.painter().rect_filled(screen, 0.0, PAGE);
        let inner = Rect::from_min_size(pos2(PAD, PAD), vec2(WIDTH - 2.0 * PAD, 10_000.0));
        header(ui, inner, &self.logo);
        let mut y = inner.top() + 58.0;
        y = self.form(ui, inner.left(), y, inner.width());
        let bottom = crate::view::bottom(self, ui, inner.left(), y + 16.0, inner.width());
        let height = (bottom + PAD).round();
        if (screen.height() - height).abs() > 1.0 {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(WIDTH, height)));
        }
        if self.popup {
            crate::view::branch_popup(self, ui);
        }
    }
}

fn header(ui: &Ui, inner: Rect, logo: &egui::TextureHandle) {
    let r = Rect::from_min_size(inner.min, vec2(34.0, 34.0));
    ui.painter().image(
        logo.id(),
        r,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    text(
        ui,
        pos2(inner.left() + 46.0, inner.top() + 1.0),
        Align2::LEFT_TOP,
        "Soulshale Builder",
        fsb(17.0),
        FG,
    );
    text(
        ui,
        pos2(inner.left() + 46.0, inner.top() + 22.0),
        Align2::LEFT_TOP,
        "Build a version into your server folder",
        f(12.5),
        FG3,
    );
}

impl App {
    /// The branch (and commit) to build; a click opens the branch list.
    fn version_field(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        fx: f32,
        fy: f32,
        fw: f32,
        enabled: bool,
    ) {
        let field = Rect::from_min_size(pos2(fx, fy), vec2(fw, 52.0));
        let resp = ui.allocate_rect(
            field,
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        theme::field_frame(ui, field, self.popup, enabled && resp.hovered());
        branch_icon(ui, pos2(fx + 21.0, field.center().y), FG3);
        let branch_line = if self.s.commit.trim().is_empty() {
            self.s.branch.clone()
        } else {
            format!("{} @ {}", self.s.branch, self.s.commit.trim())
        };
        text_fit(
            ui,
            pos2(fx + 40.0, field.center().y - 9.0),
            Align2::LEFT_CENTER,
            &branch_line,
            fm(14.0),
            FG,
            fw - 80.0,
        );
        let sub = match self.revision() {
            Some(rev) => {
                let shown = &rev[..rev.len().min(7)];
                match self
                    .settled_revision(ctx)
                    .and_then(|r| self.commit_title(ctx, &r))
                {
                    Some((msg, _)) => format!("{shown} · {msg}"),
                    None => shown.to_owned(),
                }
            }
            None => self.branch_state_text(),
        };
        text_fit(
            ui,
            pos2(fx + 40.0, field.center().y + 10.0),
            Align2::LEFT_CENTER,
            &sub,
            f(12.0),
            FG3,
            fw - 80.0,
        );
        chevron(
            ui,
            pos2(field.right() - 20.0, field.center().y),
            9.0,
            FG3,
            self.popup,
        );
        if enabled && resp.clicked() {
            self.popup = !self.popup;
            self.search.clear();
        }
    }

    /// The server folder: typed or picked.
    fn folder_field(&mut self, ui: &mut Ui, fx: f32, fy: f32, fw: f32, enabled: bool) {
        let field = Rect::from_min_size(pos2(fx, fy), vec2(fw, 40.0));
        let edit = Rect::from_min_max(
            pos2(fx + 28.0, field.top()),
            pos2(field.right() - 84.0, field.bottom()),
        );
        let id = egui::Id::unique("target");
        theme::field_frame(ui, field, ui.memory(|m| m.has_focus(id)), false);
        folder_icon(ui, pos2(fx + 21.0, field.center().y), FG3);
        theme::text_field(
            ui,
            edit,
            id,
            &mut self.s.target,
            "Folder of the server",
            fm(14.0),
            enabled,
        );
        if theme::link(
            ui,
            pos2(field.right() - 14.0, field.center().y),
            Align2::RIGHT_CENTER,
            "Choose…",
            enabled,
        ) {
            let mut dialog = rfd::FileDialog::new().set_title("Server folder");
            if std::path::Path::new(&self.s.target).is_dir() {
                dialog = dialog.set_directory(&self.s.target);
            }
            if let Some(dir) = dialog.pick_folder() {
                self.s.target = dir.display().to_string();
            }
        }
    }

    /// The form card; returns its bottom.
    fn form(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
        let enabled = !self.running();
        let ctx = ui.ctx().clone();
        let more_h = if self.more { 196.0 } else { 0.0 };
        let card = Rect::from_min_size(pos2(x, y), vec2(w, 298.0 + more_h));
        theme::card(ui, card);
        let fx = card.left() + 16.0;
        let fw = card.width() - 32.0;
        let mut fy = card.top() + 28.0;

        // Version
        text(
            ui,
            pos2(fx, fy),
            Align2::LEFT_BOTTOM,
            "Version",
            fm(12.0),
            FG3,
        );
        fy += 6.0;
        self.version_field(ui, &ctx, fx, fy, fw, enabled);
        fy += 52.0 + 26.0;

        // Server folder
        text(
            ui,
            pos2(fx, fy),
            Align2::LEFT_BOTTOM,
            "Server folder",
            fm(12.0),
            FG3,
        );
        fy += 6.0;
        self.folder_field(ui, fx, fy, fw, enabled);
        fy += 40.0 + 14.0;
        ui.painter().hline(fx..=fx + fw, fy, Stroke::new(1.0, LINE));
        fy += 10.0;

        // Bukkit layer
        let row = Rect::from_min_size(pos2(fx, fy), vec2(fw, 44.0));
        text(
            ui,
            pos2(fx, fy + 13.0),
            Align2::LEFT_CENTER,
            "Bukkit layer",
            fm(14.0),
            FG,
        );
        let layer_text = self.layer_text(&ctx);
        text_fit(
            ui,
            pos2(fx, fy + 32.0),
            Align2::LEFT_CENTER,
            &layer_text,
            f(12.0),
            FG3,
            fw - 60.0,
        );
        if theme::toggle(ui, row, self.s.layer, enabled) {
            self.s.layer = !self.s.layer;
        }
        fy += 52.0;

        // Build kind
        text(
            ui,
            pos2(fx, fy + 15.0),
            Align2::LEFT_CENTER,
            "Build",
            fm(14.0),
            FG,
        );
        let labels: Vec<&str> = Profile::ALL.iter().map(|p| p.label()).collect();
        let sel = Profile::ALL
            .iter()
            .position(|p| *p == self.s.profile)
            .unwrap_or(0);
        let seg = Rect::from_min_size(pos2(fx + fw - 240.0, fy), vec2(240.0, 30.0));
        if let Some(i) = theme::segmented(ui, seg, &labels, sel, enabled) {
            self.s.profile = Profile::ALL[i];
        }
        fy += 44.0;

        // More options
        let head = Rect::from_min_size(pos2(fx, fy - 9.0), vec2(fw, 22.0));
        let resp = ui.allocate_rect(head, egui::Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if self.more {
            chevron(ui, pos2(fx + 5.0, fy + 2.0), 8.0, FG3, true);
        } else {
            chevron_right(ui, pos2(fx + 5.0, fy + 2.0), 8.0, FG3);
        }
        text(
            ui,
            pos2(fx + 16.0, fy + 2.0),
            Align2::LEFT_CENTER,
            "More options",
            fm(13.0),
            FG2,
        );
        if !self.more {
            text_fit(
                ui,
                pos2(fx + fw, fy + 2.0),
                Align2::RIGHT_CENTER,
                &self.more_summary(),
                f(12.0),
                FG3,
                fw - 130.0,
            );
        }
        if resp.clicked() {
            self.more = !self.more;
        }
        if self.more {
            self.more_options(ui, fx, fy + 24.0, fw, enabled);
        }
        card.bottom()
    }

    fn branch_state_text(&self) -> String {
        match self
            .branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            Some(Fetch::Loading) | None => "Loading the branches…".to_owned(),
            Some(Fetch::Failed(e)) => format!("Branch list not loaded: {e}"),
            Some(Fetch::Ready(_)) => "This branch no longer exists".to_owned(),
        }
    }

    fn layer_text(&self, ctx: &egui::Context) -> String {
        match self.s.layer_source {
            LayerSource::Main => "Open Bukkit Layer main, built from source".to_owned(),
            LayerSource::SameBranch => {
                format!("Open Bukkit Layer {}, built from source", self.s.branch)
            }
            LayerSource::Pinned => match self.settled_revision(ctx).and_then(|r| self.pin(ctx, &r))
            {
                Some(pin) => format!("Open Bukkit Layer {}, pinned by this version", pin.version),
                None => "The Open Bukkit Layer this version pins".to_owned(),
            },
        }
    }

    fn more_summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.s.commit.trim().is_empty() {
            parts.push(format!("Commit {}", self.s.commit.trim()));
        }
        if self.s.layer {
            parts.push(
                match self.s.layer_source {
                    LayerSource::Pinned => "Layer: pinned",
                    LayerSource::Main => "Layer: main",
                    LayerSource::SameBranch => "Layer: same branch",
                }
                .to_owned(),
            );
        }
        parts.push(
            if self.s.keep_backup {
                "Backup on"
            } else {
                "Backup off"
            }
            .to_owned(),
        );
        parts.join(" · ")
    }

    fn more_options(&mut self, ui: &mut Ui, fx: f32, mut fy: f32, fw: f32, enabled: bool) {
        fy += 22.0;
        text(
            ui,
            pos2(fx, fy),
            Align2::LEFT_BOTTOM,
            "Commit or tag (optional, else the newest)",
            fm(12.0),
            FG3,
        );
        fy += 6.0;
        let field = Rect::from_min_size(pos2(fx, fy), vec2(fw, 38.0));
        let id = egui::Id::unique("commit");
        theme::field_frame(ui, field, ui.memory(|m| m.has_focus(id)), false);
        let edit = Rect::from_min_max(pos2(fx + 2.0, field.top()), field.max);
        let resp = theme::text_field(
            ui,
            edit,
            id,
            &mut self.s.commit,
            "e.g. e02f42c or v0.1.0-beta.35",
            fm(13.5),
            enabled,
        );
        if resp.changed() {
            self.commit_edited = ui.input(|i| i.time);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(700));
        }
        fy += 38.0 + 16.0;

        text(
            ui,
            pos2(fx, fy + 15.0),
            Align2::LEFT_CENTER,
            "Layer",
            fm(14.0),
            FG,
        );
        let same = self
            .layer_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|b| b.contains(&self.s.branch));
        if self.s.layer_source == LayerSource::SameBranch
            && !same
            && self.layer_branches.lock().is_ok_and(|b| b.is_some())
        {
            self.s.layer_source = LayerSource::Pinned;
        }
        let branch_label = if same {
            self.s.branch.clone()
        } else {
            "same branch".to_owned()
        };
        let items = ["Pinned", "main", branch_label.as_str()];
        let sel = match self.s.layer_source {
            LayerSource::Pinned => 0,
            LayerSource::Main => 1,
            LayerSource::SameBranch => 2,
        };
        let seg = Rect::from_min_size(pos2(fx + fw - 300.0, fy), vec2(300.0, 30.0));
        let on = enabled && self.s.layer;
        if let Some(i) = theme::segmented(ui, seg, &items, sel, on) {
            match i {
                0 => self.s.layer_source = LayerSource::Pinned,
                1 => self.s.layer_source = LayerSource::Main,
                _ if same => self.s.layer_source = LayerSource::SameBranch,
                _ => self.notice = format!("The layer has no branch \"{}\".", self.s.branch),
            }
        }
        fy += 44.0;
        let row = Rect::from_min_size(pos2(fx, fy), vec2(fw, 44.0));
        text(
            ui,
            pos2(fx, fy + 13.0),
            Align2::LEFT_CENTER,
            "Keep the previous version",
            fm(14.0),
            FG,
        );
        text(
            ui,
            pos2(fx, fy + 32.0),
            Align2::LEFT_CENTER,
            "As soulshale.bak in the server folder",
            f(12.0),
            FG3,
        );
        if theme::toggle(ui, row, self.s.keep_backup, enabled) {
            self.s.keep_backup = !self.s.keep_backup;
        }
    }
}
