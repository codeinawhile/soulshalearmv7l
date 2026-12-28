//! Generated from the ABI's definition of the events by `tests/generated.rs`: do not edit.

#![allow(clippy::doc_markdown, reason = "the documentation is the definition's")]
#![allow(clippy::elidable_lifetime_names, reason = "generated uniformly for records with and without borrowed fields")]

use soulshale_abi as abi;

use crate::event::Event;

///  `RAID_TRIGGER`, `RAID_SPAWN_WAVE`, `RAID_FINISH` and `RAID_STOP`.
///
/// The record of [`RaidTrigger`](super::super::RaidTrigger), [`RaidSpawnWave`](super::super::RaidSpawnWave), [`RaidFinish`](super::super::RaidFinish), [`RaidStop`](super::super::RaidStop).
#[derive(Debug)]
pub struct RaidEvent<'a> {
    raw: &'a mut abi::events::RaidEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for RaidEvent<'a> {
    type Raw = abi::events::RaidEvent;

    fn wrap(raw: &'a mut abi::events::RaidEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> RaidEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::RaidEvent {
        self.raw
    }

    ///  The world.
    pub fn world(&self) -> abi::WorldHandle {
        self.raw.world
    }

    ///  The raid's id.
    pub fn raid(&self) -> i32 {
        self.raw.raid
    }

    ///  Its center.
    pub fn center(&self) -> abi::BlockPos {
        self.raw.center
    }

    ///  The player that triggered it (`RAID_TRIGGER`).
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The wave's leader (`RAID_SPAWN_WAVE`; `Uuid::NIL` for none).
    pub fn leader(&self) -> abi::Uuid {
        self.raw.leader
    }

    ///  The wave's raiders (`RAID_SPAWN_WAVE`) or the heroes (`RAID_FINISH`).
    pub fn entities(&self) -> &'a [abi::Uuid] {
        self.lent.items(self.raw.entities)
    }

    ///  One of `raid_stop_reason` (`RAID_STOP`).
    pub fn reason(&self) -> u32 {
        self.raw.reason
    }
}

///  `BEDROCK_FORM_RESPONSE`.
///
/// The record of [`BedrockFormResponse`](super::super::BedrockFormResponse).
#[derive(Debug)]
pub struct FormResponseEvent<'a> {
    raw: &'a mut abi::events::FormResponseEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for FormResponseEvent<'a> {
    type Raw = abi::events::FormResponseEvent;

    fn wrap(raw: &'a mut abi::events::FormResponseEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> FormResponseEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::FormResponseEvent {
        self.raw
    }

    ///  The player (its Java UUID).
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The form's id from `bedrock.send_form`.
    pub fn form(&self) -> u32 {
        self.raw.form
    }

    ///  Whether the player closed the form without an answer (`data` is empty).
    pub fn closed(&self) -> bool {
        self.raw.closed != 0
    }

    ///  The client's answer as JSON text, as the Bedrock form protocol defines it.
    pub fn data(&self) -> &'a str {
        self.lent.str(self.raw.data)
    }
}

///  Since 1.9. `SERVER_MAINTENANCE`, which never fires (no maintenance mode any more).
///
/// The record of [`ServerMaintenance`](super::super::ServerMaintenance).
#[derive(Debug)]
pub struct MaintenanceEvent<'a> {
    raw: &'a mut abi::events::MaintenanceEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for MaintenanceEvent<'a> {
    type Raw = abi::events::MaintenanceEvent;

    fn wrap(raw: &'a mut abi::events::MaintenanceEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> MaintenanceEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::MaintenanceEvent {
        self.raw
    }

    ///  Whether maintenance mode turns on (off: false).
    pub fn on(&self) -> bool {
        self.raw.on != 0
    }

    ///  The reason (plain text; empty for none).
    pub fn reason(&self) -> &'a str {
        self.lent.str(self.raw.reason)
    }
}

///  Since 1.9. `SERVER_RESTART_SCHEDULE` and `SERVER_RESTART_CANCEL`.
///
/// The record of [`ServerRestartSchedule`](super::super::ServerRestartSchedule), [`ServerRestartCancel`](super::super::ServerRestartCancel).
#[derive(Debug)]
pub struct RestartEvent<'a> {
    raw: &'a mut abi::events::RestartEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for RestartEvent<'a> {
    type Raw = abi::events::RestartEvent;

    fn wrap(raw: &'a mut abi::events::RestartEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> RestartEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::RestartEvent {
        self.raw
    }

    ///  Seconds until the restart (`SERVER_RESTART_CANCEL`: those that were left).
    pub fn seconds(&self) -> u32 {
        self.raw.seconds
    }

    ///  The reason (plain text; empty for none).
    pub fn reason(&self) -> &'a str {
        self.lent.str(self.raw.reason)
    }
}

///  Since 1.9. `SERVER_BACKUP_START` and `SERVER_BACKUP_FINISH`.
///
/// The record of [`ServerBackupStart`](super::super::ServerBackupStart), [`ServerBackupFinish`](super::super::ServerBackupFinish).
#[derive(Debug)]
pub struct BackupEvent<'a> {
    raw: &'a mut abi::events::BackupEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for BackupEvent<'a> {
    type Raw = abi::events::BackupEvent;

    fn wrap(raw: &'a mut abi::events::BackupEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> BackupEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::BackupEvent {
        self.raw
    }

    ///  The archive (`SERVER_BACKUP_FINISH`); empty until then and when it failed.
    pub fn path(&self) -> &'a str {
        self.lent.str(self.raw.path)
    }

    ///  Whether the archive was written (`SERVER_BACKUP_FINISH`).
    pub fn ok(&self) -> bool {
        self.raw.ok != 0
    }

    ///  Since 1.89. Why it failed, in English (`SERVER_BACKUP_FINISH`); empty when it
    ///  worked. Paths are relative to the server folder; others and the access data of
    ///  `backup.remote` are left out, the log has the whole error. A backup that was
    ///  cancelled or skipped fires no such event. Read it only when the header's size
    ///  covers it.
    pub fn reason(&self) -> &'a str {
        self.lent.str(self.raw.reason)
    }
}

///  `SERVER_LIST_PING`. Since 1.30. Clients read at most 32,767 characters (UTF-16
///  units) of the whole answer as JSON: when it gets longer, the longest replaced texts
///  are dropped until it fits (the message of the day, icon and version go back to the
///  server's own, the players shown to none), with one warning in the log.
///
/// The record of [`ServerListPing`](super::super::ServerListPing).
#[derive(Debug)]
pub struct ServerListPingEvent<'a> {
    raw: &'a mut abi::events::ServerListPingEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for ServerListPingEvent<'a> {
    type Raw = abi::events::ServerListPingEvent;

    fn wrap(raw: &'a mut abi::events::ServerListPingEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ServerListPingEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ServerListPingEvent {
        self.raw
    }

    ///  The client's address.
    pub fn address(&self) -> &'a str {
        self.lent.str(self.raw.address)
    }

    ///  The host name and port the client connected to (e.g. `mc.example.org:25565`).
    pub fn hostname(&self) -> &'a str {
        self.lent.str(self.raw.hostname)
    }

    ///  The client's protocol version.
    pub fn client_protocol(&self) -> i32 {
        self.raw.client_protocol
    }

    ///  The message of the day as a JSON text component.
    ///  Later handlers read what earlier ones set.
    pub fn motd(&self) -> &'a str {
        self.lent.str(self.raw.motd)
    }

    ///  Replaces the message of the day.
    pub fn set_motd(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.motd_out, text);
    }

    ///  The number of players shown online; changeable.
    pub fn online(&self) -> i32 {
        self.raw.online
    }

    /// Changes `online`.
    pub fn set_online(&mut self, value: i32) {
        self.raw.online = value;
    }

    ///  The player limit shown; changeable.
    pub fn max(&self) -> i32 {
        self.raw.max
    }

    /// Changes `max`.
    pub fn set_max(&mut self, value: i32) {
        self.raw.max = value;
    }

    ///  Whether the client sees no player numbers and names; changeable.
    pub fn hide_players(&self) -> bool {
        self.raw.hide_players != 0
    }

    /// Changes `hide_players`.
    pub fn set_hide_players(&mut self, value: bool) {
        self.raw.hide_players = abi::Bool::from(value);
    }

    ///  The players shown when hovering, as a JSON array of `{"name": ..., "id": ...}`.
    ///  Later handlers read what earlier ones set.
    pub fn sample(&self) -> &'a str {
        self.lent.str(self.raw.sample)
    }

    ///  Replaces the players shown (the same form).
    pub fn set_sample(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.sample_out, text);
    }

    ///  The icon as a `data:image/png;base64,` URL; empty for none.
    ///  Later handlers read what earlier ones set.
    pub fn favicon(&self) -> &'a str {
        self.lent.str(self.raw.favicon)
    }

    ///  Replaces the icon (an empty text: none).
    pub fn set_favicon(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.favicon_out, text);
    }

    ///  The version name shown.
    ///  Later handlers read what earlier ones set.
    pub fn version(&self) -> &'a str {
        self.lent.str(self.raw.version)
    }

    ///  Replaces the version name.
    pub fn set_version(&mut self, text: &crate::Text) {
        self.lent.set_text(self.raw.version_out, text);
    }

    ///  The protocol version the client compares with its own; changeable.
    pub fn protocol(&self) -> i32 {
        self.raw.protocol
    }

    /// Changes `protocol`.
    pub fn set_protocol(&mut self, value: i32) {
        self.raw.protocol = value;
    }

    ///  Since 1.46. `hostname` with the host exactly as the client sent it, up to a NUL
    ///  (`LoginEvent::handshake_host`).
    pub fn handshake_host(&self) -> &'a str {
        self.lent.str(self.raw.handshake_host)
    }
}

///  `TICK_START` and `TICK_END`. Since 1.30.
///
/// The record of [`TickStart`](super::super::TickStart), [`TickEnd`](super::super::TickEnd).
#[derive(Debug)]
pub struct TickEvent<'a> {
    raw: &'a mut abi::events::TickEvent,
}

impl<'a> Event<'a> for TickEvent<'a> {
    type Raw = abi::events::TickEvent;

    fn wrap(raw: &'a mut abi::events::TickEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> TickEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::TickEvent {
        self.raw
    }

    ///  The number of the tick (counting from the server's start).
    pub fn tick(&self) -> u64 {
        self.raw.tick
    }

    ///  `TICK_END`: how long the tick took, in nanoseconds (0 at the start).
    pub fn duration(&self) -> u64 {
        self.raw.duration
    }

    ///  `TICK_END`: the nanoseconds left until the next tick is due (negative when
    ///  behind; 0 at the start).
    pub fn remaining(&self) -> i64 {
        self.raw.remaining
    }
}

///  `PLUGIN_ENABLE` and `PLUGIN_DISABLE`. Since 1.30.
///
/// The record of [`PluginEnable`](super::super::PluginEnable), [`PluginDisable`](super::super::PluginDisable).
#[derive(Debug)]
pub struct PluginStateEvent<'a> {
    raw: &'a mut abi::events::PluginStateEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for PluginStateEvent<'a> {
    type Raw = abi::events::PluginStateEvent;

    fn wrap(raw: &'a mut abi::events::PluginStateEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PluginStateEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PluginStateEvent {
        self.raw
    }

    ///  The plugin's id.
    pub fn plugin(&self) -> &'a str {
        self.lent.str(self.raw.plugin)
    }

    ///  Its version.
    pub fn version(&self) -> &'a str {
        self.lent.str(self.raw.version)
    }
}

///  `RESOURCES_RELOADED`. Since 1.30.
///
/// The record of [`ResourcesReloaded`](super::super::ResourcesReloaded).
#[derive(Debug)]
pub struct ReloadEvent<'a> {
    raw: &'a mut abi::events::ReloadEvent,
}

impl<'a> Event<'a> for ReloadEvent<'a> {
    type Raw = abi::events::ReloadEvent;

    fn wrap(raw: &'a mut abi::events::ReloadEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ReloadEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ReloadEvent {
        self.raw
    }

    ///  One of `reload_cause`.
    pub fn cause(&self) -> u32 {
        self.raw.cause
    }
}

///  `PLUGIN_API_ADDED` and `PLUGIN_API_REMOVED`. Since 1.65.
///
/// The record of [`PluginApiAdded`](super::super::PluginApiAdded), [`PluginApiRemoved`](super::super::PluginApiRemoved).
#[derive(Debug)]
pub struct PluginApiEvent<'a> {
    raw: &'a mut abi::events::PluginApiEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for PluginApiEvent<'a> {
    type Raw = abi::events::PluginApiEvent;

    fn wrap(raw: &'a mut abi::events::PluginApiEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PluginApiEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PluginApiEvent {
        self.raw
    }

    ///  The name of the API (`shop`, `shop:orders`).
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    ///  The id of the plugin that offers it.
    pub fn plugin(&self) -> &'a str {
        self.lent.str(self.raw.plugin)
    }

    ///  Its major version.
    pub fn major(&self) -> u32 {
        self.raw.major
    }

    ///  Its minor version.
    pub fn minor(&self) -> u32 {
        self.raw.minor
    }
}

///  `HANDLERS_CHANGED`. Since 1.66.
///
/// The record of [`HandlersChanged`](super::super::HandlersChanged).
#[derive(Debug)]
pub struct HandlersEvent<'a> {
    raw: &'a mut abi::events::HandlersEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for HandlersEvent<'a> {
    type Raw = abi::events::HandlersEvent;

    fn wrap(raw: &'a mut abi::events::HandlersEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> HandlersEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::HandlersEvent {
        self.raw
    }

    ///  The kind of the plugin event.
    pub fn kind(&self) -> u32 {
        self.raw.kind
    }

    ///  Non-zero when another plugin has an armed handler for it now.
    pub fn handled(&self) -> bool {
        self.raw.handled != 0
    }

    ///  The name of the plugin event.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }
}

///  `WHITELIST_TOGGLE`. Since 1.74.
///
/// The record of [`WhitelistToggle`](super::super::WhitelistToggle).
#[derive(Debug)]
pub struct WhitelistToggleEvent<'a> {
    raw: &'a mut abi::events::WhitelistToggleEvent,
}

impl<'a> Event<'a> for WhitelistToggleEvent<'a> {
    type Raw = abi::events::WhitelistToggleEvent;

    fn wrap(raw: &'a mut abi::events::WhitelistToggleEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> WhitelistToggleEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::WhitelistToggleEvent {
        self.raw
    }

    ///  Whether the whitelist turns on.
    pub fn on(&self) -> bool {
        self.raw.on != 0
    }
}

///  `WHITELIST_CHANGE`. Since 1.78.
///
/// The record of [`WhitelistChange`](super::super::WhitelistChange).
#[derive(Debug)]
pub struct WhitelistChangeEvent<'a> {
    raw: &'a mut abi::events::WhitelistChangeEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for WhitelistChangeEvent<'a> {
    type Raw = abi::events::WhitelistChangeEvent;

    fn wrap(raw: &'a mut abi::events::WhitelistChangeEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> WhitelistChangeEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::WhitelistChangeEvent {
        self.raw
    }

    ///  The player.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  Its name, empty when unknown.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    ///  Whether it is added (else removed).
    pub fn add(&self) -> bool {
        self.raw.add != 0
    }
}

///  `SERVER_LOG`. Since 1.96.
///
/// The record of [`ServerLog`](super::super::ServerLog).
#[derive(Debug)]
pub struct ServerLogEvent<'a> {
    raw: &'a mut abi::events::ServerLogEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for ServerLogEvent<'a> {
    type Raw = abi::events::ServerLogEvent;

    fn wrap(raw: &'a mut abi::events::ServerLogEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ServerLogEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ServerLogEvent {
        self.raw
    }

    ///  The lines since the last batch, the oldest first, `size` bytes apart. A line may
    ///  arrive before it is in `logs/latest.log`.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = crate::event::LogLine<'a>> + use<'a> {
        self.lent.log_lines(self.raw.lines)
    }

    ///  How many lines for this plugin did not fit since its last batch.
    pub fn dropped(&self) -> u32 {
        self.raw.dropped
    }
}

///  `PLAYERS_SAVED`. Since 1.97.
///
/// The record of [`PlayersSaved`](super::super::PlayersSaved).
#[derive(Debug)]
pub struct PlayersSavedEvent<'a> {
    raw: &'a mut abi::events::PlayersSavedEvent,
}

impl<'a> Event<'a> for PlayersSavedEvent<'a> {
    type Raw = abi::events::PlayersSavedEvent;

    fn wrap(raw: &'a mut abi::events::PlayersSavedEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> PlayersSavedEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::PlayersSavedEvent {
        self.raw
    }

    ///  Every number `players.save_soon` returned up to this one is done: that state or a
    ///  newer one is on disk. Numbers may be left out, so compare with `>=`.
    pub fn upto(&self) -> u64 {
        self.raw.upto
    }
}

///  `BAN_CHANGE`. Since 1.103.
///
/// The record of [`BanChange`](super::super::BanChange).
#[derive(Debug)]
pub struct BanChangeEvent<'a> {
    raw: &'a mut abi::events::BanChangeEvent,
    lent: crate::event::Lent,
}

impl<'a> Event<'a> for BanChangeEvent<'a> {
    type Raw = abi::events::BanChangeEvent;

    fn wrap(raw: &'a mut abi::events::BanChangeEvent, lent: crate::event::Lent) -> Self {
        Self { raw, lent }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> BanChangeEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::BanChangeEvent {
        self.raw
    }

    ///  `access_list::BAN` or `access_list::IP_BAN` (`soulshale.server`).
    pub fn list(&self) -> u32 {
        self.raw.list
    }

    ///  Added or changed (else lifted).
    pub fn add(&self) -> bool {
        self.raw.add != 0
    }

    ///  The player; nil for an address.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The player's name, or the address.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    ///  The reason; empty for none. For a lifted ban this, `source` and `expires` are
    ///  those it had.
    pub fn reason(&self) -> &'a str {
        self.lent.str(self.raw.reason)
    }

    ///  Who banned, as `/banlist` shows it.
    pub fn source(&self) -> &'a str {
        self.lent.str(self.raw.source)
    }

    ///  When it ends, in milliseconds since the Unix epoch; 0: never.
    ///
    /// `None` in place of 0.
    pub fn expires(&self) -> Option<i64> {
        Some(self.raw.expires).filter(|end| *end != 0)
    }
}

///  `REPORT_FINISH`. Since 1.103.
///
/// The record of [`ReportFinish`](super::super::ReportFinish).
#[derive(Debug)]
pub struct ReportEvent<'a> {
    raw: &'a mut abi::events::ReportEvent,
}

impl<'a> Event<'a> for ReportEvent<'a> {
    type Raw = abi::events::ReportEvent;

    fn wrap(raw: &'a mut abi::events::ReportEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> ReportEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::ReportEvent {
        self.raw
    }

    ///  `report_kind::LAG` or `report_kind::PROFILE` (`soulshale.server`).
    pub fn kind(&self) -> u32 {
        self.raw.kind
    }

    ///  The number of the measurement: what `server.start_lag` wrote, and `number` in the
    ///  JSON of `server.report`.
    pub fn number(&self) -> u64 {
        self.raw.number
    }
}
