//! `TeleportRandomlyConsumeEffect` of a player (chorus fruit): up to 16 tries of
//! `LivingEntity.randomTeleport` within the diameter around it.

use soulshale_base::random::RandomSource;
use soulshale_base::{BlockPos, Vec3};
use soulshale_data::block::{BlockState, ids};
use soulshale_data::names;
use soulshale_protocol::packets::play::clientbound::SoundSource;
use soulshale_world::entity::EntityId;

use crate::mob::physics::{self, Blocks as _};
use crate::state::Entities;
use crate::state::context::Env;

/// The world's blocks for the collision checks (air where nothing is loaded).
struct EnvBlocks<'a>(&'a dyn crate::state::survival::blocks::BlockAccess);

impl physics::Blocks for EnvBlocks<'_> {
    fn state(&self, pos: BlockPos) -> BlockState {
        self.0.block_state(pos).unwrap_or(BlockState::AIR)
    }
}

/// `#entities_can_teleport_to` (without loaded tags: `blocksMotion`, solid and not cobweb or
/// bamboo sapling).
fn can_teleport_onto(data: Option<&soulshale_gamedata::GameData>, state: BlockState) -> bool {
    crate::tags::block_known(
        data,
        state.block().0,
        soulshale_data::tags::block::ENTITIES_CAN_TELEPORT_TO,
    )
    .unwrap_or_else(|| {
        state.block() != ids::COBWEB
            && state.block() != ids::BAMBOO_SAPLING
            && crate::mob::nav::is_solid(state)
    })
}

/// The plugins' teleport event (`CONSUMABLE`) of the player about to land at `to`: where it
/// lands and how a handler turns it; `None` when cancelled, which ends the tries.
fn fruit_event(
    ents: &Entities,
    env: &Env<'_>,
    player: EntityId,
    to: Vec3,
) -> Option<(Vec3, (f32, f32))> {
    let kind = crate::hooks::EventKind::PlayerTeleport;
    let Some(hooks) = ents.hooks_for(kind) else {
        return Some((to, (0.0, 0.0)));
    };
    let rot = ents.store.get(player)?.rot();
    let landing = super::movement::teleport_event(
        Some(&*hooks),
        crate::hooks::HookWorld::split(env.hook_world.level, ents),
        player,
        crate::hooks::codes::teleport_cause::CONSUMABLE,
        crate::hooks::Place::looking(to, rot.y_rot, rot.x_rot),
    )?;
    if landing.world.is_some() {
        return Some((to, (0.0, 0.0)));
    }
    let turn = (landing.yaw - rot.y_rot, landing.pitch - rot.x_rot);
    Some((landing.vec(), turn))
}

/// `TeleportRandomlyConsumeEffect.apply` of a player. The tries draw from the player's own
/// random. Returns whether it teleported.
pub fn teleport_randomly(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    diameter: f64,
    directional_particles: bool,
) -> bool {
    let Some(e) = ents.store.get(player) else {
        return false;
    };
    let (old, dims) = (e.pos(), e.dims());
    let blocks = EnvBlocks(env.blocks);
    let min_y = f64::from(env.min_y);
    let max_y = f64::from(env.min_y) + f64::from(env.logical_height) - 1.0;
    let mut scratch = Vec::new();
    let mut found = None;
    for _ in 0..16 {
        let Some((dx, dy, dz)) = ents.player_mut(player).map(|p| {
            let r = &mut p.survival.random;
            (r.next_double(), r.next_double(), r.next_double())
        }) else {
            return false;
        };
        let x = old.x + (dx - 0.5) * diameter;
        let y = (old.y + (dy - 0.5) * diameter).clamp(min_y, max_y);
        let z = old.z + (dz - 0.5) * diameter;
        // `randomTeleport`: `worldBorder.clampVec3ToBound`.
        let (x, z) = match env.border {
            Some(b) => {
                let c = b.clamp_vec(x, y, z);
                (c.x, c.z)
            }
            None => (x, z),
        };
        // `stopRiding` comes before each try.
        if ents.vehicle_of(player).is_some() {
            crate::riding::stop_riding(ents, env, player);
        }
        // `randomTeleport(x, y, z, true)`: down to the first block that blocks motion.
        let mut pos = BlockPos::containing(x, y, z);
        if env.blocks.block_state(pos).is_none() {
            continue;
        }
        let mut y = y;
        let mut landed = false;
        while !landed && pos.y > env.min_y {
            let below = BlockPos::new(pos.x, pos.y.saturating_sub(1), pos.z);
            if can_teleport_onto(env.data, blocks.state(below)) {
                landed = true;
            } else {
                y -= 1.0;
                pos = below;
            }
        }
        if !landed {
            continue;
        }
        let at = Vec3::new(x, y, z);
        let aabb = dims.bounding_box(at);
        if physics::no_collision(&blocks, &aabb, &mut scratch)
            && !physics::contains_any_liquid(&blocks, &aabb)
        {
            found = Some(at);
            break;
        }
    }
    let Some(at) = found else {
        return false;
    };
    let Some((at, turn)) = fruit_event(ents, env, player, at) else {
        return false;
    };
    let moved = super::movement::teleport_within_world(ents, player, at, turn.0, turn.1, ROTATION);
    let Some(to) = moved else {
        return false;
    };
    // The client keeps its motion (`DELTA`); a player the server moves itself starts from rest
    // like Vanilla's (recorded in the `item_food` golden).
    let simulated = ents
        .player(player)
        .is_some_and(|p| p.survival.simulate_movement);
    if simulated && let Some(mut e) = ents.store.get_mut(player) {
        e.set_velocity(Vec3::ZERO);
    } else if !simulated {
        // `teleportTo(x, y, z)` keeps `firstGood`, so `tickPlayer`'s `absSnapTo(firstGood)`
        // after the player's tick puts a client's player back where it was: the server takes
        // the destination only when the client confirms the teleport.
        if let Some(p) = ents.player_mut(player) {
            p.connection.movement.reset_position(old);
        }
        if let Some(mut e) = ents.store.get_mut(player) {
            e.set_pos(old);
            e.set_old_pos();
        }
    }
    let network_id = ents.store.get(player).map_or(0, |e| e.network_id().0);
    // `broadcastEntityEvent(46)`: the teleport particles.
    env.out.push(crate::output::Effect::Tracking {
        entity: player,
        with_self: true,
        packet: soulshale_protocol::SharedPacket::of(
            &soulshale_protocol::packets::play::clientbound::EntityEvent {
                entity_id: network_id,
                event: 46,
            },
        ),
    });
    crate::output::game_event(
        env.out,
        crate::game_events::events().teleport,
        old,
        Some(player),
    );
    crate::output::play_sound(
        env.out,
        None,
        to,
        names::sound_event::ITEM_CHORUS_FRUIT_TELEPORT,
        SoundSource::Players,
        1.0,
        1.0,
        crate::output::sound_seed(env.seeds),
    );
    if directional_particles {
        // `levelEvent(2017, origin, clampedPackDifferenceInPosition(origin, target, 127..))`.
        let origin = BlockPos::containing(old.x, old.y, old.z);
        let target = BlockPos::containing(to.x, to.y, to.z);
        let d = |a: i32, b: i32| b.saturating_sub(a).clamp(-127, 127).wrapping_add(127) & 0xFF;
        let data = d(origin.x, target.x) << 16 | d(origin.y, target.y) << 8 | d(origin.z, target.z);
        env.out.push(crate::output::Effect::Nearby {
            pos: Vec3::new(
                f64::from(origin.x),
                f64::from(origin.y),
                f64::from(origin.z),
            ),
            range: 64.0,
            except: None,
            packet: soulshale_protocol::SharedPacket::of(
                &soulshale_protocol::packets::play::clientbound::LevelEvent {
                    event: 2017,
                    pos: origin,
                    data,
                    global: false,
                },
            ),
        });
    }
    if let Some(p) = ents.player_mut(player) {
        crate::advancements::tracking::reset_fall_distance(p);
        // `resetCurrentImpulseContext`.
        p.survival.impulse_impact = None;
        p.survival.impulse_grace = 0;
    }
    true
}

/// The `teleport_randomly` effects of a death protection the player used up in a hurt that
/// had no access to the entities ([`crate::survival::player::Survival::pending_teleports`]).
pub fn apply_pending_teleports(ents: &mut Entities, env: &mut Env<'_>, player: EntityId) {
    let pending = match ents.player_mut(player) {
        Some(p) if !p.survival.pending_teleports.is_empty() => {
            std::mem::take(&mut p.survival.pending_teleports)
        }
        _ => return,
    };
    for (diameter, particles) in pending {
        teleport_randomly(ents, env, player, f64::from(diameter), particles);
    }
}

/// Rotation and motion stay (`teleportTo(x, y, z)`: `Relative.union(DELTA, ROTATION)`).
const ROTATION: i32 = {
    #[allow(
        clippy::wildcard_imports,
        reason = "the flag constants of this module, named like in Vanilla"
    )]
    use soulshale_protocol::packets::play::clientbound::relative::*;
    Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA
};
