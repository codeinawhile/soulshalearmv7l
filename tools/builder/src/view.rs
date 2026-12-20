//! The lower half of the window: ready, setup, build progress, done or failed, the log under
//! "Details", and the branch list that opens over the form.

use crate::app::{App, Fetch, PAD, WIDTH};
use crate::progress::{Outcome, Progress, STEPS, StepId};
use crate::theme::{self, *};
use eframe::egui::{self, Align2, Rect, Stroke, Ui, pos2, vec2};
use std::sync::atomic::Ordering;

pub fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min {} s", secs / 60, secs % 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

const BUTTON_H: f32 = 46.0;

/// Draws the lower half from `y`; returns its bottom.
pub fn bottom(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
    let snapshot = app.run.as_ref().map(|r| {
        let p = r.progress.lock().unwrap_or_else(|e| e.into_inner());
        (
            p.outcome.clone(),
            p.installing && p.current == StepId::Setup,
            p.asking,
        )
    });
    let end = match snapshot {
        None | Some((Outcome::Cancelled, ..)) => ready(app, ui, x, y, w),
        Some((Outcome::Running, _, true)) => ask_stop(app, ui, x, y, w),
        Some((Outcome::Running, true, _)) => setup(app, ui, x, y, w),
        Some((Outcome::Running, false, _)) => building(app, ui, x, y, w),
        Some((Outcome::Done(sum), ..)) => done(app, ui, x, y, w, &sum),
        Some((Outcome::Failed(f), ..)) => failed(app, ui, x, y, w, &f),
    };
    if app.s.details && app.run.is_some() {
        details(app, ui, x, end + 12.0, w)
    } else {
        end
    }
}

fn full_button(ui: &mut Ui, x: f32, y: f32, w: f32, label: &str, kind: Btn) -> bool {
    pill(
        ui,
        label,
        kind,
        Rect::from_min_size(pos2(x, y), vec2(w, BUTTON_H)),
        true,
    )
    .clicked()
}

fn two_buttons(
    ui: &mut Ui,
    x: f32,
    y: f32,
    w: f32,
    left: (&str, Btn),
    right: (&str, Btn),
) -> (bool, bool) {
    let bw = (w - 10.0) / 2.0;
    let l = pill(
        ui,
        left.0,
        left.1,
        Rect::from_min_size(pos2(x, y), vec2(bw, BUTTON_H)),
        true,
    )
    .clicked();
    let r = pill(
        ui,
        right.0,
        right.1,
        Rect::from_min_size(pos2(x + bw + 10.0, y), vec2(bw, BUTTON_H)),
        true,
    )
    .clicked();
    (l, r)
}

fn ready(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
    let mut lines: Vec<(String, egui::Color32)> = Vec::new();
    let cancelled = app.run.is_some();
    if cancelled {
        lines.push((
            "Cancelled. Nothing in your server folder was changed.".to_owned(),
            FG2,
        ));
    }
    if !app.notice.is_empty() {
        lines.push((app.notice.clone(), DANGER));
    }
    if !app.s.last.is_empty() {
        lines.push((app.s.last.clone(), FG3));
    }
    let base = crate::worker::base_dir();
    lines.push((
        format!("Tools and sources are kept in {}", home_short(&base)),
        FG3,
    ));
    let mut ly = y + 4.0;
    for (i, (s, color)) in lines.iter().enumerate() {
        // The first line leaves room for the details link of a cancelled run.
        let width = if i == 0 && cancelled { w - 90.0 } else { w };
        text_fit(ui, pos2(x, ly), Align2::LEFT_TOP, s, f(12.0), *color, width);
        ly += 20.0;
    }
    if cancelled {
        details_link(app, ui, x + w, y + 11.0);
    }
    let by = ly + 14.0;
    if full_button(ui, x, by, w, "Build", Btn::Primary) {
        app.start(ui.ctx());
    }
    by + BUTTON_H
}

fn progress_snapshot(app: &App) -> Progress {
    let Some(run) = &app.run else {
        return Progress::default();
    };
    let p = run.progress.lock().unwrap_or_else(|e| e.into_inner());
    Progress {
        steps: p.steps.clone(),
        step_detail: p.step_detail.clone(),
        current: p.current,
        tools: p.tools.clone(),
        installing: p.installing,
        frac: p.frac,
        status: p.status.clone(),
        eta: p.eta,
        eta_note: p.eta_note,
        log: Default::default(),
        outcome: Outcome::Running,
        asking: false,
        answer: None,
    }
}

/// The server runs in the folder: stop it (with its save) and install, or cancel the run.
/// Asked on every build that finds it running; nothing skips the question.
fn ask_stop(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
    let lines = [
        "Stop it and install?",
        "It stops like /stop: worlds and player data are saved first.",
        "Its window closes then; Start server starts the new version.",
    ];
    let c = Rect::from_min_size(pos2(x, y), vec2(w, 52.0 + 18.0 * lines.len() as f32 + 12.0));
    theme::card(ui, c);
    theme::warning_icon(ui, pos2(c.left() + 28.0, c.top() + 26.0), ACCENT_FG);
    text(
        ui,
        pos2(c.left() + 48.0, c.top() + 26.0),
        Align2::LEFT_CENTER,
        "Server is running in this folder",
        fsb(14.0),
        FG,
    );
    for (i, l) in lines.iter().enumerate() {
        text_fit(
            ui,
            pos2(c.left() + 48.0, c.top() + 48.0 + 18.0 * i as f32),
            Align2::LEFT_TOP,
            l,
            f(12.0),
            FG2,
            w - 64.0,
        );
    }
    let by = c.bottom() + 14.0;
    let (cancel, stop) = two_buttons(
        ui,
        x,
        by,
        w,
        ("Cancel", Btn::Secondary),
        ("Stop & install", Btn::Primary),
    );
    if let Some(run) = &app.run {
        if cancel {
            run.cancel.store(true, Ordering::Relaxed);
        }
        if stop {
            run.progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .answer = Some(true);
        }
    }
    by + BUTTON_H
}

fn cancel_button(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) {
    if full_button(ui, x, y, w, "Cancel", Btn::Secondary)
        && let Some(run) = &app.run
    {
        run.cancel.store(true, Ordering::Relaxed);
    }
}

fn details_link(app: &mut App, ui: &mut Ui, x: f32, y: f32) {
    let label = if app.s.details {
        "Hide details"
    } else {
        "Details"
    };
    if theme::link(ui, pos2(x, y), Align2::RIGHT_CENTER, label, true) {
        app.s.details = !app.s.details;
    }
}

fn setup(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
    let p = progress_snapshot(app);
    let h = 50.0 + 26.0 * p.tools.len() as f32 + 8.0;
    let c = Rect::from_min_size(pos2(x, y), vec2(w, h));
    theme::card(ui, c);
    text(
        ui,
        pos2(c.left() + 16.0, c.top() + 14.0),
        Align2::LEFT_TOP,
        "One-time setup",
        fsb(14.0),
        FG,
    );
    let done = p.tools.iter().filter(|t| t.st == St::Done).count();
    text(
        ui,
        pos2(c.right() - 16.0, c.top() + 14.0),
        Align2::RIGHT_TOP,
        &format!("{done} of {}", p.tools.len()),
        fm(12.5),
        FG3,
    );
    let mut iy = c.top() + 50.0;
    for t in &p.tools {
        state_icon(ui, pos2(c.left() + 26.0, iy), t.st);
        text(
            ui,
            pos2(c.left() + 46.0, iy),
            Align2::LEFT_CENTER,
            &t.name,
            fm(13.0),
            FG,
        );
        let color = if t.st == St::Run { ACCENT_FG } else { FG3 };
        text_fit(
            ui,
            pos2(c.right() - 16.0, iy),
            Align2::RIGHT_CENTER,
            &t.detail,
            f(12.0),
            color,
            w - 230.0,
        );
        iy += 26.0;
    }
    let ny = c.bottom() + 18.0;
    text(
        ui,
        pos2(x, ny),
        Align2::LEFT_CENTER,
        "No admin rights needed; all in your user folder.",
        f(11.5),
        FG3,
    );
    details_link(app, ui, x + w, ny);
    let by = ny + 18.0;
    cancel_button(app, ui, x, by, w);
    by + BUTTON_H
}

fn step_title(p: &Progress) -> String {
    let i = STEPS.iter().position(|(s, _)| *s == p.current).unwrap_or(0);
    let detail = &p.step_detail[i];
    match p.current {
        StepId::Source => "Fetching the source".to_owned(),
        StepId::Setup => "Checking the tools".to_owned(),
        StepId::Server => format!("Building the server ({detail})"),
        StepId::Layer => "Bukkit layer".to_owned(),
        StepId::Install => "Putting it into the server folder".to_owned(),
    }
}

fn building(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
    let p = progress_snapshot(app);
    let i = STEPS.iter().position(|(s, _)| *s == p.current).unwrap_or(0);
    text(
        ui,
        pos2(x, y + 2.0),
        Align2::LEFT_TOP,
        &step_title(&p),
        fsb(14.0),
        FG,
    );
    let right = match p.eta {
        // The note replaces the step count: both do not fit next to the title.
        None if !p.eta_note.is_empty() => p.eta_note.to_owned(),
        None => format!("Step {} of {}", i + 1, STEPS.len()),
        Some(end) => format!("Step {} of {} · {}", i + 1, STEPS.len(), eta_text(end)),
    };
    text(
        ui,
        pos2(x + w, y + 3.0),
        Align2::RIGHT_TOP,
        &right,
        f(12.5),
        FG3,
    );
    progress(
        ui,
        Rect::from_min_size(pos2(x, y + 28.0), vec2(w, 8.0)),
        p.frac,
    );
    let sw = w / STEPS.len() as f32;
    for (n, (_, name)) in STEPS.iter().enumerate() {
        let cx = x + sw * n as f32 + sw / 2.0;
        state_icon(ui, pos2(cx, y + 62.0), p.steps[n]);
        let color = if n == i { FG } else { FG3 };
        text(
            ui,
            pos2(cx, y + 82.0),
            Align2::CENTER_TOP,
            name,
            f(11.5),
            color,
        );
    }
    text_fit(
        ui,
        pos2(x, y + 112.0),
        Align2::LEFT_TOP,
        &p.status,
        mono(11.5),
        FG3,
        w - 70.0,
    );
    details_link(app, ui, x + w, y + 119.0);
    let by = y + 146.0;
    cancel_button(app, ui, x, by, w);
    by + BUTTON_H
}

fn done(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32, sum: &crate::progress::Summary) -> f32 {
    let mut lines: Vec<String> = sum
        .placed
        .iter()
        .map(|(a, b)| format!("{a}  →  {b}"))
        .collect();
    if let Some(b) = &sum.backup {
        lines.push(format!("Previous version kept as {b}"));
    }
    if !sum.version.is_empty() {
        lines.push(sum.version.clone());
    }
    let h = 52.0 + 18.0 * lines.len() as f32 + 12.0;
    let c = Rect::from_min_size(pos2(x, y), vec2(w, h));
    theme::tinted_card(ui, c, true);
    state_icon(ui, pos2(c.left() + 28.0, c.top() + 26.0), St::Done);
    let title = format!("Done in {}", duration(sum.seconds));
    text(
        ui,
        pos2(c.left() + 48.0, c.top() + 26.0),
        Align2::LEFT_CENTER,
        &title,
        fsb(14.0),
        FG,
    );
    details_link(app, ui, c.right() - 16.0, c.top() + 26.0);
    for (i, l) in lines.iter().enumerate() {
        let ly = c.top() + 48.0 + 18.0 * i as f32;
        text_fit(
            ui,
            pos2(c.left() + 48.0, ly),
            Align2::LEFT_TOP,
            l,
            f(12.0),
            FG2,
            w - 64.0,
        );
    }
    let by = c.bottom() + 14.0;
    let (open, start) = two_buttons(
        ui,
        x,
        by,
        w,
        ("Open folder", Btn::Secondary),
        ("Start server", Btn::Primary),
    );
    if open {
        open_folder(&app.s.target);
    }
    if start {
        app.notice = start_server(&sum.binary).err().unwrap_or_default();
    }
    let mut end = by + BUTTON_H;
    if !app.notice.is_empty() {
        text_fit(
            ui,
            pos2(x, end + 8.0),
            Align2::LEFT_TOP,
            &app.notice.clone(),
            f(12.0),
            DANGER,
            w,
        );
        end += 26.0;
    }
    if theme::link(
        ui,
        pos2(x + w / 2.0, end + 18.0),
        Align2::CENTER_CENTER,
        "Build again",
        true,
    ) {
        app.start(ui.ctx());
    }
    end + 30.0
}

fn failed(
    app: &mut App,
    ui: &mut Ui,
    x: f32,
    y: f32,
    w: f32,
    fail: &crate::progress::Failure,
) -> f32 {
    let tw = w - 64.0;
    let detail_h = ui
        .painter()
        .layout(fail.detail.clone(), f(12.0), FG2, tw)
        .size()
        .y;
    let h = 50.0 + detail_h + 30.0 + 18.0 * fail.hints.len() as f32 + 10.0;
    let c = Rect::from_min_size(pos2(x, y), vec2(w, h));
    theme::tinted_card(ui, c, false);
    state_icon(ui, pos2(c.left() + 28.0, c.top() + 26.0), St::Fail);
    text_fit(
        ui,
        pos2(c.left() + 48.0, c.top() + 26.0),
        Align2::LEFT_CENTER,
        &fail.title,
        fsb(14.0),
        FG,
        tw - 60.0,
    );
    details_link(app, ui, c.right() - 16.0, c.top() + 26.0);
    let mut ty = c.top() + 46.0;
    ty += wrap(
        ui,
        pos2(c.left() + 48.0, ty),
        tw,
        &fail.detail,
        f(12.0),
        FG2,
    ) + 12.0;
    text(
        ui,
        pos2(c.left() + 48.0, ty),
        Align2::LEFT_TOP,
        "What you can do",
        fsb(12.5),
        FG,
    );
    ty += 20.0;
    for hint in &fail.hints {
        text_fit(
            ui,
            pos2(c.left() + 48.0, ty),
            Align2::LEFT_TOP,
            &format!("•  {hint}"),
            f(12.0),
            FG2,
            tw,
        );
        ty += 18.0;
    }
    let by = c.bottom() + 14.0;
    let (copy, again) = two_buttons(
        ui,
        x,
        by,
        w,
        ("Copy log", Btn::Secondary),
        ("Build again", Btn::Primary),
    );
    if copy && let Some(run) = &app.run {
        let log = run
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .log
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        ui.ctx().copy_text(log.join("\n"));
        app.notice = "The log is in the clipboard.".to_owned();
    }
    if again {
        app.start(ui.ctx());
    }
    let mut end = by + BUTTON_H;
    if !app.notice.is_empty() {
        text_fit(
            ui,
            pos2(x, end + 8.0),
            Align2::LEFT_TOP,
            &app.notice.clone(),
            f(12.0),
            FG3,
            w,
        );
        end += 26.0;
    }
    end
}

/// The time left until `end`; past it the last, largest parts are still running.
fn eta_text(end: std::time::Instant) -> String {
    let left = end.saturating_duration_since(std::time::Instant::now());
    if left.is_zero() {
        "the last parts take longest".to_owned()
    } else {
        format!("about {} min left", left.as_secs().div_ceil(60).max(1))
    }
}

/// The log of the run, newest line at the bottom.
fn details(app: &mut App, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
    let height = (app.max_height - PAD - y).clamp(100.0, 220.0);
    let rect = Rect::from_min_size(pos2(x, y), vec2(w, height));
    ui.painter().rect(
        rect,
        R_SM,
        COLUMN,
        Stroke::new(1.0, LINE),
        egui::StrokeKind::Inside,
    );
    let lines: Vec<String> = app
        .run
        .as_ref()
        .map(|r| {
            r.progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .log
                .iter()
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(10.0, 8.0))));
    egui::ScrollArea::both()
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            for l in &lines {
                let color = if l.starts_with("error") || l.starts_with("failed") {
                    DANGER
                } else if l.starts_with("warning") {
                    ACCENT_FG
                } else {
                    FG3
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(l).font(mono(11.0)).color(color)).extend(),
                );
            }
        });
    rect.bottom()
}

/// The list of branches with a search field, over the form under the version field.
pub fn branch_popup(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let list = match app
        .branches
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        Some(Fetch::Ready(b)) => Ok(b.clone()),
        Some(Fetch::Failed(e)) => Err(e.clone()),
        _ => Err("Loading…".to_owned()),
    };
    let q = app.search.to_lowercase();
    let rows = list.as_ref().map_or(2, |b| {
        b.iter()
            .filter(|(n, _)| n.to_lowercase().contains(&q))
            .count()
    });
    let height = (62.0 + 40.0 * rows as f32).clamp(140.0, 300.0);
    let rect = Rect::from_min_size(
        pos2(PAD + 16.0, PAD + 58.0 + 92.0),
        vec2(WIDTH - 2.0 * PAD - 32.0, height),
    );
    let area = egui::Area::new(egui::Id::unique("branches"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min);
    let resp = area.show(&ctx, |ui| {
        ui.set_min_size(rect.size());
        ui.set_max_size(rect.size());
        let r = Rect::from_min_size(ui.max_rect().min, rect.size());
        ui.painter().add(
            egui::epaint::Shadow {
                offset: [0, 18],
                blur: 40,
                spread: 0,
                color: egui::Color32::from_black_alpha(160),
            }
            .as_shape(r, R_LG),
        );
        ui.painter().rect(
            r,
            R_LG,
            CARD,
            Stroke::new(1.0, LINE2),
            egui::StrokeKind::Inside,
        );
        let sr = Rect::from_min_size(r.min + vec2(10.0, 10.0), vec2(r.width() - 20.0, 36.0));
        let id = egui::Id::unique("branch-search");
        theme::field_frame(ui, sr, true, false);
        search_icon(ui, pos2(sr.left() + 18.0, sr.center().y), FG3);
        let edit = Rect::from_min_max(
            pos2(sr.left() + 26.0, sr.top()),
            pos2(sr.right() - 90.0, sr.bottom()),
        );
        let field = theme::text_field(
            ui,
            edit,
            id,
            &mut app.search,
            "Search branches",
            f(13.5),
            true,
        );
        field.request_focus();
        match &list {
            Ok(branches) => {
                let shown: Vec<&(String, String)> = branches
                    .iter()
                    .filter(|(b, _)| b.to_lowercase().contains(&q))
                    .collect();
                let count = match shown.len() {
                    1 => "1 branch".to_owned(),
                    n => format!("{n} branches"),
                };
                text(
                    ui,
                    pos2(sr.right() - 14.0, sr.center().y),
                    Align2::RIGHT_CENTER,
                    &count,
                    f(12.0),
                    FG3,
                );
                let lr = Rect::from_min_max(
                    pos2(r.left() + 6.0, sr.bottom() + 8.0),
                    pos2(r.right() - 6.0, r.bottom() - 6.0),
                );
                if shown.is_empty() {
                    text(
                        ui,
                        pos2(lr.center().x, lr.top() + 34.0),
                        Align2::CENTER_CENTER,
                        "No branch matches your search",
                        f(13.0),
                        FG3,
                    );
                }
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(lr));
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(&mut child, |ui| {
                        for (b, sha) in shown {
                            if branch_row(ui, b, sha, *b == app.s.branch) {
                                app.s.branch = b.clone();
                                app.s.commit.clear();
                                app.popup = false;
                            }
                        }
                    });
            }
            Err(e) => {
                text(
                    ui,
                    pos2(r.center().x, r.center().y),
                    Align2::CENTER_CENTER,
                    e,
                    f(13.0),
                    FG3,
                );
                if theme::link(
                    ui,
                    pos2(r.center().x, r.center().y + 26.0),
                    Align2::CENTER_CENTER,
                    "Try again",
                    true,
                ) {
                    app.refresh_branches(&ctx);
                }
            }
        }
    });
    let outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| !resp.response.rect.contains(p) && !in_version_field(p));
    if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.popup = false;
    }
}

fn in_version_field(p: egui::Pos2) -> bool {
    Rect::from_min_size(
        pos2(PAD + 16.0, PAD + 58.0 + 34.0),
        vec2(WIDTH - 2.0 * PAD - 32.0, 52.0),
    )
    .contains(p)
}

fn branch_row(ui: &mut Ui, branch: &str, sha: &str, selected: bool) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), 40.0), egui::Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 12.0, ACCENT_SOFT);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 12.0, SUNK);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    branch_icon(
        ui,
        pos2(rect.left() + 18.0, rect.center().y),
        if selected { ACCENT_FG } else { FG3 },
    );
    text_fit(
        ui,
        pos2(rect.left() + 36.0, rect.center().y - 7.0),
        Align2::LEFT_CENTER,
        branch,
        fsb(13.0),
        FG,
        rect.width() - 110.0,
    );
    text(
        ui,
        pos2(rect.left() + 36.0, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        &sha[..7.min(sha.len())],
        mono(11.0),
        FG3,
    );
    if branch == "dev" {
        badge(
            ui,
            pos2(rect.right() - 10.0, rect.center().y),
            "default",
            ACCENT_FG,
            ACCENT_SOFT,
        );
    }
    resp.clicked()
}

/// A path with the home folder shown as ~.
fn home_short(path: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(std::path::Path::to_path_buf))
    {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

pub fn open_folder(dir: &str) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

/// The server in a console window of its own. The window closes when the server ends with 0
/// (`/stop`, or the builder stopping it for an install) and waits for a key after an error or
/// a crash, so its last messages can still be read.
#[cfg(windows)]
fn start_windows(dir: &std::path::Path, binary: &std::path::Path) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    // cmd keeps the quotes of a /C line that does not start with one.
    std::process::Command::new("cmd")
        .raw_arg(format!(
            "/C title Soulshale& \"{}\" || pause",
            binary.display()
        ))
        .current_dir(dir)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .is_ok()
}

#[cfg(not(windows))]
fn start_windows(_dir: &std::path::Path, _binary: &std::path::Path) -> bool {
    false
}

/// Starts the server in a terminal window of its own, in the server folder.
pub fn start_server(binary: &std::path::Path) -> Result<(), String> {
    let dir = binary.parent().ok_or("No server folder")?;
    let started = if cfg!(windows) {
        start_windows(dir, binary)
    } else if cfg!(target_os = "macos") {
        let script = format!(
            "tell application \"Terminal\" to do script \"cd '{}' && ./soulshale\"",
            dir.display().to_string().replace('\'', "'\\''")
        );
        std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .is_ok()
    } else {
        let terminals: [(&str, &[&str]); 5] = [
            ("x-terminal-emulator", &["-e"]),
            ("gnome-terminal", &["--"]),
            ("konsole", &["-e"]),
            ("xfce4-terminal", &["-x"]),
            ("xterm", &["-e"]),
        ];
        terminals.iter().any(|(t, args)| {
            crate::proc::which(t).is_some()
                && std::process::Command::new(t)
                    .args(*args)
                    .arg(binary)
                    .current_dir(dir)
                    .spawn()
                    .is_ok()
        })
    };
    if started {
        Ok(())
    } else {
        Err("No terminal found to start the server in; start it from the folder.".to_owned())
    }
}
