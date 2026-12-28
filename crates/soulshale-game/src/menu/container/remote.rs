//! Menus spanning two worlds. The viewer keeps the cursor and payments. Only the common
//! phase, with both levels lent, installs the live target for a click or broadcast.
use super::{ContainerView, MenuKind, MenuRequest, Opener, Storage};
use crate::actions::{Game, PlayerActions};
use crate::hooks::HookWorld;
use crate::hooks::codes::menu_flag;
use crate::inventory::{Drop, PlayerInventory};
use crate::menu::MenuSlots;
use crate::mob::fam::village::{self, merchant};
use crate::sink::PacketSink;
use crate::state::Level;
use soulshale_base::{BlockPos, Vec3};
use soulshale_config::GameMode;
use soulshale_protocol::sets::ServerboundPlay as Packet;
use soulshale_protocol::text::Component;
use soulshale_world::entity::EntityId;

mod respawn;
pub use respawn::{follow, park};

/// Slot owner resolved under both world borrows.
#[derive(Clone, Copy, Debug)]
pub enum Owner {
    /// 36 storage or 27 ender slots.
    Player(u128, bool),
    /// A living merchant.
    Trader(u128),
    /// A block with optional second half and the identities captured at build.
    Block(BlockPos, Option<BlockPos>, [Option<u32>; 2]),
    /// Workstation slots owned by the session.
    Station(BlockPos),
    /// The live slots of a container entity (a chest or hopper minecart, a chest boat).
    Entity(u128),
}

/// What a tick of a remote menu leaves to do ([`Binding::tick_input`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ticked {
    /// The menu stays open.
    Open,
    /// The menu or its viewer is gone: nothing to close.
    Ended,
    /// The menu must close ([`Binding::close_in`]); `by_client` when its screen closed already.
    Close {
        /// The client closed the screen.
        by_client: bool,
    },
}

/// A binding in the global phase. It contains no copy of either inventory.
#[derive(Debug)]
pub struct Binding {
    viewer: u128,
    session: u64,
    storage: Storage,
    identities: [Option<u32>; 2],
    spectator: bool,
}

pub(crate) fn trading(level: &Level, id: EntityId, viewer: u128, session: u64) -> bool {
    level.entities.mob(id).is_some_and(|m| {
        let trade = &village::state(m).merchant;
        m.is_alive() && trade.remote_trade == Some(session) && trade.trading_uuid == viewer
    })
}

fn request(level: &mut Level, owner: Owner, name: &str, title: Component) -> Option<MenuRequest> {
    let (storage, menu) = match owner {
        Owner::Player(uuid, ender) => {
            let id = level.entities.player_by_uuid(uuid)?;
            (
                Storage::Player(id, ender),
                MenuKind::Generic {
                    rows: if ender { 3 } else { 4 },
                },
            )
        }
        Owner::Block(pos, other, identity) => {
            let request = super::plugin::bound_request(level, None, name, title, pos)?;
            let expected = other.map_or(Storage::Block(pos), |b| Storage::Double(pos, b));
            return (request.storage == expected && super::opened_on(level, expected) == identity)
                .then_some(request);
        }
        Owner::Station(pos) => {
            let request = super::plugin::bound_request(level, None, name, title, pos)?;
            return (request.storage == Storage::Local).then_some(request);
        }
        Owner::Entity(uuid) => {
            let id = level.entities.store.by_uuid(uuid)?;
            let mut request = crate::minecart::menu_request(&level.entities, id, None)?;
            request.title = title;
            return Some(request);
        }
        Owner::Trader(uuid) => {
            let id = level.entities.store.by_uuid(uuid)?;
            let m = level.entities.mob(id)?;
            if !matches!(
                m.kind,
                crate::mob::Kind::Villager | crate::mob::Kind::WanderingTrader
            ) || !m.is_alive()
            {
                return None;
            }
            let trade = &village::state(m).merchant;
            if trade.trading_player.is_some() || trade.remote_trade.is_some() {
                return None;
            }
            merchant::offers_in_level(level, id)?;
            (Storage::Merchant(id), MenuKind::Merchant)
        }
    };
    Some(MenuRequest {
        player: None,
        storage,
        menu,
        title,
        pos: BlockPos::default(),
        block: soulshale_data::block::ids::AIR,
    })
}

/// Whether [`open`] finds the slots of `owner` in `target`.
pub fn can_open(target: &mut Level, owner: Owner, name: &str) -> bool {
    request(target, owner, name, Component::empty()).is_some()
}

/// Closes the menu `viewer` has open because another one opens, ahead of [`open`]: the close
/// event's handlers then reach the world of the new menu's slots.
pub fn close_replaced(home: &mut Level, viewer: u128) {
    if let Some(player) = home.entities.player_by_uuid(viewer) {
        super::close_for_as(home, player, menu_flag::REPLACED);
    }
}

/// Runs its second argument while the plugins' calls of this thread reach its first, a level.
pub type Hold<'a> = &'a mut dyn FnMut(&mut Level, &mut dyn FnMut());

/// The worlds of a menu, both lent to the same global callback.
pub struct Between<'a> {
    /// The viewer's.
    pub home: &'a mut Level,
    /// The one with the menu's slots.
    pub target: &'a mut Level,
    /// Holds `home` while the menu works in `target`: the handlers of its events there find the
    /// viewer's entity through it.
    pub hold: Option<Hold<'a>>,
}

impl std::fmt::Debug for Between<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Between").finish_non_exhaustive()
    }
}

impl Between<'_> {
    /// Runs `f` on the viewer `player`, taken out of its world for it, with its living data in
    /// the target ([`crate::state::PlayerData::as_guest`]); what it drops spawns at the player.
    fn with_viewer<R>(
        &mut self,
        player: EntityId,
        f: impl FnOnce(&mut crate::state::PlayerData, &mut Level, Opener, &mut Vec<Drop>) -> R,
    ) -> Option<R> {
        let uuid = self.home.entities.store.get(player)?.uuid();
        let hooks = self.home.hooks().cloned();
        let mut taken = self.home.entities.take_player(player)?;
        let p = &mut taken.data;
        let who = Opener::of(p);
        let mut drops = Vec::new();
        let mut result = None;
        let mut run = Some(|| {
            result = Some(p.as_guest(self.target, uuid, hooks, |p, target| {
                f(p, target, who, &mut drops)
            }));
        });
        let mut run = || {
            if let Some(run) = run.take() {
                run();
            }
        };
        match self.hold.as_deref_mut() {
            Some(hold) => hold(self.home, &mut run),
            None => run(),
        }
        self.home.entities.return_player(taken);
        for drop in drops {
            Game::drop_in_level(self.home, player, drop);
        }
        result
    }
}

/// Opens the menu over the slots of `owner` for `viewer`.
pub fn open(
    mut worlds: Between<'_>,
    viewer: u128,
    owner: Owner,
    session: u64,
    name: &str,
    title: Component,
) -> Option<(i32, Binding)> {
    close_replaced(worlds.home, viewer);
    let player = worlds.home.entities.player_by_uuid(viewer)?;
    // A menu a handler of the close opened stays.
    if super::open_container(&worlds.home.entities, player).is_some() {
        return None;
    }
    let request = request(worlds.target, owner, name, title)?;
    let storage = request.storage;
    let facts = merchant::player_facts(&worlds.home.entities, player)?;
    let opened = worlds.with_viewer(player, |p, target, who, drops| {
        if let Storage::Merchant(id) = storage {
            let m = target.entities.mob_mut(id)?;
            let trade = &mut village::state_mut(m).merchant;
            trade.remote_trade = Some(session);
            trade.trading_uuid = facts.0;
            trade.trading_hero = facts.1;
            merchant::update_special_prices(m);
        }
        let binding = Binding {
            viewer,
            session,
            storage,
            identities: super::opened_on(target, storage),
            spectator: who.spectator,
        };
        let sink = std::sync::Arc::clone(&p.connection.sink);
        let inv = &mut p.inventory;
        inv.prepared = None;
        super::open_with(inv, target, request, who, drops, sink.as_ref(), None);
        let Some(menu) = inv.container.as_deref_mut() else {
            binding.release(target);
            return None;
        };
        menu.player = viewer;
        menu.session = session;
        menu.reachable = false;
        menu.storage = Storage::Local;
        menu.plugin = true;
        menu.remote = Some(Vec::new());
        Some((menu.state.container_id, binding))
    });
    opened.flatten()
}

impl Binding {
    /// The caller's session key, independent of the wrapping window id.
    pub fn matches(&self, viewer: u128, session: u64) -> bool {
        self.viewer == viewer && self.session == session
    }

    /// Drop only this session's ownership, including on loss of the viewer world.
    pub fn release(&self, target: &mut Level) {
        let positions = match self.storage {
            Storage::Merchant(id) => {
                if trading(target, id, self.viewer, self.session)
                    && let Some(m) = target.entities.mob_mut(id)
                {
                    village::state_mut(m).merchant.remote_trade = None;
                }
                return;
            }
            Storage::Block(a) => [Some(a), None],
            Storage::Double(a, b) => [Some(a), Some(b)],
            _ => return,
        };
        for (i, p) in positions.into_iter().enumerate() {
            if let Some(pos) = p
                && target.block_entity_identity(pos) == self.identities[i]
            {
                crate::block::container::stop_open(target, pos, self.spectator, None);
            }
        }
    }

    /// Closes the viewer's menu of this session; `by_client` when its screen closed already:
    /// no close packet back, and the close event names the player as the cause.
    pub fn close_in(&self, home: &mut Level, by_client: bool) {
        if let Some(player) = home.entities.player_by_uuid(self.viewer)
            && super::open_container(&home.entities, player)
                .is_some_and(|m| m.remote.is_some() && m.session == self.session)
        {
            if by_client {
                super::with_player(home, player, |inv, level, who, _, drops, _| {
                    super::close(inv, level, who, drops, None);
                });
            } else {
                super::close_for_as(home, player, menu_flag::UNUSABLE);
            }
        }
    }

    fn valid(&self, menu: &super::ContainerMenu, level: &Level) -> bool {
        match self.storage {
            Storage::Merchant(id) => trading(level, id, self.viewer, self.session),
            _ => super::menu_still_valid(menu, level, None, &|_| true, &|_| true),
        }
    }

    /// Dispatch queued actions in packet order, then park the session again. Returns
    /// false when the menu closed or the viewer left.
    #[cfg(test)]
    pub fn tick(&self, home: &mut Level, target: &mut Level) -> bool {
        let worlds = Between {
            home: &mut *home,
            target,
            hold: None,
        };
        match self.tick_input(worlds, || {}) {
            Ticked::Open => true,
            Ticked::Ended => false,
            Ticked::Close { by_client } => {
                self.close_in(home, by_client);
                false
            }
        }
    }

    /// The menu's queued actions and its broadcast, up to the close it leaves to the caller
    /// ([`Self::close_in`]), which may lend `target` to the close event's plugin calls
    /// meanwhile. `link` runs before input, detached storage or a close, which move items between
    /// the worlds; a broadcast alone does not.
    pub fn tick_input(&self, mut worlds: Between<'_>, link: impl FnOnce()) -> Ticked {
        let entities = &worlds.home.entities;
        let Some(player) = entities.player_by_uuid(self.viewer) else {
            return Ticked::Ended;
        };
        let Some(pos) = entities.store.get(player).map(|p| p.pos()) else {
            return Ticked::Ended;
        };
        let ours = super::open_container(entities, player)
            .is_some_and(|m| m.session == self.session && m.remote.is_some());
        if !ours {
            return Ticked::Ended;
        }
        let ticked = worlds.with_viewer(player, |p, target, _, drops| {
            let sink = std::sync::Arc::clone(&p.connection.sink);
            self.input(&mut p.inventory, target, pos, sink.as_ref(), (drops, link))
        });
        ticked.unwrap_or(Ticked::Ended)
    }

    fn input(
        &self,
        inv: &mut PlayerInventory,
        target: &mut Level,
        pos: Vec3,
        sink: &dyn PacketSink,
        (drops, link): (&mut Vec<Drop>, impl FnOnce()),
    ) -> Ticked {
        let Some(menu) = inv.container.as_mut() else {
            return Ticked::Ended;
        };
        let Some(queue) = menu.remote.take() else {
            return Ticked::Ended;
        };
        if menu.shared.is_none() && !(menu.kind == MenuKind::Beacon && menu.opened_on[0].is_none())
        {
            menu.storage = self.storage;
            menu.plugin = false;
        }
        let replaced = super::detached::changed(menu, target);
        let mut keep = self.valid(menu, target);
        let mut by_client = false;
        if !queue.is_empty() || replaced || !keep {
            link();
        }
        if keep {
            super::with_view(inv, target, pos, None, None, |view| {
                // The viewer's experience and random are in the target ([`Between`]).
                view.acting = true;
                if view.menu.kind == MenuKind::Merchant {
                    view.flush_merchant(sink);
                }
                for packet in queue {
                    if matches!(&packet, Packet::ContainerClose(c) if c.container_id == view.menu.state.container_id)
                    {
                        keep = false;
                        by_client = true;
                        break;
                    }
                    let acting = view.level.entities.acting.as_deref();
                    let mode = acting
                        .filter(|a| a.survival.health > 0.0)
                        .map(|a| a.game_mode);
                    if !replaced
                        && !super::detached::changed(view.menu, view.level)
                        && let Some(mode) = mode.filter(|&m| m != GameMode::Spectator)
                    {
                        if let Packet::PlaceRecipe(recipe) = packet {
                            place_recipe(view, &recipe, mode, drops, sink);
                        } else {
                            self.apply(view, packet, mode, drops);
                        }
                    }
                    keep = self.valid(view.menu, view.level);
                    if !keep {
                        break;
                    }
                    crate::menu::send_all(view, sink);
                }
                if keep {
                    view.flush_result_updates(sink);
                    crate::menu::broadcast_changes(view, sink);
                }
            });
        }
        if let Some(menu) = inv.container.as_mut() {
            menu.storage = Storage::Local;
            menu.plugin = true;
            menu.remote = Some(Vec::new());
        }
        if keep {
            Ticked::Open
        } else {
            Ticked::Close { by_client }
        }
    }

    fn apply(
        &self,
        view: &mut ContainerView<'_>,
        packet: Packet,
        mode: GameMode,
        drops: &mut Vec<Drop>,
    ) {
        let data = view.level.game_data_arc().cloned();
        let data = data.as_deref();
        let id = view.menu.state.container_id;
        let infinite = mode == GameMode::Creative;
        view.menu.state.creative = infinite;
        view.menu.may_build = mode != GameMode::Adventure;
        match packet {
            Packet::ContainerClick(p)
                if p.container_id == id && crate::menu::is_valid_slot_index(view, p.slot) =>
            {
                let hooks = view.level.hooks().cloned();
                if let Some(hooks) = hooks
                    && !view.click_events(data, &*hooks, self.viewer, p.slot, p.button, p.input)
                {
                    return;
                }
                if self.valid(view.menu, view.level)
                    && !super::detached::changed(view.menu, view.level)
                {
                    super::click(
                        data,
                        view,
                        p.slot,
                        p.button,
                        p.input,
                        crate::menu::ClickContext { infinite },
                        drops,
                    );
                }
            }
            Packet::ContainerButtonClick(p) if p.container_id == id => {
                view.button(data, p.button_id, drops);
            }
            Packet::ContainerSlotStateChanged(p) if p.container_id == id => {
                view.crafter_slot_state(p.slot_id, p.new_state);
            }
            Packet::SelectTrade(p) if view.menu.kind == MenuKind::Merchant => {
                view.merchant_select(data, p.item);
            }
            Packet::SetBeacon(p) if view.menu.kind == MenuKind::Beacon => {
                view.update_beacon(p.primary, p.secondary);
            }
            Packet::SelectBundleItem(p) => {
                let Ok(slot) = usize::try_from(p.slot_id) else {
                    return;
                };
                if slot >= view.slot_count() {
                    return;
                }
                let stack = view.item(slot).clone();
                if let Some(mut contents) =
                    soulshale_item::bundle::Contents::of(&stack, view.inv.bundle_selection)
                {
                    let mut index = p.selected_item_index;
                    if let Some(hooks) = view.level.hooks().cloned() {
                        index = crate::inventory_events::bundle_select(
                            &*hooks,
                            self.viewer,
                            |ev| hooks.event_lent(HookWorld::NONE, ev, self.viewer, view),
                            p.slot_id,
                            &stack,
                            contents.selected,
                            index,
                        );
                    }
                    contents.toggle_selected(index);
                    view.inv.bundle_selection = (contents.selected >= 0)
                        .then(|| (soulshale_item::bundle::key(&stack), contents.selected));
                }
            }
            Packet::RenameItem(p) if view.menu.kind == MenuKind::Anvil => {
                view.rename(data, &p.name);
            }
            _ => {}
        }
    }
}

fn place_recipe(
    view: &mut ContainerView<'_>,
    packet: &soulshale_protocol::packets::play::serverbound::PlaceRecipe,
    mode: GameMode,
    drops: &mut Vec<Drop>,
    sink: &dyn PacketSink,
) {
    if packet.container_id != view.menu.state.container_id {
        return;
    }
    let Some(data) = view.level.game_data_arc().cloned() else {
        return;
    };
    let recipes = &data.recipes;
    let acting = view.level.entities.acting.as_deref();
    let Some(book) = acting.and_then(|a| a.recipe_book.as_ref()) else {
        return;
    };
    let Some(entry) = recipes
        .book
        .entry(packet.recipe)
        .filter(|e| book.contains(&e.id))
    else {
        return;
    };
    let mut max = packet.use_max_items;
    let kind = crate::hooks::EventKind::PlayerRecipeBookClick;
    if let Some(hooks) = view.level.hooks_for(kind)
        && let Some(event) = crate::gameplay_events::player_event(
            &*hooks,
            crate::hooks::HookWorld::of(view.level),
            kind,
            view.menu.player,
            |e| {
                e.key = entry.id.to_string();
                e.flags = u32::from(max);
            },
        )
    {
        if event.cancelled {
            return;
        }
        max = event.flags != 0;
    }
    let Some(placement) = recipes.placement(entry.recipe) else {
        return;
    };
    let Some((grid, matches)) =
        crate::menu::recipe_place::container_grid(view, &data, entry.recipe)
    else {
        return;
    };
    if crate::menu::recipe_place::place(
        Some(&data),
        view,
        &grid,
        &placement,
        matches,
        max,
        mode == GameMode::Creative,
        drops,
    ) && let Some(display) = recipes.book.display(Some(&data), packet.recipe)
    {
        sink.send(
            &soulshale_protocol::packets::play::clientbound::PlaceGhostRecipe {
                container_id: packet.container_id,
                display,
            },
        );
    }
}
