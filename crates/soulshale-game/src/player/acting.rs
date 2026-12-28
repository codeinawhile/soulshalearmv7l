//! The acting player's living data, in its level while the handlers of its own events run.
//!
//! While a player's packets are handled its [`PlayerData`] is out of the level, and the
//! handlers of a menu or block event get only the level and the player's inventory. The
//! handler of the packet moves the rest (health, food, experience, statistics, recipes) into
//! [`Entities::acting`](crate::state::Entities) for such an event: every view of the level then
//! reads it live and the menu's handlers change it at once. Afterwards it moves back, so there
//! is never a second copy. Only while a plugin listens
//! ([`wanted`]).

use std::sync::{Mutex, PoisonError};

use soulshale_base::Vec3;
use soulshale_config::GameMode;
use soulshale_world::entity::{EntityFlags, EntityId, Rotation};

use super::{Body, Movement, PlayerData, stand_in};
use crate::hooks::acting::{ActingMenu, with_inventory};
use crate::hooks::{EventKind, GameHooks, HookWorld, LentAttributes, LentConnection, Place};
use crate::inventory::PlayerInventory;
use crate::level::Level;
use crate::recipe::book::PlayerRecipeBook;
use crate::sink::PacketSink;
pub use crate::state::acting::Acting;
use crate::state::acting::Stood;
use crate::state::advancements::progress::PlayerAdvancements;
use crate::stats::StatsCounter;
use crate::survival::Survival;

/// Whether the data of the acting player `id` is lent to its level: a plugin listens, whatever
/// the event, and it is not there already.
pub(crate) fn wanted(level: &Level, hooks: &dyn GameHooks, id: EntityId) -> bool {
    vacant(level, id) && hooks.listens()
}

/// Whether the data of the acting player `id` is not in `level`.
pub(crate) fn vacant(level: &Level, id: EntityId) -> bool {
    let acting = level.entities.acting.as_deref();
    acting.is_none_or(|a| a.find(|a| a.entity == id).is_none())
}

/// The parts of a player [`Living::lend`] moves into its level and [`Living::back`] moves
/// back.
pub(crate) struct Living<'a> {
    pub entity: EntityId,
    pub uuid: u128,
    pub survival: &'a mut Survival,
    pub stats: Option<&'a mut StatsCounter>,
    pub recipe_book: Option<&'a mut PlayerRecipeBook>,
    pub advancements: Option<&'a mut PlayerAdvancements>,
    pub game_mode: GameMode,
    pub selected: usize,
    pub on_ground: Option<bool>,
    pub connection: LentConnection,
    /// What the player's connection has to follow already ([`Changed`]).
    pub moved: Vec<Place>,
    pub stood: Option<Box<Stood>>,
}

/// What the handlers changed besides the data that moved back.
pub(crate) struct Changed {
    pub game_mode: GameMode,
    pub connection: LentConnection,
    /// What the player's connection still has to follow: first `stood`, then `moved`.
    pub moved: Vec<Place>,
    pub stood: Option<Box<Stood>>,
}

impl Living<'_> {
    /// Moves the data into `level`, where it is [`vacant`], until [`Self::back`].
    pub(crate) fn lend(&mut self, level: &mut Level) {
        let outer = level.entities.acting.take();
        level.entities.acting = Some(Box::new(Acting {
            entity: self.entity,
            uuid: self.uuid,
            survival: std::mem::take(self.survival),
            stats: self
                .stats
                .as_deref_mut()
                .map(|s| Mutex::new(std::mem::take(s))),
            recipe_book: self.recipe_book.as_deref_mut().map(std::mem::take),
            advancements: self
                .advancements
                .as_deref_mut()
                .map(PlayerAdvancements::take),
            inventory: None,
            menu_out: None,
            game_mode: self.game_mode,
            selected: self.selected,
            on_ground: self.on_ground,
            connection: self.connection,
            moved: std::mem::take(&mut self.moved),
            stood: self.stood.take(),
            outer,
            home: crate::state::hooks::EntityHooks(None),
        }));
    }

    /// Moves the data back.
    pub(crate) fn back(&mut self, level: &mut Level) -> Option<Changed> {
        let mut acting = *level.entities.acting.take()?;
        level.entities.acting = acting.outer.take();
        *self.survival = acting.survival;
        if let (Some(to), Some(stats)) = (self.stats.as_deref_mut(), acting.stats) {
            *to = stats.into_inner().unwrap_or_else(PoisonError::into_inner);
        }
        if let (Some(to), Some(book)) = (self.recipe_book.as_deref_mut(), acting.recipe_book) {
            *to = book;
        }
        if let (Some(to), Some(from)) = (self.advancements.as_deref_mut(), acting.advancements) {
            *to = from;
        }
        Some(Changed {
            game_mode: acting.game_mode,
            connection: acting.connection,
            moved: acting.moved,
            stood: acting.stood,
        })
    }
}

impl PlayerData {
    /// Runs `f` with this player's living data in its `level` for the plugins' handlers. The
    /// data is not in `self` meanwhile: `f` uses only the rest (inventory, connection).
    pub fn acting<R>(
        &mut self,
        level: &mut Level,
        id: EntityId,
        f: impl FnOnce(&mut Self, &mut Level) -> R,
    ) -> R {
        let hooks = level.hooks().cloned();
        let (Some(hooks), Some(uuid)) = (hooks, level.entities.store.get(id).map(|e| e.uuid()))
        else {
            return f(self, level);
        };
        if !wanted(level, &*hooks, id) {
            return f(self, level);
        }
        let connection = LentConnection::new(&self.connection, self.survival.flying);
        let parked = self.park(level, id);
        self.living(id, uuid, connection).lend(level);
        let result = f(self, level);
        let changed = self.living(id, uuid, connection).back(level);
        if parked {
            self.unpark(level, id);
        }
        if let Some(changed) = changed {
            if changed.game_mode != self.game_mode {
                self.game_mode_changed(changed.game_mode);
            }
            self.follow_action(level, id, changed.stood, changed.moved);
        }
        result
    }

    /// Runs `f` with this player's living data and inventory's way ([`with_inventory`]) in
    /// `target`, the level of another world whose menu it uses. `home`: the hooks of its own
    /// level, which its entity stays in.
    pub(crate) fn as_guest<R>(
        &mut self,
        target: &mut Level,
        uuid: u128,
        home: Option<std::sync::Arc<dyn GameHooks + Send>>,
        f: impl FnOnce(&mut Self, &mut Level) -> R,
    ) -> R {
        let connection = LentConnection::new(&self.connection, self.survival.flying);
        let id = crate::state::acting::guest_id();
        self.living(id, uuid, connection).lend(target);
        if let Some(acting) = target.entities.acting.as_deref_mut() {
            acting.home.0 = home;
        }
        let result = f(self, target);
        self.living(id, uuid, connection).back(target);
        result
    }

    /// Lets the connection follow what the handlers of an action did to the player, whose
    /// entity is there already ([`Changed`]).
    pub fn follow_action(
        &mut self,
        level: &Level,
        id: EntityId,
        stood: Option<Box<Stood>>,
        moved: Vec<Place>,
    ) {
        if let Some(stood) = stood {
            self.connection.adopt(stood.connection);
        }
        if !moved.is_empty()
            && let Some(entity) = level.entities.store.get(id)
        {
            let mut body = body_of(&entity);
            let sink = std::sync::Arc::clone(&self.connection.sink);
            apply_moves(
                moved,
                &mut self.connection.movement,
                &mut body,
                sink.as_ref(),
            );
        }
    }

    /// [`Self::acting`] for events that lend nothing themselves: their handlers read this
    /// player, with its inventory, in `level`.
    pub fn lend_to<R>(
        &mut self,
        level: &mut Level,
        id: EntityId,
        f: impl FnOnce(&mut Level) -> R,
    ) -> R {
        self.acting(level, id, |p, level| {
            with_inventory(&mut p.inventory, level, None, f)
        })
    }

    fn living(&mut self, entity: EntityId, uuid: u128, connection: LentConnection) -> Living<'_> {
        Living {
            entity,
            uuid,
            selected: self.inventory.selected,
            survival: &mut self.survival,
            stats: Some(&mut self.stats),
            recipe_book: Some(&mut self.recipe_book),
            advancements: Some(&mut self.advancements),
            game_mode: self.game_mode,
            on_ground: None,
            connection,
            moved: Vec::new(),
            stood: None,
        }
    }

    /// Takes over the game mode a handler set on the lent data (its abilities and packets are
    /// done, [`crate::hooks::LentPlay::set_game_mode`]).
    pub fn game_mode_changed(&mut self, mode: GameMode) {
        self.previous_game_mode = Some(self.game_mode);
        self.game_mode = mode;
        self.connection.movement.dropped_position_ticks = 0;
    }
}

pub(super) fn body_of(entity: &soulshale_world::entity::EntityRef<'_>) -> Body {
    let (flags, rot) = (entity.flags(), entity.rot());
    Body {
        pos: entity.pos(),
        velocity: entity.velocity(),
        y_rot: rot.y_rot,
        x_rot: rot.x_rot,
        on_ground: flags.contains(EntityFlags::ON_GROUND),
        horizontal_collision: false,
        fall_flying: flags.contains(EntityFlags::FALL_FLYING),
    }
}

/// `ServerGamePacketListenerImpl.teleport` of the places the handlers teleported the player to
/// (its entity stands at the last one).
pub(crate) fn apply_moves(
    moved: Vec<Place>,
    movement: &mut Movement,
    body: &mut Body,
    sink: &dyn PacketSink,
) {
    for place in moved {
        movement.teleport(body, place.vec(), place.yaw, place.pitch, sink);
        movement.reset_position(body.pos);
        movement.floating.reset_ticks();
        body.on_ground = !body.fall_flying;
    }
}

impl<T: ActingMenu + crate::hooks::LentMenu> crate::hooks::LentPlay for T {
    fn world(&self) -> HookWorld<'_> {
        let (level, inventory) = ActingMenu::world(self);
        let world = HookWorld::of(level);
        let Some(acting) = level.entities.acting.as_deref() else {
            return world;
        };
        world
            .with_player(acting.uuid, inventory)
            .with_attributes(Some(LentAttributes {
                selected: inventory.selected,
                ..acting.attributes()
            }))
    }

    fn level_mut(&mut self) -> Option<&mut Level> {
        Some(self.world_mut().0)
    }

    fn inventory_mut(&mut self) -> &mut PlayerInventory {
        self.world_mut().1
    }

    fn level_and_inventory(&mut self) -> Option<(&mut Level, &mut PlayerInventory)> {
        Some(self.world_mut())
    }

    fn survival_mut(&mut self) -> Option<&mut Survival> {
        let acting = self.world_mut().0.entities.acting.as_deref_mut()?;
        Some(&mut acting.survival)
    }

    fn add_effect(&mut self, new: crate::effect::EffectInstance) -> Option<bool> {
        let menu_out = self.menu_out();
        let (level, inventory) = self.world_mut();
        let acting = level.entities.acting.as_deref()?;
        if acting.is_guest() {
            return None;
        }
        let id = acting.entity;
        Some(with_inventory(inventory, level, menu_out, |level| {
            add_effect(level, id, new)
        }))
    }

    fn with_survival(&mut self, f: &mut dyn FnMut(&crate::state::Entities, &mut Survival)) -> bool {
        // Nested events read no survival data then, rather than an empty one.
        let level = self.world_mut().0;
        let Some(mut acting) = level.entities.acting.take() else {
            return false;
        };
        level.entities.acting = acting.outer.take();
        f(&level.entities, &mut acting.survival);
        acting.outer = level.entities.acting.take();
        level.entities.acting = Some(acting);
        true
    }

    fn teleport(&mut self, to: Place) -> Option<bool> {
        let world = crate::hooks::LentPlay::world(self);
        let (level, attributes) = (world.level?, world.attributes?);
        let id = level.entities.player_by_uuid(attributes.uuid)?;
        let hooks = level.hooks_for(EventKind::PlayerTeleport);
        let hooks = hooks.as_deref().map(|h| -> &dyn GameHooks { h });
        let cause = crate::hooks::codes::teleport_cause::PLUGIN;
        let Some(place) = super::teleport_event(hooks, world, id, cause, to) else {
            return Some(false);
        };
        Some(place.world.is_none() && self.world_mut().0.move_acting(id, &place))
    }

    fn sets_game_mode(&self) -> bool {
        let acting = ActingMenu::world(self).0.entities.acting.as_deref();
        acting.is_some_and(|acting| !acting.is_guest())
    }

    fn set_game_mode(
        &mut self,
        mode: GameMode,
        sink: &dyn PacketSink,
        broadcast: &mut dyn FnMut(),
    ) -> bool {
        let level = self.world_mut().0;
        let acting = level.entities.acting.as_deref();
        let Some(id) = acting.filter(|a| !a.is_guest()).map(|a| a.entity) else {
            return false;
        };
        let near_ground = mode != GameMode::Spectator && super::in_range_of_ground(level, id);
        let Some(acting) = level.entities.acting.as_deref_mut() else {
            return false;
        };
        acting.survival.flying = acting.connection.flying;
        super::change_game_mode(&mut acting.survival, sink, mode, near_ground, || {
            broadcast();
        });
        acting.connection.flying = acting.survival.flying;
        acting.game_mode = mode;
        true
    }

    fn discover(&mut self, _key: &str, _unlock: bool) -> Option<bool> {
        None
    }

    fn known_recipes(&self, out: &mut dyn FnMut(&str)) {
        let level = ActingMenu::world(self).0;
        if let Some(book) = level
            .entities
            .acting
            .as_deref()
            .and_then(|a| a.recipe_book.as_ref())
        {
            book.known().for_each(out);
        }
    }

    fn break_block(&mut self, _player: u128, _pos: soulshale_base::BlockPos) -> Option<bool> {
        None
    }

    fn stand_in(
        &mut self,
        stands: &mut crate::hooks::Stands<'_>,
        f: &mut dyn FnMut(&mut Level),
    ) -> bool {
        let changes = self.may_change();
        self.lay_menu_back();
        let (level, inventory) = self.world_mut();
        let done = with_inventory(inventory, level, None, |level| {
            stand_in::stand_in(level, stands, changes, f)
        });
        self.take_menu_again();
        done
    }
}

/// `addEffect` of a plugin on the player whose living data is in `level`.
pub(crate) fn add_effect(
    level: &mut Level,
    id: EntityId,
    new: crate::effect::EffectInstance,
) -> bool {
    let data = level.game_data_arc().cloned();
    level.with_lent_entities(|level, ents| {
        crate::effect::add_queued_by_plugin(data.as_deref(), Some(level), ents, id, new)
    })
}

impl Level {
    /// Moves the acting player `id` to `place` now; its connection follows ([`apply_moves`]).
    fn move_acting(&mut self, id: EntityId, place: &Place) -> bool {
        let Some((pos, yaw, pitch)) = super::movement::checked_place(place) else {
            return false;
        };
        let entities = &mut *self.entities;
        let (Some(acting), Some(mut entity)) =
            (entities.acting.as_deref_mut(), entities.store.get_mut(id))
        else {
            return false;
        };
        entity.set_pos(pos);
        entity.set_rot(Rotation {
            y_rot: yaw,
            x_rot: pitch,
            y_head_rot: yaw,
        });
        entity.set_old_pos();
        entity.set_velocity(Vec3::ZERO);
        let connection = &mut acting.connection;
        connection.next_teleport = super::movement::next_teleport(connection.next_teleport);
        connection.teleport = Some(connection.next_teleport);
        connection.teleport_to = Some(pos);
        if let Some(body) = &mut connection.body {
            (body.pos, body.y_rot, body.x_rot) = (pos, yaw, pitch);
        }
        acting.survival.teleported();
        acting.moved.push(Place {
            world: None,
            pos: [pos.x, pos.y, pos.z],
            yaw,
            pitch,
        });
        true
    }
}

/// The player's own inventory menu with its level, for the events in the middle of its clicks. No
/// menu opens in them ([`ActingMenu::may_change`]).
pub(crate) struct OwnMenu<'a> {
    pub inventory: &'a mut PlayerInventory,
    pub level: &'a mut Level,
}

impl ActingMenu for OwnMenu<'_> {
    fn world(&self) -> (&Level, &PlayerInventory) {
        (self.level, self.inventory)
    }

    fn world_mut(&mut self) -> (&mut Level, &mut PlayerInventory) {
        (self.level, self.inventory)
    }
}

impl crate::hooks::LentMenu for OwnMenu<'_> {
    fn inventory(&self) -> &PlayerInventory {
        self.inventory
    }

    fn inventory_mut(&mut self) -> &mut PlayerInventory {
        self.inventory
    }

    fn slots(&self) -> &dyn crate::menu::MenuSlots {
        self.inventory
    }

    fn slots_mut(&mut self) -> &mut dyn crate::menu::MenuSlots {
        self.inventory
    }

    fn level(&self) -> Option<&Level> {
        Some(self.level)
    }

    fn level_mut(&mut self) -> Option<&mut Level> {
        Some(self.level)
    }

    fn play(&self) -> Option<&dyn crate::hooks::LentPlay> {
        self.level.entities.acting.is_some().then_some(self)
    }

    fn play_mut(&mut self) -> Option<&mut dyn crate::hooks::LentPlay> {
        self.level.entities.acting.is_some().then_some(self)
    }
}
