//! `soulshale pregen`: chunk pregeneration ([`crate::operator::pregen`]). `start` shows the
//! area, its chunks and the disk space it may take and waits for `confirm`; `status` shows the
//! progress with clicks to pause, continue and cancel.

use soulshale_data::names;
use std::sync::atomic::Ordering;

use soulshale_command::Parsed;
use soulshale_command::error::CommandError;
use soulshale_command_exec::syntax::{CommandId, SoulshaleOp};
use soulshale_protocol::text::{Component, style};

use super::admin_cmd::{reply, reply_all};
use super::soulshale_cmd::{arg, count, err, err_hint, short, t, value, world_arg};
use super::source::{CommandSource, SourceKind};
use crate::global::Global;
use crate::operator::pregen::{self, Area, Shape, Spec};
use crate::world::WorldId;

/// Radius in blocks of `start` without one.
const DEFAULT_RADIUS: i32 = 1000;

/// Runs a `soulshale pregen` subcommand.
pub(super) fn run(
    op: SoulshaleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    global: &Global,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let world = world_arg(parsed, global)?;
    let jobs = &frame.operator.pregen;
    let none = || style::text(t("pregen.none", "No pregeneration is running.", vec![]));
    let n = match op {
        SoulshaleOp::PregenStart => return start(parsed, source, global, frame, world),
        SoulshaleOp::PregenConfirm => return confirm(source, frame),
        SoulshaleOp::PregenPause | SoulshaleOp::PregenResume => {
            let pause = op == SoulshaleOp::PregenPause;
            let n = jobs.set_paused(world, pause);
            jobs.save(frame.operator.dir());
            let line = if n == 0 {
                none()
            } else if pause {
                style::text(t(
                    "pregen.paused",
                    "Paused %s pregenerations.",
                    vec![value(n.to_string())],
                ))
            } else {
                style::text(t(
                    "pregen.resumed",
                    "Continued %s pregenerations.",
                    vec![value(n.to_string())],
                ))
            };
            reply(source, line);
            n
        }
        SoulshaleOp::PregenCancel => {
            let n = jobs.cancel(world);
            let line = if n == 0 {
                none()
            } else {
                style::text(t(
                    "pregen.cancelling",
                    "Cancelling %s pregenerations.",
                    vec![value(n.to_string())],
                ))
            };
            reply(source, line);
            n
        }
        _ => {
            let list = jobs.list();
            let mut lines = vec![style::title(t("pregen", "Pregeneration", vec![]))];
            if list.is_empty() {
                lines.push(none());
            }
            lines.extend(list.iter().flat_map(|job| status_lines(job)));
            reply_all(source, lines);
            list.len()
        }
    };
    Ok(i32::try_from(n).unwrap_or(i32::MAX))
}

/// A running pregeneration: world, percent and chunks; rate, time left, disk space and what
/// can be done with it.
fn status_lines(job: &pregen::Job) -> [Component; 2] {
    let done = job.done.load(Ordering::Relaxed).min(job.total);
    let permille = done.saturating_mul(1000) / job.total.max(1);
    let paused = job.paused.load(Ordering::Relaxed);
    let mut parts = vec![
        style::value(short(&job.dimension)),
        style::value(format!("{}.{}%", permille / 10, permille % 10)),
        style::text(t(
            "pregen.progress",
            "%s of %s chunks",
            vec![count(done), count(job.total)],
        )),
    ];
    if paused {
        parts.push(style::text(Component::text("paused")));
    }
    if job.idle {
        parts.push(style::text(Component::text("idle")));
    }
    let line = style::hover(
        style::joined(parts),
        Component::text(format!(
            "{} of radius {} chunks around chunk {} {}\n{} chunks existed already\n{} chunks \
             could not be loaded",
            job.area.shape.name(),
            job.area.radius,
            job.area.center.0,
            job.area.center.1,
            style::number(job.skipped.load(Ordering::Relaxed)),
            style::number(job.failed.load(Ordering::Relaxed)),
        )),
    );
    let mut details = pregen::rate_parts(job, !paused);
    let click = |label: &str, sub: &str| {
        let command = format!("/soulshale pregen {sub} {}", job.dimension);
        style::fill(
            Component::text(label),
            &command,
            Component::text(format!("Fills in {command}")),
        )
    };
    details.push(if paused {
        click("continue", "continue")
    } else {
        click("pause", "pause")
    });
    details.push(click("cancel", "cancel"));
    [line, style::joined(details)]
}

/// The words of the command line after the world (or after `start`): the literal options.
fn option_words(parsed: &Parsed<CommandId>) -> Vec<&str> {
    let input = parsed.input.as_str();
    let from = parsed
        .args
        .iter()
        .find(|a| a.name == "world")
        .map(|a| a.range.end)
        .or_else(|| {
            input
                .rfind("pregen start")
                .map(|i| i + "pregen start".len())
        })
        .unwrap_or(input.len());
    input.get(from..).unwrap_or("").split_whitespace().collect()
}

/// `soulshale pregen start ...`: the area, its chunks and the disk space it may take, kept for
/// `confirm`.
fn start(
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    global: &Global,
    frame: &std::sync::Arc<crate::frame::Frame>,
    world: Option<WorldId>,
) -> Result<i32, CommandError> {
    let world = world.unwrap_or(source.world);
    if frame.operator.pregen.of(world).is_some() {
        return Err(err(
            "pregen.running",
            "This world is being pregenerated already.",
        ));
    }
    let words = option_words(parsed);
    let has = |word: &str| words.contains(&word);
    let dimension = global.world.dimensions.name_or_overworld(world).to_owned();
    let spawn = || {
        if dimension == names::dimension::OVERWORLD {
            let spawn = global.systems.game.spawn();
            (
                soulshale_base::math::floor(spawn.x),
                soulshale_base::math::floor(spawn.z),
            )
        } else {
            (0, 0)
        }
    };
    let center = match parsed.args.coordinates("center") {
        Some(c) => {
            let pos = super::exec::resolve_position(source, c);
            Some((
                soulshale_base::math::floor(pos.x),
                soulshale_base::math::floor(pos.z),
            ))
        }
        None if has("spawn") => Some(spawn()),
        None if source.world == world && matches!(source.kind, SourceKind::Player { .. }) => {
            Some((
                soulshale_base::math::floor(source.pos.x),
                soulshale_base::math::floor(source.pos.z),
            ))
        }
        None => None,
    };
    let center = center.unwrap_or_else(spawn);
    let radius = parsed.args.int("radius").copied();
    let chunks = has("chunks");
    let shape = if has("circle") {
        Shape::Circle
    } else {
        Shape::Square
    };
    let border = has("worldborder");
    let source = source.clone();
    let queued = frame.run_in_world(world, move |w| {
        let level_border = &w.level().border;
        // The border's square, or the radius in blocks (or chunks); both to whole chunks.
        let (center, blocks, shape) = if border {
            (
                (
                    soulshale_base::math::floor(level_border.center_x()),
                    soulshale_base::math::floor(level_border.center_z()),
                ),
                level_border.size() / 2.0,
                Shape::Square,
            )
        } else {
            let r = f64::from(radius.unwrap_or(DEFAULT_RADIUS));
            (center, if chunks { r * 16.0 } else { r }, shape)
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "clamped to the largest radius first"
        )]
        let radius = (blocks / 16.0)
            .ceil()
            .clamp(1.0, f64::from(pregen::MAX_RADIUS)) as i32;
        let area = Area {
            center: (center.0 >> 4, center.1 >> 4),
            radius,
            shape,
        };
        let spec = Spec::new(world, area);
        let who = match &source.kind {
            SourceKind::Player { uuid, .. } => Some(*uuid),
            _ => None,
        };
        w.frame().operator.pregen.ask(who, spec);
        let anvil = pregen::is_anvil(&w.data.dir().join("region"));
        reply_all(
            &source,
            estimate_lines(&w.frame().global, &spec, center, anvil),
        );
    });
    if !queued {
        return Err(super::soulshale_cmd::not_running());
    }
    Ok(1)
}

/// What `start` shows before `confirm`.
fn estimate_lines(global: &Global, spec: &Spec, center: (i32, i32), anvil: bool) -> Vec<Component> {
    let dimension = global.world.dimensions.name_or_overworld(spec.world);
    let total = spec.area.total();
    let bytes = total.saturating_mul(pregen::bytes_per_chunk(dimension, anvil));
    let area = format!(
        "{}, radius {} chunks around {} {}",
        spec.area.shape.name(),
        style::number(u64::from(spec.area.radius.unsigned_abs())),
        center.0,
        center.1
    );
    let confirm = "/soulshale pregen confirm";
    vec![
        style::title(t("pregen", "Pregeneration", vec![])),
        style::field(
            t("pregen.world", "World", vec![]),
            style::value(short(dimension)),
        ),
        style::field(t("pregen.area", "Area", vec![]), style::value(area)),
        style::field(
            t("pregen.chunks", "Chunks", vec![]),
            style::value(style::number(total)),
        ),
        style::hover(
            style::field(
                t("pregen.disk", "Disk space", vec![]),
                style::value(format!("about {}", crate::diagnostics::bytes(bytes))),
            ),
            Component::text(
                "An estimate for new chunks, chunks that exist already are skipped and take no \
                 new space",
            ),
        ),
        style::text(t(
            "pregen.confirm",
            "Type %s within 60 seconds to start it.",
            vec![arg(style::command(confirm))],
        )),
    ]
}

/// `soulshale pregen confirm`: starts what `start` showed this source.
fn confirm(
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let who = match &source.kind {
        SourceKind::Player { uuid, .. } => Some(*uuid),
        _ => None,
    };
    let spec = frame.operator.pregen.confirm(who).ok_or_else(|| {
        err_hint(
            t(
                "pregen.unconfirmed",
                "There is no pregeneration to confirm.",
                vec![],
            ),
            t(
                "pregen.unconfirmed.hint",
                "Type %s first.",
                vec![arg(style::command("/soulshale pregen start"))],
            ),
        )
    })?;
    let source = source.clone();
    let handle = frame
        .handle
        .get()
        .ok_or_else(super::soulshale_cmd::not_running)?;
    handle.run_global(move |server| {
        let line = match pregen::start(server, spec, Some(source.clone())) {
            Ok(job) => style::hover(
                style::text(t(
                    "pregen.started",
                    "Pregenerating %s chunks of %s.",
                    vec![count(job.total), value(short(&job.dimension))],
                )),
                Component::text(
                    "Progress every 30 seconds, /soulshale pregen status shows it at any time",
                ),
            ),
            Err(pregen::StartError::Running) => style::error(t(
                "pregen.running",
                "This world is being pregenerated already.",
                vec![],
            )),
            Err(pregen::StartError::Cancelled) => style::error(t(
                "pregen.prevented",
                "A plugin prevented the pregeneration.",
                vec![],
            )),
        };
        reply(&source, line);
    });
    Ok(1)
}
