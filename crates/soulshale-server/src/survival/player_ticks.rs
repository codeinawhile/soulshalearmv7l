//! The players' ticks of a world (`ServerPlayer.doTick` in the connection tick).

use soulshale_base::BlockPos;
use soulshale_game::entities::Entities;
use soulshale_game::hooks::EventKind;
use soulshale_game::item::ItemStack;
use soulshale_game::level::BlockEntity;
use soulshale_game::player::using::{self, UsingItem};
use soulshale_game::player::{EquipmentEvents, PlayerData};
use soulshale_game::portal::PortalKind;
use soulshale_game::survival::{self, Effect, Env, TickResult};
use soulshale_protocol::SharedPacket;
use soulshale_protocol::packets::play::clientbound::{RemoveEntities, UpdateAttributes};
use soulshale_protocol::types::VarIntList;
use soulshale_world::entity::{EntityId, EntityMut};

use super::use_site::LevelSite;
use super::{WorldBlocks, WorldSurvival, raining_at};
use crate::compute::Compute;
use crate::global::Global;

/// What the players' ticks ask of the blocks, worked out ahead into `out` (by player row), in
/// parallel against the blocks as they are now ([`player::PlayerAhead`]); each player's tick
/// takes an answer only for the same question while the blocks are unchanged.
fn work_ahead(
    compute: &Compute,
    entities: &Entities,
    world: survival::AheadWorld<'_>,
    out: &mut Vec<survival::PlayerAhead>,
) {
    let store = &entities.store;
    let (ids, rows) = entities.kinds().players.rows();
    out.resize_with(rows.len(), Default::default);
    compute.parts(out, crate::players::AHEAD_PART, |offset, part| {
        let mut solid = Vec::new();
        for (out, (id, player)) in part
            .iter_mut()
            .zip(ids[offset..].iter().zip(&rows[offset..]))
        {
            let Some(e) = store.get(*id) else {
                out.inside.clear();
                continue;
            };
            survival::server_step_solids(entities, *id, &mut solid);
            out.work_out(world, &e, player, &solid);
        }
    });
}

/// What the players' tick asks of the world's portals.
#[derive(Debug, Default)]
pub(crate) struct PortalRequests {
    /// Players that go through a portal now: the portal and the block it entered.
    pub(crate) travels: Vec<(EntityId, PortalKind, BlockPos)>,
    /// Gateways that took a player this tick and start their cooldown.
    pub(crate) gateways: Vec<BlockPos>,
}

/// What a player's tick found changed of its equipment (`detectEquipmentUpdates`), for the
/// clients.
#[derive(Debug)]
pub(crate) struct GearUpdate {
    pub(crate) player: EntityId,
    pub(crate) attributes: Option<UpdateAttributes>,
    /// The changed slots (ordinals) with their stacks now.
    pub(crate) slots: Vec<(u8, ItemStack)>,
}

/// `LivingEntity.tick`: `detectEquipmentUpdates` between `updatingUsingItem` and `aiStep`, with
/// Paper's armour and equipment change events: before the food and level events of the tick, and
/// what the player picks up later in it counts next tick.
fn detect_equipment_updates(
    entity: &mut EntityMut<'_>,
    player: &mut PlayerData,
    env: &mut Env<'_>,
    gear: &mut Vec<GearUpdate>,
) {
    let hooks = env.hooks;
    let listened = hooks.wants(EventKind::EquipmentChange) || hooks.wants(EventKind::ArmorChange);
    let mut events = EquipmentEvents::default();
    let slots = player.equipment_changes(listened.then_some((hooks, &mut events)));
    // `collectEquipmentChanges`: the attribute modifiers of the new equipment (and of
    // Frost Walker / Soul Speed) to the client and its trackers.
    if !slots.is_empty() || player.survival.equipment_dirty {
        let changed: Vec<u8> = slots.iter().map(|(slot, _)| *slot).collect();
        let network_id = entity.as_ref().network_id().0;
        let attributes = soulshale_game::effect::player_equipment_update(
            env.data, network_id, player, false, &changed,
        );
        if attributes.is_some() || !slots.is_empty() {
            gear.push(GearUpdate {
                player: entity.as_ref().id(),
                attributes,
                slots,
            });
        }
    }
    if !events.is_empty() {
        let uuid = entity.as_ref().uuid();
        survival::event_world(env, entity, player, |hooks, world| {
            events.fire(hooks, world, uuid);
        });
    }
}

/// The entities between the steps of a player's tick (`env.lend` is set while players tick).
#[allow(clippy::expect_used, reason = "`env.lend` is set while players tick")]
fn lent<R>(env: &mut Env<'_>, f: impl FnOnce(&mut Entities, &mut Env<'_>) -> R) -> R {
    let lend = env.lend.take().expect("the players' world is lent");
    let r = f(lend.entities(), env);
    env.lend = Some(lend);
    r
}

/// The players' ticks of a world, which stop where a player finished using an item.
struct Run {
    /// The players that tick, and the next of them.
    ids: Vec<EntityId>,
    next: usize,
    /// Only the rest of a tick after a portal.
    arrived: bool,
    /// The next player used up its item and does the rest of its tick, with this base tick.
    after_use: Option<TickResult>,
    ahead: Vec<survival::PlayerAhead>,
    removed: Vec<EntityId>,
    gear: Vec<GearUpdate>,
}

/// What came of [`tick_player`].
enum Ticked {
    Whole(TickResult),
    /// The use of an item is over: after its end follows [`rest_of_tick`].
    EndsUse(UsingItem, TickResult),
}

impl WorldSurvival {
    /// `ServerPlayer.doTick` of every player, in the connection tick. Players whose death
    /// animation ended or whose end credits started disappear for the others; players going
    /// through portals and the gateways they entered go to `portals`.
    pub(crate) fn do_tick(
        &mut self,
        level: &mut soulshale_game::level::Level,
        cx: &mut soulshale_game::mob::MobContext,
        global: &Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
        dimension: &str,
        portals: &mut PortalRequests,
    ) {
        if level.entities.no_players() {
            self.tick_without_players(level, global, frame);
        } else {
            self.tick_players(level, cx, global, frame, dimension, portals, None);
        }
    }

    /// The rest of the tick of the player `id`, which a portal just brought to this world
    /// (`player::tick_after_portal`).
    pub(crate) fn finish_portal_tick(
        &mut self,
        level: &mut soulshale_game::level::Level,
        cx: &mut soulshale_game::mob::MobContext,
        global: &Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
        dimension: &str,
        id: EntityId,
    ) {
        self.tick_players(
            level,
            cx,
            global,
            frame,
            dimension,
            &mut PortalRequests::default(),
            Some(id),
        );
    }

    /// [`Self::tick_players`] of a world without players: no player ticks, and nothing to
    /// work ahead for.
    fn tick_without_players(
        &mut self,
        world: &mut soulshale_game::level::Level,
        global: &Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
    ) {
        let level_data = world.game_data_arc().cloned();
        self.ticking.clear();
        if !self.ahead.is_empty() {
            self.ahead = Vec::new();
        }
        crate::scoreboard::update_criteria(
            level_data.as_deref(),
            &global.parts(),
            &mut world.entities,
        );
        self.deliver(world, global, frame);
    }

    /// [`Self::do_tick`], or with `arrived` only the rest of that player's tick.
    #[allow(
        clippy::too_many_arguments,
        reason = "shared state and frame are separate parameters"
    )]
    fn tick_players(
        &mut self,
        world_mut: &mut soulshale_game::level::Level,
        cx: &mut soulshale_game::mob::MobContext,
        global: &Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
        dimension: &str,
        portals: &mut PortalRequests,
        arrived: Option<EntityId>,
    ) {
        let mut ahead = std::mem::take(&mut self.ahead);
        if arrived.is_none()
            && let Some(compute) = self
                .compute
                .as_ref()
                .filter(|c| crate::players::works_ahead(c, world_mut.entities.player_count()))
        {
            let blocks = WorldBlocks(&world_mut.chunks);
            let world = survival::AheadWorld {
                blocks: &blocks,
                facts: &global.world.level.block_facts,
                border: Some(&world_mut.border),
            };
            work_ahead(compute, &world_mut.entities, world, &mut ahead);
        } else if !ahead.is_empty() {
            ahead = Vec::new();
        }
        let mut ids = std::mem::take(&mut self.ticking);
        ids.clear();
        ids.extend(
            world_mut
                .entities
                .all_players()
                .map(|(id, _)| id)
                .filter(|&id| arrived.is_none_or(|a| a == id)),
        );
        let mut run = Run {
            ids,
            next: 0,
            arrived: arrived.is_some(),
            after_use: None,
            ahead,
            removed: std::mem::take(&mut self.scratch),
            gear: std::mem::take(&mut self.gear),
        };
        while let Some((id, u)) =
            self.tick_to_use(world_mut, cx, global, dimension, portals, &mut run)
        {
            let hooks = crate::plugins::hooks(global, dimension);
            let mut site = LevelSite {
                level: world_mut,
                global,
                frame,
                dimension,
                hooks: &hooks,
            };
            soulshale_game::player::using::finish(&mut site, id, u);
            // The handlers may have changed the blocks.
            run.ahead.clear();
        }
        self.ticking = run.ids;
        self.gear = run.gear;
        self.ahead = run.ahead;
        self.finish_player_ticks(world_mut, global, frame, &mut run.removed);
        self.scratch = run.removed;
    }

    /// The players' ticks from `run.next` on: to the end, or to a use of an item that is over now
    /// and whose events get the whole level. The caller finishes the use and goes on.
    #[allow(
        clippy::too_many_arguments,
        reason = "shared state and frame are separate parameters"
    )]
    fn tick_to_use(
        &mut self,
        world_mut: &mut soulshale_game::level::Level,
        cx: &mut soulshale_game::mob::MobContext,
        global: &Global,
        dimension: &str,
        portals: &mut PortalRequests,
        run: &mut Run,
    ) -> Option<(EntityId, UsingItem)> {
        let level = &global.world.level;
        let values = std::sync::Arc::clone(&world_mut.values);
        // The players' `pushEntities` and `touch` see the level without its entities, as the
        // mob ticks do.
        let mut ents = std::mem::take(&mut world_mut.entities);
        let mut random = world_mut.lend_random();
        let mut ended = None;
        {
            let world: &soulshale_game::level::Level = world_mut;
            let (chunks, block_entities) = (&world.chunks, &world.block_entities);
            let blocks = WorldBlocks(chunks);
            let (weather, climate) = (self.weather, self.climate.clone());
            let raining = |pos| raining_at(chunks, climate.as_deref(), &weather, pos);
            let hooks = crate::plugins::hooks(global, dimension);
            let names =
                |name: &str, uuid| crate::scoreboard::display_name(&global.parts(), name, uuid);
            let teams = |holder: &str| crate::scoreboard::entity_team(&global.parts(), holder);
            // `EndGatewayBlock.entityInside`: a gateway takes a player unless it cools down,
            // then starts its cooldown (applied after the tick, seen at once by the others).
            let gateways = &mut portals.gateways;
            let mut enter_gateway = |pos: BlockPos| {
                let ready = matches!(
                    block_entities.get(pos),
                    Some(BlockEntity::EndGateway(gateway)) if !gateway.is_cooling_down()
                ) && !gateways.contains(&pos);
                if ready {
                    gateways.push(pos);
                }
                ready
            };
            // The plugins' damage and death events of a ticking player see the world.
            let mut spares = self.lend_spares.take();
            {
                let mut lend = survival::PlayerLend::new(
                    world.game_data(),
                    Some(world),
                    &mut ents,
                    &hooks,
                    &mut spares,
                );
                let mut env = self.env(
                    world_mut.game_data(),
                    &world_mut.seeds,
                    &mut random,
                    level,
                    &values,
                    &blocks,
                    &raining,
                    dimension,
                    &mut enter_gateway,
                    &hooks,
                    &names,
                    &teams,
                );
                env.level = Some(world);
                env.hook_world.level = Some(world);
                env.border = Some(&world.border);
                env.ahead = &run.ahead;
                env.lend = Some(&mut lend);
                let mut solids = Vec::new();
                while let Some(&id) = run.ids.get(run.next) {
                    let gear = &mut run.gear;
                    let ticked = match run.after_use.take() {
                        Some(base) => {
                            rest_of_tick(&mut env, world, cx, id, base, &mut solids, gear)
                                .map(Ticked::Whole)
                        }
                        None => {
                            tick_player(&mut env, world, cx, id, run.arrived, &mut solids, gear)
                        }
                    };
                    match ticked {
                        Some(Ticked::EndsUse(u, base)) => {
                            run.after_use = Some(base);
                            ended = Some((id, u));
                            break;
                        }
                        Some(Ticked::Whole(TickResult::Remove | TickResult::Credits)) => {
                            run.removed.push(id);
                        }
                        Some(Ticked::Whole(TickResult::Portal(kind, entry))) => {
                            portals.travels.push((id, kind, entry));
                        }
                        Some(Ticked::Whole(TickResult::Alive)) | None => {}
                    }
                    run.next += 1;
                }
            }
            self.lend_spares = spares;
        }
        world_mut.entities = ents;
        world_mut.restore_random(random);
        ended
    }

    /// The end of the players' ticks: the players in `removed` leave
    /// the others' view, the scoreboard criteria update and the effects are delivered.
    fn finish_player_ticks(
        &mut self,
        world: &mut soulshale_game::level::Level,
        global: &Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
        removed: &mut Vec<EntityId>,
    ) {
        let level_data = world.game_data_arc().cloned();
        let mut seen = Vec::new();
        // The players that left before in this tick: they and the others do not see each other
        // any more.
        let mut gone = soulshale_base::hash::FxHashSet::default();
        for &id in &*removed {
            // `setRemoved(KILLED)`; a player that won the game stays as it is.
            if (world.entities.player(id)).is_some_and(|p| p.survival.removed) {
                world.leave_removed(id);
            }
            // `ChunkMap.removeEntity` → `TrackedEntity.removePlayer`: everything the player saw
            // leaves its view (the viewers drop it without packets from now on).
            seen.clear();
            self.tracker.seen_of(id, &mut seen);
            seen.retain(|n| !gone.contains(&n.0));
            crate::world::untrack_seen(world, id, &seen);
            let network_id = |id| world.entities.store.get(id).map(|e| e.network_id().0);
            let mut viewers = world.entities.seen_by().get(id).to_vec();
            viewers.retain(|&v| network_id(v).is_some_and(|n| !gone.contains(&n)));
            crate::world::untrack_viewers(world, &viewers, id);
            if !seen.is_empty() {
                self.effects.push(Effect::To {
                    player: id,
                    packet: SharedPacket::of(&RemoveEntities {
                        ids: VarIntList(seen.iter().map(|n| n.0).collect()),
                    }),
                });
            }
            // `remove(KILLED)`: the entity leaves the others' view; the player itself stays
            // until it respawns.
            if let Some(n) = network_id(id) {
                let packet = SharedPacket::of(&RemoveEntities {
                    ids: VarIntList(vec![n]),
                });
                let to = |player| Effect::To {
                    player,
                    packet: std::sync::Arc::clone(&packet),
                };
                self.effects.extend(viewers.into_iter().map(to));
                gone.insert(n);
            }
            // `updatePlayerStatus(false)` → `applyChunkTrackingView(EMPTY)`: the player tracks
            // no chunk until it respawns, so it gets no block, light or block entity updates
            // and no chunks; `dropChunk` sends a dead player no forget packets.
            if let Some(player) = world.entities.player_mut(id) {
                player.connection.chunks.reset();
            }
        }
        crate::scoreboard::update_criteria(
            level_data.as_deref(),
            &global.parts(),
            &mut world.entities,
        );
        self.deliver(world, global, frame);
        // The tracker has nothing left to announce when the entity leaves the world.
        for id in removed.drain(..) {
            let seen = world.entities.tracking_parts().1;
            // Always the first: found at once, however many there are.
            while let Some(&viewer) = seen.get(id).first() {
                if self.tracker.unpair(seen, id, viewer).is_none() {
                    break;
                }
            }
        }
    }
}

/// One player's `doTick` (with `after_portal`, the rest of it after a portal brought the
/// player here): the base tick with the effects and `updatingUsingItem`, then [`rest_of_tick`].
/// `None` when the player is gone.
fn tick_player(
    env: &mut Env<'_>,
    world: &soulshale_game::level::Level,
    cx: &mut soulshale_game::mob::MobContext,
    id: EntityId,
    after_portal: bool,
    solids: &mut Vec<soulshale_base::Aabb>,
    gear: &mut Vec<GearUpdate>,
) -> Option<Ticked> {
    if let Some(lend) = env.lend.as_deref_mut() {
        survival::forget_last_hurt_by_mob(lend.entities(), id, !after_portal);
    }
    // The base tick with the effects.
    let base = survival::with_player(env, id, |entity, data, env| {
        if after_portal {
            std::ops::ControlFlow::Continue(survival::base_tick_after_portal(entity, data, env))
        } else {
            survival::do_tick_base(entity, data, env)
        }
    })?;
    let result = match base {
        std::ops::ControlFlow::Break(result) => {
            pending_teleports(env, id);
            return Some(Ticked::Whole(result));
        }
        std::ops::ControlFlow::Continue(result) => result,
    };
    let ended = lent(env, |ents, env| {
        let ended = using::tick(ents, env, id);
        if let Some(u) = ended
            && !using::wants_level(env.hooks)
        {
            using::finish(&mut using::Lent { ents, env }, id, u);
            return None;
        }
        ended
    });
    if let Some(u) = ended {
        return Some(Ticked::EndsUse(u, result));
    }
    rest_of_tick(env, world, cx, id, result, solids, gear).map(Ticked::Whole)
}

/// A death protection used in the tick teleports (`teleport_randomly`).
fn pending_teleports(env: &mut Env<'_>, id: EntityId) {
    lent(env, |entities, env| {
        soulshale_game::player::apply_pending_teleports(entities, env, id);
    });
}

/// The tick after `updatingUsingItem`: the equipment, `aiStep` with `pushEntities` and `touch`,
/// and the end of the tick. `None` when the player is gone.
fn rest_of_tick(
    env: &mut Env<'_>,
    world: &soulshale_game::level::Level,
    cx: &mut soulshale_game::mob::MobContext,
    id: EntityId,
    result: TickResult,
    solids: &mut Vec<soulshale_base::Aabb>,
    gear: &mut Vec<GearUpdate>,
) -> Option<TickResult> {
    lent(env, |entities, _| {
        survival::server_step_solids(entities, id, solids);
        survival::note_vehicle_movement(entities, id);
    });
    let result = survival::with_player(env, id, |entity, data, env| {
        detect_equipment_updates(entity, data, env, gear);
        survival::do_tick_ai(entity, data, env, result, solids)
    })?;
    // `pushEntities` and `touch` at the end of the player's `aiStep`; the world picks
    // up items, arrows and orbs in the connection tick.
    let riptide = lent(env, |entities, env| {
        soulshale_game::mob::player_ai_step_end(world, entities, env, cx, id, |_, _| {});
        entities.plugin_riptide(id)
    });
    let result = survival::with_player(env, id, |entity, data, env| {
        tick_end(entity, data, env, result, riptide)
    })?;
    pending_teleports(env, id);
    Some(result)
}

/// `player::do_tick_end` with Bukkit's `EntityPoseChangeEvent` when the player's pose changed.
fn tick_end(
    entity: &mut soulshale_world::entity::EntityMut<'_>,
    data: &mut soulshale_game::player::PlayerData,
    env: &mut Env<'_>,
    result: TickResult,
    riptide: bool,
) -> TickResult {
    let before = entity.as_ref().pose();
    let result = survival::do_tick_end(entity, data, env, result, riptide);
    let pose = entity.as_ref().pose();
    let action = soulshale_game::gameplay_actions::action::POSE_CHANGE;
    if pose != before && soulshale_game::gameplay_actions::wants(env.hooks, action) {
        let uuid = entity.as_ref().uuid();
        survival::event_world(env, entity, data, |hooks, world| {
            soulshale_game::gameplay_actions::player_pose_changed(hooks, world, uuid, pose);
        });
    }
    result
}
