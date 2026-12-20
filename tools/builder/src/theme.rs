//! Colours, fonts and the few drawn widgets of the window: the dark theme of the Soulshale
//! website (flat surfaces, Inter, large radii, pill buttons, a light pill as the strong element
//! and violet as the accent).

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect,
    Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use std::sync::Arc;

pub const PAGE: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0b, 0x0d);
pub const SUNK: Color32 = Color32::from_rgb(0x17, 0x17, 0x1b);
pub const LINE: Color32 = Color32::from_rgb(0x23, 0x23, 0x28);
pub const LINE2: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x40);
pub const FG: Color32 = Color32::from_rgb(0xf5, 0xf5, 0xf7);
pub const FG2: Color32 = Color32::from_rgb(0xc7, 0xc7, 0xcc);
pub const FG3: Color32 = Color32::from_rgb(0xa1, 0xa1, 0xa8);
pub const OK: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
pub const ACCENT: Color32 = Color32::from_rgb(0x7c, 0x4d, 0xff);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x8f, 0x66, 0xff);
pub const ACCENT_FG: Color32 = Color32::from_rgb(0xb9, 0xa1, 0xff);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x24, 0x1a, 0x4d);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);
pub const DANGER_SOFT: Color32 = Color32::from_rgb(0x3a, 0x14, 0x17);
pub const CARD: Color32 = Color32::from_rgb(0x1c, 0x1c, 0x21);
pub const COLUMN: Color32 = Color32::from_rgb(0x11, 0x11, 0x14);
pub const BTN_BG: Color32 = FG;
pub const BTN_BG_HOVER: Color32 = Color32::WHITE;
pub const BTN_FG: Color32 = Color32::BLACK;

/// Radii of the theme (`--radius-sm`, `--radius-lg`).
pub const R_SM: f32 = 10.0;
pub const R_LG: f32 = 18.0;
const PILL: CornerRadius = CornerRadius::same(255);

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let font = |bytes: &'static [u8]| Arc::new(FontData::from_static(bytes));
    fonts.font_data.insert(
        "inter".into(),
        font(include_bytes!("../assets/Inter-Regular.ttf")),
    );
    fonts.font_data.insert(
        "inter-md".into(),
        font(include_bytes!("../assets/Inter-Medium.ttf")),
    );
    fonts.font_data.insert(
        "inter-sb".into(),
        font(include_bytes!("../assets/Inter-SemiBold.ttf")),
    );
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (name, key) in [("md", "inter-md"), ("sb", "inter-sb")] {
        let mut list = vec![key.to_string()];
        list.extend(fallback.iter().cloned());
        fonts.families.insert(FontFamily::Name(name.into()), list);
    }
    if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
        list.insert(0, "inter".into());
    }
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::dark();
    v.panel_fill = PAGE;
    v.window_fill = BG;
    v.extreme_bg_color = BG;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.text_cursor.stroke = Stroke::new(1.5, ACCENT_FG);
    v.override_text_color = Some(FG);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE2);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, LINE2);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(egui::TextStyle::Body, f(14.0));
        s.text_styles.insert(egui::TextStyle::Button, fm(14.0));
        s.text_styles.insert(egui::TextStyle::Monospace, mono(11.5));
        s.spacing.scroll.bar_width = 6.0;
    });
}

pub fn f(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn fm(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("md".into()))
}
pub fn fsb(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("sb".into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn text(ui: &Ui, pos: Pos2, align: Align2, s: &str, font: FontId, color: Color32) -> Rect {
    ui.painter().text(pos, align, s, font, color)
}

/// Text cut with an ellipsis to fit `width`.
pub fn text_fit(
    ui: &Ui,
    pos: Pos2,
    align: Align2,
    s: &str,
    font: FontId,
    color: Color32,
    width: f32,
) {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let rect = align.anchor_size(pos, galley.size());
    ui.painter().galley(rect.min, galley, color);
}

/// Wrapped text; returns its height.
pub fn wrap(ui: &Ui, pos: Pos2, width: f32, s: &str, font: FontId, color: Color32) -> f32 {
    let galley = ui.painter().layout(s.to_owned(), font, color, width);
    let h = galley.size().y;
    ui.painter().galley(pos, galley, color);
    h
}

pub fn card(ui: &Ui, rect: Rect) {
    ui.painter()
        .rect(rect, R_LG, BG, Stroke::new(1.0, LINE), StrokeKind::Inside);
}

pub fn tinted_card(ui: &Ui, rect: Rect, ok: bool) {
    let (fill, line) = if ok {
        (OK.gamma_multiply(0.08), OK.gamma_multiply(0.35))
    } else {
        (DANGER_SOFT, DANGER.gamma_multiply(0.45))
    };
    ui.painter()
        .rect(rect, R_LG, fill, Stroke::new(1.0, line), StrokeKind::Inside);
}

pub fn check(ui: &Ui, c: Pos2, s: f32, color: Color32) {
    ui.painter().line(
        vec![
            c + vec2(-0.45, 0.0) * s,
            c + vec2(-0.12, 0.33) * s,
            c + vec2(0.48, -0.35) * s,
        ],
        Stroke::new(s * 0.16, color),
    );
}

pub fn cross(ui: &Ui, c: Pos2, s: f32, color: Color32) {
    let st = Stroke::new(s * 0.16, color);
    ui.painter()
        .line_segment([c + vec2(-0.35, -0.35) * s, c + vec2(0.35, 0.35) * s], st);
    ui.painter()
        .line_segment([c + vec2(0.35, -0.35) * s, c + vec2(-0.35, 0.35) * s], st);
}

pub fn chevron(ui: &Ui, c: Pos2, s: f32, color: Color32, up: bool) {
    let d = if up { -1.0 } else { 1.0 };
    ui.painter().line(
        vec![
            c + vec2(-0.5, -0.25 * d) * s,
            c + vec2(0.0, 0.25 * d) * s,
            c + vec2(0.5, -0.25 * d) * s,
        ],
        Stroke::new(1.6, color),
    );
}

pub fn chevron_right(ui: &Ui, c: Pos2, s: f32, color: Color32) {
    ui.painter().line(
        vec![
            c + vec2(-0.25, -0.5) * s,
            c + vec2(0.25, 0.0) * s,
            c + vec2(-0.25, 0.5) * s,
        ],
        Stroke::new(1.6, color),
    );
}

pub fn branch_icon(ui: &Ui, c: Pos2, color: Color32) {
    let st = Stroke::new(1.6, color);
    let p = ui.painter();
    p.circle_stroke(c + vec2(-4.0, -6.0), 2.2, st);
    p.circle_stroke(c + vec2(-4.0, 6.0), 2.2, st);
    p.circle_stroke(c + vec2(4.5, -3.0), 2.2, st);
    p.line_segment([c + vec2(-4.0, -3.8), c + vec2(-4.0, 3.8)], st);
    p.line(
        vec![c + vec2(4.5, -0.8), c + vec2(4.5, 1.0), c + vec2(-3.0, 4.2)],
        st,
    );
}

pub fn folder_icon(ui: &Ui, c: Pos2, color: Color32) {
    ui.painter().line(
        vec![
            c + vec2(-7.5, -5.0),
            c + vec2(-2.5, -5.0),
            c + vec2(-0.5, -3.0),
            c + vec2(7.5, -3.0),
            c + vec2(7.5, 5.5),
            c + vec2(-7.5, 5.5),
            c + vec2(-7.5, -5.0),
        ],
        Stroke::new(1.6, color),
    );
}

pub fn search_icon(ui: &Ui, c: Pos2, color: Color32) {
    let st = Stroke::new(1.6, color);
    ui.painter().circle_stroke(c + vec2(-1.0, -1.0), 5.0, st);
    ui.painter()
        .line_segment([c + vec2(2.8, 2.8), c + vec2(6.5, 6.5)], st);
}

fn arc(ui: &Ui, c: Pos2, r: f32, from: f32, to: f32, stroke: Stroke) {
    let pts: Vec<Pos2> = (0..=24)
        .map(|i| {
            let a = (from + (to - from) * i as f32 / 24.0).to_radians();
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    ui.painter().line(pts, stroke);
}

/// State of a step or tool.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum St {
    Wait,
    Run,
    Done,
    Skip,
    Fail,
}

pub fn state_icon(ui: &Ui, c: Pos2, st: St) {
    let p = ui.painter();
    match st {
        St::Done => {
            p.circle_filled(c, 10.0, OK.gamma_multiply(0.18));
            check(ui, c, 11.0, OK);
        }
        St::Run => {
            p.circle_stroke(c, 8.0, Stroke::new(2.2, LINE2));
            let t = ui.input(|i| i.time) as f32 * 360.0;
            arc(ui, c, 8.0, t, t + 210.0, Stroke::new(2.4, ACCENT_FG));
            ui.ctx().request_repaint();
        }
        St::Wait => {
            p.circle_stroke(c, 8.0, Stroke::new(1.5, LINE2));
        }
        St::Skip => {
            p.circle_stroke(c, 8.0, Stroke::new(1.5, LINE));
            p.line_segment(
                [c + vec2(-3.5, 0.0), c + vec2(3.5, 0.0)],
                Stroke::new(1.5, LINE2),
            );
        }
        St::Fail => {
            p.circle_filled(c, 10.0, DANGER_SOFT);
            cross(ui, c, 10.0, DANGER);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Primary,
    Secondary,
}

pub fn pill(ui: &mut Ui, label: &str, kind: Btn, rect: Rect, enabled: bool) -> Response {
    let resp = ui.allocate_rect(
        rect,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hover = enabled && resp.hovered();
    let (fill, stroke, color) = match kind {
        Btn::Primary => (
            if hover { BTN_BG_HOVER } else { BTN_BG },
            Stroke::NONE,
            BTN_FG,
        ),
        Btn::Secondary => (if hover { SUNK } else { CARD }, Stroke::new(1.0, LINE2), FG),
    };
    let alpha = if enabled { 1.0 } else { 0.4 };
    ui.painter().rect(
        rect,
        PILL,
        fill.gamma_multiply(alpha),
        stroke,
        StrokeKind::Inside,
    );
    let font = if kind == Btn::Primary {
        fsb(14.0)
    } else {
        fm(14.0)
    };
    text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        color.gamma_multiply(alpha),
    );
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// The frame of a field (`--bg` with a `--line-2` ring, the accent ring when focused or open).
pub fn field_frame(ui: &Ui, rect: Rect, active: bool, hovered: bool) {
    let ring = if active {
        ACCENT
    } else if hovered {
        FG3.gamma_multiply(0.6)
    } else {
        LINE2
    };
    ui.painter()
        .rect(rect, R_SM, BG, Stroke::new(1.0, ring), StrokeKind::Inside);
}

/// An Off/On choice at the right end of `row`; returns the new value when it was changed.
pub fn on_off(ui: &mut Ui, row: Rect, on: bool, enabled: bool) -> Option<bool> {
    let r = Rect::from_min_size(
        pos2(row.right() - 120.0, row.center().y - 15.0),
        vec2(120.0, 30.0),
    );
    segmented(ui, r, &["Off", "On"], usize::from(on), enabled)
        .map(|i| i == 1)
        .filter(|v| *v != on)
}

/// A segmented choice (dark track, the chosen item a light pill); returns the clicked index.
pub fn segmented(
    ui: &mut Ui,
    rect: Rect,
    items: &[&str],
    sel: usize,
    enabled: bool,
) -> Option<usize> {
    ui.painter().rect_filled(rect, PILL, SUNK);
    let widths = segment_widths(ui, rect.width(), items);
    let alpha = if enabled { 1.0 } else { 0.4 };
    let mut clicked = None;
    let mut left = rect.left();
    for (i, it) in items.iter().enumerate() {
        let w = widths[i];
        let cell = Rect::from_min_size(pos2(left, rect.top()), vec2(w, rect.height()));
        left += w;
        let resp = ui.allocate_rect(
            cell,
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let r = cell.shrink(3.0);
        if i == sel {
            ui.painter()
                .rect_filled(r, PILL, BTN_BG.gamma_multiply(alpha));
            text_fit(
                ui,
                r.center(),
                Align2::CENTER_CENTER,
                it,
                fsb(13.0),
                BTN_FG,
                r.width() - 12.0,
            );
        } else {
            let color = if enabled && resp.hovered() { FG } else { FG2 };
            text_fit(
                ui,
                r.center(),
                Align2::CENTER_CENTER,
                it,
                fm(13.0),
                color.gamma_multiply(alpha),
                r.width() - 12.0,
            );
        }
        if enabled && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if enabled && resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// Equal cells; if a label does not fit its cell, each gets its label's width and an equal share
/// of the rest.
fn segment_widths(ui: &Ui, total: f32, items: &[&str]) -> Vec<f32> {
    let n = items.len().max(1) as f32;
    let text: Vec<f32> = items
        .iter()
        .map(|it| {
            ui.painter()
                .layout_no_wrap((*it).to_owned(), fsb(13.0), FG)
                .size()
                .x
                + 18.0
        })
        .collect();
    let equal = total / n;
    let sum: f32 = text.iter().sum();
    if text.iter().all(|t| *t <= equal) || sum >= total {
        return vec![equal; items.len()];
    }
    let share = (total - sum) / n;
    text.iter().map(|t| t + share).collect()
}

pub fn progress(ui: &Ui, rect: Rect, frac: f32) {
    ui.painter().rect_filled(rect, PILL, SUNK);
    let w = (rect.width() * frac.clamp(0.0, 1.0)).max(rect.height());
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, vec2(w, rect.height())),
        PILL,
        ACCENT,
    );
}

pub fn badge(ui: &Ui, right_center: Pos2, s: &str, fg: Color32, bg: Color32) -> Rect {
    let galley = ui.painter().layout_no_wrap(s.to_owned(), fm(11.5), fg);
    let size = vec2(galley.size().x + 16.0, 20.0);
    let rect = Rect::from_min_size(pos2(right_center.x - size.x, right_center.y - 10.0), size);
    ui.painter().rect_filled(rect, PILL, bg);
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        fg,
    );
    rect
}

/// A clickable text link; returns whether it was clicked.
pub fn link(ui: &mut Ui, pos: Pos2, align: Align2, s: &str, enabled: bool) -> bool {
    // The colour is given when painting (hover, disabled).
    let galley = ui
        .painter()
        .layout_no_wrap(s.to_owned(), fm(13.0), Color32::PLACEHOLDER);
    let rect = align.anchor_size(pos, galley.size());
    let resp = ui.allocate_rect(
        rect.expand(4.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let color = if !enabled {
        ACCENT_FG.gamma_multiply(0.4)
    } else if resp.hovered() {
        ACCENT_HOVER.lerp_to_gamma(Color32::WHITE, 0.5)
    } else {
        ACCENT_FG
    };
    ui.painter().galley(rect.min, galley, color);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}

/// A quiet link (grey, small, cut to `width`); returns whether it was clicked.
pub fn link_fit(ui: &mut Ui, pos: Pos2, align: Align2, s: &str, width: f32, enabled: bool) -> bool {
    let mut job =
        egui::text::LayoutJob::simple_singleline(s.to_owned(), f(12.0), Color32::PLACEHOLDER);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let rect = align.anchor_size(pos, galley.size());
    let resp = ui.allocate_rect(
        rect.expand(3.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let color = if enabled && resp.hovered() { FG } else { FG3 };
    ui.painter().galley(rect.min, galley, color);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}

/// A warning triangle with an exclamation mark around `c`.
pub fn warning_icon(ui: &Ui, c: Pos2, color: Color32) {
    let p = ui.painter();
    let pts = vec![
        c + vec2(0.0, -10.0),
        c + vec2(11.0, 9.0),
        c + vec2(-11.0, 9.0),
    ];
    p.add(egui::Shape::closed_line(pts, Stroke::new(1.8, color)));
    p.line_segment(
        [c + vec2(0.0, -3.5), c + vec2(0.0, 2.5)],
        Stroke::new(2.0, color),
    );
    p.circle_filled(c + vec2(0.0, 5.8), 1.2, color);
}

/// A gear (Settings) around `c`.
pub fn gear_icon(ui: &Ui, c: Pos2, color: Color32) {
    let p = ui.painter();
    let stroke = Stroke::new(1.6, color);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::TAU / 8.0;
        let d = vec2(a.cos(), a.sin());
        p.line_segment([c + d * 6.0, c + d * 8.6], Stroke::new(2.6, color));
    }
    p.circle_stroke(c, 6.0, stroke);
    p.circle_stroke(c, 2.4, stroke);
}

/// A text field without a frame of its own, for a rect inside a drawn field frame.
pub fn text_field(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    value: &mut String,
    hint: &str,
    font: FontId,
    enabled: bool,
) -> Response {
    let inner = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.top()),
        pos2(rect.right() - 12.0, rect.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let edit = egui::TextEdit::singleline(value)
        .id(id)
        .frame(egui::Frame::NONE)
        .hint_text(egui::RichText::new(hint).color(FG3))
        .font(font)
        .text_color(FG)
        .desired_width(inner.width());
    child.add_enabled(enabled, edit)
}
