//! Queued item uses: the hands and the pose of their packet's time, and the uses whose events get
//! the whole level (a shot, an item consumed at once).

use soulshale_base::Vec3;
use soulshale_config::GameMode;
use soulshale_game::entities::Entities;
use soulshale_game::hooks::{GameHooks, ItemUse};
use soulshale_game::level::Level;
use soulshale_game::mob::MobContext;
use soulshale_game::player::using::{self, UseSite};
use soulshale_game::player::{self, EntityAction, HeldAt};
use soulshale_game::survival::Env;
use soulshale_protocol::packets::play::serverbound::Hand;
use soulshale_world::entity::{EntityFlags, EntityId, NetworkIds, Rotation};

/// The hands of a packet's time (its hotbar slot selected, later swaps with the offhand undone):
/// a use queued for the world acts on the stacks the client used, even after later hotbar changes
/// and hand swaps of the tick.
#[derive(Debug)]
pub(super) struct HandsThen {
    /// The hands, and the slot selected later.
    then: Option<(HeldAt, Option<usize>)>,
}

impl HandsThen {
    pub(super) fn enter(ents: &mut Entities, player: EntityId, held: Option<HeldAt>) -> Self {
        HandsThen {
            then: held.map(|held| {
                let later = ents.player_mut(player).map(|p| {
                    held.undo_swaps(&mut p.inventory);
                    std::mem::replace(&mut p.inventory.selected, held.slot)
                });
                (held, later)
            }),
        }
    }

    /// Redoes the undone swaps, on whatever the use left in the slots.
    pub(super) fn leave(
        self,
        ents: &mut Entities,
        player: EntityId,
        (hooks, level): (&dyn GameHooks, &Level),
    ) {
        if self.then.is_none() {
            return;
        }
        // Plugins wrote to the hands as they are now, before the changes of place are redone.
        if let Some(uuid) = ents.store.get(player).map(|e| e.uuid()) {
            hooks.item_use(uuid, ItemUse::Settles(Some(level), ents));
        }
        self.redo(ents, player);
    }

    fn redo(self, ents: &mut Entities, player: EntityId) {
        let Some((held, later)) = self.then else {
            return;
        };
        let Some(p) = ents.player_mut(player) else {
            return;
        };
        // Without a later change of the client the slot a plugin selected stays.
        if let Some(later) = later.filter(|&later| later != held.slot) {
            p.inventory.selected = later;
        }
        held.redo_swaps(&mut p.inventory);
    }
}

/// The known movement, position, rotation and ground contact of a packet's time; the later ones of
/// the tick come back with [`AtPacket::leave`].
#[derive(Debug)]
pub(super) struct AtPacket {
    pos: Vec3,
    rot: (f32, f32),
    later_movement: Option<Vec3>,
    later_ground: Option<bool>,
    later: Option<(Vec3, Rotation)>,
}

impl AtPacket {
    pub(super) fn enter(
        ents: &mut Entities,
        player: EntityId,
        (known_movement, pos, rot, on_ground): (Vec3, Vec3, (f32, f32), bool),
    ) -> Self {
        let later_movement = ents
            .player_mut(player)
            .map(|p| std::mem::replace(&mut p.connection.movement.known_movement, known_movement));
        let later_ground = ents.store.get_mut(player).map(|mut e| {
            let later = e.as_ref().flags().contains(EntityFlags::ON_GROUND);
            e.set_flags(EntityFlags::ON_GROUND, on_ground);
            later
        });
        AtPacket {
            pos,
            rot,
            later_movement,
            later_ground,
            later: at_packet_time(ents, player, pos, rot),
        }
    }

    pub(super) fn leave(self, ents: &mut Entities, player: EntityId) {
        if let (Some(k), Some(p)) = (self.later_movement, ents.player_mut(player)) {
            p.connection.movement.known_movement = k;
        }
        if let (Some(g), Some(mut e)) = (self.later_ground, ents.store.get_mut(player)) {
            e.set_flags(EntityFlags::ON_GROUND, g);
        }
        if let Some(later) = self.later {
            back_to_later(ents, player, (self.pos, self.rot), later);
        }
    }
}

fn at_packet_time(
    ents: &mut Entities,
    player: EntityId,
    pos: Vec3,
    (y_rot, x_rot): (f32, f32),
) -> Option<(Vec3, Rotation)> {
    let mut e = ents.store.get_mut(player)?;
    let later = (e.as_ref().pos(), e.as_ref().rot());
    if later.0 != pos {
        e.set_pos(pos);
    }
    e.set_rot(Rotation {
        y_rot,
        x_rot,
        ..later.1
    });
    Some(later)
}

/// Puts the player back to the later position and rotation of the tick, unless using the
/// item moved or turned it.
fn back_to_later(
    ents: &mut Entities,
    player: EntityId,
    (pos, (y_rot, x_rot)): (Vec3, (f32, f32)),
    (later_pos, later_rot): (Vec3, Rotation),
) {
    let Some(mut e) = ents.store.get_mut(player) else {
        return;
    };
    let (now_pos, now_rot) = (e.as_ref().pos(), e.as_ref().rot());
    if now_pos == pos && now_pos != later_pos {
        e.set_pos(later_pos);
    }
    if now_rot.y_rot == y_rot && now_rot.x_rot == x_rot {
        e.set_rot(later_rot);
    }
}

/// A queued use whose events get the whole level.
#[derive(Debug)]
pub(super) struct LevelUse {
    player: EntityId,
    hands: HandsThen,
    at: Option<AtPacket>,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    /// A drawn bow shoots.
    Release,
    /// The item shoots or is consumed as it starts, for a click on a block or in the air.
    Start(Hand, Option<player::BegunUse>),
}

impl LevelUse {
    /// `action` up to its events when it is such a use and a plugin listens to them.
    pub(super) fn start(
        level: &Level,
        ents: &mut Entities,
        env: &mut Env<'_>,
        cx: &mut MobContext,
        player: EntityId,
        action: &EntityAction,
    ) -> Option<Box<LevelUse>> {
        let (hand, packet) = match *action {
            EntityAction::ReleaseUseItem {
                known_movement,
                pos,
                rot,
                on_ground,
                ..
            } => (None, Some((known_movement, pos, rot, on_ground))),
            EntityAction::UseItem {
                hand,
                known_movement,
                pos,
                rot,
                on_ground,
                ..
            } => (Some(hand), Some((known_movement, pos, rot, on_ground))),
            EntityAction::StartUsing(hand, _) => (Some(hand), None),
            _ => return None,
        };
        if !using::wants_level(env.hooks) {
            return None;
        }
        let p = ents.player(player)?;
        let does = match hand {
            None => p.survival.using_item.is_some(),
            Some(_) => p.game_mode != GameMode::Spectator && !p.survival.is_dead_or_dying(),
        };
        if !does {
            return None;
        }
        let hands = HandsThen::enter(ents, player, action.held());
        if hand.is_some_and(|hand| !using::starts_at_once(ents, env.data, player, hand)) {
            hands.redo(ents, player);
            return None;
        }
        player::begin_use(ents, env, player);
        // Projectiles start where the packet came.
        let at = packet.map(|packet| AtPacket::enter(ents, player, packet));
        let kind = match hand {
            None => Kind::Release,
            Some(hand) => Kind::Start(
                hand,
                at.is_some().then(|| {
                    let network_ids = level.network_ids();
                    player::begin_item(level, ents, env, cx, network_ids, player, hand)
                }),
            ),
        };
        Some(Box::new(LevelUse {
            player,
            hands,
            at,
            kind,
        }))
    }

    /// The use itself, to its end.
    pub(super) fn run(self, site: &mut impl UseSite, network_ids: &NetworkIds) {
        let player = self.player;
        match &self.kind {
            Kind::Release => using::release(site, network_ids, player),
            Kind::Start(hand, begun) => {
                if begun.as_ref().is_none_or(|b| b.starts) {
                    using::start_at(site, network_ids, player, *hand);
                }
            }
        }
        site.part(|ents, env| {
            if let Kind::Start(_, Some(begun)) = &self.kind {
                player::finish_item(ents, player, begun);
            }
            if let Some(at) = self.at {
                at.leave(ents, player);
            }
            player::end_use(ents, env, player);
            if let Some(level) = env.level {
                self.hands.leave(ents, player, (env.hooks, level));
            }
        });
    }
}
