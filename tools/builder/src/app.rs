//! The window: the form (version, server folder, layer, build kind, more options), and below it
//! what the run is doing (view.rs). The choices are remembered between starts.

use crate::fit::{self, Fit};
use crate::layer::{self, LayerSource, Pin};
use crate::net;
use crate::progress::{Outcome, Progress, Reporter};
use crate::repo::Repo;
use crate::theme::{self, *};
use crate::worker::{self, Job, Profile};
use eframe::egui::{self, Align2, Rect, Stroke, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
    /// Under its own key: the old one held `Pinned` as the default, which does not match `dev`.
    #[serde(rename = "layer_choice")]
    pub layer_source: LayerSource,
    pub profile: Profile,
    pub keep_backup: bool,
    pub details: bool,
    /// The last successful builds per profile (for the time estimate); never failed or
    /// cancelled ones.
    pub builds: HashMap<String, Vec<crate::estimate::Record>>,
    /// The last successful build, in words.
    pub last: String,
    /// Git URL of the server's repository; empty for the official one.
    pub server_url: String,
    /// Git URL of the layer's repository; empty for the official one.
    pub layer_url: String,
    /// Repository URLs used before (newest first), offered in Settings.
    pub recent_urls: Vec<String>,
    /// Non-official repository URLs the user confirmed to trust.
    pub trusted_urls: Vec<String>,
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
            layer_source: LayerSource::Matching,
            profile: Profile::Release,
            keep_backup: true,
            details: false,
            builds: HashMap::new(),
            last: String::new(),
            server_url: String::new(),
            layer_url: String::new(),
            recent_urls: Vec::new(),
            trusted_urls: Vec::new(),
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
    /// The finished run was taken into the settings.
    pub noted: bool,
}

/// What the window shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Main,
    Settings,
}

pub struct App {
    pub s: Settings,
    pub page: Page,
    pub draft: crate::settings::Draft,
    pub branches: Shared<Option<BranchList>>,
    /// The layer's branches: name → commit.
    pub layer_branches: Shared<Option<HashMap<String, String>>>,
    /// "server@rev layer@commit" → the layer commit that fits (fetched once in the background).
    pub fits: Shared<HashMap<String, Option<Fit>>>,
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
    /// The source changed: once its branches are in, a branch it lacks gives way to its first.
    pub pick_branch: bool,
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
            page: Page::Main,
            draft: crate::settings::Draft::default(),
            branches: Arc::new(Mutex::new(None)),
            layer_branches: Arc::new(Mutex::new(None)),
            fits: Arc::default(),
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
            pick_branch: false,
        };
        app.refresh_branches(&cc.egui_ctx);
        app
    }

    pub fn server_repo(&self) -> Repo {
        Repo::server(&self.s.server_url)
    }

    pub fn layer_repo(&self) -> Repo {
        Repo::layer(&self.s.layer_url)
    }

    pub fn refresh_branches(&self, ctx: &egui::Context) {
        *self.branches.lock().unwrap_or_else(|e| e.into_inner()) = Some(Fetch::Loading);
        *self
            .layer_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let (list, layers, ctx) = (
            self.branches.clone(),
            self.layer_branches.clone(),
            ctx.clone(),
        );
        let (server, layer) = (self.server_repo(), self.layer_repo());
        crate::proc::spawn(move || {
            let base = worker::base_dir();
            let result = match crate::repo::list_refs(&server, &base) {
                Ok(refs) => Fetch::Ready(net::branches(refs)),
                Err(f) => Fetch::Failed(f.title),
            };
            *list.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            ctx.request_repaint();
            if let Ok(b) = crate::repo::list_refs(&layer, &base).map(net::branches) {
                *layers.lock().unwrap_or_else(|e| e.into_inner()) = Some(b.into_iter().collect());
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
        let slug = self.server_repo().slug?;
        let (commits, sha, ctx) = (self.commits.clone(), sha.to_owned(), ctx.clone());
        crate::proc::spawn(move || {
            let title = net::commit_title(&slug, &sha);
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
        let slug = self.server_repo().slug?;
        let key = format!("{slug}@{rev}");
        let mut map = self.pins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = map.get(&key) {
            return v.clone();
        }
        map.insert(key.clone(), None);
        let (pins, rev, ctx) = (self.pins.clone(), rev.to_owned(), ctx.clone());
        crate::proc::spawn(move || {
            let url = format!(
                "https://raw.githubusercontent.com/{slug}/{rev}/{}",
                layer::PIN_FILE
            );
            let pin = net::get_text(&url).ok().and_then(|t| layer::parse_pin(&t));
            pins.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, pin);
            ctx.request_repaint();
        });
        None
    }

    /// The layer commit of `branch` that fits the chosen server version (looked up once in the
    /// background, as the run does at its start).
    fn fit(&self, ctx: &egui::Context, branch: &str) -> Option<Fit> {
        let server = self.server_repo().slug?;
        let layer = self.layer_repo().slug?;
        let rev = self.settled_revision(ctx)?;
        let head = self
            .layer_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()?
            .get(branch)?
            .clone();
        let key = format!("{server}@{rev} {layer}@{head}");
        let mut map = self.fits.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = map.get(&key) {
            return v.clone();
        }
        map.insert(key.clone(), None);
        let (fits, ctx) = (self.fits.clone(), ctx.clone());
        crate::proc::spawn(move || {
            let fit = fit::pick(&server, &rev, &layer, &head);
            fits.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, Some(fit));
            ctx.request_repaint();
        });
        None
    }

    /// After a change of the source: keeps the branch if the new repository has it, else takes
    /// its first (dev, main, then by name).
    fn pick_existing_branch(&mut self) {
        if !self.pick_branch {
            return;
        }
        let first = match self
            .branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            Some(Fetch::Ready(list)) => {
                if list.iter().any(|(b, _)| *b == self.s.branch) {
                    None
                } else {
                    list.first().map(|(b, _)| b.clone())
                }
            }
            Some(Fetch::Loading) => return,
            _ => None,
        };
        if let Some(b) = first {
            self.s.branch = b;
        }
        self.pick_branch = false;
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
            server: self.server_repo(),
            layer_repo: self.layer_repo(),
            branch: self.s.branch.clone(),
            commit: self.s.commit.trim().to_owned(),
            target: self.s.target.trim().into(),
            profile: self.s.profile,
            layer: self.s.layer.then(|| self.layer_resolved()),
            layer_fit: self.s.layer_source == LayerSource::Matching
                && self.layer_resolved() != LayerSource::Pinned,
            keep_backup: self.s.keep_backup,
            history: self
                .s
                .builds
                .get(self.s.profile.label())
                .cloned()
                .unwrap_or_default(),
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
            noted: false,
        });
        self.popup = false;
        self.more = false;
    }

    /// Remembers what a finished run tells for the next one.
    fn note_finished(&mut self) {
        let Some(run) = &mut self.run else { return };
        if run.noted {
            return;
        }
        // Failed and cancelled runs say nothing about how long a build takes.
        if let Outcome::Done(sum) = get_outcome(&run.progress) {
            run.noted = true;
            if let Some(rec) = sum.record {
                let builds = self.s.builds.entry(run.job.profile.label().to_owned());
                crate::estimate::push(builds.or_default(), rec);
            }
            self.s.last = format!(
                "Last build: {} · {} · {}",
                sum.built,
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
        self.pick_existing_branch();
        let screen = ui.ctx().content_rect();
        // Leaves room for the title bar and the task bar.
        self.max_height = ui
            .ctx()
            .input(|i| i.viewport().monitor_size)
            .map_or(f32::INFINITY, |m| m.y - 100.0);
        ui.painter().rect_filled(screen, 0.0, PAGE);
        let inner = Rect::from_min_size(pos2(PAD, PAD), vec2(WIDTH - 2.0 * PAD, 10_000.0));
        self.header(ui, inner);
        let y = inner.top() + 58.0;
        let bottom = match self.page {
            Page::Main => {
                let y = self.form(ui, inner.left(), y, inner.width());
                crate::view::bottom(self, ui, inner.left(), y + 16.0, inner.width())
            }
            Page::Settings => self.settings_page(ui, inner.left(), y, inner.width()),
        };
        let height = (bottom + PAD).round();
        if (screen.height() - height).abs() > 1.0 {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(WIDTH, height)));
        }
        if self.popup && self.page == Page::Main {
            crate::view::branch_popup(self, ui);
        }
    }
}

impl App {
    /// Logo, title and the gear that opens Settings.
    fn header(&mut self, ui: &mut Ui, inner: Rect) {
        let r = Rect::from_min_size(inner.min, vec2(34.0, 34.0));
        ui.painter().image(
            self.logo.id(),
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
        let sub = match self.page {
            Page::Main => "Build a version into your server folder",
            Page::Settings => "Settings",
        };
        text(
            ui,
            pos2(inner.left() + 46.0, inner.top() + 22.0),
            Align2::LEFT_TOP,
            sub,
            f(12.5),
            FG3,
        );
        if self.page == Page::Main {
            let gear = Rect::from_center_size(
                pos2(inner.right() - 14.0, inner.top() + 17.0),
                vec2(30.0, 30.0),
            );
            let enabled = !self.running();
            let resp = ui.allocate_rect(
                gear,
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            let color = if !enabled {
                FG3.gamma_multiply(0.4)
            } else if resp.hovered() {
                FG
            } else {
                FG3
            };
            if enabled && resp.hovered() {
                ui.painter().circle_filled(gear.center(), 15.0, SUNK);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            theme::gear_icon(ui, gear.center(), color);
            if enabled && resp.clicked() {
                self.open_settings();
            }
        }
    }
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
        let more_h = if self.more { 203.0 } else { 0.0 };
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
        self.source_hint(ui, fx + fw, fy - 7.0, fw - 80.0);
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
        let (layer_text, mismatch) = self.layer_text(&ctx);
        text_fit(
            ui,
            pos2(fx, fy + 32.0),
            Align2::LEFT_CENTER,
            &layer_text,
            f(12.0),
            if mismatch && self.s.layer {
                DANGER
            } else {
                FG3
            },
            fw - 132.0,
        );
        if let Some(on) = theme::on_off(ui, row, self.s.layer, enabled) {
            self.s.layer = on;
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

    /// A quiet line over the version when a repository is not the official one; a click opens
    /// Settings.
    fn source_hint(&mut self, ui: &mut Ui, right: f32, y: f32, width: f32) {
        let (server, layer) = (self.server_repo(), self.layer_repo());
        let line = match (server.official, layer.official || !self.s.layer) {
            (true, true) => return,
            (false, true) => format!("From {} (not official)", server.label()),
            (true, false) => format!("Layer from {} (not official)", layer.label()),
            (false, false) => format!(
                "From {} and {} (not official)",
                server.label(),
                layer.label()
            ),
        };
        if theme::link_fit(
            ui,
            pos2(right, y),
            Align2::RIGHT_CENTER,
            &line,
            width,
            !self.running(),
        ) {
            self.open_settings();
        }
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

    /// The layer has a branch of the same name as the chosen one.
    fn layer_has_branch(&self) -> bool {
        self.layer_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|b| b.contains_key(&self.s.branch))
    }

    /// The layer choice with "Matching" made concrete for the chosen version.
    fn layer_resolved(&self) -> LayerSource {
        layer::resolve(
            self.s.layer_source,
            &self.s.branch,
            &self.s.commit,
            self.layer_has_branch(),
        )
    }

    /// The line under "Bukkit layer": which layer the run takes; true when it may not fit.
    fn layer_text(&self, ctx: &egui::Context) -> (String, bool) {
        let source = self.layer_resolved();
        let version = match self.s.commit.trim() {
            "" => self.s.branch.clone(),
            commit => commit.to_owned(),
        };
        let layer = self.layer_repo();
        let repo = if layer.official {
            "Open Bukkit Layer".to_owned()
        } else {
            layer.label()
        };
        let branch = match source {
            LayerSource::SameBranch => self.s.branch.clone(),
            _ => "main".to_owned(),
        };
        if source == LayerSource::Pinned {
            let pin = self
                .settled_revision(ctx)
                .and_then(|r| self.pin(ctx, &r))
                .map_or_else(|| "release".to_owned(), |p| p.version);
            if layer::pin_may_mismatch(source, &self.s.branch, &self.s.commit) {
                return (format!("{repo} {pin}: older than {version}"), true);
            }
            return (format!("{repo} {pin} · pinned by {version}"), false);
        }
        if self.s.layer_source != LayerSource::Matching {
            return (format!("{repo} {branch} (newest, from source)"), false);
        }
        match self.fit(ctx, &branch) {
            Some(Fit::Commit { sha, older }) => {
                let fits = if older { "older commit, fits" } else { "fits" };
                (
                    format!(
                        "{repo} {branch}@{} · {fits} {version}",
                        &sha[..7.min(sha.len())]
                    ),
                    false,
                )
            }
            Some(Fit::None) => (format!("No layer commit fits {version} (too old)"), true),
            Some(Fit::Unknown(_)) => (
                format!("{repo} {branch} (newest; plugin ABI not checked)"),
                false,
            ),
            None => (
                format!("{repo} {branch} · finding the commit that fits"),
                false,
            ),
        }
    }

    /// The line under the layer choice: what the selected option does.
    fn layer_hint(&self) -> (String, bool) {
        let release = layer::is_release(&self.s.branch, &self.s.commit);
        match self.s.layer_source {
            LayerSource::Matching => (
                "The newest layer commit whose plugin ABI this server has".to_owned(),
                false,
            ),
            LayerSource::Pinned if release => {
                ("The layer release this version pins".to_owned(), false)
            }
            LayerSource::Pinned => ("Older than this server – may not work".to_owned(), true),
            LayerSource::Main => (
                "The layer's newest main, not checked against this server".to_owned(),
                false,
            ),
            LayerSource::SameBranch => (
                format!(
                    "The layer's branch {}, not checked against this server",
                    self.s.branch
                ),
                false,
            ),
        }
    }

    fn more_summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.s.commit.trim().is_empty() {
            parts.push(format!("Commit {}", self.s.commit.trim()));
        }
        if self.s.layer {
            parts.push(match self.s.layer_source {
                LayerSource::Matching => "Layer: matching".to_owned(),
                LayerSource::Pinned => "Layer: release".to_owned(),
                LayerSource::Main => "Layer: latest main".to_owned(),
                LayerSource::SameBranch => format!("Layer: branch {}", self.s.branch),
            });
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
            pos2(fx, fy + 6.0),
            Align2::LEFT_BOTTOM,
            "Bukkit layer version",
            fm(12.0),
            FG3,
        );
        fy += 12.0;
        let same = self.layer_has_branch();
        if self.s.layer_source == LayerSource::SameBranch
            && !same
            && self.layer_branches.lock().is_ok_and(|b| b.is_some())
        {
            self.s.layer_source = LayerSource::Matching;
        }
        let ctx = ui.ctx().clone();
        let release = match self.settled_revision(&ctx).and_then(|r| self.pin(&ctx, &r)) {
            Some(pin) => format!("Release {}", pin.version),
            None => "Release".to_owned(),
        };
        let branch = format!("Branch {}", self.s.branch);
        let items = ["Matching", release.as_str(), "Latest main", branch.as_str()];
        let sel = match self.s.layer_source {
            LayerSource::Matching => 0,
            LayerSource::Pinned => 1,
            LayerSource::Main => 2,
            LayerSource::SameBranch => 3,
        };
        let seg = Rect::from_min_size(pos2(fx, fy), vec2(fw, 30.0));
        let on = enabled && self.s.layer;
        if let Some(i) = theme::segmented(ui, seg, &items, sel, on) {
            match i {
                0 => self.s.layer_source = LayerSource::Matching,
                1 => self.s.layer_source = LayerSource::Pinned,
                2 => self.s.layer_source = LayerSource::Main,
                _ if same => self.s.layer_source = LayerSource::SameBranch,
                _ => self.notice = format!("The layer has no branch \"{}\".", self.s.branch),
            }
        }
        fy += 30.0 + 14.0;
        let (hint, warn) = self.layer_hint();
        text_fit(
            ui,
            pos2(fx + 2.0, fy),
            Align2::LEFT_CENTER,
            &hint,
            f(12.0),
            if warn && self.s.layer { DANGER } else { FG3 },
            fw - 4.0,
        );
        fy += 19.0;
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
        if let Some(on) = theme::on_off(ui, row, self.s.keep_backup, enabled) {
            self.s.keep_backup = on;
        }
    }
}
