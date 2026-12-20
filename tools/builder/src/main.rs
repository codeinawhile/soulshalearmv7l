//! Soulshale Builder: a small window that builds a Soulshale version (a branch, optionally a
//! commit) into a server folder, optionally with the matching Open Bukkit Layer, and sets up
//! everything the build needs in the user's profile (docs/builder.md).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod estimate;
mod fit;
mod fsx;
mod layer;
mod net;
mod proc;
mod progress;
mod repo;
mod running;
mod settings;
mod source;
mod theme;
mod tools;
mod view;
mod worker;

use eframe::egui;

/// The project's logo (docs/assets/logo.svg).
const LOGO_SVG: &[u8] = include_bytes!("../../../docs/assets/logo.svg");

/// The logo rendered at `px` × `px`: premultiplied RGBA.
fn logo_pixels(px: u32) -> Option<resvg::tiny_skia::Pixmap> {
    let tree = resvg::usvg::Tree::from_data(
        LOGO_SVG,
        &resvg::usvg::Options::default(),
        &resvg::usvg::Resolvers::default(),
    )
    .ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
    let scale = px as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(pixmap)
}

pub fn logo_image(px: u32) -> egui::ColorImage {
    match logo_pixels(px) {
        Some(p) => egui::ColorImage::from_rgba_premultiplied([px as usize, px as usize], p.data()),
        None => egui::ColorImage::filled([1, 1], egui::Color32::TRANSPARENT),
    }
}

fn icon() -> egui::IconData {
    let Some(p) = logo_pixels(256) else {
        return egui::IconData::default();
    };
    let rgba = p
        .pixels()
        .iter()
        .flat_map(|c| {
            let c = c.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    egui::IconData {
        rgba,
        width: 256,
        height: 256,
    }
}

fn main() -> eframe::Result {
    // ureq's TLS uses the process's default provider; it fails only if one is already set. ring
    // has no post-quantum key exchange (hence deprecated), which public downloads do not need.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Soulshale Builder")
            .with_app_id("soulshale-builder")
            .with_inner_size([app::WIDTH, 640.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(icon()),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Soulshale Builder",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc)))
        }),
    )
}
