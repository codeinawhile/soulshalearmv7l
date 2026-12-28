//! Commands that go on in another world than the one their execution has: the line runs there
//! ([`forward_remote`]), with what it reads elsewhere read before ([`Read`]).
//!
//! Vanilla reads every level at once. Here a world that ticks beside the others does not reach
//! them, and the next command of a function may empty the slot a line copies from. So what a line
//! reads is read at once when its world is at hand, else in that world before anything the
//! execution sends there later (each world takes its work in the order it came); then the line
//! runs in its own world with it.

use std::sync::Arc;

use soulshale_command::argument::ArgValue;
use soulshale_command::error::CommandError;
use soulshale_command::selector::{EntitySelector, Order};
use soulshale_command::{Parsed, Stage};
use soulshale_game::item::ItemStack;
use soulshale_nbt::Tag;

use crate::engine::{self, Line, Mods, handle_error};
use crate::source::CommandSource;
use crate::syntax::{CommandId, DataOp, ExecuteOp, ItemOp, LootSource, LootTool, ModifySource};
use crate::{CommandFrame, Env, WorldId, data, data_cmd, functions, items, loot_cmd, select};

/// What a command read of an entity or a command storage before it ran in its own world.
#[derive(Debug)]
pub enum Read {
    /// The stacks of the source slots of `/item`, or the tool of `/loot`.
    Items(Result<Vec<ItemStack>, CommandError>),
    /// The source values of `/data modify`.
    Tags(Result<Vec<Tag>, CommandError>),
}

/// What a line reads that another world than its own may hold.
#[derive(Clone, Copy)]
enum Wanted<'a> {
    /// The source slots of `/item (replace|fill|override) ... from entity`.
    Slots(&'a EntitySelector),
    /// The source entity of `/data modify ... from|string entity`.
    Data(&'a EntitySelector),
    /// The source of `/data modify ... from|string storage`: one for all worlds, but the next
    /// command may change it.
    Storage,
    /// The `mainhand` or `offhand` (true) of the source of `/loot ... (fish|mine)`.
    Hand(bool),
    /// The victim of `/loot ... kill`: its drops, rolled in its world.
    Victim(&'a EntitySelector),
}

impl<'a> Wanted<'a> {
    fn of(parsed: &'a Parsed<CommandId>) -> Option<Self> {
        let args = &parsed.args;
        match parsed.command {
            CommandId::Item(ItemOp::Replace | ItemOp::Fill | ItemOp::Override) => {
                args.selector("source").map(Wanted::Slots)
            }
            CommandId::Data(DataOp::Modify(_, ModifySource::From | ModifySource::String)) => {
                match args.get("source")? {
                    ArgValue::Entity(selector) => Some(Wanted::Data(selector)),
                    ArgValue::Identifier(_) => Some(Wanted::Storage),
                    _ => None,
                }
            }
            CommandId::Loot {
                source: LootSource::Fish(tool) | LootSource::Mine(tool),
                ..
            } => match tool {
                LootTool::MainHand => Some(Wanted::Hand(false)),
                LootTool::OffHand => Some(Wanted::Hand(true)),
                LootTool::Empty | LootTool::Item => None,
            },
            CommandId::Loot {
                source: LootSource::Kill,
                ..
            } => args.selector("target").map(Wanted::Victim),
            _ => None,
        }
    }

    /// Whether the modifiers `left` before the command leave what it reads as it is now.
    fn settled(self, left: &[Stage<CommandId>]) -> bool {
        let (own, near) = match self {
            Wanted::Slots(s) | Wanted::Data(s) | Wanted::Victim(s) => (
                s.current_entity,
                matches!(s.order, Order::Nearest | Order::Furthest),
            ),
            Wanted::Storage => (false, false),
            Wanted::Hand(_) => (true, false),
        };
        left.iter().all(|stage| match stage.modifier {
            Some(CommandId::ExecuteIfFunction | CommandId::ExecuteUnlessFunction) => false,
            Some(CommandId::Execute(ExecuteOp::As | ExecuteOp::On(_) | ExecuteOp::Summon)) => !own,
            Some(CommandId::Execute(
                ExecuteOp::At
                | ExecuteOp::Positioned
                | ExecuteOp::PositionedAs
                | ExecuteOp::PositionedOver
                | ExecuteOp::Align
                | ExecuteOp::In,
            )) => !near,
            _ => true,
        })
    }

    /// The entities it reads, seen from the world of `env`; none when the command fails on its
    /// selector, which it then does in its own world.
    fn parts(self, source: &CommandSource, env: &Env<'_>) -> Vec<Part> {
        let found = match self {
            Wanted::Slots(s) if !s.world_limited => select::many(env, source, s),
            Wanted::Data(s) | Wanted::Victim(s) if !s.world_limited => {
                select::single(env, source, s).map(|t| vec![t])
            }
            Wanted::Hand(_) => {
                let own = source.entity.as_ref().map(|e| (e.uuid, e.world));
                return own.into_iter().map(Part::of).collect();
            }
            Wanted::Slots(_) | Wanted::Data(_) | Wanted::Victim(_) | Wanted::Storage => {
                return Vec::new();
            }
        };
        let found = found.unwrap_or_default();
        found.iter().map(|t| Part::of((t.uuid, t.world))).collect()
    }

    /// Reads the entity `uuid` in the world of `env`.
    fn read(self, uuid: u128, line: &Line, source: &CommandSource, env: &mut Env<'_>) -> Read {
        let args = &line.parsed.args;
        let id = select::find_uuid(&env.level.entities, uuid);
        match (self, id) {
            (Wanted::Slots(_), Some(id)) => {
                Read::Items(items::entity_stacks(args, "sourceSlots", id, source, env))
            }
            (Wanted::Hand(off), Some(id)) => {
                Read::Items(Ok(vec![loot_cmd::held(&env.level.entities, id, off)]))
            }
            (Wanted::Victim(_), Some(id)) => Read::Items(
                select::local(&env.level.entities, env.world, id)
                    .ok_or_else(|| CommandError::new("argument.entity.notfound.entity", vec![]))
                    .and_then(|victim| loot_cmd::kill_drops(&victim, source, env))
                    .map(|(drops, _)| drops),
            ),
            (Wanted::Victim(_), None) => Read::Items(Err(CommandError::new(
                "argument.entity.notfound.entity",
                vec![],
            ))),
            (Wanted::Slots(_) | Wanted::Hand(_), None) => Read::Items(Ok(Vec::new())),
            (Wanted::Data(_) | Wanted::Storage, _) => Read::Tags(
                id.ok_or_else(|| CommandError::new("argument.entity.notfound.entity", vec![]))
                    .and_then(|id| {
                        let world = env.world;
                        let target = data::DataTarget::Entity { uuid, id, world };
                        data_cmd::source_values(&target, args, env)
                    }),
            ),
        }
    }
}

/// One entity a line reads.
struct Part {
    uuid: u128,
    world: WorldId,
    read: Option<Read>,
}

impl Part {
    fn of((uuid, world): (u128, WorldId)) -> Part {
        Part {
            uuid,
            world,
            read: None,
        }
    }
}

/// A line on its way through the worlds it reads to its source's world.
struct Trip {
    line: Line,
    stage: usize,
    mods: Mods,
    source: CommandSource,
    parts: Vec<Part>,
    /// The worlds it went to so far.
    hops: u8,
}

/// Worlds after which a [`Trip`] stops following its players.
const MAX_HOPS: u8 = 16;

impl Trip {
    /// Reads the parts in the worlds at hand.
    fn read(&mut self, env: &mut Env<'_>) {
        let Some(wanted) = Wanted::of(&self.line.parsed) else {
            return;
        };
        for part in self.parts.iter_mut().filter(|p| p.read.is_none()) {
            if part.world != env.world && env.level_ref(part.world).is_none() {
                continue;
            }
            // A player that changed worlds first is read where it went.
            if part.world == env.world
                && self.hops < MAX_HOPS
                && select::find_uuid(&env.level.entities, part.uuid).is_none()
                && let Some(now) = items::moved_on(env.global, env.world, part.uuid)
            {
                part.world = now;
                continue;
            }
            let read = env.at(part.world, |env| {
                wanted.read(part.uuid, &self.line, &self.source, env)
            });
            part.read = Some(read);
        }
    }

    /// Goes to the next world to read in, or to the source's when all is read.
    fn go(mut self, frame: &dyn CommandFrame) {
        self.hops = self.hops.saturating_add(1);
        let own = self.source.world;
        let left = || self.parts.iter().filter(|p| p.read.is_none());
        let next = left().map(|p| p.world).find(|&w| w != own).unwrap_or(own);
        in_world(frame, next, move |env| self.arrive(env));
    }

    fn arrive(mut self, env: &mut Env<'_>) {
        self.read(env);
        if env.world != self.source.world || self.parts.iter().any(|p| p.read.is_none()) {
            return self.go(env.frame);
        }
        if !self.parts.is_empty() {
            self.source.read = Some(Arc::new(together(self.parts)));
        }
        engine::go_on(self.line, self.stage, self.mods, self.source, env);
    }
}

/// What the parts read, in their order.
fn together(parts: Vec<Part>) -> Read {
    let mut stacks = Vec::new();
    for read in parts.into_iter().filter_map(|p| p.read) {
        match read {
            Read::Items(Ok(read)) => stacks.extend(read),
            // `/data modify` reads a single entity.
            Read::Items(Err(_)) | Read::Tags(_) => return read,
        }
    }
    Read::Items(Ok(stacks))
}

/// Queues `f` as an execution on `world`, without other worlds at hand; false when the server or
/// the world is gone.
pub fn in_world(
    frame: &dyn CommandFrame,
    world: WorldId,
    f: impl FnOnce(&mut Env<'_>) + Send + 'static,
) -> bool {
    frame.run_in_world(world, move |w| {
        let (level, frame) = w.level_and_frame();
        let global = frame.parts();
        f(&mut Env {
            frame,
            level,
            global: &global,
            world,
            others: crate::OtherLevels::none(),
        });
    })
}

/// Runs `f` on `world`: at once when it is at hand, else there without waiting ([`in_world`]).
pub fn at_or_in(env: &mut Env<'_>, world: WorldId, f: impl FnOnce(&mut Env<'_>) + Send + 'static) {
    if env.level_ref(world).is_some() {
        env.at(world, f);
    } else {
        in_world(env.frame, world, f);
    }
}

/// Sends a command about to run off to a world it reads in that is not at hand; it runs once it
/// is back, and its result reaches `execute store` then. False when it can run now.
pub(crate) fn read_away(
    line: &Line,
    source: &CommandSource,
    mods: Mods,
    env: &mut Env<'_>,
) -> bool {
    let Some(wanted) = Wanted::of(&line.parsed).filter(|_| source.read.is_none()) else {
        return false;
    };
    let own = source.entity.as_ref().filter(|e| e.world == source.world);
    let local = match wanted {
        Wanted::Slots(s) | Wanted::Data(s) | Wanted::Victim(s) => {
            s.world_limited || s.current_entity && own.is_some()
        }
        Wanted::Hand(_) => own.is_some(),
        Wanted::Storage => true,
    };
    let worlds = env.global.world.dimensions.worlds();
    if local || worlds.into_iter().all(|w| env.has(w)) {
        return false;
    }
    let parts = env.at(source.world, |env| wanted.parts(source, env));
    if parts.iter().all(|p| env.has(p.world)) {
        return false;
    }
    let mut source = source.clone();
    if matches!(wanted, Wanted::Victim(_)) {
        source.killer = loot_cmd::killer(&source, env);
    }
    let mut trip = Trip {
        line: line.clone(),
        stage: line.parsed.stages.len(),
        mods,
        source,
        parts,
        hops: 0,
    };
    trip.read(env);
    trip.go(env.frame);
    true
}

/// Sources in another world than the execution's (after `execute in`, or a player that moved)
/// stay in this execution when that world is at hand ([`Env::at`], Vanilla's order). The
/// others continue there: the rest of the line from `stage` runs on that world's thread in an
/// execution of its own, without waiting, as cross-world work does. Their results still reach
/// `execute store` through their callbacks; a `return` there ends only that execution.
pub(crate) fn forward_remote(
    sources: Vec<CommandSource>,
    line: &Line,
    stage: usize,
    mods: Mods,
    env: &mut Env<'_>,
) -> Vec<CommandSource> {
    if sources.iter().all(|s| env.has(s.world)) {
        return sources;
    }
    let (local, remote): (Vec<_>, Vec<_>) = sources.into_iter().partition(|s| env.has(s.world));
    let line = match remote.first().map(|s| with_storage_read(line, s, env)) {
        None | Some(Ok(None)) => line.clone(),
        Some(Ok(Some(read))) => read,
        // The command itself comes next: it fails here as it would there.
        Some(Err(e)) if stage >= line.parsed.stages.len() => {
            for source in remote {
                handle_error(&source, env, &e, mods.forked);
                source.callback.fire(env, false, 0);
            }
            return local;
        }
        Some(Err(_)) => line.clone(),
    };
    let left = line.parsed.stages.get(stage..).unwrap_or_default();
    let wanted = Wanted::of(&line.parsed).filter(|w| w.settled(left));
    let kills = matches!(Wanted::of(&line.parsed), Some(Wanted::Victim(_)));
    for mut source in remote {
        if kills {
            source.killer = loot_cmd::killer(&source, env);
        }
        let mut parts = Vec::new();
        match wanted.filter(|_| source.read.is_none()) {
            Some(Wanted::Storage) => {
                if let Some(ArgValue::Identifier(id)) = line.parsed.args.get("source") {
                    let target = data::DataTarget::Storage(id.as_str().into());
                    let values = data_cmd::source_values(&target, &line.parsed.args, env);
                    source.read = Some(Arc::new(Read::Tags(values)));
                }
            }
            Some(wanted) => {
                let mut here = source.clone();
                here.world = env.world;
                parts = wanted.parts(&here, env);
                // What is all in the source's world is read there.
                if parts.iter().all(|p| p.world == source.world) {
                    parts.clear();
                }
            }
            None => {}
        }
        let mut trip = Trip {
            line: line.clone(),
            stage,
            mods,
            source,
            parts,
            hops: 0,
        };
        trip.read(env);
        trip.go(env.frame);
    }
    local
}

/// The line of a `function … with storage` that goes on in another world with the values the
/// storage has now, as Vanilla reads them when the command runs: that world may get to it a tick
/// later. `None` for any other line.
fn with_storage_read(
    line: &Line,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<Option<Line>, CommandError> {
    let parsed = &line.parsed;
    if !matches!(
        parsed.command,
        CommandId::FunctionWith | CommandId::FunctionWithPath
    ) || !matches!(parsed.args.get("source"), Some(ArgValue::Identifier(_)))
    {
        return Ok(None);
    }
    // An unknown function is an error of the command, before it reads the storage.
    let Ok(found) = functions::resolve(env.global, &parsed.args, "name") else {
        return Ok(None);
    };
    let values = functions::arguments(parsed.command, &parsed.args, source, env, &found)?;
    let mut parsed = Parsed::clone(parsed);
    parsed.command = CommandId::FunctionWithArguments;
    let values = ArgValue::Compound(values.unwrap_or_default());
    parsed.args.replace("source", "arguments", values);
    Ok(Some(Line {
        parsed: Arc::new(parsed),
        ..line.clone()
    }))
}
