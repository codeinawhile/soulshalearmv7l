//! Plugin world generators that failed (#710, #714): every operator is told once per failure,
//! also one who joins later, and a player in such a world gets a short notice once per entry.
//! Checked once a second; without failures that costs one lock of an empty list.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use soulshale_plugin_host::GeneratorFailure;
use soulshale_protocol::SharedPacket;
use soulshale_protocol::packets::play::clientbound::SystemChat;
use soulshale_protocol::text::{Arg, Component, style};

use crate::global::Global;
use crate::world::WorldId;

/// What each online player was told.
#[derive(Debug, Default)]
pub(crate) struct Notices {
    told: Mutex<HashMap<u128, Told>>,
}

#[derive(Debug, Default)]
struct Told {
    /// The worlds whose failure this operator was told about.
    failures: Vec<String>,
    /// The failed world the player was last noticed in; `None` once outside of one.
    inside: Option<WorldId>,
}

/// A text of these notices: key `soulshale.generator_failed.<key>`, English fallback.
fn t(key: &str, fallback: &str, args: Vec<Arg>) -> Component {
    Component::translatable_args(format!("soulshale.generator_failed.{key}"), args)
        .fallback(fallback)
}

fn faulty(text: &str) -> Arg {
    Arg::Component(Box::new(style::faulty(text)))
}

/// Tells the operators and the players in failed worlds what they were not told yet.
pub(crate) fn tick(global: &Global, frame: &std::sync::Arc<crate::frame::Frame>, tick: u64) {
    if !tick.is_multiple_of(20) {
        return;
    }
    let failures = global.plugin.plugins.generator_failures();
    let mut told = frame
        .operator
        .generator_notices
        .told
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if failures.is_empty() {
        told.clear();
        return;
    }
    let players = global.roster.players.snapshot();
    told.retain(|uuid, _| players.iter().any(|p| p.uuid.0 == *uuid));
    for player in &players {
        let entry = told.entry(player.uuid.0).or_default();
        let mut lines = Vec::new();
        if global.roster.access.op_level(player.uuid.0).is_some() {
            for failure in &failures {
                if !entry.failures.contains(&failure.world) {
                    entry.failures.push(failure.world.clone());
                    lines.extend(global.roster.chat.look.answer(operator_message(failure)));
                }
            }
        }
        let here = global.world.dimensions.name(player.world);
        if !failures.iter().any(|f| Some(f.world.as_str()) == here) {
            entry.inside = None;
        } else if entry.inside != Some(player.world) {
            entry.inside = Some(player.world);
            if lines.is_empty() {
                lines.push(global.roster.chat.look.message(player_notice()));
            }
        }
        if lines.is_empty() {
            continue;
        }
        let accepts = player
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .accepts_system(false);
        if accepts {
            for content in lines {
                let packet = SharedPacket::of(&SystemChat {
                    content,
                    overlay: false,
                });
                player.sink.send_shared(&packet);
            }
        }
    }
}

/// The operators' message: which plugin, which world, what it means and what to do.
fn operator_message(failure: &GeneratorFailure) -> Vec<Component> {
    let clicks = style::joined([
        style::fill(
            Component::text("restart"),
            "/soulshale restart ",
            Component::text("Fills in /soulshale restart"),
        ),
        style::run(
            Component::text("plugins"),
            "/soulshale plugins",
            Component::text("Click to show the plugins and their state"),
        ),
    ]);
    vec![
        style::title(t("title", "World generator failed", vec![])),
        style::hover(
            style::error(t(
                "operator",
                "The world generator of plugin %s failed in world %s.",
                vec![faulty(&failure.plugin), faulty(&failure.world)],
            )),
            Component::text(format!(
                "{}\nPlugin: {} (registered by {})",
                failure.what, failure.plugin, failure.host
            )),
        ),
        style::text(t(
            "meaning",
            "No new chunks are generated there until the next restart, saved chunks still \
             load and the other worlds are not affected.",
            vec![],
        )),
        style::text(t(
            "action",
            "Check the plugin's errors in the server log or update it, then restart the server.",
            vec![],
        )),
        clicks,
    ]
}

/// The short notice for players in the world.
fn player_notice() -> Component {
    style::error(t(
        "player",
        "New terrain cannot be generated in this world right now, explored areas are fine.",
        vec![],
    ))
}
