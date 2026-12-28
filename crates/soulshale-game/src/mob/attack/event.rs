//! `PLAYER_ATTACK_ENTITY`, Paper's `PrePlayerAttackEntityEvent`: before a player's melee attack,
//! its riptide spin and each target of a spear's jab or charge.

use soulshale_data::{entity::ids, names};
use soulshale_protocol::packets::play::serverbound::Hand;
use soulshale_world::entity::EntityId;

use crate::hooks::{Event, EventKind, GameHooks, codes, event_item};
use crate::state::{Entities, Level};

/// `!Player.cannotAttack(target)` without its effects: paintings, item frames, cushions and
/// interactions take the attack themselves, and an armor stand refuses it where the player may
/// not interact (spawn protection, outside the world border).
pub(crate) fn will_attack(
    level: &Level,
    ents: &Entities,
    player: EntityId,
    target: EntityId,
) -> bool {
    super::is_attackable(ents, target)
        && ents.decor(target).is_none()
        && ents.store.get(target).is_some_and(|e| {
            e.kind() != ids::ARMOR_STAND
                || level.may_interact(player, crate::survival::player::block_pos(e.pos()))
        })
}

/// Asks the plugins before `player` attacks `target` with what it holds in `hand`: whether none
/// cancelled the attack or removed one of the two. The handlers get the entities writable: the
/// caller reads again what it goes on with.
pub fn attack_allowed(
    level: &Level,
    ents: &mut Entities,
    hooks: &dyn GameHooks,
    player: EntityId,
    hand: Hand,
    target: EntityId,
) -> bool {
    let kind = EventKind::PlayerAttackEntity;
    if !hooks.wants(kind) {
        return true;
    }
    let (Some(pe), Some(te)) = (ents.store.get(player), ents.store.get(target)) else {
        return false;
    };
    let stack = crate::mob::animal::held(ents, player, hand);
    let mut event = Event {
        entity: pe.uuid(),
        entity_type: names::entity_type::PLAYER.to_owned(),
        other: te.uuid(),
        other_type: te.kind().name().to_owned(),
        key: crate::item::item_id(&stack).name().to_owned(),
        item: event_item(&stack),
        cause: match hand {
            Hand::MainHand => codes::hand::MAIN,
            Hand::OffHand => codes::hand::OFF,
        },
        flags: u32::from(will_attack(level, ents, player, target)),
        ..Event::new(kind)
    };
    hooks.event_entities(Some(level), ents, &mut event);
    !event.cancelled && ents.player(player).is_some() && ents.store.get(target).is_some()
}
