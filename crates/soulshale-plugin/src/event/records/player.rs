//! Generated from the ABI's definition of the events by `tests/generated.rs`: do not edit.

#![allow(clippy::doc_markdown, reason = "the documentation is the definition's")]
#![allow(clippy::elidable_lifetime_names, reason = "generated uniformly for records with and without borrowed fields")]

use soulshale_abi as abi;

use crate::event::Event;

///  `PLAYER_JOIN` and `PLAYER_LEAVE`.
///
/// The record of [`PlayerJoin`](super::super::PlayerJoin), [`PlayerLeave`](super::super::PlayerLeave).
#[derive(Debug)]
pub struct PlayerJoinEvent<'a> {
    raw: &'a mut abi::events::PlayerJoinEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for PlayerJoinEvent<'a> {
    type Raw = abi::events::PlayerJoinEvent;

    fn wrap(raw: &'a mut abi::events::PlayerJoinEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerJoinEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerJoinEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  Its name.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    ///  Its world.
    pub fn world(&self) -> abi::WorldHandle {
        self.raw.world
    }

    ///  The join or leave message as a JSON text component (empty for none).
    ///  Later handlers read what earlier ones set.
    pub fn message(&self) -> &'a str {
        self.lent.str(self.raw.message)
    }

    ///  Replaces the message; an empty text shows none.
    pub fn set_message(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.message_out, text);
    }
}

///  `PLAYER_LOGIN`.
///
/// The record of [`PlayerLogin`](super::super::PlayerLogin), [`PlayerPreLogin`](super::super::PlayerPreLogin).
#[derive(Debug)]
pub struct LoginEvent<'a> {
    raw: &'a mut abi::events::LoginEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for LoginEvent<'a> {
    type Raw = abi::events::LoginEvent;

    fn wrap(raw: &'a mut abi::events::LoginEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> LoginEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::LoginEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  Its name.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    ///  Its IP address.
    pub fn address(&self) -> &'a str {
        self.lent.str(self.raw.address)
    }

    ///  Why the server refused it, one of `login_reason` (`ALLOWED` when not).
    pub fn reason(&self) -> u32 {
        self.raw.reason
    }

    ///  The refusal message as a JSON text component; empty when not refused.
    ///  Later handlers read what earlier ones set.
    pub fn message(&self) -> &'a str {
        self.lent.str(self.raw.message)
    }

    ///  Replaces the refusal message.
    pub fn set_message(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.message_out, text);
    }

    ///  Since 1.18. The address and port the client connected to, from its handshake
    ///  (e.g. `mc.example.org:25565`); empty when unknown.
    pub fn hostname(&self) -> &'a str {
        self.lent.str(self.raw.hostname)
    }

    ///  Since 1.35. `PLAYER_PRE_LOGIN`: the properties of the profile the player logs in
    ///  with (its skin and cape), as the session server's JSON array
    ///  (`[{"name":…,"value":…,"signature":…}]`). Empty on `PLAYER_LOGIN`.
    ///  Later handlers read what earlier ones set.
    pub fn properties(&self) -> &'a str {
        self.lent.str(self.raw.properties)
    }

    ///  Since 1.35. `PLAYER_PRE_LOGIN` only (null on `PLAYER_LOGIN`): replaces the profile
    ///  this connection logs in with, as the session server's JSON object
    ///  (`{"id":…,"name":…,"properties":[…]}`, any text format). The player, its own
    ///  client and everyone who sees it get that profile; it is not stored. A missing
    ///  `id` or `name` keeps the player's; a profile with an invalid name or more than
    ///  the protocol allows is ignored.
    pub fn set_profile(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.profile_out, text);
    }

    ///  Since 1.46. `hostname` with the host exactly as the client sent it, up to a NUL:
    ///  clients since 26.4 append what the player typed when it leads elsewhere
    ///  (`mc.example.org.?_o=example.org%3A25565:25565`, Paper's `getHostname`).
    pub fn handshake_host(&self) -> &'a str {
        self.lent.str(self.raw.handshake_host)
    }
}

///  `PLAYER_CHAT` and `PLAYER_COMMAND`.
///
/// The record of [`PlayerChat`](super::super::PlayerChat), [`PlayerCommand`](super::super::PlayerCommand).
#[derive(Debug)]
pub struct PlayerTextEvent<'a> {
    raw: &'a mut abi::events::PlayerTextEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for PlayerTextEvent<'a> {
    type Raw = abi::events::PlayerTextEvent;

    fn wrap(raw: &'a mut abi::events::PlayerTextEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerTextEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerTextEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  Its name.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    ///  The message, or the command line without `/`.
    ///  Later handlers read what earlier ones set.
    pub fn text(&self) -> &'a str {
        self.lent.str(self.raw.text)
    }

    ///  Replaces the text: for chat what the players see (the message stays signed, the
    ///  new text is sent as its unsigned content; `chat_format::CHAT_LINE` replaces the
    ///  whole line), for commands the command line that runs (plain).
    pub fn set_text(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.text_out, text);
    }

    ///  Since 1.36. `PLAYER_CHAT`: the online players the message may go to (Bukkit's
    ///  recipients, Paper's viewers); empty for commands.
    pub fn recipients(&self) -> &'a [abi::Uuid] {
        self.lent.items(self.raw.recipients)
    }

    ///  Since 1.36. One entry per entry of `recipients`: non-zero when that player sees
    ///  the message (all at first). Handlers clear an entry to hide the message from the
    ///  player, or set it again. The signature stays as it is.
    pub fn receives(&mut self) -> &mut [abi::Bool] {
        self.lent.items_mut(self.raw.receives)
    }

    ///  Since 1.93. `PLAYER_CHAT`: the message's 256-byte signature, for
    ///  `Players::delete_chat` once the message was sent;
    ///  empty for an unsigned message and for commands. It signs what the player wrote
    ///  and stays with the message when a handler replaces `text`. Nobody gets a
    ///  cancelled message, so there is nothing to delete then.
    pub fn signature(&self) -> &'a [u8] {
        self.lent.bytes(self.raw.signature)
    }

    ///  Since 1.93. When the client signed the message, in milliseconds since 1970;
    ///  0 when `signature` is empty. Part of what `signature` signs, like `salt`.
    pub fn timestamp(&self) -> i64 {
        self.raw.timestamp
    }

    ///  Since 1.93. The client's random number in the signature, may be negative; 0 when
    ///  `signature` is empty.
    pub fn salt(&self) -> i64 {
        self.raw.salt
    }

    ///  Since 1.101. Changeable. `PLAYER_CHAT`: whether the server leaves the message out
    ///  of its log; a renderer is not asked for the console's line then. 0 at first. It
    ///  has no effect on what players see.
    pub fn unlogged(&self) -> bool {
        self.raw.unlogged != 0
    }

    /// Changes `unlogged`.
    pub fn set_unlogged(&mut self, value: bool) {
        self.raw.unlogged = abi::Bool::from(value);
    }
}

///  `PLAYERS_MOVED`: all moves of one world in one tick.
///
/// The record of [`PlayersMoved`](super::super::PlayersMoved).
#[derive(Debug)]
pub struct PlayersMovedEvent<'a> {
    raw: &'a mut abi::events::PlayersMovedEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for PlayersMovedEvent<'a> {
    type Raw = abi::events::PlayersMovedEvent;

    fn wrap(raw: &'a mut abi::events::PlayersMovedEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayersMovedEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayersMovedEvent {
        self.raw
    }

    ///  The world.
    pub fn world(&self) -> abi::WorldHandle {
        self.raw.world
    }

    ///  The moves.
    pub fn moves(&self) -> &'a [abi::events::PlayerMove] {
        self.lent.items(self.raw.moves)
    }
}

///  `PLAYER_MOVE`.
///
/// The record of [`PlayerMove`](super::super::PlayerMove).
#[derive(Debug)]
pub struct PlayerMoveEvent<'a> {
    raw: &'a mut abi::events::PlayerMoveEvent,
}

impl<'a> Event<'a> for PlayerMoveEvent<'a> {
    type Raw = abi::events::PlayerMoveEvent;

    fn wrap(raw: &'a mut abi::events::PlayerMoveEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerMoveEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerMoveEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  Where it was.
    pub fn from(&self) -> abi::Location {
        self.raw.from
    }

    ///  Where it moves; changeable: the player is teleported there.
    pub fn to(&self) -> abi::Location {
        self.raw.to
    }

    /// Changes `to`.
    pub fn set_to(&mut self, value: abi::Location) {
        self.raw.to = value;
    }

    ///  What the client's packet claims (`worlds::move_flag`: `ON_GROUND`,
    ///  `HORIZONTAL_COLLISION`).
    pub fn flags(&self) -> u32 {
        self.raw.flags
    }
}

///  `PLAYER_TELEPORT`.
///
/// The record of [`PlayerTeleport`](super::super::PlayerTeleport).
#[derive(Debug)]
pub struct PlayerTeleportEvent<'a> {
    raw: &'a mut abi::events::PlayerTeleportEvent,
}

impl<'a> Event<'a> for PlayerTeleportEvent<'a> {
    type Raw = abi::events::PlayerTeleportEvent;

    fn wrap(raw: &'a mut abi::events::PlayerTeleportEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerTeleportEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerTeleportEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  One of `teleport_cause`.
    pub fn cause(&self) -> u32 {
        self.raw.cause
    }

    ///  Where it is.
    pub fn from(&self) -> abi::Location {
        self.raw.from
    }

    ///  Where it goes; changeable, also its world.
    pub fn to(&self) -> abi::Location {
        self.raw.to
    }

    /// Changes `to`.
    pub fn set_to(&mut self, value: abi::Location) {
        self.raw.to = value;
    }
}

///  `PLAYER_INTERACT`.
///
/// The record of [`PlayerInteract`](super::super::PlayerInteract).
#[derive(Debug)]
pub struct InteractEvent<'a> {
    raw: &'a mut abi::events::InteractEvent,
}

impl<'a> Event<'a> for InteractEvent<'a> {
    type Raw = abi::events::InteractEvent;

    fn wrap(raw: &'a mut abi::events::InteractEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> InteractEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::InteractEvent {
        self.raw
    }

    ///  The world.
    pub fn world(&self) -> abi::WorldHandle {
        self.raw.world
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  One of `interact`.
    pub fn action(&self) -> u32 {
        self.raw.action
    }

    ///  One of `hand`.
    pub fn hand(&self) -> u32 {
        self.raw.hand
    }

    ///  The item in that hand.
    pub fn item(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.item)
    }

    ///  The block (`USE_ON_BLOCK`, `LEFT_CLICK_BLOCK`, `PHYSICAL`).
    pub fn pos(&self) -> abi::BlockPos {
        self.raw.pos
    }

    ///  The face clicked, one of `face`.
    pub fn face(&self) -> u32 {
        self.raw.face
    }

    ///  The block's state (`block_state::NONE` without a block).
    pub fn state(&self) -> abi::BlockState {
        self.raw.state
    }

    ///  Since 1.11. `USE_ON_BLOCK`: where on the block the cursor is, relative to its
    ///  corner (Bukkit's `getClickedPosition`).
    pub fn cursor(&self) -> abi::Vec3 {
        self.raw.cursor
    }

    ///  Since 1.11. Whether `cursor` is set (only `USE_ON_BLOCK`).
    pub fn has_cursor(&self) -> bool {
        self.raw.has_cursor != 0
    }

    ///  Since 1.67. `USE_ON_BLOCK`, `LEFT_CLICK_BLOCK`: what of the click is refused, a
    ///  set of `click_part`; changeable. Later handlers see what earlier ones refused.
    ///  The client is corrected for what is refused. A cancelled event refuses all of
    ///  it, whatever is set here. `ITEM` is set before the first handler while the item
    ///  is on cooldown, `BLOCK` when a spectator clicks a block without a menu: taking
    ///  these back changes nothing. 64 bits wide, so that a server without it is known by
    ///  the record's size.
    pub fn refused(&self) -> u64 {
        self.raw.refused
    }

    /// Changes `refused`.
    pub fn set_refused(&mut self, value: u64) {
        self.raw.refused = value;
    }
}

///  `PLAYER_INTERACT_ENTITY` and `PLAYER_ATTACK_ENTITY`.
///
/// The record of [`PlayerInteractEntity`](super::super::PlayerInteractEntity), [`PlayerAttackEntity`](super::super::PlayerAttackEntity).
#[derive(Debug)]
pub struct InteractEntityEvent<'a> {
    raw: &'a mut abi::events::InteractEntityEvent,
}

impl<'a> Event<'a> for InteractEntityEvent<'a> {
    type Raw = abi::events::InteractEntityEvent;

    fn wrap(raw: &'a mut abi::events::InteractEntityEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> InteractEntityEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::InteractEntityEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The entity.
    pub fn entity(&self) -> abi::Uuid {
        self.raw.entity
    }

    ///  One of `hand` (the main hand for attacks, but for a spear charged in the off hand).
    pub fn hand(&self) -> u32 {
        self.raw.hand
    }

    ///  The item in that hand.
    pub fn item(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.item)
    }

    ///  The point clicked on the entity (interactions).
    pub fn point(&self) -> abi::Vec3 {
        self.raw.point
    }

    ///  Since 1.79. Attacks: whether the player's attack hits the entity. Not for
    ///  paintings, item frames, cushions and interactions, which react to it themselves,
    ///  nor where the player may not touch an armor stand; cancelled, nothing happens to
    ///  these either.
    pub fn will_attack(&self) -> bool {
        self.raw.will_attack != 0
    }
}

///  `PLAYER_DROP_ITEM`, `PLAYER_ITEM_CONSUME` and `ITEM_CRAFTED`.
///
/// The record of [`PlayerDropItem`](super::super::PlayerDropItem), [`PlayerItemConsume`](super::super::PlayerItemConsume), [`ItemCrafted`](super::super::ItemCrafted).
#[derive(Debug)]
pub struct PlayerItemEvent<'a> {
    raw: &'a mut abi::events::PlayerItemEvent,
}

impl<'a> Event<'a> for PlayerItemEvent<'a> {
    type Raw = abi::events::PlayerItemEvent;

    fn wrap(raw: &'a mut abi::events::PlayerItemEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerItemEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerItemEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The stack.
    pub fn item(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.item)
    }

    ///  One of `hand` (consuming).
    pub fn hand(&self) -> u32 {
        self.raw.hand
    }

    ///  Since 1.10. `PLAYER_DROP_ITEM`: the item entity, made but not yet in the world
    ///  (Bukkit's `getItemDrop`); cancelled, it goes again.
    pub fn entity(&self) -> abi::Uuid {
        self.raw.entity
    }
}

///  `PLAYER_TOGGLE_SNEAK`, `PLAYER_TOGGLE_SPRINT` and `PLAYER_TOGGLE_FLIGHT`.
///
/// The record of [`PlayerToggleSneak`](super::super::PlayerToggleSneak), [`PlayerToggleSprint`](super::super::PlayerToggleSprint), [`PlayerToggleFlight`](super::super::PlayerToggleFlight).
#[derive(Debug)]
pub struct PlayerToggleEvent<'a> {
    raw: &'a mut abi::events::PlayerToggleEvent,
}

impl<'a> Event<'a> for PlayerToggleEvent<'a> {
    type Raw = abi::events::PlayerToggleEvent;

    fn wrap(raw: &'a mut abi::events::PlayerToggleEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerToggleEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerToggleEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  Whether it starts.
    pub fn on(&self) -> bool {
        self.raw.on != 0
    }
}

///  `PLAYER_ITEM_HELD`.
///
/// The record of [`PlayerItemHeld`](super::super::PlayerItemHeld).
#[derive(Debug)]
pub struct ItemHeldEvent<'a> {
    raw: &'a mut abi::events::ItemHeldEvent,
}

impl<'a> Event<'a> for ItemHeldEvent<'a> {
    type Raw = abi::events::ItemHeldEvent;

    fn wrap(raw: &'a mut abi::events::ItemHeldEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ItemHeldEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ItemHeldEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The new hotbar slot.
    pub fn slot(&self) -> u32 {
        self.raw.slot
    }

    ///  The previous one.
    pub fn previous(&self) -> u32 {
        self.raw.previous
    }
}

///  `PLAYER_KICK`.
///
/// The record of [`PlayerKick`](super::super::PlayerKick).
#[derive(Debug)]
pub struct KickEvent<'a> {
    raw: &'a mut abi::events::KickEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for KickEvent<'a> {
    type Raw = abi::events::KickEvent;

    fn wrap(raw: &'a mut abi::events::KickEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> KickEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::KickEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The reason as a JSON text component.
    ///  Later handlers read what earlier ones set.
    pub fn reason(&self) -> &'a str {
        self.lent.str(self.raw.reason)
    }

    ///  Replaces the reason.
    pub fn set_reason(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.reason_out, text);
    }

    ///  Since 1.74. Who kicks the player, or why (`kick_cause`).
    pub fn cause(&self) -> u32 {
        self.raw.cause
    }
}

///  `PLAYER_STATISTIC`.
///
/// The record of [`PlayerStatistic`](super::super::PlayerStatistic).
#[derive(Debug)]
pub struct StatisticEvent<'a> {
    raw: &'a mut abi::events::StatisticEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for StatisticEvent<'a> {
    type Raw = abi::events::StatisticEvent;

    fn wrap(raw: &'a mut abi::events::StatisticEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> StatisticEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::StatisticEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The statistic as scoreboard criteria name it, e.g.
    ///  `minecraft.custom:minecraft.jump`.
    pub fn statistic(&self) -> &'a str {
        self.lent.str(self.raw.statistic)
    }

    ///  The new value.
    pub fn value(&self) -> i32 {
        self.raw.value
    }

    ///  The old value.
    pub fn previous(&self) -> i32 {
        self.raw.previous
    }
}

///  `PLAYER_RESOURCE_PACK`.
///
/// The record of [`PlayerResourcePack`](super::super::PlayerResourcePack).
#[derive(Debug)]
pub struct ResourcePackEvent<'a> {
    raw: &'a mut abi::events::ResourcePackEvent,
}

impl<'a> Event<'a> for ResourcePackEvent<'a> {
    type Raw = abi::events::ResourcePackEvent;

    fn wrap(raw: &'a mut abi::events::ResourcePackEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ResourcePackEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ResourcePackEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The pack.
    pub fn pack(&self) -> abi::Uuid {
        self.raw.pack
    }

    ///  One of `resource_pack_status`.
    pub fn status(&self) -> u32 {
        self.raw.status
    }
}

///  `PLAYER_SWAP_HANDS`.
///
/// The record of [`PlayerSwapHands`](super::super::PlayerSwapHands).
#[derive(Debug)]
pub struct SwapHandsEvent<'a> {
    raw: &'a mut abi::events::SwapHandsEvent,
}

impl<'a> Event<'a> for SwapHandsEvent<'a> {
    type Raw = abi::events::SwapHandsEvent;

    fn wrap(raw: &'a mut abi::events::SwapHandsEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> SwapHandsEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::SwapHandsEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The main hand's stack.
    pub fn main_hand(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.main_hand)
    }

    ///  The off hand's stack.
    pub fn off_hand(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.off_hand)
    }
}

///  `PLAYER_EXP_CHANGE`.
///
/// The record of [`PlayerExpChange`](super::super::PlayerExpChange).
#[derive(Debug)]
pub struct ExpChangeEvent<'a> {
    raw: &'a mut abi::events::ExpChangeEvent,
}

impl<'a> Event<'a> for ExpChangeEvent<'a> {
    type Raw = abi::events::ExpChangeEvent;

    fn wrap(raw: &'a mut abi::events::ExpChangeEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ExpChangeEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ExpChangeEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The orb.
    pub fn orb(&self) -> abi::Uuid {
        self.raw.orb
    }

    ///  The points; changeable.
    pub fn amount(&self) -> i32 {
        self.raw.amount
    }

    /// Changes `amount`.
    pub fn set_amount(&mut self, value: i32) {
        self.raw.amount = value;
    }
}

///  `PLAYER_LAUNCH_PROJECTILE`.
///
/// The record of [`PlayerLaunchProjectile`](super::super::PlayerLaunchProjectile).
#[derive(Debug)]
pub struct LaunchProjectileEvent<'a> {
    raw: &'a mut abi::events::LaunchProjectileEvent,
}

impl<'a> Event<'a> for LaunchProjectileEvent<'a> {
    type Raw = abi::events::LaunchProjectileEvent;

    fn wrap(raw: &'a mut abi::events::LaunchProjectileEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> LaunchProjectileEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::LaunchProjectileEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The projectile's entity type, e.g. the key of `minecraft:snowball`.
    pub fn projectile(&self) -> abi::Key {
        self.raw.projectile
    }
}

///  `PLAYER_FISH`.
///
/// The record of [`PlayerFish`](super::super::PlayerFish).
#[derive(Debug)]
pub struct FishEvent<'a> {
    raw: &'a mut abi::events::FishEvent,
}

impl<'a> Event<'a> for FishEvent<'a> {
    type Raw = abi::events::FishEvent;

    fn wrap(raw: &'a mut abi::events::FishEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> FishEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::FishEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  One of `fish_state`.
    pub fn state(&self) -> u32 {
        self.raw.state
    }

    ///  Since 1.4. The bobber (`Uuid::NIL` when the rod is cast: it is not made yet).
    pub fn hook(&self) -> abi::Uuid {
        self.raw.hook
    }

    ///  Since 1.4. The entity hooked or the item caught (`Uuid::NIL` for none).
    pub fn caught(&self) -> abi::Uuid {
        self.raw.caught
    }

    ///  Since 1.4. The hand holding the rod, one of `hand`.
    pub fn hand(&self) -> u32 {
        self.raw.hand
    }

    ///  Since 1.4. The experience a fish drops; changeable.
    pub fn experience(&self) -> i32 {
        self.raw.experience
    }

    /// Changes `experience`.
    pub fn set_experience(&mut self, value: i32) {
        self.raw.experience = value;
    }

    ///  Since 1.4. The item caught (`fish_state::CAUGHT_FISH`; empty otherwise).
    pub fn item(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.item)
    }
}

///  `PLAYER_BED_ENTER`, `PLAYER_BED_LEAVE`, `PLAYER_SPAWN_CHANGE`, `BLOCK_BREAK`,
///  `BLOCK_PLACE` and `BLOCK_FERTILIZE`.
///
/// The record of [`PlayerBedEnter`](super::super::PlayerBedEnter), [`PlayerBedLeave`](super::super::PlayerBedLeave), [`PlayerSpawnChange`](super::super::PlayerSpawnChange), [`BlockBreak`](super::super::BlockBreak), [`BlockPlace`](super::super::BlockPlace), [`BlockFertilize`](super::super::BlockFertilize), [`BeaconActivate`](super::super::BeaconActivate), [`BeaconDeactivate`](super::super::BeaconDeactivate), [`BlockFailedDispense`](super::super::BlockFailedDispense).
#[derive(Debug)]
pub struct PlayerBlockEvent<'a> {
    raw: &'a mut abi::events::PlayerBlockEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for PlayerBlockEvent<'a> {
    type Raw = abi::events::PlayerBlockEvent;

    fn wrap(raw: &'a mut abi::events::PlayerBlockEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayerBlockEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayerBlockEvent {
        self.raw
    }

    ///  The world.
    pub fn world(&self) -> abi::WorldHandle {
        self.raw.world
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The block.
    pub fn pos(&self) -> abi::BlockPos {
        self.raw.pos
    }

    ///  The state broken, the one to be placed, the bed's.
    pub fn state(&self) -> abi::BlockState {
        self.raw.state
    }

    ///  Since 1.10. `BLOCK_PLACE`: the block it is placed against.
    pub fn against(&self) -> abi::BlockPos {
        self.raw.against
    }

    ///  Since 1.10. `BLOCK_PLACE`: the hand, one of `hand`.
    pub fn hand(&self) -> u32 {
        self.raw.hand
    }

    ///  Since 1.10. `BLOCK_PLACE`: the item placed (before it is used up).
    pub fn item(&self) -> crate::event::ItemRef<'a> {
        crate::event::ItemRef::new(self.raw.item)
    }

    ///  Since 1.34. `BLOCK_BREAK`: experience to drop, changeable.
    pub fn experience(&self) -> i32 {
        self.raw.experience
    }

    /// Changes `experience`.
    pub fn set_experience(&mut self, value: i32) {
        self.raw.experience = value;
    }

    ///  Since 1.34. `BLOCK_BREAK`: drop items and fire `BLOCK_DROP`, changeable.
    pub fn drop_items(&self) -> bool {
        self.raw.drop_items != 0
    }

    /// Changes `drop_items`.
    pub fn set_drop_items(&mut self, value: bool) {
        self.raw.drop_items = abi::Bool::from(value);
    }

    ///  Since 1.81. `PLAYER_SPAWN_CHANGE`: what sets the point, one of
    ///  `spawn_change_cause`. For `/spawnpoint`, `world` and `pos` are the new point and
    ///  `state` is the block there (`crate::block_state::NONE` where it is not loaded).
    pub fn spawn_cause(&self) -> u32 {
        self.raw.spawn_cause
    }

    ///  Since 1.81. `PLAYER_SPAWN_CHANGE`: the player respawns there also without a bed or
    ///  respawn anchor; changeable.
    pub fn spawn_forced(&self) -> bool {
        self.raw.spawn_forced != 0
    }

    /// Changes `spawn_forced`.
    pub fn set_spawn_forced(&mut self, value: bool) {
        self.raw.spawn_forced = abi::Bool::from(value);
    }

    ///  Since 1.81. `PLAYER_SPAWN_CHANGE`: the player is told ("Respawn point set", or the
    ///  text of `spawn_message_out`); changeable.
    pub fn spawn_notify(&self) -> bool {
        self.raw.spawn_notify != 0
    }

    /// Changes `spawn_notify`.
    pub fn set_spawn_notify(&mut self, value: bool) {
        self.raw.spawn_notify = abi::Bool::from(value);
    }

    ///  Since 1.81. `PLAYER_SPAWN_CHANGE`: the new point, the corner of its block;
    ///  changeable, also to another loaded world. A place that does not exist is ignored.
    pub fn spawn(&self) -> abi::Location {
        self.raw.spawn
    }

    /// Changes `spawn`.
    pub fn set_spawn(&mut self, value: abi::Location) {
        self.raw.spawn = value;
    }

    ///  Since 1.81. `PLAYER_SPAWN_CHANGE`: replaces the text the player is told; null for
    ///  the other kinds.
    pub fn set_spawn_message(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.spawn_message_out, text);
    }

    ///  Since 1.87. `PLAYER_SPAWN_CHANGE`: the point is cleared and `spawn` is the old one;
    ///  changeable. A handler that sets a point instead sets it to 0.
    pub fn spawn_cleared(&self) -> bool {
        self.raw.spawn_cleared != 0
    }

    /// Changes `spawn_cleared`.
    pub fn set_spawn_cleared(&mut self, value: bool) {
        self.raw.spawn_cleared = abi::Bool::from(value);
    }
}
