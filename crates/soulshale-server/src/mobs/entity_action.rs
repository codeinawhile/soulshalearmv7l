//! A player's actions on entities: attacks, interactions, reach checks and picking.

#[allow(clippy::wildcard_imports, reason = "moved out of the parent module")]
use super::*;
use soulshale_data::names;
use soulshale_game::advancements;

use super::level_use::{AtPacket, HandsThen, LevelUse};
use crate::survival::use_site::LevelSite;

/// One attack, interaction, entity item use, spectate or pick of a player
/// (`handleAttack`, `handleInteract`, `handleUseItem`, ...), as [`WorldMobs::player_actions`]
/// runs it. The scenario harness drives its packet-level players through it too. The
/// `projectile_spawned` effects of the arrows it shot follow.
pub fn player_entity_action(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    network_ids: &Arc<soulshale_world::entity::NetworkIds>,
    player: EntityId,
    action: EntityAction,
) {
    // A queued item use acts on the hands as they were when its packet came.
    let (hooks, held) = (env.hooks, action.held());
    env.packet_at = action.attacked_at();
    with_held(ents, player, held, (hooks, level), |ents| {
        player::with_use(ents, env, player, |ents, env| {
            entity_action(level, ents, env, cx, network_ids, player, action);
        });
    });
    env.packet_at = None;
    soulshale_game::mob::run_projectile_spawned(level, ents, env, cx);
}

/// Runs `f` with the hands of `held` ([`HandsThen`]).
fn with_held<R>(
    ents: &mut Entities,
    player: EntityId,
    held: Option<soulshale_game::player::HeldAt>,
    hooks: (&dyn soulshale_game::hooks::GameHooks, &Level),
    f: impl FnOnce(&mut Entities) -> R,
) -> R {
    let then = HandsThen::enter(ents, player, held);
    let r = f(ents);
    then.leave(ents, player, hooks);
    r
}

/// A player's attack or interaction may change what the target holds or may drop next
/// (shearing, feeding, trading, a name tag): its record goes into the next journal cut.
fn cut_mark_target(ents: &mut Entities, network_id: i32) {
    if let Some(&target) = ents.by_network_id.get(&network_id) {
        ents.cut_mark(target);
    }
}

fn entity_action(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    network_ids: &Arc<soulshale_world::entity::NetworkIds>,
    player: EntityId,
    action: EntityAction,
) {
    let usable = ents
        .player(player)
        .is_some_and(|p| p.game_mode != GameMode::Spectator && !p.survival.is_dead_or_dying());
    unknown_entity_event(env.hooks, level, ents, player, &action);
    match action {
        EntityAction::Attack {
            entity: network_id,
            pose,
        } => {
            if !usable {
                return;
            }
            attack(level, ents, env, cx, player, network_id, &pose);
        }
        EntityAction::Interact {
            entity,
            hand,
            sneaking,
            location,
        } => {
            interact(
                level,
                ents,
                env,
                cx,
                player,
                (entity, hand, sneaking, location),
            );
        }
        EntityAction::HitBlock(pos, state) => {
            if !usable {
                return;
            }
            hit_block(level, ents, env, cx, player, pos, state);
        }
        EntityAction::Punch => {
            // `handlePunch`: `resetAttackStrengthTicker` (also for spectators).
            if let Some(p) = ents.player_mut(player) {
                p.survival.attack_ticker = 0;
            }
        }
        EntityAction::UseItem {
            hand,
            known_movement,
            pos,
            rot,
            on_ground,
            ..
        } => {
            if usable {
                // Thrown projectiles start where the packet came.
                let at = AtPacket::enter(ents, player, (known_movement, pos, rot, on_ground));
                player::use_item(level, ents, env, cx, network_ids, player, hand);
                at.leave(ents, player);
            }
        }
        EntityAction::UseItemOn {
            hand,
            pos,
            face,
            location,
            op,
            ..
        } => {
            if usable {
                player::use_item_on(
                    level,
                    ents,
                    env,
                    network_ids,
                    player,
                    hand,
                    pos,
                    face,
                    location,
                    op,
                );
            }
        }
        EntityAction::StartUsing(hand, _) => {
            if usable {
                using::start(ents, env, network_ids, player, hand);
            }
        }
        EntityAction::BindToFence(pos) => {
            if usable {
                mob::bind_player_mobs(ents, level, env, network_ids, player, pos);
            }
        }
        EntityAction::StartFallFlying => {
            if usable {
                soulshale_game::elytra::start_fall_flying(ents, Some(level), player);
            }
        }
        EntityAction::Stab { .. } => {
            if usable {
                soulshale_game::spear::player_stab(level, ents, env, cx, player);
            }
        }
        EntityAction::StopUsing { main_hand_only } => {
            let using = ents.player(player).and_then(|p| p.survival.using_item);
            if let Some(u) = using
                && (!main_hand_only
                    || u.hand == soulshale_protocol::packets::play::serverbound::Hand::MainHand)
            {
                let stack = soulshale_game::item::ItemStack::new(u.item, 1);
                using::stop(ents, env, player, &stack);
            }
        }
        EntityAction::ReleaseUseItem {
            known_movement,
            pos,
            rot,
            on_ground,
            ..
        } => {
            // A bow shoots from where the packet came.
            let at = AtPacket::enter(ents, player, (known_movement, pos, rot, on_ground));
            using::release(&mut using::Lent { ents, env }, network_ids, player);
            at.leave(ents, player);
        }
        EntityAction::Spectate(network_id) => {
            if let Some(target) = in_reach_bordered(level, ents, player, network_id) {
                soulshale_game::player::spectate(level, ents, env.hooks, player, target);
            }
        }
        EntityAction::PickItem {
            entity,
            include_data,
        } => {
            pick_item_from_entity(level, env.hooks, ents, player, (entity, include_data));
        }
        EntityAction::OpenVehicleInventory => {
            // `openCustomInventoryScreen` of a chest boat or mount the player
            // rides.
            if let Some(v) = ents.vehicle_of(player) {
                if ents.boat(v).is_some_and(|b| b.kind.chest) {
                    minecart::open_container(ents, env, cx, player, v);
                    soulshale_game::mob::chest_vehicle_opened(level, ents, env, cx, player, v);
                } else if let Some(request) = soulshale_game::menu::mount_request(ents, v, player) {
                    cx.menus.push(request);
                }
            }
        }
    }
}

/// `handleAttack` of `player` on the entity (or dragon part) `network_id`.
fn attack(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    player: EntityId,
    network_id: i32,
    pose: &soulshale_game::player::AttackPose,
) {
    cut_mark_target(ents, network_id);
    // `handleAttack` runs when the packet arrives: the attacker as it was then.
    soulshale_game::mob::with_attack_pose(ents, player, pose, |ents| {
        if let Some(target) = begin_attack(level, ents, env, player, network_id) {
            player::attack_entity(level, ents, env, cx, player, target);
        }
    });
}

fn begin_attack(
    level: &Level,
    ents: &mut Entities,
    env: &soulshale_game::survival::Env<'_>,
    player: EntityId,
    network_id: i32,
) -> Option<EntityId> {
    let target = attack_target(level, ents, player, network_id)?;
    let hand = soulshale_protocol::packets::play::serverbound::Hand::MainHand;
    if !mob::attack_allowed(level, ents, env.hooks, player, hand, target) {
        return None;
    }
    // The part the player hit takes the damage (`EnderDragon.hurt(part)`).
    if let Some(i) = mob::part_of(ents, target, network_id)
        && let Some(s) = ents.mob_mut(target).and_then(|m| m.boss.dragon_mut())
    {
        s.hit_part = Some(i);
    }
    Some(target)
}

type Hit = (mob::PacketAttack, mob::SavedPose);

/// An action that stopped for an event whose handlers get the whole level.
enum Paused {
    Hit(Box<Hit>),
    Interact(Box<Interacting>),
    Use(Option<Box<LevelUse>>),
    Steer(Box<super::Steering>),
}

impl Paused {
    /// The rest of the action after its event.
    fn finish(
        self,
        level: &Level,
        ents: &mut Entities,
        env: &mut soulshale_game::survival::Env<'_>,
        cx: &mut MobContext,
    ) {
        match self {
            Paused::Hit(asked) => {
                let (hit, saved) = *asked;
                hit.finish(level, ents, env, cx);
                saved.restore(ents);
            }
            Paused::Interact(asked) => asked.finish(level, ents, env, cx),
            Paused::Steer(asked) => asked.finish(level, ents, env),
            // It ran whole; its projectiles' enchantments follow.
            Paused::Use(_) => {}
        }
    }
}

/// An interaction of a player with an entity in its reach, up to its event.
struct Interacting {
    player: EntityId,
    target: EntityId,
    hand: soulshale_protocol::packets::play::serverbound::Hand,
    sneaking: bool,
    location: Vec3,
    event: soulshale_game::hooks::Event,
}

impl Interacting {
    /// `action` when it is an interaction whose event a plugin listens to.
    fn start(
        level: &Level,
        ents: &mut Entities,
        hooks: &dyn soulshale_game::hooks::GameHooks,
        player: EntityId,
        action: &EntityAction,
    ) -> Option<Box<Interacting>> {
        let EntityAction::Interact {
            entity,
            hand,
            sneaking,
            location,
        } = *action
        else {
            return None;
        };
        if !hooks.wants(soulshale_game::hooks::EventKind::PlayerInteractEntity) {
            return None;
        }
        let target = in_reach_bordered(level, ents, player, entity)?;
        let event = entity_event(hooks, ents, player, target, (hand, location))?;
        cut_mark_target(ents, entity);
        Some(Box::new(Interacting {
            player,
            target,
            hand,
            sneaking,
            location,
            event,
        }))
    }

    /// Fires the event with the whole `level`.
    fn ask(&mut self, level: &mut Level, hooks: &dyn soulshale_game::hooks::GameHooks) {
        let mut lent = soulshale_game::hooks::LentLevel::with_entities(level);
        hooks.event_level(&mut lent, &mut self.event);
    }

    /// The interaction, unless a handler cancelled it or removed one of the two.
    fn finish(
        self,
        level: &Level,
        ents: &mut Entities,
        env: &mut soulshale_game::survival::Env<'_>,
        cx: &mut MobContext,
    ) {
        let (player, target) = (self.player, self.target);
        let here = ents.player(player).is_some() && ents.store.get(target).is_some();
        if self.event.cancelled || !here {
            return;
        }
        let how = (self.hand, self.sneaking, self.location);
        player::with_use(ents, env, player, |ents, env| {
            interact_with(level, ents, env, cx, player, target, how);
        });
    }
}

fn start_attack(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    player: EntityId,
    network_id: i32,
    pose: &player::AttackPose,
) -> Option<Hit> {
    let saved = mob::SavedPose::enter(ents, player, pose)?;
    if let Some(target) = begin_attack(level, ents, env, player, network_id) {
        if ents.mob(target).is_some() || ents.player(target).is_some() {
            if let Some(hit) = mob::PacketAttack::start(level, ents, env, cx, player, target) {
                return Some((hit, saved));
            }
        } else {
            player::attack_entity(level, ents, env, cx, player, target);
        }
    }
    saved.restore(ents);
    None
}

/// `handleInteract` of `player` on the entity `entity` with `hand`, sneaking or not, at
/// `location` on it.
fn interact(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    player: EntityId,
    (entity, hand, sneaking, location): (
        i32,
        soulshale_protocol::packets::play::serverbound::Hand,
        bool,
        Vec3,
    ),
) {
    cut_mark_target(ents, entity);
    let Some(target) = in_reach_bordered(level, ents, player, entity) else {
        return;
    };
    if player_entity_event(env.hooks, level, ents, player, target, (hand, location)) {
        return;
    }
    let how = (hand, sneaking, location);
    interact_with(level, ents, env, cx, player, target, how);
}

/// The interaction itself, after its event.
fn interact_with(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    player: EntityId,
    target: EntityId,
    (hand, sneaking, location): (
        soulshale_protocol::packets::play::serverbound::Hand,
        bool,
        Vec3,
    ),
) {
    // The interaction uses what the handlers left in the hand.
    if let Some(p) = ents.player_mut(player) {
        p.inventory.start_use();
    }
    // `handleInteract`: the stack before the interaction for
    // `player_interacted_with_entity`.
    let interacted = TriggerKind::PLAYER_INTERACTED_WITH_ENTITY;
    let used =
        advancements::listens(ents, player, interacted).then(|| mob::held(ents, player, hand));
    // The target as it was, for a target the interaction removes (a bucketed fish
    // still matches: Vanilla passes the removed entity object).
    let before = used
        .is_some()
        .then(|| advancements::snapshot(level.game_data(), ents, target))
        .flatten();
    // `Player.interactOn`: a spectator only opens menus.
    let spectator = ents
        .player(player)
        .is_none_or(|p| p.game_mode == GameMode::Spectator);
    let knot = ents
        .store
        .get(target)
        .is_some_and(|e| e.kind() == ids::LEASH_KNOT);
    // `Player.interactOn`: a held item on cooldown (a thrown ender pearl's) does nothing.
    let cooling =
        !spectator && player::is_on_cooldown(ents, player, &mob::held(ents, player, hand));
    let r = if cooling || spectator && (knot || ents.decor(target).is_some()) {
        mob::Interaction::Pass
    } else if knot {
        mob::knot_interact(level, ents, env, cx, player, target, hand, sneaking)
    } else if ents.decor(target).is_some() {
        soulshale_game::decoration::interact(level, ents, env, cx, player, target, hand, sneaking)
    } else if ents
        .mob(target)
        .is_some_and(|m| m.kind == soulshale_game::mob::Kind::ArmorStand && m.is_alive())
        && let r @ (mob::Interaction::Success | mob::Interaction::Consume) =
            soulshale_game::decoration::stand_interact(ents, env, player, target, hand, location)
    {
        r
    } else {
        mob::interact_on(level, ents, env, cx, player, target, hand, sneaking)
    };
    if r.consumes()
        && let Some(used) = used
    {
        advancements::fire(ents, player, interacted, |ents| {
            Event::EntityItem(
                interacted,
                advancements::snapshot(level.game_data(), ents, target).or(before),
                used,
            )
        });
    }
    if r == mob::Interaction::Success
        && let Some(p) = ents.player_mut(player)
    {
        // `swingAndResetAttackStrength`.
        p.survival.attack_ticker = 0;
    }
}

/// The enchantment effects of the weapon of `player` hitting the block `state` at `pos`.
fn hit_block(
    level: &Level,
    ents: &mut Entities,
    env: &mut soulshale_game::survival::Env<'_>,
    cx: &mut MobContext,
    player: EntityId,
    pos: BlockPos,
    state: soulshale_data::block::BlockState,
) {
    // `EnchantmentHelper.onHitBlock(level, mainHand, player, player, MAINHAND,
    // atCenterOf(pos), state)`.
    let Some(weapon) = ents
        .player(player)
        .map(|p| p.inventory.selected_item().clone())
    else {
        return;
    };
    soulshale_game::mob::hit_block_effects(
        level,
        ents,
        env,
        cx,
        &weapon,
        player,
        Some(player),
        Some(soulshale_game::item::EquipmentSlot::MainHand),
        pos,
        state,
        Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ),
    );
}

/// The entity (or dragon part) with `network_id` and its box: a dragon
/// part (`getEntityOrPart`) is reached by its own box; the hit goes to the dragon.
fn entity_or_part(ents: &Entities, network_id: i32) -> Option<(EntityId, Aabb)> {
    let target = ents.by_network_id(network_id)?;
    let te = ents.store.get(target)?;
    let target_box = match mob::part_of(ents, target, network_id) {
        Some(i) => ents
            .mob(target)
            .and_then(|m| m.boss.dragon())
            .map_or(te.aabb(), |s| s.part_box(i)),
        None => te.aabb(),
    };
    Some((target, target_box))
}

/// `getEyePosition` of a player.
fn eye_of(ents: &Entities, player: EntityId) -> Option<Vec3> {
    let pe = ents.store.get(player)?;
    // `getEyePosition()`: the pose's eye height (crouching 1.27, not 1.5 / 1.8 * 1.62).
    Some(Vec3::new(
        pe.pos().x,
        pe.pos().y + soulshale_game::player::player_eye_height(ents, player),
        pe.pos().z,
    ))
}

/// The player's `entityInteractionRange()`.
fn entity_range(
    data: Option<&soulshale_gamedata::GameData>,
    ents: &Entities,
    player: EntityId,
) -> f64 {
    ents.player(player).map_or(3.0, |p| {
        soulshale_game::player::interaction_ranges(
            data,
            &p.survival.effects.modifiers,
            &p.inventory,
            p.game_mode,
        )
        .1
    })
}

/// `level.getWorldBorder().isWithinBounds(target.blockPosition())`.
fn in_border(level: &Level, ents: &Entities, target: EntityId) -> bool {
    ents.store.get(target).is_some_and(|e| {
        let p = BlockPos::containing(e.pos().x, e.pos().y, e.pos().z);
        level
            .border
            .is_within_bounds(f64::from(p.x), f64::from(p.z))
    })
}

/// The entity with `network_id` if `player` can reach it (`isWithinEntityInteractionRange`
/// with a buffer of 3: the entity interaction range plus 3 from the eyes to its box).
fn in_reach(
    data: Option<&soulshale_gamedata::GameData>,
    ents: &Entities,
    player: EntityId,
    network_id: i32,
) -> Option<EntityId> {
    let (target, target_box) = entity_or_part(ents, network_id)?;
    if target == player {
        return None;
    }
    let max = entity_range(data, ents, player) + 3.0;
    (distance_sqr_to_box(&target_box, eye_of(ents, player)?) < max * max).then_some(target)
}

/// [`in_reach`] inside the world border (`handleInteract`, `handleSpectatorAction`).
fn in_reach_bordered(
    level: &Level,
    ents: &Entities,
    player: EntityId,
    network_id: i32,
) -> Option<EntityId> {
    in_reach(level.game_data(), ents, player, network_id).filter(|&t| in_border(level, ents, t))
}

/// `handleAttack`'s checks: the target is inside the world border and within the main hand's
/// `attack_range` (`isWithinAttackRange(mainHand, box, 3)`), the main hand holds no
/// `piercing_weapon` and its `minimum_attack_charge` is reached (`cannotAttackWithItem(5)`);
/// the player itself, items, experience orbs and arrows that cannot be attacked are refused.
fn attack_target(
    level: &Level,
    ents: &Entities,
    player: EntityId,
    network_id: i32,
) -> Option<EntityId> {
    let (target, target_box) = entity_or_part(ents, network_id)?;
    if target == player {
        return None;
    }
    attack_reaches(level, ents, player, (target, target_box))?;
    // `cannotAttackWithItem(mainHand, 5)`.
    let p = ents.player(player)?;
    let required = soulshale_game::spear::minimum_attack_charge(p.inventory.selected_item());
    let optimistic = (p.survival.attack_ticker as f32 + 5.0)
        / soulshale_game::mob::attack_strength_delay(ents, player);
    if required > 0.0 && optimistic < required {
        return None;
    }
    Some(target)
}

/// What `handleAttack` kicks for: items, experience orbs, arrows and tridents.
fn is_invalid_target(ents: &Entities, target: EntityId) -> bool {
    ents.store.get(target).is_some_and(|e| {
        [
            ids::ITEM,
            ids::EXPERIENCE_ORB,
            ids::ARROW,
            ids::SPECTRAL_ARROW,
            ids::TRIDENT,
        ]
        .contains(&e.kind())
    })
}

/// The reason and `kick_cause` to kick `player` with for `action`: an attack on itself or on
/// something that cannot be attacked. With Paper plugins (`paper`) what a player does to itself
/// kicks as on Paper: wherever it is, whatever it holds, and also when it uses itself.
pub(crate) fn refused(
    level: &Level,
    ents: &Entities,
    player: EntityId,
    action: &EntityAction,
    paper: bool,
) -> Option<(soulshale_protocol::text::Component, u32)> {
    use soulshale_abi::events::kick_cause;
    use soulshale_protocol::text::Component;
    let (&network_id, attacks) = match action {
        EntityAction::Attack { entity, .. } => (entity, true),
        EntityAction::Interact { entity, .. } if paper => (entity, false),
        _ => return None,
    };
    let known = ents.by_network_id(network_id);
    let itself = known == Some(player);
    if !itself && (known.is_some() || !attacks) {
        return None;
    }
    let p = ents.player(player)?;
    if p.game_mode == GameMode::Spectator || p.survival.is_dead_or_dying() {
        return None;
    }
    if itself && paper {
        let reason = Component::text("Cannot interact with self!");
        return Some((reason, kick_cause::SELF_INTERACTION));
    }
    let target = if itself {
        player
    } else {
        invalid_target(level, ents, player, network_id)?
    };
    let target_box = ents.store.get(target)?.aabb();
    attack_reaches(level, ents, player, (target, target_box))?;
    let cause = if itself {
        kick_cause::SELF_INTERACTION
    } else {
        kick_cause::INVALID_ENTITY_ATTACKED
    };
    let reason = Component::translatable("multiplayer.disconnect.invalid_entity_attacked", vec![]);
    Some((reason, cause))
}

/// Kicks `player` for `action` ([`refused`]), which does nothing then. Where a plugin listens, its
/// event runs first.
fn kick_refused(
    level: &Level,
    ents: &mut Entities,
    global: &Global,
    player: EntityId,
    action: &EntityAction,
) -> bool {
    if !matches!(
        action,
        EntityAction::Attack { .. } | EntityAction::Interact { .. }
    ) {
        return false;
    }
    let paper = crate::plugins::java_plugins(global);
    let Some((reason, cause)) = refused(level, ents, player, action, paper) else {
        return false;
    };
    let Some(uuid) = ents.store.get(player).map(|e| e.uuid()) else {
        return false;
    };
    let Some(p) = ents.player_mut(player) else {
        return false;
    };
    // Paper says nothing of players that act on themselves.
    if !(paper && cause == soulshale_abi::events::kick_cause::SELF_INTERACTION) {
        let what = "tried to attack an invalid entity";
        let name = &p.profile.name;
        let warnings = &mut p.connection.movement.warnings;
        warnings.warn(what, format_args!("Player {name} {what}"));
    }
    crate::players::kick_asking(
        global,
        crate::plugins::asked_kicks::AskedKick {
            player: uuid,
            sink: std::sync::Arc::clone(&p.connection.sink),
            reason,
            cause,
            certain: false,
        },
    );
    true
}

/// The item, experience orb, arrow or trident `network_id` in attack range of `player`: the index
/// of network ids leaves them out, as nobody aims at them.
fn invalid_target(
    level: &Level,
    ents: &Entities,
    player: EntityId,
    network_id: i32,
) -> Option<EntityId> {
    let (_, max) = attack_limits(level, ents, player)?;
    let eye = eye_of(ents, player)?;
    let area = Aabb::new(eye.x, eye.y, eye.z, eye.x, eye.y, eye.z).inflate(max, max, max);
    let mut found = None;
    ents.store.for_each_in_until(&area, |id| {
        let named = (ents.store.get(id)).is_some_and(|e| e.network_id().0 == network_id);
        if named && is_invalid_target(ents, id) {
            found = Some(id);
        }
        named
    });
    found
}

/// The least and the greatest distance from which `handleAttack` lets `player` hit, with its
/// leeway of 3 blocks.
fn attack_limits(level: &Level, ents: &Entities, player: EntityId) -> Option<(f64, f64)> {
    let p = ents.player(player)?;
    let range = soulshale_game::spear::attack_range(
        p.inventory.selected_item(),
        // `AttackRange.defaultFor`: the entity interaction range.
        entity_range(level.game_data(), ents, player) as f32,
    );
    let (min, max) = if p.game_mode == GameMode::Creative {
        (range.min_creative_reach, range.max_creative_reach)
    } else {
        (range.min_reach, range.max_reach)
    };
    let leeway = f64::from(range.hitbox_margin) + 3.0;
    Some((f64::from(min) - leeway, f64::from(max) + leeway))
}

/// `handleAttack` up to what it does to the target: whether that is inside the border and in
/// attack range with its box, and the held item does not stab.
fn attack_reaches(
    level: &Level,
    ents: &Entities,
    player: EntityId,
    (target, target_box): (EntityId, Aabb),
) -> Option<()> {
    if !in_border(level, ents, target) {
        return None;
    }
    let (min, max) = attack_limits(level, ents, player)?;
    let distance = distance_sqr_to_box(&target_box, eye_of(ents, player)?).sqrt();
    if distance < min || distance > max {
        return None;
    }
    let main_hand = ents.player(player)?.inventory.selected_item();
    soulshale_game::spear::piercing_weapon(main_hand)
        .is_none()
        .then_some(())
}

/// `Entity.getPickResult`: a mob's spawn egg, or the item of a vehicle or decoration.
fn pick_result(ents: &Entities, target: EntityId) -> Option<ItemStack> {
    use soulshale_data::registry::ITEM;
    let kind = ents.store.get(target)?.kind();
    if kind == soulshale_data::entity::ids::PLAYER {
        return None;
    }
    if ents.decor(target).is_some() {
        return soulshale_game::decoration::pick_result(ents, target);
    }
    let name = kind.name();
    let item = match name.strip_prefix("minecraft:").unwrap_or(name) {
        "end_crystal" => names::item::END_CRYSTAL.to_owned(),
        "leash_knot" => names::item::LEAD.to_owned(),
        "painting" => names::item::PAINTING.to_owned(),
        "armor_stand" => names::item::ARMOR_STAND.to_owned(),
        "spawner_minecart" => names::entity_type::MINECART.to_owned(),
        "item_frame" | "glow_item_frame" => name.to_owned(),
        other => {
            let egg = format!("minecraft:{other}_spawn_egg");
            if ITEM.id(&egg).is_some() {
                egg
            } else if other.ends_with("minecart")
                || other.ends_with("boat")
                || other.ends_with("raft")
            {
                name.to_owned()
            } else {
                return None;
            }
        }
    };
    ITEM.id(&item).map(|id| ItemStack::new(id, 1))
}

/// `handlePickItemFromEntity` + `tryPickItem`: the entity's item goes to the hotbar.
fn pick_item_from_entity(
    level: &Level,
    hooks: &dyn soulshale_game::hooks::GameHooks,
    ents: &mut Entities,
    player: EntityId,
    (network_id, include_data): (i32, bool),
) {
    let Some(target) = in_reach(level.game_data(), ents, player, network_id) else {
        return;
    };
    let Some(stack) = pick_result(ents, target) else {
        return;
    };
    let (Some(uuid), Some(picked)) = (
        ents.store.get(player).map(|e| e.uuid()),
        ents.store
            .get(target)
            .map(|t| soulshale_game::player::Picked::Entity(t.uuid(), t.kind())),
    ) else {
        return;
    };
    let Some(slots) = ents.player(player).map(|p| p.inventory.pick_slots(&stack)) else {
        return;
    };
    let Some((target_slot, source)) = soulshale_game::player::pick_event(
        hooks,
        uuid,
        picked,
        &stack,
        include_data,
        slots,
        |event| hooks.event_entities(Some(level), ents, event),
    ) else {
        return;
    };
    let Some(p) = ents.player_mut(player) else {
        return;
    };
    let infinite = p.game_mode == GameMode::Creative;
    p.inventory
        .pick_item_at(stack, infinite, target_slot, source);
    let slot = i32::try_from(p.inventory.selected).unwrap_or(0);
    let sink = Arc::clone(&p.connection.sink);
    sink.send(&soulshale_protocol::packets::play::clientbound::SetHeldSlot { slot });
    p.inventory.broadcast_changes(sink.as_ref());
}

/// The players' entity actions and vehicle input of a tick that did not run yet
/// ([`WorldMobs::player_actions`]).
#[derive(Debug)]
pub(crate) struct PlayerActions {
    actions: std::vec::IntoIter<(EntityId, EntityAction)>,
    inputs: std::vec::IntoIter<(EntityId, VehicleInput)>,
}

impl PlayerActions {
    /// Takes them from the players' connections.
    pub(crate) fn take(level: &mut Level) -> PlayerActions {
        let mut actions = Vec::new();
        let mut inputs = Vec::new();
        let riding = !level.entities.riding_is_empty();
        for (id, p) in level.entities.all_players_mut() {
            for action in p.connection.entity_actions.drain(..) {
                actions.push((id, action));
            }
            let v = &mut p.connection.vehicle;
            if riding || v.moved.is_some() {
                inputs.push((id, *v));
                v.moved = None;
                v.jump = None;
            }
        }
        PlayerActions {
            actions: actions.into_iter(),
            inputs: inputs.into_iter(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.actions.len() == 0 && self.inputs.len() == 0
    }
}

impl WorldMobs {
    /// The attacks, interactions, entity item uses and vehicle input of the players since the
    /// last tick (`handleAttack`, `handleInteract`, `handleUseItem`, `handleMoveVehicle`,
    /// `handlePaddleBoat`, sneaking off a vehicle). It stops after an action whose events made
    /// plugins queue writes and leaves the rest in `todo`: the caller applies the writes first,
    /// as the next action (the other hand of the same click) acts on what they changed.
    pub(crate) fn player_actions(
        &mut self,
        todo: &mut PlayerActions,
        level: &mut Level,
        survival: &mut WorldSurvival,
        global: &Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
        dimension: &str,
    ) {
        let state = &global.world.level;
        let hooks = crate::plugins::hooks(global, dimension);
        let values = std::sync::Arc::clone(&level.values);
        let network_ids = std::sync::Arc::clone(level.network_ids_arc());
        let mut resume: Option<Paused> = None;
        // Each call runs an action at least, also when writes still wait.
        let mut ran = false;
        // Kept while a hit waits for the plugins' events.
        let mut packet_at = None;
        loop {
            let mut ents = std::mem::take(&mut level.entities);
            let mut random = level.lend_random();
            let pause = 'actions: {
                let blocks = WorldBlocks(&level.chunks);
                let (weather, climate) = (survival.weather, survival.climate().cloned());
                let chunks = &level.chunks;
                let raining = move |pos| raining_at(chunks, climate.as_deref(), &weather, pos);
                let mut no_gateway = |_| false;
                let names =
                    |name: &str, uuid| crate::scoreboard::display_name(&global.parts(), name, uuid);
                let teams = |holder: &str| crate::scoreboard::entity_team(&global.parts(), holder);
                let mut env = survival.env(
                    level.game_data(),
                    &level.seeds,
                    &mut random,
                    state,
                    &values,
                    &blocks,
                    &raining,
                    dimension,
                    &mut no_gateway,
                    &hooks,
                    &names,
                    &teams,
                );
                env.level = Some(level);
                // The actions of the packets run on the packets' time (the level's, see
                // `TickContext::packet_time`), not on the time the overworld advanced meanwhile.
                env.game_time = level.game_time();
                env.packet_at = packet_at;
                let level: &Level = level;
                // Plugins read the level's blocks in the events of these actions (getting on and
                // off vehicles); the entities are lent to the actions.
                env.hook_world = soulshale_game::hooks::HookWorld {
                    level: Some(level),
                    entities: None,
                    player: None,
                    attributes: None,
                };
                if let Some(paused) = resume.take() {
                    paused.finish(level, &mut ents, &mut env, &mut self.cx);
                    mob::run_projectile_spawned(level, &mut ents, &mut env, &mut self.cx);
                }
                while !todo.is_empty() {
                    if ran && level.plugin_safe_point_due() {
                        break 'actions None;
                    }
                    ran = true;
                    let next = todo.actions.next();
                    packet_at = next.as_ref().and_then(|(_, a)| a.attacked_at());
                    env.packet_at = packet_at;
                    let Some((player, action)) = next else {
                        if let Some((player, input)) = todo.inputs.next()
                            && let Some(asked) = player_vehicle_input(
                                level,
                                &mut ents,
                                &mut env,
                                &mut self.cx,
                                player,
                                input,
                            )
                        {
                            break 'actions Some(Paused::Steer(asked));
                        }
                        continue;
                    };
                    if kick_refused(level, &mut ents, global, player, &action) {
                        continue;
                    }
                    if let EntityAction::Attack { entity, pose } = action
                        && env
                            .hooks
                            .wants(soulshale_game::hooks::EventKind::EntityDamage)
                    {
                        unknown_entity_event(env.hooks, level, &ents, player, &action);
                        if ents.player(player).is_some_and(|p| {
                            p.game_mode != GameMode::Spectator && !p.survival.is_dead_or_dying()
                        }) && let Some(hit) = start_attack(
                            level,
                            &mut ents,
                            &mut env,
                            &mut self.cx,
                            player,
                            entity,
                            &pose,
                        ) {
                            break 'actions Some(Paused::Hit(Box::new(hit)));
                        }
                        mob::run_projectile_spawned(level, &mut ents, &mut env, &mut self.cx);
                        continue;
                    }
                    if let Some(asked) =
                        Interacting::start(level, &mut ents, env.hooks, player, &action)
                    {
                        break 'actions Some(Paused::Interact(asked));
                    }
                    if let Some(use_) =
                        LevelUse::start(level, &mut ents, &mut env, &mut self.cx, player, &action)
                    {
                        break 'actions Some(Paused::Use(Some(use_)));
                    }
                    player_entity_action(
                        level,
                        &mut ents,
                        &mut env,
                        &mut self.cx,
                        &network_ids,
                        player,
                        action,
                    );
                }
                None
            };
            level.restore_random(random);
            level.entities = ents;
            let Some(mut paused) = pause else {
                break;
            };
            match &mut paused {
                Paused::Hit(asked) => asked.0.ask(level, &hooks, &state.damage_types),
                Paused::Interact(asked) => asked.ask(level, &hooks),
                Paused::Steer(asked) => asked.ask(level, &hooks),
                Paused::Use(use_) => {
                    let mut site = LevelSite {
                        level,
                        global,
                        frame,
                        dimension,
                        hooks: &hooks,
                    };
                    if let Some(use_) = use_.take() {
                        use_.run(&mut site, &network_ids);
                    }
                }
            }
            resume = Some(paused);
        }
        self.apply_actions(level, survival, global, frame, dimension);
        soulshale_game::menu::open_requests(level, std::mem::take(&mut self.cx.menus));
        survival.deliver(level, global, frame);
    }
}
