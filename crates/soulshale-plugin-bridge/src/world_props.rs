//! Worlds 2.7: Paper's void damage settings and the block entity counts of a world, where
//! lightning strikes, and the plugin data of a world (`BukkitValues` of `level.dat`) and of
//! its chunks (`ChunkBukkitValues`).

use soulshale_abi::worlds::{data_scope, world_prop};
use soulshale_abi::{BlockPos, Value};
use soulshale_base::ChunkPos;
use soulshale_data::names;
use soulshale_game::level::Level;
use soulshale_nbt::read::Budget;
use soulshale_nbt::{Compound, Tag};
use soulshale_plugin_host::api::{Error, Result};

use super::entity_gaps::{boolean, flag, float, int};
use super::{PluginWorld, ReadWorld};
use crate::PluginFrame;

/// `level.dat` key of the overworld's plugin data (Paper's).
const WORLD_KEY: &str = "BukkitValues";
/// `level.dat` key of the other worlds' plugin data, by dimension.
const OTHER_WORLDS_KEY: &str = "SoulshaleBukkitValues";
/// The chunk tag of a chunk's plugin data (Paper's).
const CHUNK_KEY: &str = "ChunkBukkitValues";

fn invalid() -> Error {
    Error::invalid("no such world property")
}

/// The rain or thunder flag of `prop` ([`world_prop::RAINING`], [`world_prop::THUNDERING`]);
/// `None` for other properties.
pub(super) fn weather_flag(
    weather: &soulshale_game::survival::WeatherData,
    prop: u32,
) -> Option<Value> {
    match prop {
        world_prop::RAINING => Some(flag(weather.raining)),
        world_prop::THUNDERING => Some(flag(weather.thundering)),
        _ => None,
    }
}

/// A property of the world.
pub(super) fn get(w: &impl ReadWorld, prop: u32) -> Result<Value> {
    let level = w.level()?;
    let v = level.settings.void_damage;
    Ok(match prop {
        world_prop::VOID_DAMAGE => flag(v.enabled),
        world_prop::VOID_DAMAGE_AMOUNT => float(f64::from(v.amount)),
        world_prop::VOID_DAMAGE_OFFSET => float(v.offset),
        world_prop::BLOCK_ENTITIES => {
            int(i64::try_from(level.block_entities.len()).unwrap_or(i64::MAX))
        }
        world_prop::TICKING_BLOCK_ENTITIES => {
            int(i64::try_from(level.block_entities.ticking()).unwrap_or(i64::MAX))
        }
        world_prop::MAX_TNT_PER_TICK => int(level.spawning().max_tnt_per_tick.map_or(0, i64::from)),
        // Kept with the world's players and the server, which a view while the world ticks
        // does not reach.
        world_prop::HARDCORE
        | world_prop::DIFFICULTY
        | world_prop::RAINING
        | world_prop::THUNDERING => return Err(Error::wrong_owner()),
        _ => return Err(invalid()),
    })
}

fn number(v: &Value) -> Result<f64> {
    let n = match v.tag {
        soulshale_abi::value_tag::FLOAT => v.f,
        #[allow(
            clippy::cast_precision_loss,
            reason = "plugin settings are small numbers"
        )]
        soulshale_abi::value_tag::INT | soulshale_abi::value_tag::BOOL => v.i as f64,
        _ => return Err(Error::invalid("not a number")),
    };
    if n.is_finite() {
        Ok(n)
    } else {
        Err(Error::invalid("not finite"))
    }
}

/// The limit a [`world_prop::MAX_TNT_PER_TICK`] value sets: 0 is none.
fn parse_tnt_limit(value: &Value) -> Result<Option<u32>> {
    let n = number(value)?;
    if n < 0.0 || n.fract() != 0.0 {
        return Err(Error::invalid("not a TNT limit"));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a whole number from 0, saturating"
    )]
    let n = n.min(f64::from(u32::MAX)) as u32;
    Ok((n > 0).then_some(n))
}

/// Sets the world's `max-tnt-per-tick` until the next config reload (Spigot's
/// `maxTntTicksPerTick`, written by plugins); it applies from the next tick.
pub(super) fn set_tnt_limit(w: &impl ReadWorld, value: &Value) -> Result<()> {
    let limit = parse_tnt_limit(value)?;
    w.level()?.spawning().max_tnt_per_tick = limit;
    Ok(())
}

/// Sets the world's rain or thunder flag (`prop` is [`world_prop::RAINING`] or
/// [`world_prop::THUNDERING`]) as Paper's `setStorm` and `setThundering`: the flag's duration and
/// the clear weather's start at 0, the other flag stays.
pub(super) fn set_weather_flag(
    weather: &mut soulshale_game::survival::WeatherData,
    prop: u32,
    value: &Value,
) -> Result<()> {
    let on = boolean(value).map_err(|_| Error::invalid("not a boolean"))?;
    if prop == world_prop::RAINING {
        weather.raining = on;
        weather.rain_time = 0;
    } else {
        weather.thundering = on;
        weather.thunder_time = 0;
    }
    weather.clear_weather_time = 0;
    Ok(())
}

/// Sets a property of the world.
pub(super) fn set(w: &mut PluginWorld<'_>, prop: u32, value: &Value) -> Result<()> {
    if prop == world_prop::HARDCORE {
        return super::world_queries::set_hardcore(w, value);
    }
    if prop == world_prop::DIFFICULTY {
        return set_difficulty(w, value);
    }
    if matches!(prop, world_prop::RAINING | world_prop::THUNDERING) {
        return set_weather_flag(&mut w.0.level().values.weather(), prop, value);
    }
    if prop == world_prop::MAX_TNT_PER_TICK {
        return set_tnt_limit(w, value);
    }
    w.0.ports()?;
    let mut v = w.0.level().settings.void_damage;
    match prop {
        world_prop::VOID_DAMAGE => {
            v.enabled = boolean(value).map_err(|_| Error::invalid("not a boolean"))?;
        }
        world_prop::VOID_DAMAGE_AMOUNT => {
            #[allow(clippy::cast_possible_truncation, reason = "Paper keeps a float")]
            let amount = number(value)? as f32;
            v.amount = amount;
        }
        world_prop::VOID_DAMAGE_OFFSET => v.offset = number(value)?,
        _ => return Err(invalid()),
    }
    w.0.level_mut().settings.void_damage = v;
    w.0.ports_mut()?.set_void_damage(v);
    Ok(())
}

/// Bukkit's `World.setDifficulty` (`MinecraftServer.setDifficulty` without a command): the
/// difficulty, sent to the players, with `DIFFICULTY_CHANGE` of this world.
fn set_difficulty(w: &mut PluginWorld<'_>, value: &Value) -> Result<()> {
    let id = number(value)?;
    if !(0.0..=3.0).contains(&id) || id.fract() != 0.0 {
        return Err(Error::invalid("not a difficulty"));
    }
    #[allow(clippy::cast_possible_truncation, reason = "checked to be 0 to 3")]
    let difficulty = soulshale_game::survival::Difficulty::from_id(id as i32);
    let global = w.1;
    let values = std::sync::Arc::clone(&w.0.level().values);
    let previous = values.difficulty();
    if previous == difficulty {
        return Ok(());
    }
    let parts = global.parts();
    parts.world.level.set_difficulty(&values, difficulty);
    soulshale_command_exec::world_sync::broadcast_difficulty(&parts, w.0.id());
    if global
        .plugin()
        .plugins
        .wants(soulshale_abi::events::event::DIFFICULTY_CHANGE)
    {
        let mut ev = soulshale_game::hooks::Event {
            value: i64::from(difficulty.id()),
            extra: i64::from(previous.id()),
            ..soulshale_game::hooks::Event::new(soulshale_game::hooks::EventKind::DifficultyChange)
        };
        let hooks = crate::Hooks::of_world(global.plugin(), global.parts().world, w.0.id());
        let mut view = hooks.view(soulshale_game::hooks::HookWorld::of(w.0.level()));
        hooks.event_in(Some(&mut view), &mut ev);
    }
    Ok(())
}

/// `findLightningTargetAround` or, with `rod_only`, `findLightningRod`.
pub(super) fn lightning_target(w: &mut PluginWorld<'_>, pos: BlockPos, rod_only: bool) -> Value {
    let level = w.0.level_mut();
    let at = soulshale_base::BlockPos::new(pos.x, pos.y, pos.z);
    if rod_only {
        return lightning_rod(level, pos);
    }
    target_value(Some(soulshale_game::lightning::find_target_around(
        level, at,
    )))
}

/// `findLightningRod`: the point above the closest rod. A read: a view serves it, unlike
/// [`lightning_target`] without `rod_only`, which may draw from the level's random.
pub(super) fn lightning_rod(level: &Level, pos: BlockPos) -> Value {
    let at = soulshale_base::BlockPos::new(pos.x, pos.y, pos.z);
    target_value(
        soulshale_game::lightning::find_lightning_rod(level, at)
            .map(|p| soulshale_base::BlockPos::new(p.x, p.y.saturating_add(1), p.z)),
    )
}

fn target_value(hit: Option<soulshale_base::BlockPos>) -> Value {
    hit.map_or_else(
        || Value {
            tag: soulshale_abi::value_tag::NONE,
            ..flag(false)
        },
        |p| Value {
            tag: soulshale_abi::value_tag::VEC3,
            v: soulshale_abi::Vec3 {
                x: f64::from(p.x),
                y: f64::from(p.y),
                z: f64::from(p.z),
            },
            ..flag(false)
        },
    )
}

/// `findRespawnAndUseSpawnBlock` for the respawn point `at` without using an anchor charge.
pub(super) fn respawn_position(
    level: &mut Level,
    world: soulshale_abi::WorldHandle,
    at: &soulshale_abi::Location,
    forced: bool,
) -> Result<soulshale_abi::Location> {
    let config = respawn_config(at, forced)?;
    let found = soulshale_game::survival::find_respawn_and_use_spawn_block(level, &config, false);
    respawn_location(world, found)
}

/// [`respawn_position`] on the loaded chunks: `NOT_LOADED` where it would load one.
pub(super) fn respawn_position_loaded(
    level: &Level,
    world: soulshale_abi::WorldHandle,
    at: &soulshale_abi::Location,
    forced: bool,
) -> Result<soulshale_abi::Location> {
    let config = respawn_config(at, forced)?;
    if !soulshale_game::survival::respawn_chunks_loaded(level, config.pos) {
        return Err(Error::new(
            soulshale_abi::status::NOT_LOADED,
            "a chunk around the respawn point is not loaded",
        ));
    }
    respawn_location(
        world,
        soulshale_game::survival::find_respawn(level, &config),
    )
}

fn respawn_config(
    at: &soulshale_abi::Location,
    forced: bool,
) -> Result<soulshale_game::survival::RespawnConfig> {
    let finite = [
        at.pos.x,
        at.pos.y,
        at.pos.z,
        f64::from(at.yaw),
        f64::from(at.pitch),
    ];
    if !finite.iter().all(|v| v.is_finite()) {
        return Err(Error::invalid("the respawn point is not finite"));
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a block coordinate, Java's (int) floor"
    )]
    let block = |v: f64| v.floor() as i32;
    Ok(soulshale_game::survival::RespawnConfig {
        dimension: String::new(),
        pos: soulshale_base::BlockPos::new(block(at.pos.x), block(at.pos.y), block(at.pos.z)),
        yaw: at.yaw,
        pitch: at.pitch,
        forced,
    })
}

fn respawn_location(
    world: soulshale_abi::WorldHandle,
    found: Option<(soulshale_base::Vec3, f32, f32)>,
) -> Result<soulshale_abi::Location> {
    found
        .map(|(p, yaw, pitch)| soulshale_abi::Location {
            world,
            pos: soulshale_abi::Vec3 {
                x: p.x,
                y: p.y,
                z: p.z,
            },
            yaw,
            pitch,
        })
        .ok_or_else(|| Error::not_found("no usable respawn block there"))
}

/// The stored tags of a loaded chunk besides those the game decodes.
fn chunk_tags(level: &Level, x: i32, z: i32) -> Result<Compound> {
    let chunk = level
        .chunks
        .chunk(ChunkPos::new(x, z))
        .ok_or_else(|| Error::not_found("the chunk is not loaded"))?;
    let Some(bytes) = chunk.extra.clone() else {
        return Ok(Compound::new());
    };
    match soulshale_nbt::read::read_network(&mut &bytes[..], &mut Budget::record(bytes.len())) {
        Ok(Some(Tag::Compound(c))) => Ok(c),
        _ => Ok(Compound::new()),
    }
}

fn named(c: &Compound) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    soulshale_nbt::write::write_named("", c, &mut out)
        .map_err(|_| Error::invalid("the data cannot be written"))?;
    Ok(out)
}

/// The world's plugin data in `level.dat`.
fn world_data(global: &dyn PluginFrame, dimension: &str) -> Option<Compound> {
    if dimension == names::dimension::OVERWORLD {
        return global
            .parts()
            .world
            .level
            .legacy(WORLD_KEY)
            .and_then(|t| t.as_compound().cloned());
    }
    global
        .parts()
        .world
        .level
        .legacy(OTHER_WORLDS_KEY)
        .and_then(|t| {
            t.as_compound()
                .and_then(|c| c.get(dimension))
                .and_then(Tag::as_compound)
                .cloned()
        })
}

/// The plugin data of the world (`global` needed) or a loaded chunk.
pub(super) fn plugin_data(
    level: &Level,
    global: Option<&dyn PluginFrame>,
    scope: u32,
    x: i32,
    z: i32,
) -> Result<Vec<u8>> {
    let data = match scope {
        data_scope::WORLD => {
            let global = global.ok_or_else(Error::wrong_owner)?;
            world_data(global, &level.settings.dimension)
        }
        data_scope::CHUNK => chunk_tags(level, x, z)?
            .get(CHUNK_KEY)
            .and_then(Tag::as_compound)
            .cloned(),
        _ => return Err(Error::invalid("no such data scope")),
    };
    match data {
        Some(c) if !c.is_empty() => named(&c),
        _ => Ok(Vec::new()),
    }
}

/// Replaces the plugin data of the world (`global` needed) or a loaded chunk.
pub(super) fn set_plugin_data(
    w: &mut impl super::ChunkDataWrite,
    scope: u32,
    x: i32,
    z: i32,
    nbt: &[u8],
) -> Result<()> {
    let data = if nbt.is_empty() {
        Compound::new()
    } else {
        soulshale_nbt::read::read_named(&mut &nbt[..], &mut Budget::record(nbt.len()))
            .map_err(|_| Error::invalid("the data is no named compound"))?
    };
    let value = (!data.is_empty()).then_some(Tag::Compound(data));
    match scope {
        data_scope::WORLD => {
            let dimension = w.level()?.settings.dimension.clone();
            let global = w.global().ok_or_else(Error::wrong_owner)?;
            let level = &global.parts().world.level;
            if dimension == names::dimension::OVERWORLD {
                level.set_other(WORLD_KEY, value);
            } else {
                let mut all = level
                    .legacy(OTHER_WORLDS_KEY)
                    .and_then(|t| t.as_compound().cloned())
                    .unwrap_or_default();
                match value {
                    Some(v) => all.insert(dimension, v),
                    None => {
                        all.remove(&dimension);
                    }
                }
                level.set_other(
                    OTHER_WORLDS_KEY,
                    (!all.is_empty()).then_some(Tag::Compound(all)),
                );
            }
            Ok(())
        }
        data_scope::CHUNK => {
            let level = w.plugin_data_level()?;
            let mut tags = chunk_tags(level, x, z)?;
            match value {
                Some(v) => tags.insert(CHUNK_KEY, v),
                None => {
                    if tags.remove(CHUNK_KEY).is_none() {
                        return Ok(());
                    }
                }
            }
            let extra = if tags.is_empty() {
                None
            } else {
                let mut out = Vec::new();
                soulshale_nbt::write::write_network_compound(&tags, &mut out)
                    .map_err(|_| Error::invalid("the data cannot be written"))?;
                Some(out.into())
            };
            level.chunks.set_stored_extra(ChunkPos::new(x, z), extra);
            Ok(())
        }
        _ => Err(Error::invalid("no such data scope")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tnt_limit_values() {
        assert_eq!(parse_tnt_limit(&int(0)).ok(), Some(None));
        assert_eq!(parse_tnt_limit(&int(250)).ok(), Some(Some(250)));
        assert_eq!(
            parse_tnt_limit(&int(i64::from(i32::MAX))).ok(),
            Some(Some(i32::MAX.unsigned_abs()))
        );
        assert!(parse_tnt_limit(&int(-1)).is_err());
        assert!(parse_tnt_limit(&float(1.5)).is_err());
    }

    const WORLD: soulshale_abi::WorldHandle = soulshale_abi::WorldHandle {
        index: 0,
        generation: 0,
    };

    fn point(x: f64, z: f64) -> soulshale_abi::Location {
        soulshale_abi::Location {
            world: WORLD,
            pos: soulshale_abi::Vec3 { x, y: -60.0, z },
            yaw: 30.0,
            pitch: 0.0,
        }
    }

    /// What a respawn search answers, comparable.
    fn answer(
        found: Result<soulshale_abi::Location>,
    ) -> std::result::Result<([f64; 3], f32, f32), soulshale_abi::Status> {
        found
            .map(|at| ([at.pos.x, at.pos.y, at.pos.z], at.yaw, at.pitch))
            .map_err(|e| e.code)
    }

    /// In loaded chunks both searches answer the same: beside a bed and an anchor, on a forced
    /// place, and without any of them.
    #[test]
    fn respawn_in_loaded_chunks_answers_as_the_loading_search() {
        use soulshale_data::block::ids;
        use soulshale_data::block::property::{CHARGES, PART};
        use soulshale_data::block::values::BedPart;
        let mut level = crate::test_level::flat_level();
        level.settings.respawn_anchor_works = true;
        let bed = ids::RED_BED.default_state();
        let anchor = ids::RESPAWN_ANCHOR.default_state();
        for (x, z, state) in [
            (4, 5, bed.set(PART, BedPart::Foot)),
            (4, 4, bed.set(PART, BedPart::Head)),
            (10, 4, anchor.set(CHARGES, 1)),
            (10, 10, anchor),
            (4, 12, ids::STONE.default_state()),
        ] {
            level.set_block(soulshale_base::BlockPos::new(x, -60, z), state, 18);
        }
        for (what, x, z, forced, is_found) in [
            ("bed", 4.0, 4.0, false, true),
            ("charged anchor", 10.0, 4.0, false, true),
            ("empty anchor", 10.0, 10.0, false, false),
            ("forced empty anchor", 10.0, 10.0, true, true),
            ("forced place", 7.5, 7.5, true, true),
            ("place without a bed", 7.5, 7.5, false, false),
            ("blocked forced place", 4.0, 12.0, true, false),
        ] {
            let at = point(x, z);
            let loaded = answer(respawn_position_loaded(&level, WORLD, &at, forced));
            assert_eq!(loaded.is_ok(), is_found, "{what}: {loaded:?}");
            let loading = answer(respawn_position(&mut level, WORLD, &at, forced));
            assert_eq!(loaded, loading, "{what}");
        }
    }

    /// One missing chunk within 2 blocks is `NOT_LOADED`, and stays missing.
    #[test]
    fn respawn_beside_a_missing_chunk_loads_nothing() {
        use soulshale_abi::status;
        let mut level = crate::test_level::flat_level();
        let missing = (1..64)
            .find(|&x| !level.chunks.is_accessible(ChunkPos::new(x, 0)))
            .expect("the edge of the loaded chunks");
        let edge = f64::from(missing * 16);
        let waits = level.chunks.sync_loads();
        let near = point(edge - 2.0, 8.0);
        let search = |level: &Level, at: soulshale_abi::Location| {
            answer(respawn_position_loaded(level, WORLD, &at, true))
        };
        assert_eq!(search(&level, near), Err(status::NOT_LOADED));
        assert_eq!(
            search(&level, point(edge + 8.0, 8.0)),
            Err(status::NOT_LOADED)
        );
        assert_eq!(search(&level, point(-3e9, 8.0)), Err(status::NOT_LOADED));
        assert!(search(&level, point(edge - 3.0, 8.0)).is_ok());
        assert!(!level.chunks.is_accessible(ChunkPos::new(missing, 0)));
        assert_eq!(level.chunks.sync_loads(), waits);

        let loading = answer(respawn_position(&mut level, WORLD, &near, true));
        assert!(level.chunks.is_accessible(ChunkPos::new(missing, 0)));
        assert_eq!(search(&level, near), loading);

        // At the edge of the block coordinates the loading search loads what the other one asks for.
        let edge = point(3e9, -3e9);
        let loading = answer(respawn_position(&mut level, WORLD, &edge, true));
        assert!(loading.is_ok());
        assert_eq!(search(&level, edge), loading);
    }
}
