//! Plugin events of a player's interactions with entities.

use soulshale_base::Vec3;
use soulshale_config::GameMode;
use soulshale_data::names;
use soulshale_game::entities::Entities;
use soulshale_game::level::Level;
use soulshale_game::player::EntityAction;
use soulshale_protocol::packets::play::serverbound::Hand;
use soulshale_world::entity::EntityId;

/// Fires [`entity_event`]; `true` when a plugin cancelled it or removed the target. The
/// handlers get the world's entities writable, as on Paper (moving, removing or tagging the
/// target, changing the player's inventory).
pub(super) fn player_entity_event(
    hooks: &dyn soulshale_game::hooks::GameHooks,
    level: &Level,
    ents: &mut Entities,
    player: EntityId,
    target: EntityId,
    interact: (Hand, Vec3),
) -> bool {
    let Some(mut ev) = entity_event(hooks, ents, player, target, interact) else {
        return false;
    };
    hooks.event_entities(Some(level), ents, &mut ev);
    // A target a handler removed (e.g. picked up into an item) is not used.
    ev.cancelled || ents.store.get(target).is_none()
}

/// Bukkit's `PlayerInteractEntityEvent` (with the hand and the packet's offset from the
/// target; the event gets the point clicked in the world). `None` when no plugin listens or one of
/// the two is gone.
pub(super) fn entity_event(
    hooks: &dyn soulshale_game::hooks::GameHooks,
    ents: &Entities,
    player: EntityId,
    target: EntityId,
    (hand, at): (Hand, Vec3),
) -> Option<soulshale_game::hooks::Event> {
    use soulshale_game::hooks::EventKind;
    let kind = EventKind::PlayerInteractEntity;
    if !hooks.wants(kind) {
        return None;
    }
    let (pe, te) = (ents.store.get(player)?, ents.store.get(target)?);
    let stack = soulshale_game::mob::held(ents, player, hand);
    Some(soulshale_game::hooks::Event {
        entity: pe.uuid(),
        entity_type: names::entity_type::PLAYER.to_owned(),
        other: te.uuid(),
        other_type: te.kind().name().to_owned(),
        key: soulshale_game::item::item_id(&stack).name().to_owned(),
        item: soulshale_game::hooks::event_item(&stack),
        cause: match hand {
            Hand::MainHand => soulshale_abi::hand::MAIN,
            Hand::OffHand => soulshale_abi::hand::OFF,
        },
        to: soulshale_game::hooks::Place::at(te.pos() + at),
        ..soulshale_game::hooks::Event::new(kind)
    })
}

/// Paper's `PlayerUseUnknownEntityEvent`: the player attacked or used an entity id no entity
/// of the world has (`PLAYER_USE_UNKNOWN_ENTITY`), e.g. one a plugin only sent to the client.
/// Not from the dead or sleeping, nor for what spectators attack.
pub(super) fn unknown_entity_event(
    hooks: &dyn soulshale_game::hooks::GameHooks,
    level: &Level,
    ents: &Entities,
    player: EntityId,
    action: &EntityAction,
) {
    let kind = soulshale_game::hooks::EventKind::PlayerUseUnknownEntity;
    let (network_id, attack, hand, point) = match action {
        EntityAction::Attack { entity, .. } => (*entity, true, Hand::MainHand, Vec3::ZERO),
        EntityAction::Interact {
            entity,
            hand,
            location,
            ..
        } => (*entity, false, *hand, *location),
        _ => return,
    };
    if !hooks.wants(kind)
        || !ents.player(player).is_some_and(|p| {
            !p.survival.is_dead_or_dying()
                && p.survival.sleeping_pos.is_none()
                && !(attack && p.game_mode == GameMode::Spectator)
        })
        || ents.any_by_network_id(network_id).is_some()
    {
        return;
    }
    let Some(uuid) = ents.store.get(player).map(|p| p.uuid()) else {
        return;
    };
    let mut ev = soulshale_game::hooks::Event {
        entity: uuid,
        entity_type: names::entity_type::PLAYER.to_owned(),
        value: i64::from(network_id),
        flags: u32::from(attack),
        cause: match hand {
            Hand::MainHand => soulshale_abi::hand::MAIN,
            Hand::OffHand => soulshale_abi::hand::OFF,
        },
        to: soulshale_game::hooks::Place::at(point),
        ..soulshale_game::hooks::Event::new(kind)
    };
    hooks.event(
        soulshale_game::hooks::HookWorld::split(level, ents),
        &mut ev,
    );
}
