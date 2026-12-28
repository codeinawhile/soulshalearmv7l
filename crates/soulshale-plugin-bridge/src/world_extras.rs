//! `soulshale.worlds` 1.5 for plugins: a world's natural spawning as plugins change it
//! (Bukkit's spawn limits, ticks per spawn and spawn flags), its bonus chest setting, game
//! events, structure searches and the dragon fight (`DragonBattle`); 2.6 its biome search.

use soulshale_abi::worlds::{
    BiomeHit, BiomeSearch, DragonFightInfo, StructureHit, dragon_fight_action, spawn_flag,
};
use soulshale_abi::{BlockPos as AbiPos, Uuid, Vec3};
use soulshale_data::names;
use soulshale_game::level::Level;
use soulshale_game::mob::{FightSlot, PluginAct};
use soulshale_plugin_host::api::{Error, Result, keys};

use super::{PluginWorld, ReadWorld};

/// A `spawn_category` as an index of `soulshale_game::mob::Category::ALL`.
fn category(c: u32) -> Result<usize> {
    usize::try_from(c)
        .ok()
        .filter(|&c| c < soulshale_game::mob::Category::ALL.len())
        .ok_or_else(|| Error::invalid("unknown spawn category"))
}

pub(super) fn spawn_limit(w: &impl ReadWorld, c: u32) -> Result<i32> {
    let limit = w.level()?.spawning().cap(category(c)?);
    limit.ok_or_else(|| Error::invalid("unknown spawn category"))
}

pub(super) fn set_spawn_limit(w: &impl ReadWorld, c: u32, limit: i32) -> Result<()> {
    w.level()?.spawning().caps[category(c)?] = (limit >= 0).then_some(limit);
    Ok(())
}

pub(super) fn ticks_per_spawn(w: &impl ReadWorld, c: u32) -> Result<i32> {
    let ticks = w.level()?.spawning().interval(category(c)?);
    let ticks = ticks.ok_or_else(|| Error::invalid("unknown spawn category"))?;
    Ok(i32::try_from(ticks).unwrap_or(i32::MAX))
}

pub(super) fn set_ticks_per_spawn(w: &impl ReadWorld, c: u32, ticks: i32) -> Result<()> {
    w.level()?.spawning().intervals[category(c)?] = u32::try_from(ticks).ok();
    Ok(())
}

pub(super) fn spawn_flags(w: &impl ReadWorld) -> Result<u32> {
    let spawning = *w.level()?.spawning();
    let bit = |on, bit| if on { bit } else { 0 };
    Ok(bit(spawning.monsters, spawn_flag::MONSTERS) | bit(spawning.animals, spawn_flag::ANIMALS))
}

pub(super) fn set_spawn_flags(w: &impl ReadWorld, flags: u32) -> Result<()> {
    if flags & !(spawn_flag::MONSTERS | spawn_flag::ANIMALS) != 0 {
        return Err(Error::invalid("unknown spawn flags"));
    }
    let mut spawning = w.level()?.spawning();
    spawning.monsters = flags & spawn_flag::MONSTERS != 0;
    spawning.animals = flags & spawn_flag::ANIMALS != 0;
    Ok(())
}

pub(super) fn bonus_chest(w: &impl ReadWorld) -> Result<bool> {
    Ok(w.level()?.spawning().bonus_chest)
}

/// `Level.gameEvent(source, event, pos)`.
pub(super) fn game_event(
    w: &mut PluginWorld<'_>,
    event: &str,
    pos: Vec3,
    source: Uuid,
) -> Result<()> {
    let id = soulshale_data::registry::Registry::by_name(names::registry::GAME_EVENT)
        .and_then(|r| r.id(event))
        .ok_or_else(|| Error::not_found(format!("unknown game event {event}")))?;
    let at = soulshale_base::Vec3::new(pos.x, pos.y, pos.z);
    if !super::bounds::valid_position([at.x, at.y, at.z]) {
        return Err(Error::invalid(
            "the position is not finite or outside the world",
        ));
    }
    let level = w.0.level_mut();
    let source = match source.to_u128() {
        0 => None,
        uuid => Some(
            level
                .entities
                .store
                .by_uuid(uuid)
                .ok_or_else(|| Error::not_found("no such entity in this world"))?,
        ),
    };
    let context = soulshale_game::level::GameEventContext {
        source,
        affected: None,
        owner: None,
    };
    level.game_event(id, at, context);
    Ok(())
}

/// `locateNearestStructure`.
pub(super) fn locate_structure(
    w: &mut PluginWorld<'_>,
    from: AbiPos,
    structure: &str,
    radius: i32,
    skip_known: bool,
) -> Result<StructureHit> {
    let tags = w.1.parts().systems.game.tags();
    locate_structure_in(w.0.level(), &tags, from, structure, radius, skip_known)
}

/// [`locate_structure`] in `level` with the registry tags `tags`: a read, which a hook view
/// serves.
pub(super) fn locate_structure_in(
    level: &soulshale_game::level::Level,
    tags: &soulshale_command_exec::systems::RegistryTags,
    from: AbiPos,
    structure: &str,
    radius: i32,
    skip_known: bool,
) -> Result<StructureHit> {
    let origin = structure_search_origin(from, radius)?;
    let found =
        soulshale_command_exec::plugin_locate(level, tags, structure, origin, radius, skip_known);
    structure_hit(found)
}

/// [`locate_structure`] without `skip_known` on what a world publishes, without the world and
/// the search's event.
pub(crate) fn locate_structure_published(
    terrain: &crate::world_slots::PublishedTerrain,
    tags: &soulshale_command_exec::systems::RegistryTags,
    from: AbiPos,
    structure: &str,
    radius: i32,
) -> Result<StructureHit> {
    let origin = structure_search_origin(from, radius)?;
    let found = soulshale_command_exec::plugin_locate_in(
        terrain.generation.as_ref(),
        terrain.heights,
        tags,
        structure,
        origin,
        radius,
    );
    if found.is_none() {
        still_loaded(terrain)?;
    }
    structure_hit(found)
}

/// Refuses the empty result of a search on what a world publishes when the world was unloaded
/// meanwhile, which ends its searches.
fn still_loaded(terrain: &crate::world_slots::PublishedTerrain) -> Result<()> {
    if terrain
        .generation
        .as_ref()
        .is_some_and(|g| g.shared.stopped())
    {
        return Err(Error::new(
            soulshale_abi::status::NOT_LOADED,
            "the world was unloaded during the search",
        ));
    }
    Ok(())
}

fn structure_search_origin(from: AbiPos, radius: i32) -> Result<soulshale_base::BlockPos> {
    super::bounds::valid_block(from)?;
    if radius < 0 {
        return Err(Error::invalid("invalid search"));
    }
    Ok(soulshale_base::BlockPos::new(from.x, from.y, from.z))
}

fn structure_hit(found: Option<(soulshale_base::BlockPos, String)>) -> Result<StructureHit> {
    let (pos, name) = found.ok_or_else(|| Error::not_found("no such structure nearby"))?;
    Ok(StructureHit {
        size: soulshale_abi::size_of::<StructureHit>(),
        pos: AbiPos {
            x: pos.x,
            y: pos.y,
            z: pos.z,
        },
        structure: keys::intern(&name)?,
    })
}

/// `locateNearestBiome`.
pub(super) fn locate_biome(w: &PluginWorld<'_>, search: &BiomeSearch) -> Result<BiomeHit> {
    let level = w.0.level();
    let tags = w.1.parts().systems.game.tags();
    let heights = (level.min_y(), level.max_y());
    locate_biome_in(level.generation.as_ref(), heights, &tags, search)
}

/// [`locate_biome`] on what a world publishes, without the world.
pub(crate) fn locate_biome_published(
    terrain: &crate::world_slots::PublishedTerrain,
    tags: &soulshale_command_exec::systems::RegistryTags,
    search: &BiomeSearch,
) -> Result<BiomeHit> {
    let found = locate_biome_in(terrain.generation.as_ref(), terrain.heights, tags, search);
    if (found.as_ref()).is_err_and(|e| e.code == soulshale_abi::status::NOT_FOUND) {
        still_loaded(terrain)?;
    }
    found
}

/// [`locate_biome`] on a world's generator and build heights, without the world.
fn locate_biome_in(
    generation: Option<&soulshale_game::level::Generation>,
    heights: (i32, i32),
    tags: &soulshale_command_exec::systems::RegistryTags,
    search: &BiomeSearch,
) -> Result<BiomeHit> {
    let from = search.from;
    if (search.size as usize) < std::mem::size_of::<BiomeSearch>() {
        return Err(Error::invalid("invalid biome search"));
    }
    super::bounds::valid_block(from)?;
    // SAFETY: the record comes from the plugin's call, its string valid for it.
    let biomes = unsafe { super::worlds::str_of(search.biomes) }
        .ok_or_else(|| Error::invalid("the biomes are not UTF-8"))?;
    let biomes: Vec<&str> = biomes.split_ascii_whitespace().collect();
    let origin = soulshale_base::BlockPos::new(from.x, from.y, from.z);
    let steps = (search.radius, search.horizontal_step, search.vertical_step);
    let (pos, name) = soulshale_command_exec::plugin_locate_biome_in(
        generation, heights, tags, &biomes, origin, steps,
    )
    .ok_or_else(|| Error::not_found("no such biome nearby"))?;
    Ok(BiomeHit {
        size: soulshale_abi::size_of::<BiomeHit>(),
        pos: AbiPos {
            x: pos.x,
            y: pos.y,
            z: pos.z,
        },
        biome: keys::intern(&name)?,
    })
}

/// The dragon fight's state.
pub(super) fn dragon_fight(level: &Level) -> Result<DragonFightInfo> {
    let fight = match &level.dragon_fight {
        FightSlot::Here(fight) => fight,
        FightSlot::None => return Err(no_fight()),
        FightSlot::Lent => return Err(Error::wrong_owner()),
    };
    let (stage, gateways, crystals) = fight.plugin_view();
    let portal = fight.exit_portal.unwrap_or_default();
    Ok(DragonFightInfo {
        size: soulshale_abi::size_of::<DragonFightInfo>(),
        dragon: Uuid::from_u128(fight.dragon_uuid.unwrap_or(0)),
        portal: AbiPos {
            x: portal.x,
            y: portal.y,
            z: portal.z,
        },
        has_portal: fight.exit_portal.is_some().into(),
        previously_killed: fight.previously_killed.into(),
        dragon_killed: fight.dragon_killed.into(),
        respawn_phase: stage.unwrap_or(-1),
        gateways_left: u32::try_from(gateways).unwrap_or(u32::MAX),
        crystals: u32::try_from(crystals).unwrap_or(0),
    })
}

/// An action of the dragon fight.
pub(super) fn dragon_fight_act(w: &mut PluginWorld<'_>, action: u32, arg: i64) -> Result<bool> {
    let act = match action {
        dragon_fight_action::GENERATE_PORTAL => PluginAct::GeneratePortal(arg != 0),
        dragon_fight_action::RESET_CRYSTALS => PluginAct::ResetCrystals,
        dragon_fight_action::SET_RESPAWN_PHASE => PluginAct::SetRespawnStage(arg),
        dragon_fight_action::INITIATE_RESPAWN => PluginAct::InitiateRespawn,
        dragon_fight_action::SET_PREVIOUSLY_KILLED => PluginAct::SetPreviouslyKilled(arg != 0),
        dragon_fight_action::SPAWN_GATEWAY => PluginAct::SpawnGateway,
        _ => return Err(Error::invalid("unknown dragon fight action")),
    };
    w.0.in_order(None)?;
    let level = w.0.level_mut();
    if matches!(level.dragon_fight, FightSlot::None) {
        return Err(no_fight());
    }
    let mut fight = level.dragon_fight.lend().ok_or_else(Error::wrong_owner)?;
    let done = fight.plugin_act(level, act);
    level.dragon_fight = FightSlot::Here(fight);
    Ok(done)
}

fn no_fight() -> Error {
    Error::not_found("the world has no dragon fight")
}
