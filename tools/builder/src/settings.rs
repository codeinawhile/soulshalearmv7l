//! The Settings page behind the gear: where the sources come from. By default the official
//! repositories; a fork is given by its Git URL. A repository that is not the official one needs
//! a one-time confirmation that its code is trusted. No login is stored: Git uses the machine's.

use crate::app::{App, Page};
use crate::repo::{self, LAYER_URL, Repo, SERVER_URL};
use crate::theme::{self, Btn, *};
use eframe::egui::{self, Align2, Rect, Stroke, Ui, pos2, vec2};

/// How many repository URLs Settings remembers.
const RECENT: usize = 5;

/// The page's unsaved state.
#[derive(Default)]
pub struct Draft {
    pub server: String,
    pub layer: String,
    pub error: String,
    /// The cleaned-up URLs (server, layer) waiting for the trust confirmation.
    pub confirm: Option<(String, String)>,
}

impl App {
    pub fn open_settings(&mut self) {
        self.draft = Draft {
            server: self.s.server_url.clone(),
            layer: self.s.layer_url.clone(),
            ..Draft::default()
        };
        self.popup = false;
        self.page = Page::Settings;
    }

    /// Draws the page; returns its bottom.
    pub fn settings_page(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
        if let Some((server, layer)) = self.draft.confirm.clone() {
            return self.confirm_page(ui, x, y, w, &server, &layer);
        }
        let card = ui.painter().add(egui::Shape::Noop);
        let fx = x + 16.0;
        let fw = w - 32.0;
        let mut fy = y + 20.0;
        text(ui, pos2(fx, fy), Align2::LEFT_TOP, "Sources", fsb(14.0), FG);
        fy += 22.0;
        fy = wrap(
            ui,
            pos2(fx, fy),
            fw,
            "The official repositories, or a fork's Git URL. Only few need this.",
            f(12.0),
            FG3,
        ) + fy
            + 18.0;
        let server_official = SERVER_URL.trim_end_matches(".git");
        fy = repo_field(
            ui,
            (fx, fy, fw),
            "Server repository",
            &mut self.draft.server,
            server_official,
            Repo::server,
        );
        let layer_official = LAYER_URL.trim_end_matches(".git");
        fy = repo_field(
            ui,
            (fx, fy, fw),
            "Bukkit layer repository",
            &mut self.draft.layer,
            layer_official,
            Repo::layer,
        );
        fy = self.recent_list(ui, fx, fy, fw);
        fy += 4.0;
        fy += wrap(
            ui,
            pos2(fx, fy),
            fw,
            "A private repository uses this computer's Git login (credential manager or SSH \
             key). The builder stores no passwords.",
            f(12.0),
            FG3,
        );
        let rect = Rect::from_min_max(pos2(x, y), pos2(x + w, fy + 18.0));
        ui.painter().set(
            card,
            egui::epaint::RectShape::new(
                rect,
                R_LG,
                BG,
                Stroke::new(1.0, LINE),
                egui::StrokeKind::Inside,
            ),
        );
        let mut by = rect.bottom() + 16.0;
        if !self.draft.error.is_empty() {
            by += wrap(
                ui,
                pos2(x, by),
                w,
                &self.draft.error.clone(),
                fm(12.5),
                DANGER,
            ) + 12.0;
        }
        let half = (w - 12.0) / 2.0;
        let cancel = theme::pill(
            ui,
            "Cancel",
            Btn::Secondary,
            Rect::from_min_size(pos2(x, by), vec2(half, 46.0)),
            true,
        );
        let save = theme::pill(
            ui,
            "Save",
            Btn::Primary,
            Rect::from_min_size(pos2(x + half + 12.0, by), vec2(half, 46.0)),
            true,
        );
        if cancel.clicked() {
            self.page = Page::Main;
        }
        if save.clicked() {
            self.save_settings(ui.ctx());
        }
        by + 46.0
    }

    /// The repository URLs used before; a click puts one into the field it belongs to.
    fn recent_list(&mut self, ui: &mut Ui, fx: f32, mut fy: f32, fw: f32) -> f32 {
        let shown: Vec<String> = self
            .s
            .recent_urls
            .iter()
            .filter(|u| **u != self.draft.server && **u != self.draft.layer)
            .cloned()
            .collect();
        if shown.is_empty() {
            return fy;
        }
        text(ui, pos2(fx, fy), Align2::LEFT_TOP, "Recent", fm(12.0), FG3);
        fy += 22.0;
        for url in shown {
            let row_y = fy + 9.0;
            text_fit(
                ui,
                pos2(fx, row_y),
                Align2::LEFT_CENTER,
                &url,
                mono(11.5),
                FG2,
                fw - 120.0,
            );
            if theme::link(
                ui,
                pos2(fx + fw, row_y),
                Align2::RIGHT_CENTER,
                "Layer",
                true,
            ) {
                self.draft.layer.clone_from(&url);
            }
            if theme::link(
                ui,
                pos2(fx + fw - 52.0, row_y),
                Align2::RIGHT_CENTER,
                "Server",
                true,
            ) {
                self.draft.server.clone_from(&url);
            }
            fy += 26.0;
        }
        fy + 6.0
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        let checked = |input: &str, what: &str, make: fn(&str) -> Repo| {
            repo::check_url(input)
                .map(|u| if make(&u).official { String::new() } else { u })
                .map_err(|e| format!("{what}: {e}"))
        };
        let server = checked(&self.draft.server, "Server repository", Repo::server);
        let layer = checked(&self.draft.layer, "Bukkit layer repository", Repo::layer);
        let (server, layer) = match (server, layer) {
            (Ok(s), Ok(l)) => (s, l),
            (Err(e), _) | (_, Err(e)) => {
                self.draft.error = e;
                return;
            }
        };
        let untrusted = [&server, &layer]
            .iter()
            .any(|u| !u.is_empty() && !self.s.trusted_urls.contains(u));
        if untrusted {
            self.draft.confirm = Some((server, layer));
            return;
        }
        self.apply_sources(ctx, server, layer);
    }

    fn apply_sources(&mut self, ctx: &egui::Context, server: String, layer: String) {
        for url in [&server, &layer] {
            if url.is_empty() {
                continue;
            }
            self.s.recent_urls.retain(|u| u != url);
            self.s.recent_urls.insert(0, url.clone());
            self.s.recent_urls.truncate(RECENT);
        }
        let changed = server != self.s.server_url || layer != self.s.layer_url;
        self.s.server_url = server;
        self.s.layer_url = layer;
        if changed {
            self.s.commit.clear();
            self.pick_branch = true;
            self.refresh_branches(ctx);
        }
        self.draft = Draft::default();
        self.page = Page::Main;
    }

    /// The one-time question before a repository that is not the official one is used.
    fn confirm_page(
        &mut self,
        ui: &mut Ui,
        x: f32,
        y: f32,
        w: f32,
        server: &str,
        layer: &str,
    ) -> f32 {
        let urls: Vec<&str> = [server, layer]
            .into_iter()
            .filter(|u| !u.is_empty() && !self.s.trusted_urls.iter().any(|t| t == u))
            .collect();
        let shape = ui.painter().add(egui::Shape::Noop);
        let tx = x + 52.0;
        let tw = w - 52.0 - 20.0;
        text(
            ui,
            pos2(tx, y + 28.0),
            Align2::LEFT_CENTER,
            "Not the official repository",
            fsb(15.0),
            FG,
        );
        let mut ty = y + 50.0;
        for url in &urls {
            text_fit(
                ui,
                pos2(tx, ty + 8.0),
                Align2::LEFT_CENTER,
                url,
                mono(11.5),
                FG,
                tw,
            );
            ty += 22.0;
        }
        ty += 8.0;
        ty += wrap(
            ui,
            pos2(tx, ty),
            tw,
            "Only build code you trust. The builder compiles this code, and the server you \
             start runs it on this computer with your rights.",
            f(12.5),
            FG2,
        );
        ty += 8.0;
        ty += wrap(
            ui,
            pos2(tx, ty),
            tw,
            "You are asked once per repository.",
            f(12.0),
            FG3,
        );
        let rect = Rect::from_min_max(pos2(x, y), pos2(x + w, ty + 20.0));
        ui.painter().set(
            shape,
            egui::epaint::RectShape::new(
                rect,
                R_LG,
                DANGER_SOFT,
                Stroke::new(1.0, DANGER.gamma_multiply(0.45)),
                egui::StrokeKind::Inside,
            ),
        );
        theme::warning_icon(ui, pos2(x + 28.0, y + 28.0), DANGER);
        let by = rect.bottom() + 16.0;
        let half = (w - 12.0) / 2.0;
        let back = theme::pill(
            ui,
            "Back",
            Btn::Secondary,
            Rect::from_min_size(pos2(x, by), vec2(half, 46.0)),
            true,
        );
        let trust = theme::pill(
            ui,
            "I trust it",
            Btn::Primary,
            Rect::from_min_size(pos2(x + half + 12.0, by), vec2(half, 46.0)),
            true,
        );
        if back.clicked() {
            self.draft.confirm = None;
        }
        if trust.clicked() {
            for url in urls {
                self.s.trusted_urls.push(url.to_owned());
            }
            let (server, layer) = (server.to_owned(), layer.to_owned());
            self.apply_sources(ui.ctx(), server, layer);
        }
        by + 46.0
    }
}

/// A repository URL field with its state below it and "Reset to official"; returns the bottom.
fn repo_field(
    ui: &mut Ui,
    (fx, fy, fw): (f32, f32, f32),
    label: &str,
    value: &mut String,
    official: &str,
    make: fn(&str) -> Repo,
) -> f32 {
    text(
        ui,
        pos2(fx, fy + 12.0),
        Align2::LEFT_BOTTOM,
        label,
        fm(12.0),
        FG3,
    );
    let field = Rect::from_min_size(pos2(fx, fy + 18.0), vec2(fw, 40.0));
    let id = egui::Id::unique(label);
    theme::field_frame(ui, field, ui.memory(|m| m.has_focus(id)), false);
    theme::text_field(ui, field, id, value, official, fm(13.0), true);
    let line_y = field.bottom() + 14.0;
    let is_official = repo::check_url(value).is_ok_and(|u| make(&u).official);
    if is_official {
        text(
            ui,
            pos2(fx, line_y),
            Align2::LEFT_CENTER,
            "Official",
            f(12.0),
            OK,
        );
    } else {
        text(
            ui,
            pos2(fx, line_y),
            Align2::LEFT_CENTER,
            "Not the official repository",
            f(12.0),
            DANGER,
        );
    }
    if theme::link(
        ui,
        pos2(fx + fw, line_y),
        Align2::RIGHT_CENTER,
        "Reset to official",
        !is_official,
    ) {
        value.clear();
    }
    line_y + 26.0
}
