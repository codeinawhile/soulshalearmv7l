//! A player's respawn point for plugins: `PLAYER_SPAWN_CHANGE`, and the calls that read, set and
//! clear it.

use soulshale_abi::players::RespawnPoint;
use soulshale_abi::{BlockPos as AbiPos, Str};
use soulshale_base::BlockPos;
use soulshale_base::math::{floor, wrap_degrees_f};
use soulshale_game::hooks::codes::spawn_change_cause;
use soulshale_game::hooks::{EventKind, HookWorld, SpawnChange};
use soulshale_game::survival::{RespawnConfig, apply_spawn_change, spawn_change};
use soulshale_plugin_host::api::{Error, Result};
use soulshale_plugin_host::{Location, SpawnPoint};
use soulshale_server_state::WorldId;

use crate::{Hooks, PluginWorld, ReadWorld, field_str};

/// Beyond it no world has blocks.
const LIMIT: f64 = 30_000_000.0;

impl Hooks<'_> {
    /// Asks the plugins about the respawn point `change` of `player` and takes over what they
    /// set; they read `world`, the world of these hooks. A place that does not exist is ignored.
    /// `false` when a plugin cancelled it. Without a listening plugin one check.
    pub(crate) fn ask_spawn_change(
        &self,
        world: HookWorld<'_>,
        player: u128,
        change: &mut SpawnChange,
    ) -> bool {
        if !self
            .host
            .wants(soulshale_abi::events::event::PLAYER_SPAWN_CHANGE)
        {
            return true;
        }
        let asked = Location {
            world: self
                .dimensions
                .world(&change.dimension)
                .map_or(self.world, |w| u32::from(w.0)),
            pos: [change.pos.x, change.pos.y, change.pos.z].map(f64::from),
            yaw: change.yaw,
            pitch: change.pitch,
        };
        let mut point = SpawnPoint {
            cause: change.cause,
            state: change.state.map(|s| s.0),
            location: asked,
            forced: change.forced,
            notify: change.notify,
            message: None,
            cleared: change.cleared,
        };
        if !self
            .host
            .spawn_change(&mut self.view(world), player, &mut point)
        {
            return false;
        }
        change.cleared = point.cleared;
        if change.cleared {
            return true;
        }
        change.forced = point.forced;
        change.notify = point.notify;
        change.message = point
            .message
            .as_ref()
            .map(crate::player_events::new_component);
        let to = point.location;
        if to == asked {
            return true;
        }
        let world = u16::try_from(to.world)
            .ok()
            .and_then(|w| self.dimensions.name(WorldId(w)));
        let [x, y, z] = to.pos;
        match world {
            Some(name)
                if to.pos.iter().all(|v| v.abs() < LIMIT)
                    && to.yaw.is_finite()
                    && to.pitch.is_finite() =>
            {
                name.clone_into(&mut change.dimension);
                change.pos = BlockPos::new(floor(x), floor(y), floor(z));
                change.yaw = wrap_degrees_f(to.yaw);
                change.pitch = to.pitch.clamp(-90.0, 90.0);
            }
            _ => log::warn!(
                "A plugin set a respawn point at a place that does not exist ({:?} in world {}): \
                 it stays where it was to be set",
                to.pos,
                to.world
            ),
        }
        true
    }
}

/// `respawn_point`: the point as the player's data has it.
pub(super) fn respawn_point(
    w: &impl ReadWorld,
    player: u128,
    out: &mut dyn FnMut(&RespawnPoint),
) -> Result<()> {
    let missing = || Error::not_found("no such player in this world");
    let respawn = if let Some(lent) = w.lent_attributes(player) {
        &lent.survival.respawn
    } else {
        let entities = w.entities()?;
        let id = entities.player_by_uuid(player).ok_or_else(missing)?;
        &entities.player(id).ok_or_else(missing)?.survival.respawn
    };
    if let Some(at) = respawn {
        out(&RespawnPoint {
            size: soulshale_abi::size_of::<RespawnPoint>(),
            dimension: Str::new(&at.dimension),
            pos: AbiPos {
                x: at.pos.x,
                y: at.pos.y,
                z: at.pos.z,
            },
            yaw: at.yaw,
            pitch: at.pitch,
            forced: at.forced.into(),
        });
    }
    Ok(())
}

/// `set_respawn_point`, after the plugins agreed.
pub(super) fn set_respawn_point(
    w: &mut PluginWorld<'_>,
    player: u128,
    point: &RespawnPoint,
) -> Result<()> {
    if (point.size as usize) < size_of::<RespawnPoint>() {
        return Err(Error::invalid("invalid respawn point record"));
    }
    let inside = [point.pos.x, point.pos.y, point.pos.z]
        .iter()
        .all(|v| f64::from(*v).abs() < LIMIT);
    if !inside || !point.yaw.is_finite() || !point.pitch.is_finite() {
        return Err(Error::invalid(
            "the respawn point is not finite or outside the world",
        ));
    }
    let dimension = field_str(point, point.dimension)?;
    let world = (w.1.parts().world.dimensions.world(dimension))
        .ok_or_else(|| Error::not_found("the respawn point's world is not loaded"))?;
    let pos = BlockPos::new(point.pos.x, point.pos.y, point.pos.z);
    let state = (world == w.0.id()).then(|| w.0.level().loaded_block(pos));
    let config = RespawnConfig {
        dimension: dimension.to_owned(),
        pos,
        yaw: wrap_degrees_f(point.yaw),
        pitch: point.pitch.clamp(-90.0, 90.0),
        forced: point.forced != 0,
    };
    let change = spawn_change(spawn_change_cause::OTHER, state.flatten(), config, false);
    change_point(w, player, |_| Some(change))
}

/// `clear_respawn_point`, after the plugins agreed.
pub(super) fn clear_respawn_point(w: &mut PluginWorld<'_>, player: u128) -> Result<()> {
    change_point(w, player, |old| {
        let mut change = spawn_change(spawn_change_cause::OTHER, None, old?.clone(), false);
        change.cleared = true;
        Some(change)
    })
}

/// Makes the `change` of the player's present point, if any, unless a plugin refuses it.
fn change_point(
    w: &mut PluginWorld<'_>,
    player: u128,
    change: impl FnOnce(Option<&RespawnConfig>) -> Option<SpawnChange>,
) -> Result<()> {
    let entities = w.0.entities();
    let id = (entities.player_by_uuid(player))
        .ok_or_else(|| Error::not_found("no such player in this world"))?;
    // While the player acts its data is out of the world: later.
    let data = entities.player(id).ok_or_else(Error::wrong_owner)?;
    let Some(mut change) = change(data.survival.respawn.as_ref()) else {
        return Ok(());
    };
    let level = w.0.level();
    if let Some(hooks) = level.hooks_for(EventKind::PlayerSpawnChange)
        && !hooks.spawn_change(HookWorld::of(level), player, &mut change)
    {
        return Err(Error::cancelled("a listener kept the respawn point"));
    }
    let data = (w.0.entities_mut().player_mut(id)).ok_or_else(Error::wrong_owner)?;
    apply_spawn_change(data, change);
    Ok(())
}
