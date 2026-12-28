//! Using an item over time (`LivingEntity.startUsingItem`, `updatingUsingItem`,
//! `releaseUsingItem`, `completeUsingItem`) for players: eating and drinking, blocking with a
//! shield, drawing a bow, loading and firing a crossbow, charging with a spear (its damage is
//! [`crate::spear::tick_players`]). What a stack does comes from its components
//! ([`soulshale_item::consumable`], [`crate::blocking`]), and from the item for those with an own use
//! ([`class_use_duration`]).

use soulshale_base::Vec3;
use soulshale_base::random::{LegacyRandom, RandomSource};
use soulshale_config::GameMode;
use soulshale_data::names;
use soulshale_protocol::packets::play::clientbound::{EntityEvent, SoundSource};
use soulshale_protocol::packets::play::serverbound::Hand;
use soulshale_world::entity::EntityId;

use crate::item::{self, ItemStack};
use crate::output::play_sound;
use crate::state::Entities;
use crate::state::context::Env;
use soulshale_gamedata::GameData;
use soulshale_item::consumable::Consumable;

pub use crate::state::using::UsingItem;

mod consume;
mod shoot;
mod site;
mod throw;

pub use consume::finish;
pub use shoot::release;
pub use site::{Lent, UseSite, wants_level};

/// The equipment slot of a hand.
pub(crate) fn hand_slot(hand: Hand) -> crate::item::EquipmentSlot {
    match hand {
        Hand::MainHand => crate::item::EquipmentSlot::MainHand,
        Hand::OffHand => crate::item::EquipmentSlot::OffHand,
    }
}

fn hand_index(ents: &Entities, player: EntityId, hand: Hand) -> usize {
    match hand {
        Hand::MainHand => ents.player(player).map_or(0, |p| p.inventory.selected),
        Hand::OffHand => crate::inventory::OFFHAND,
    }
}

fn held(ents: &Entities, player: EntityId, hand: Hand) -> ItemStack {
    let i = hand_index(ents, player, hand);
    ents.player(player)
        .map(|p| p.inventory.get(i).clone())
        .unwrap_or_default()
}

/// Draws from the player's own random (`Entity.random`).
fn random<R>(
    ents: &mut Entities,
    player: EntityId,
    f: impl FnOnce(&mut LegacyRandom) -> R,
) -> Option<R> {
    ents.player_mut(player).map(|p| f(&mut p.survival.random))
}

/// `getUseDuration` of the items with their own `use` (`BowItem`, `CrossbowItem`,
/// `TridentItem`, `BrushItem`, `BundleItem`, `SpyglassItem`, `InstrumentItem`); 0 for every
/// other item, whose use is `Item.use` with the stack's components.
fn class_use_duration(data: Option<&GameData>, stack: &ItemStack) -> i32 {
    let name = item::item_id(stack).name();
    if name == names::item::BOW || name == crate::crossbow::CROSSBOW || name == names::item::TRIDENT
    {
        return 72000;
    }
    if name == names::item::BRUSH || soulshale_item::bundle::has_contents(stack) {
        return 200;
    }
    if name == names::item::SPYGLASS {
        return 1200;
    }
    if super::items::instrument(data, stack).is_some() {
        return super::items::instrument_use_ticks(data, stack);
    }
    0
}

/// `getUseDuration` of a stack, 0 when it is not used over time: the item's own, else
/// `Item.getUseDuration` (the `consumable` ticks, or 72000 with `blocks_attacks` or
/// `kinetic_weapon`).
pub(crate) fn use_duration(data: Option<&GameData>, stack: &ItemStack) -> i32 {
    let class = class_use_duration(data, stack);
    if class > 0 {
        return class;
    }
    if let Some(c) = soulshale_item::consumable::consumable(data, stack) {
        return c.consume_ticks();
    }
    if crate::blocking::has_blocks_attacks(stack) || crate::spear::is_kinetic(stack) {
        72000
    } else {
        0
    }
}

/// The stack's `consumable` component as `Item.use` and `Item.finishUsingItem` see it: none
/// for the items with their own use.
fn item_consumable(data: Option<&GameData>, stack: &ItemStack) -> Option<Consumable> {
    if class_use_duration(data, stack) > 0 {
        return None;
    }
    soulshale_item::consumable::consumable(data, stack)
}

/// `ItemStack.causeUseVibration`: `use_effects.interact_vibrations` of the stack (on by
/// default, off for spears).
pub(crate) fn use_vibrations(stack: &ItemStack) -> bool {
    soulshale_item::consumable::use_vibrations(stack)
}

/// `gameEvent(event)` of a player at its position.
fn player_game_event(ents: &Entities, env: &mut Env<'_>, player: EntityId, event: u16) {
    if let Some(pos) = ents.store.get(player).map(|e| e.pos()) {
        crate::output::game_event(env.out, event, pos, Some(player));
    }
}

fn mark(ents: &mut Entities, player: EntityId) {
    if let Some(mut e) = ents.store.get_mut(player) {
        e.mark_data_dirty();
    }
}

/// `startUsingItem(hand)` from `use_item`, when the held item is used over time. A bow needs
/// arrows unless the player has infinite materials; a loaded crossbow fires instead
/// (`CrossbowItem.use`), an empty one needs something to load.
pub fn start(
    ents: &mut Entities,
    env: &mut Env<'_>,
    network_ids: &soulshale_world::entity::NetworkIds,
    player: EntityId,
    hand: Hand,
) {
    start_at(&mut Lent { ents, env }, network_ids, player, hand);
}

/// [`start`] at a site that can lend more to the handlers of its events.
pub fn start_at(
    site: &mut impl UseSite,
    network_ids: &soulshale_world::entity::NetworkIds,
    player: EntityId,
    hand: Hand,
) {
    match site.part(|ents, env| start_use(ents, env, player, hand)) {
        Some(AtOnce::Shoots(weapon)) => {
            shoot::crossbow_shoot(site, network_ids, player, hand, weapon);
        }
        Some(AtOnce::Consumes(stack, c)) => {
            consume::consume(site, player, hand, &stack, &c);
        }
        None => {}
    }
}

/// A use that is over at once.
enum AtOnce {
    /// A loaded crossbow fires.
    Shoots(ItemStack),
    /// Consumed at once.
    Consumes(ItemStack, Consumable),
}

/// Whether [`start`] with the item in `hand` shoots or consumes it at once, with the events of
/// that.
pub fn starts_at_once(
    ents: &Entities,
    data: Option<&GameData>,
    player: EntityId,
    hand: Hand,
) -> bool {
    let i = hand_index(ents, player, hand);
    let Some(stack) = ents.player(player).map(|p| p.inventory.get(i)) else {
        return false;
    };
    if stack.is_empty() {
        return false;
    }
    if crate::crossbow::is_crossbow(stack) {
        return crate::crossbow::is_charged(stack);
    }
    item_consumable(data, stack).is_some_and(|c| c.consume_ticks() <= 0)
}

fn start_use(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    hand: Hand,
) -> Option<AtOnce> {
    let stack = held(ents, player, hand);
    if stack.is_empty() {
        return None;
    }
    if crate::crossbow::is_crossbow(&stack) {
        if crate::crossbow::is_charged(&stack) {
            return Some(AtOnce::Shoots(stack));
        }
        crossbow_projectile(env.data, ents, player)?;
    }
    // `Item.use`: `Consumable.startConsuming` (`canConsume`: food needs `Player.canEat`).
    if let Some(c) = item_consumable(env.data, &stack) {
        let can = soulshale_item::consumable::food(&stack).is_none_or(|food| {
            ents.player(player).is_some_and(|p| {
                food.can_always_eat
                    || matches!(p.game_mode, GameMode::Creative | GameMode::Spectator)
                    || p.survival.food.needs_food()
            })
        });
        if !can {
            return None;
        }
        if c.consume_ticks() <= 0 {
            return Some(AtOnce::Consumes(stack, c));
        }
    }
    let duration = use_duration(env.data, &stack);
    if duration <= 0 {
        return None;
    }
    if crate::trident::is_trident(&stack) && !crate::trident::can_start(ents, env, player, &stack) {
        return None;
    }
    if item::item_id(&stack).name() == names::item::BOW
        && find_arrow(env.data, ents, player).is_none()
    {
        let creative = ents
            .player(player)
            .is_some_and(|p| p.game_mode == GameMode::Creative);
        if !creative {
            return None;
        }
    }
    let kinetic = crate::spear::kinetic_weapon(&stack);
    start_using(ents, env, player, hand, &stack, duration);
    // `Item.use` of a kinetic weapon: `KineticWeapon.makeSound`.
    if let Some(k) = kinetic {
        crate::spear::make_sound(ents, env, player, k.sound.as_ref());
    }
    None
}

/// `LivingEntity.startUsingItem(hand)` of `stack` (the stack in that hand) with its use
/// duration; nothing while an item is in use.
pub fn start_using(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    hand: Hand,
    stack: &ItemStack,
    duration: i32,
) {
    let using = ents
        .player(player)
        .is_some_and(|p| p.survival.using_item.is_some());
    if using || stack.is_empty() {
        return;
    }
    if let Some(p) = ents.player_mut(player) {
        p.set_using_item(Some(UsingItem {
            hand,
            item: stack.item,
            ticks: 0,
            duration,
            crossbow: crate::crossbow::UseFlags::default(),
            emptied: false,
        }));
        p.survival.stabbed.clear();
    }
    mark(ents, player);
    if use_vibrations(stack) {
        let event = crate::game_events::events().item_interact_start;
        player_game_event(ents, env, player, event);
    }
}

/// The stack in use was used up in its `use` (the last ender eye): it stays in use until the
/// hand holds another item (Vanilla keeps the emptied stack as `useItem`).
pub fn mark_emptied(ents: &mut Entities, player: EntityId) {
    if let Some(u) = ents
        .player_mut(player)
        .and_then(|p| p.survival.using_item.as_mut())
    {
        u.emptied = true;
    }
}

/// `stopUsingItem`: the item in use (`stack`) vibrates when it was in use.
pub fn stop(ents: &mut Entities, env: &mut Env<'_>, player: EntityId, stack: &ItemStack) {
    if stop_quietly(ents, player) && !stack.is_empty() && use_vibrations(stack) {
        let event = crate::game_events::events().item_interact_finish;
        player_game_event(ents, env, player, event);
    }
}

/// `stopUsingItem` of whatever the player uses (a plugin's): the used stack vibrates unless it
/// was emptied.
pub fn stop_current(ents: &mut Entities, env: &mut Env<'_>, player: EntityId) {
    let Some(u) = ents.player(player).and_then(|p| p.survival.using_item) else {
        return;
    };
    let stack = if u.emptied {
        ItemStack::default()
    } else {
        ItemStack::new(u.item, 1)
    };
    stop(ents, env, player, &stack);
}

/// `LivingEntity.startUsingItem(hand)` as a plugin calls it: the stack in that hand is used for
/// its use duration, whatever it is (nothing while an item is in use or the hand is empty).
pub fn start_hand(ents: &mut Entities, env: &mut Env<'_>, player: EntityId, hand: Hand) {
    let stack = held(ents, player, hand);
    let duration = use_duration(env.data, &stack);
    start_using(ents, env, player, hand, &stack, duration);
}

/// `ServerPlayer.completeUsingItem` as a plugin calls it: the item in use finishes now; with
/// another item in the hand it is released instead (`releaseUsingItem`).
pub fn complete(
    site: &mut impl UseSite,
    network_ids: &soulshale_world::entity::NetworkIds,
    player: EntityId,
) {
    let using = site.part(|ents, _| {
        let u = ents.player(player)?.survival.using_item?;
        Some((u, held(ents, player, u.hand)))
    });
    let Some((u, stack)) = using else {
        return;
    };
    if u.emptied {
        // `useItem` is the emptied stack: nothing to finish.
        return;
    }
    if stack.is_empty() || stack.item != u.item {
        release(site, network_ids, player);
        return;
    }
    finish(site, player, u);
}

/// `stopUsingItem` without its game event; returns whether an item was in use.
fn stop_quietly(ents: &mut Entities, player: EntityId) -> bool {
    let was = ents.player_mut(player).and_then(|p| {
        p.survival.stabbed = Vec::new();
        let item = p.survival.using_item?;
        p.set_using_item(None);
        Some(item)
    });
    if was.is_some() {
        mark(ents, player);
    }
    was.is_some()
}

/// Whether the player blocks with the item it uses (`isBlocking`: `getItemBlockingWith`).
pub fn is_blocking(ents: &Entities, player: EntityId) -> bool {
    let Some(u) = ents.player(player).and_then(|p| p.survival.using_item) else {
        return false;
    };
    let stack = held(ents, player, u.hand);
    !u.emptied
        && stack.item == u.item
        && crate::blocking::block_delay_ticks(&stack).is_some_and(|delay| u.ticks >= delay)
}

/// The living entity flags of a player (`DATA_LIVING_ENTITY_FLAGS`): using an item and the
/// off hand.
pub fn living_flags(u: Option<UsingItem>) -> u8 {
    match u {
        Some(u) => 1 | if u.hand == Hand::OffHand { 2 } else { 0 },
        None => 0,
    }
}

/// `updatingUsingItem` of a player, between its base tick and `aiStep`: stops when the hand
/// changed, runs the per-tick behaviour. The use that is over now, for the caller to [`finish`].
#[must_use]
pub fn tick(ents: &mut Entities, env: &mut Env<'_>, player: EntityId) -> Option<UsingItem> {
    // The end of `LivingEntity.baseTick` (just before): eyes under water (no bubble column)
    // leave a `#dismounts_underwater` vehicle.
    let underwater = ents
        .player(player)
        .is_some_and(|p| p.survival.fluids.eye_in_water && !p.survival.is_dead_or_dying())
        && ents.vehicle_of(player).is_some()
        && ents.store.get(player).is_some_and(|e| {
            let p = e.pos();
            let eye = soulshale_base::BlockPos::containing(
                p.x,
                p.y + crate::player::player_eye_height(ents, player),
                p.z,
            );
            !env.blocks
                .block_state(eye)
                .is_some_and(|s| env.facts.is_bubble_column(s))
        });
    if underwater {
        crate::riding::dismount_underwater(ents, env, player);
    }
    let u = ents.player(player)?.survival.using_item?;
    let stack = held(ents, player, u.hand);
    if u.emptied {
        // The used stack is empty: it stays in use until the hand holds another item.
        if !stack.is_empty() {
            stop_quietly(ents, player);
        }
        return None;
    }
    if stack.item != u.item || stack.is_empty() {
        stop(ents, env, player, &ItemStack::new(u.item, 1));
        return None;
    }
    let ticks = u.ticks.saturating_add(1);
    if let Some(p) = ents.player_mut(player) {
        // `ServerPlayer.updateUsingItem`: `USING_ITEM`.
        p.advancements.trigger_item(
            crate::state::advancements::trigger::TriggerKind::USING_ITEM,
            &stack,
        );
        if let Some(state) = p.survival.using_item.as_mut() {
            state.ticks = ticks;
        }
    }
    if crate::blocking::block_delay_ticks(&stack) == Some(ticks) {
        // The blocking state becomes visible (`isBlocking`).
        mark(ents, player);
    }
    let remaining = u.duration.saturating_sub(ticks);
    if is_brush(&stack) {
        // `BrushItem.onUseTick` needs the level: [`tick_brushes`]. The brush is no
        // consumable, `completeUsingItem` only stops using it.
        if remaining <= 0 {
            stop(ents, env, player, &stack);
        }
        return None;
    }
    if crate::crossbow::is_crossbow(&stack) {
        // `onUseTick` sees the ticks before this one's (`useItemRemaining` counts down after).
        crossbow_use_tick(ents, env, player, u.hand, ticks.saturating_sub(1));
        return None;
    }
    if soulshale_item::bundle::has_contents(&stack) {
        // `BundleItem.onUseTick` with Vanilla's remaining ticks before the decrement.
        super::items::bundle_use_tick(
            ents,
            env,
            player,
            u.hand,
            remaining.saturating_add(1),
            u.duration,
        );
    }
    // `onUseTick` sees the remaining ticks before this tick's decrement.
    on_use_tick(ents, env, player, &stack, remaining.saturating_add(1));
    // `--useItemRemaining == 0`: an item used with duration 0 (the ender eye) stays in use.
    (remaining == 0 && u.duration < 72000).then_some(u)
}

fn is_brush(stack: &ItemStack) -> bool {
    item::item_id(stack).name() == names::item::BRUSH
}

/// `BrushItem.onUseTick` of every player brushing (after [`tick`], with the entities back
/// in the level): the view ray must hit a block within the block interaction range, else the
/// player stops (`releaseUsingItem`); every tenth tick (`timeElapsed % 10 == 5`) the stroke
/// plays the brush sound and brushes a brushable block (`BrushableBlockEntity.brush`).
pub fn tick_brushes(level: &mut crate::state::Level) {
    let users: Vec<(EntityId, UsingItem)> = level
        .entities
        .all_players()
        .filter_map(|(id, p)| p.survival.using_item.map(|u| (id, u)))
        .collect();
    for (player, u) in users {
        let stack = held(&level.entities, player, u.hand);
        if stack.item != u.item || !is_brush(&stack) {
            continue;
        }
        let Some(hit) = brush_hit(level, player) else {
            if stop_quietly(&mut level.entities, player)
                && use_vibrations(&stack)
                && let Some(at) = level.entities.store.get(player).map(|e| e.pos())
            {
                let event = crate::game_events::events().item_interact_finish;
                level.game_event(
                    event,
                    at,
                    crate::level::game_event::GameEventContext::of(Some(player)),
                );
            }
            continue;
        };
        // `timeElapsed = getUseDuration - ticksRemaining + 1` with the remaining ticks before
        // this tick's decrement: the ticks used so far.
        if u.ticks % 10 != 5 {
            continue;
        }
        let (pos, face) = hit;
        let state = level.block(pos);
        // `spawnDustParticles`: the server shows no particles, but their count and deltas
        // draw from the level random.
        if dusts(state) {
            use soulshale_base::random::RandomSource;
            let random = level.random();
            for _ in 0..random.next_int_between(7, 12) {
                random.next_double();
                random.next_double();
            }
        }
        let sound = crate::block::brushable::brush_sound(state);
        let sound = crate::block::sound_id(sound.strip_prefix("minecraft:").unwrap_or(sound));
        level.play_block_sound(
            Some(player),
            pos,
            sound,
            crate::output::SOUND_BLOCKS,
            1.0,
            1.0,
        );
        if !matches!(
            level.block_entity(pos),
            Some(crate::level::BlockEntity::Brushable(_))
        ) {
            continue;
        }
        let i = hand_index(&level.entities, player, u.hand);
        let mut brush = level
            .entities
            .player_mut(player)
            .and_then(|p| p.inventory.get_mut(i).map(std::mem::take))
            .unwrap_or_default();
        let time = level.game_time();
        let slot = match u.hand {
            Hand::MainHand => crate::item::EquipmentSlot::MainHand,
            Hand::OffHand => crate::item::EquipmentSlot::OffHand,
        };
        crate::block::brushable::brush(level, time, player, pos, face, &mut brush, slot);
        if let Some(p) = level.entities.player_mut(player)
            && let Some(slot) = p.inventory.get_mut(i)
        {
            *slot = brush;
        }
    }
}

/// `shouldSpawnTerrainParticles` and a render shape other than `INVISIBLE`.
fn dusts(state: soulshale_data::block::BlockState) -> bool {
    let name = state.block().name();
    !matches!(
        name.strip_prefix("minecraft:").unwrap_or(name),
        "air"
            | "cave_air"
            | "void_air"
            | "water"
            | "lava"
            | "bubble_column"
            | "barrier"
            | "light"
            | "structure_void"
            | "end_portal"
            | "end_gateway"
            | "moving_piston"
    )
}

/// `ProjectileUtil.getHitResultOnViewVector(player, CAN_BE_PICKED, blockInteractionRange)`:
/// the block and face the player looks at, `None` when nothing or an entity is hit first.
fn brush_hit(
    level: &crate::state::Level,
    player: EntityId,
) -> Option<(soulshale_base::BlockPos, soulshale_base::Direction)> {
    // `blockInteractionRange()`: the attribute (creative players have its +0.5 modifier).
    let range = level.entities.player(player).map_or(4.5, |p| {
        crate::player::play::interaction_ranges(
            level.game_data(),
            &p.survival.effects.modifiers,
            &p.inventory,
            p.game_mode,
        )
        .0
    });
    let e = level.entities.store.get(player)?;
    let info = e.kind().info();
    let eye_height =
        f64::from(info.eye_height) * f64::from(e.dims().height / info.height.max(0.01));
    let rot = e.rot();
    let p = e.pos();
    let eye = Vec3::new(p.x, p.y + eye_height, p.z);
    let view = crate::mob::view_vector(rot.x_rot, rot.y_rot);
    let to = Vec3::new(
        eye.x + view.x * range,
        eye.y + view.y * range,
        eye.z + view.z * range,
    );
    let (pos, at) = crate::mob::physics::clip(level, eye, to)?;
    // An entity on the way is hit first (`getEntityHitResult` with `isPickable`).
    let area =
        soulshale_base::Aabb::new(eye.x, eye.y, eye.z, at.x, at.y, at.z).inflate(1.0, 1.0, 1.0);
    let mut entity_first = false;
    let store = &level.entities.store;
    store.for_each_in(&area, false, |other| {
        if other == player || entity_first {
            return;
        }
        let Some(o) = store.get(other) else {
            return;
        };
        if !pickable(level, other, o.kind()) {
            return;
        }
        let delta = Vec3::new(at.x - eye.x, at.y - eye.y, at.z - eye.z);
        if let Some(t) = ray_box(eye, delta, &o.aabb())
            && t < 1.0
        {
            entity_first = true;
        }
    });
    if entity_first {
        return None;
    }
    Some((pos, hit_face(pos, at, view)))
}

/// `Entity.isPickable` of the entities a view ray can hit: living entities that are not
/// spectators, boats, minecarts and other solid entities, not items, orbs or projectiles.
fn pickable(
    level: &crate::state::Level,
    id: EntityId,
    kind: soulshale_data::entity::EntityTypeId,
) -> bool {
    use soulshale_data::entity::ids;
    if let Some(p) = level.entities.player(id) {
        return !p.unseen() && !p.survival.is_dead_or_dying();
    }
    if let Some(m) = level.entities.mob(id) {
        return m.is_alive();
    }
    crate::vehicle::BoatKind::of(kind).is_some()
        || crate::minecart::MinecartKind::of(kind).is_some()
        || kind == ids::END_CRYSTAL
        || kind == ids::ARMOR_STAND
}

/// The entry fraction of the segment `from + t * delta` (`t` in 0..=1) into the box.
fn ray_box(from: Vec3, delta: Vec3, b: &soulshale_base::Aabb) -> Option<f64> {
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (o, d, lo, hi) in [
        (from.x, delta.x, b.min_x, b.max_x),
        (from.y, delta.y, b.min_y, b.max_y),
        (from.z, delta.z, b.min_z, b.max_z),
    ] {
        if d.abs() < 1e-12 {
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let (a, c) = ((lo - o) / d, (hi - o) / d);
        let (a, c) = if a < c { (a, c) } else { (c, a) };
        t0 = t0.max(a);
        t1 = t1.min(c);
        if t0 > t1 {
            return None;
        }
    }
    Some(t0)
}

/// The face of the block the ray entered at `at`: the side whose plane the hit point lies on,
/// facing against the ray.
fn hit_face(pos: soulshale_base::BlockPos, at: Vec3, view: Vec3) -> soulshale_base::Direction {
    use soulshale_base::Direction;
    let local = Vec3::new(
        at.x - f64::from(pos.x),
        at.y - f64::from(pos.y),
        at.z - f64::from(pos.z),
    );
    let candidates = [
        (local.x, view.x, Direction::West, Direction::East),
        (local.y, view.y, Direction::Down, Direction::Up),
        (local.z, view.z, Direction::North, Direction::South),
    ];
    let mut best = (f64::MAX, Direction::Up);
    for (c, d, low, high) in candidates {
        if d > 0.0 && c.abs() < best.0 {
            best = (c.abs(), low);
        } else if d < 0.0 && (1.0 - c).abs() < best.0 {
            best = ((1.0 - c).abs(), high);
        }
    }
    best.1
}

/// `ItemStack.onUseTick`: the sounds and particles of a consumable while it is consumed.
fn on_use_tick(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    stack: &ItemStack,
    remaining: i32,
) {
    if let Some(c) = soulshale_item::consumable::consumable(env.data, stack)
        && c.should_emit(remaining)
    {
        emit(ents, env, player, &c, 5);
    }
}

/// `Consumable.emitParticlesAndSounds` with the player's random (sound draws only for a sound).
fn emit(ents: &mut Entities, env: &mut Env<'_>, player: EntityId, c: &Consumable, particles: i32) {
    let Some(pos) = ents.store.get(player).map(|e| e.pos()) else {
        return;
    };
    let drawn = random(ents, player, |r| {
        crate::effect::consume::emit_draws(r, c, &c.sound, particles)
    });
    let Some(Some((volume, pitch))) = drawn else {
        return;
    };
    play_sound(
        env.out,
        Some(player),
        pos,
        &c.sound,
        SoundSource::Players,
        volume,
        pitch,
        crate::output::sound_seed(env.seeds),
    );
}

/// Runs `f` with the player as an effect host, its world lent to the plugins' events.
fn with_host(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    f: impl FnOnce(&mut crate::effect::living::PlayerHost<'_, '_, '_>),
) {
    crate::survival::player::lend_player(None, ents, env, &mut None, player, |e, data, env| {
        let mut host = crate::effect::living::PlayerHost {
            entity: e,
            player: data,
            env,
            players: &[],
            names: &[],
            attackers: None,
        };
        f(&mut host);
    });
}

/// `ServerPlayer.completeUsingItem`: `entity_event` 9 to the player.
fn finished_event(ents: &Entities, player: EntityId) {
    if let Some(e) = ents.store.get(player)
        && let Some(p) = ents.player(player)
    {
        p.connection.sink.send(&EntityEvent {
            entity_id: e.network_id().0,
            event: 9,
        });
    }
}

/// `SpyglassItem.stopUsing`: the player's sound for everyone else.
fn spyglass_stop(env: &mut Env<'_>, player: EntityId, pos: Vec3) {
    play_sound(
        env.out,
        Some(player),
        pos,
        names::sound_event::ITEM_SPYGLASS_STOP_USING,
        SoundSource::Players,
        1.0,
        1.0,
        crate::output::sound_seed(env.seeds),
    );
}

/// The first arrow (`#arrows`: arrows, tipped and spectral arrows) in the inventory
/// (`getProjectile`): off hand, main hand, then the slots.
fn find_arrow(data: Option<&GameData>, ents: &Entities, player: EntityId) -> Option<usize> {
    let p = ents.player(player)?;
    let is_arrow = |s: &ItemStack| {
        !s.is_empty()
            && crate::tags::item_known(data, s.item, soulshale_data::tags::item::ARROWS).unwrap_or(
                matches!(
                    item::item_id(s).name(),
                    names::item::ARROW | names::item::TIPPED_ARROW | names::item::SPECTRAL_ARROW
                ),
            )
    };
    if is_arrow(p.inventory.get(crate::inventory::OFFHAND)) {
        return Some(crate::inventory::OFFHAND);
    }
    if is_arrow(p.inventory.selected_item()) {
        return Some(p.inventory.selected);
    }
    (0..36).find(|&i| is_arrow(p.inventory.get(i)))
}

/// Where a player's crossbow load comes from (`Player.getProjectile`).
enum Ammo {
    Slot(usize),
    /// `hasInfiniteMaterials` without ammo: a new arrow.
    Free(ItemStack),
}

/// `Player.getProjectile(crossbow)`: an arrow or rocket in a hand (off hand first), else the
/// first arrow of the inventory, else an arrow for creative players.
fn crossbow_projectile(data: Option<&GameData>, ents: &Entities, player: EntityId) -> Option<Ammo> {
    let p = ents.player(player)?;
    let off = crate::inventory::OFFHAND;
    if crate::crossbow::is_held_projectile(data, p.inventory.get(off)) {
        return Some(Ammo::Slot(off));
    }
    if crate::crossbow::is_held_projectile(data, p.inventory.selected_item()) {
        return Some(Ammo::Slot(p.inventory.selected));
    }
    if let Some(i) = (0..36).find(|&i| crate::crossbow::is_arrow(data, p.inventory.get(i))) {
        return Some(Ammo::Slot(i));
    }
    let arrow = soulshale_data::registry::ITEM.id(names::item::ARROW)?;
    (p.game_mode == GameMode::Creative).then(|| Ammo::Free(ItemStack::new(arrow, 1)))
}

/// `CrossbowItem.onUseTick` of a player after `used` ticks: the loading sounds, and the load
/// once fully drawn (`tryLoadProjectiles`).
fn crossbow_use_tick(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    hand: Hand,
    used: i32,
) {
    let weapon = held(ents, player, hand);
    let duration = crate::crossbow::charge_duration(env.data, &weapon, env.random);
    let Some(mut flags) = ents
        .player(player)
        .and_then(|p| p.survival.using_item)
        .map(|u| u.crossbow)
    else {
        return;
    };
    let stage = crate::crossbow::use_tick(&mut flags, used, duration);
    if let Some(u) = ents
        .player_mut(player)
        .and_then(|p| p.survival.using_item.as_mut())
    {
        u.crossbow = flags;
    }
    let pos = ents.store.get(player).map_or(Vec3::ZERO, |e| e.pos());
    let sounds = crate::crossbow::sounds(env.data, &weapon);
    for (on, sound) in [
        (stage.start_sound, sounds.start.as_deref()),
        (stage.mid_sound, sounds.mid.as_deref()),
    ] {
        if on && let Some(sound) = sound {
            let seed = crate::output::sound_seed(env.seeds);
            play_sound(
                env.out,
                None,
                pos,
                sound,
                SoundSource::Players,
                0.5,
                1.0,
                seed,
            );
        }
    }
    if stage.full
        && !crate::crossbow::is_charged(&weapon)
        && crossbow_load(ents, env, player, hand)
        && let Some(sound) = sounds.end.as_deref()
    {
        let pitch = 1.0 / (env.random.next_float() * 0.5 + 1.0) + 0.2;
        let seed = crate::output::sound_seed(env.seeds);
        play_sound(
            env.out,
            None,
            pos,
            sound,
            SoundSource::Players,
            1.0,
            pitch,
            seed,
        );
    }
}

/// `CrossbowItem.tryLoadProjectiles`: draws the projectiles into `charged_projectiles`. Plugins
/// may cancel it or let it cost nothing, which is not heard either, as on Paper: whether the end
/// sound plays.
fn crossbow_load(ents: &mut Entities, env: &mut Env<'_>, player: EntityId, hand: Hand) -> bool {
    let i = hand_index(ents, player, hand);
    let weapon = held(ents, player, hand);
    let (level, off) = (env.hook_world.level, hand == Hand::OffHand);
    let Some(consume) = crate::hook_events::load_crossbow(ents, level, player, &weapon, off) else {
        return false;
    };
    // The handlers may have changed the inventory.
    let mut weapon = match ents.player(player) {
        Some(p) => p.inventory.get(i).clone(),
        None => return false,
    };
    if !crate::crossbow::is_crossbow(&weapon) {
        return false;
    }
    let creative = ents
        .player(player)
        .is_some_and(|p| p.game_mode == GameMode::Creative);
    let (mut projectile, slot) = match crossbow_projectile(env.data, ents, player) {
        Some(Ammo::Slot(j)) => (
            ents.player(player)
                .map(|p| p.inventory.get(j).clone())
                .unwrap_or_default(),
            Some(j),
        ),
        Some(Ammo::Free(s)) => (s, None),
        None => return false,
    };
    let free = creative || !consume;
    let drawn = crate::crossbow::draw(env.data, &weapon, &mut projectile, free, env.random);
    let Some(p) = ents.player_mut(player) else {
        return false;
    };
    if let Some(j) = slot {
        p.inventory.set(j, projectile);
    }
    if drawn.is_empty() {
        return false;
    }
    crate::crossbow::set_charged(&mut weapon, &drawn);
    p.inventory.set(i, weapon);
    consume
}

/// `BowItem.getPowerForTime`.
pub fn bow_power(ticks: i32) -> f32 {
    let f = f32::from(i16::try_from(ticks.clamp(0, 1000)).unwrap_or(0)) / 20.0;
    ((f * f + f * 2.0) / 3.0).min(1.0)
}

#[cfg(test)]
mod tests;
