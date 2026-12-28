//! Players: [`Player`] for what any thread may do, [`PlayerMut`] on the player's owner.

use soulshale_abi::advancements::ToastSpec;
use soulshale_abi::client::server_link;
use soulshale_abi::players::{
    ChatSpec, ClientInfo, ClientMod, ParticleSpec, PlayerInfo, PlayerPosition, PlayerState,
    ResourcePackSpec, RespawnPoint as RawRespawnPoint, SoundSpec, TitleSpec,
};
use soulshale_abi::{self as abi, BlockPos, Location, Uuid, Vec3};

use crate::ctx::Ctx;
use crate::entity::EntityMut;
use crate::entity_view::EntityView;
use crate::error::{ErrorCode, Result};
use crate::event::ResourcePack;
use crate::item::ItemStack;
use crate::key::Key;
use crate::props::Props;
use crate::raw;
use crate::slots::Permission;
use crate::text::{Text, string};
use crate::world::spawn_spec;

/// What the server knows about an online player's client ([`Player::client_details`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClientDetails {
    /// One of [`client_edition`](abi::players::client_edition).
    pub edition: u32,
    /// The Java protocol version the client speaks; for Bedrock clients the server's own.
    pub protocol: i32,
    /// [`client_flag`](abi::players::client_flag) bits.
    pub flags: u32,
    /// One of [`input_mode`](abi::players::input_mode) (Bedrock clients only).
    pub input_mode: u32,
    /// The Bedrock client's `DeviceOS` number, 0 for Java clients.
    pub device_os: i32,
    /// Its game version's name, e.g. `1.20.4` or a Bedrock version such as `1.26.60`.
    pub version: String,
    /// The brand it sent, e.g. `vanilla`; empty when it sent none.
    pub brand: String,
    /// Its address (`ip:port`, an IPv6 address in brackets; behind a forwarding proxy the
    /// forwarded one). Personal data: show it only to those who may see it.
    pub address: String,
    /// The host and port the client connected to (`mc.example.org:25565`); empty when unknown.
    pub virtual_host: String,
    /// `virtual_host` with the host exactly as the client sent it; empty when unknown.
    pub handshake_host: String,
}

/// Where a player respawns ([`PlayerMut::respawn_point`]), as its data keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct RespawnPoint {
    /// The dimension key of its world ([`World::dimension`](crate::World::dimension)).
    pub dimension: String,
    /// Its block: the bed, the respawn anchor or where the player stands.
    pub pos: BlockPos,
    /// The yaw there.
    pub yaw: f32,
    /// The pitch there.
    pub pitch: f32,
    /// The player respawns there also without a bed or respawn anchor.
    pub forced: bool,
}

impl ClientDetails {
    /// Copies the record during the host's push.
    fn read(info: &ClientInfo) -> ClientDetails {
        // An older server's record ends before the later fields.
        let later = |offset: usize, field: fn(&ClientInfo) -> abi::Str| {
            if info.size as usize >= offset + size_of::<abi::Str>() {
                string(field(info))
            } else {
                String::new()
            }
        };
        ClientDetails {
            edition: info.edition,
            protocol: info.protocol,
            flags: info.flags,
            input_mode: info.input_mode,
            device_os: info.device_os,
            version: string(info.version),
            brand: string(info.brand),
            address: string(info.address),
            virtual_host: later(std::mem::offset_of!(ClientInfo, virtual_host), |i| {
                i.virtual_host
            }),
            handshake_host: later(std::mem::offset_of!(ClientInfo, handshake_host), |i| {
                i.handshake_host
            }),
        }
    }
}

/// A mod a client says it has ([`Player::client_mod_details`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModDetails {
    /// Its id, `namespace:path`.
    pub name: String,
    /// What the client told of it, as key and value.
    pub properties: Vec<(String, String)>,
}

impl ModDetails {
    /// Copies the record during the host's push.
    fn read(m: &ClientMod) -> ModDetails {
        // SAFETY: the host's list is valid during the push.
        let properties = unsafe { m.properties.as_slice() };
        ModDetails {
            name: string(m.name),
            properties: properties
                .iter()
                .map(|p| (string(p.key), string(p.value)))
                .collect(),
        }
    }
}

/// An online player by UUID: messages, titles, sounds, kicks; usable from any thread and
/// cheap to keep. What it does on the player's owner is on [`PlayerMut`].
#[derive(Clone, Copy, Debug)]
pub struct Player(Uuid);

impl PartialEq for Player {
    fn eq(&self, other: &Player) -> bool {
        self.0.to_u128() == other.0.to_u128()
    }
}

impl Eq for Player {}

impl std::hash::Hash for Player {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_u128().hash(state);
    }
}

impl Player {
    /// The player of a UUID.
    pub const fn new(uuid: Uuid) -> Player {
        Player(uuid)
    }

    /// Every online player.
    pub fn online() -> Result<Vec<Player>> {
        Ok(raw::values(raw::players::online)?
            .into_iter()
            .map(Player)
            .collect())
    }

    /// The online player with a name.
    pub fn find(name: &str) -> Result<Player> {
        raw::players::find(name).map(Player)
    }

    /// Its UUID.
    pub fn uuid(&self) -> Uuid {
        self.0
    }

    /// Its name.
    pub fn name(&self) -> Result<String> {
        raw::players::name(self.0)
    }

    /// Its world, game mode, operator level and ping.
    pub fn info(&self) -> Result<PlayerInfo> {
        raw::players::info(self.0)
    }

    /// The hand currently using an item (one of `hand`), or none while idle.
    pub fn item_use_hand(&self) -> Result<Option<u32>> {
        raw::players::item_use_hand(self.0).map(|hand| u32::try_from(hand).ok())
    }

    /// The mods its client says it has (`minecraft:mod_list`), by id with their properties (each
    /// copied out by `f`); `NOT_FOUND` when it sent no list. [`Player::client_mod_details`] has
    /// the same with texts that need no `unsafe`.
    pub fn client_mods(&self, mut f: impl FnMut(&ClientMod)) -> Result<()> {
        raw::players::client_mods(self.0, &mut |m| f(m))
    }

    /// The mods its client says it has (`minecraft:mod_list`), as [`Player::client_mods`] gives
    /// them; `NOT_FOUND` when it sent no list.
    pub fn client_mod_details(&self) -> Result<Vec<ModDetails>> {
        let mut mods = Vec::new();
        self.client_mods(|m| mods.push(ModDetails::read(m)))?;
        Ok(mods)
    }

    /// The language of its client as it last reported it (`en_us`, `de_at`), in the form
    /// [`translations::pattern`](crate::translations::pattern) takes; `None` when it reported
    /// none, such as a fake player. From any thread.
    /// [`PlayerLocaleChange`](crate::event::PlayerLocaleChange) tells of a change.
    pub fn locale(&self) -> Result<Option<String>> {
        raw::players::locale(self.0).map(|locale| (!locale.is_empty()).then_some(locale))
    }

    /// Saves it soon, without waiting, for a change that must not be lost or undone (a payment in
    /// items). Once [`PlayersSaved`](crate::event::PlayersSaved) has the returned number or a
    /// higher one in `upto`, the player as it was at the call, or newer, survives a kill of the
    /// server. All worlds and players are saved together at one moment, at most once a second for
    /// all plugins, so an item taken from a chest is in one place. When the disk refuses the
    /// write the server tries again and the number stays open.
    ///
    /// The numbers mean nothing after a restart. From any thread; on one of your own the event
    /// may come before this returns, so keep the highest `upto` as well.
    pub fn save_soon(&self) -> Result<u64> {
        raw::players::save_soon(self.0)
    }

    /// Its client: edition, protocol, version, brand, address, as the record of the plugin ABI,
    /// valid for the call of `f`. Its texts need `unsafe` to read: [`Player::client_details`] has
    /// them as `String`s.
    pub fn client(&self, f: impl FnOnce(&ClientInfo)) -> Result<()> {
        let mut f = Some(f);
        raw::players::client(self.0, &mut |info| {
            if let Some(f) = f.take() {
                f(info);
            }
        })
    }

    /// Its client: edition, protocol, version, brand and address. From any thread.
    ///
    /// ```no_run
    /// # use soulshale_plugin::{Player, Result};
    /// # fn f(player: Player) -> Result<()> {
    /// let client = player.client_details()?;
    /// println!("{} {} from {}", client.brand, client.version, client.address);
    /// # Ok(()) }
    /// ```
    pub fn client_details(&self) -> Result<ClientDetails> {
        let mut details = None;
        self.client(|info| details = Some(ClientDetails::read(info)))?;
        details.ok_or_else(|| ErrorCode::NotFound.into())
    }

    /// Sends a chat message.
    pub fn send(&self, message: impl Into<Text>) -> Result<()> {
        raw::players::send_message(self.0, &message.into())
    }

    /// Shows a text above the hotbar.
    pub fn action_bar(&self, text: impl Into<Text>) -> Result<()> {
        raw::players::send_action_bar(self.0, &text.into())
    }

    /// Shows a title (fades in ticks).
    pub fn title(
        &self,
        title: &Text,
        subtitle: &Text,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> Result<()> {
        let spec = TitleSpec {
            size: soulshale_abi::size_of::<TitleSpec>(),
            title: title.raw(),
            subtitle: subtitle.raw(),
            fade_in_ticks: fade_in,
            stay_ticks: stay,
            fade_out_ticks: fade_out,
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::players::send_title(self.0, &spec) }
    }

    /// Shows a title with the times the client has: those of the last title that set some, also
    /// of another plugin or `/title times`, else 10, 70 and 20 ticks. A server before
    /// `soulshale.players` 1.32 sends the client negative times instead of none.
    pub fn title_keeping_times(&self, title: &Text, subtitle: &Text) -> Result<()> {
        self.title(title, subtitle, -1, -1, -1)
    }

    /// Sets the header and footer of its tab list.
    pub fn tab_list(&self, header: &Text, footer: &Text) -> Result<()> {
        raw::players::set_tab_list(self.0, header, footer)
    }

    /// Plays a sound for it (`source` from [`abi::players::sound_source`]);
    /// [`Player::play_sound`] takes a [`Sound`](crate::Sound).
    pub fn sound(
        &self,
        sound: &str,
        source: u32,
        pos: Vec3,
        volume: f32,
        pitch: f32,
    ) -> Result<()> {
        let spec = SoundSpec {
            size: soulshale_abi::size_of::<SoundSpec>(),
            sound: abi::Str::new(sound),
            source,
            pos,
            volume,
            pitch,
            seed: 0,
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::players::play_sound(self.0, &spec) }
    }

    /// Stops sounds (empty name: all of the source).
    pub fn stop_sound(&self, sound: &str, source: u32) -> Result<()> {
        raw::players::stop_sound(self.0, sound, source)
    }

    /// Shows particles to it; [`Player::show_particles`] takes [`Particles`](crate::Particles).
    pub fn particles(
        &self,
        particle: &str,
        pos: Vec3,
        delta: Vec3,
        speed: f32,
        count: i32,
    ) -> Result<()> {
        let spec = ParticleSpec {
            size: soulshale_abi::size_of::<ParticleSpec>(),
            particle: abi::Str::new(particle),
            pos,
            delta,
            speed,
            count,
            force: 0,
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::players::spawn_particle(self.0, &spec) }
    }

    /// Shows it a toast like a completed advancement's, without an advancement (`frame` from
    /// [`abi::advancements::advancement_frame`]).
    pub fn toast(&self, icon: &ItemStack, title: &Text, frame: u32) -> Result<()> {
        let spec = ToastSpec {
            size: abi::size_of::<ToastSpec>(),
            icon: icon.handle(),
            title: title.raw(),
            frame,
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::advancements::toast(self.0, &spec) }
    }

    /// Sends an unsigned chat message its client shows as chat of a chat type
    /// (`minecraft:chat`, a data pack's), with the sender's name and, for types that show one
    /// (`minecraft:msg_command_incoming`), the target's.
    pub fn send_chat(
        &self,
        chat_type: &str,
        message: &Text,
        sender: &Text,
        target: Option<&Text>,
    ) -> Result<()> {
        let none = Text::default();
        let spec = ChatSpec {
            size: abi::size_of::<ChatSpec>(),
            chat_type: abi::Str::new(chat_type),
            message: message.raw(),
            sender: sender.raw(),
            target: target.unwrap_or(&none).raw(),
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::players::send_chat(self.0, &spec) }
    }

    /// Asks its client to load a resource pack; the answers come as
    /// [`PlayerResourcePack`](crate::event::PlayerResourcePack).
    pub fn push_resource_pack(&self, pack: &ResourcePack<'_>) -> Result<()> {
        let none = Text::default();
        let spec = ResourcePackSpec {
            size: abi::size_of::<ResourcePackSpec>(),
            id: pack.id,
            url: abi::Str::new(pack.url),
            hash: abi::Str::new(pack.hash),
            prompt: pack.prompt.unwrap_or(&none).raw(),
            required: abi::Bool::from(pack.required),
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::players::push_resource_pack(self.0, &spec) }
    }

    /// Unloads a resource pack by its id from its client; `None` unloads all.
    pub fn pop_resource_pack(&self, id: Option<Uuid>) -> Result<()> {
        raw::players::pop_resource_pack(self.0, id.unwrap_or(Uuid::NIL), id.is_none())
    }

    /// Sets the links of its pause menu.
    pub fn server_links(&self, links: &[ServerLink<'_>]) -> Result<()> {
        let none = Text::default();
        let links: Vec<abi::client::ServerLink> = links
            .iter()
            .map(|link| {
                let (kind, label) = match link.label {
                    LinkLabel::Known(kind) => (kind, &none),
                    LinkLabel::Custom(label) => (server_link::CUSTOM, label),
                };
                abi::client::ServerLink {
                    kind,
                    label: label.raw(),
                    url: abi::Str::new(link.url),
                }
            })
            .collect();
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::client::server_links(self.0, &links) }
    }

    /// Adds, removes or replaces the extra words its client completes in chat (`action` from
    /// [`abi::client::completion_action`]).
    pub fn chat_completions(&self, action: u32, words: &[&str]) -> Result<()> {
        let words: Vec<abi::Str> = words.iter().map(|word| abi::Str::new(word)).collect();
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::client::chat_completions(self.0, action, &words) }
    }

    /// Kicks it.
    pub fn kick(&self, reason: impl Into<Text>) -> Result<()> {
        raw::players::kick(self.0, &reason.into())
    }

    /// Sends it to another server.
    pub fn transfer(&self, host: &str, port: u32) -> Result<()> {
        raw::players::transfer(self.0, host, port)
    }

    /// Moves it to a location, in any world (it changes owner).
    pub fn move_to(&self, to: &Location) -> Result<()> {
        raw::players::move_to(self.0, to)
    }

    /// Where its compass points: the server's spawn or a plugin's target, as a block position.
    pub fn compass_target(&self) -> Result<Location> {
        raw::players::compass_target(self.0)
    }

    /// Points its compass to the block of `to` at once; the compass spins in other worlds. It
    /// lasts until the player respawns or changes its world, or until `/setworldspawn`: set it
    /// again in the events of those.
    pub fn set_compass_target(&self, to: &Location) -> Result<()> {
        raw::players::set_compass_target(self.0, to)
    }

    /// Points its compass to the server's spawn again.
    pub fn reset_compass_target(&self) -> Result<()> {
        raw::players::reset_compass_target(self.0)
    }

    /// Whether it has a permission node.
    pub fn has_permission(&self, node: &str) -> Result<bool> {
        raw::commands::has_permission(self.0, node)
    }

    /// Whether a permission node was allowed or denied to it on purpose, also through a wildcard,
    /// a group or a parent node; [`Permission::Undefined`] when nobody set it and
    /// [`Player::has_permission`] answers by a default (operator status and the defaults of
    /// nodes never count as set). An error when the permission plugin fails: do not take it as
    /// undefined.
    pub fn permission_state(&self, node: &str) -> Result<Permission> {
        raw::commands::permission_state(self.0, node).map(Permission::from_state)
    }

    /// [`Player::permission_state`] of 1 to 4096 nodes at once, in their order. With
    /// [`WITHOUT_OWN_GRANTS`](soulshale_abi::commands::permission_flag::WITHOUT_OWN_GRANTS) in
    /// `flags` the grants of this plugin do not count, those of others do: a plugin that grants
    /// what nobody has set sees whether somebody has set it since. With
    /// [`KNOWN`](soulshale_abi::commands::permission_flag::KNOWN) (commands 1.19) a node of which the
    /// permission plugin cannot tell whether somebody set it is [`Permission::Unknown`]; without the
    /// flag, and on an older server, it is [`Permission::Undefined`] like one that nobody set.
    ///
    /// # Errors
    /// There is no answer at all then: when the permission plugin fails for one node (do not take
    /// it as undefined), [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for an
    /// empty or too long list, for a node that is empty or longer than 256 bytes and for unknown
    /// flags, [`ErrorCode::Unsupported`](crate::ErrorCode::Unsupported) on a server before
    /// commands 1.15.
    pub fn permission_states(&self, nodes: &[&str], flags: u32) -> Result<Vec<Permission>> {
        let nodes: Vec<abi::Str> = nodes.iter().map(|n| abi::Str::new(n)).collect();
        let mut states = vec![0; nodes.len()];
        let flags = Permission::flags_for(crate::slots::commands_minor(), flags);
        // SAFETY: every string of the list is borrowed for the call.
        unsafe { raw::commands::permission_states(self.0, &nodes, flags, &mut states) }?;
        Ok(states.into_iter().map(Permission::from_state).collect())
    }

    /// Sends it a message on a plugin channel.
    pub fn plugin_message(&self, channel: &str, data: &[u8]) -> Result<()> {
        raw::network::send_plugin_message(self.0, channel, data)
    }

    /// Tells its client the channels the plugin receives on (a `minecraft:register` plugin
    /// message), as Bukkit servers do when a player joins: mod clients such as Fabric's send
    /// on a channel only once the server announced it. Call it in
    /// [`PlayerJoin`](crate::event::PlayerJoin) with the channels of
    /// [`Load::channel`](crate::Load::channel).
    pub fn announce_channels(&self, channels: &[&str]) -> Result<()> {
        let names = channels.join("\0");
        raw::network::send_plugin_message(self.0, "minecraft:register", names.as_bytes())
    }

    /// Where it is (world, position, eye, rotation, alive, spectator): what its world
    /// published at the end of its last tick. From any thread and without waiting for the
    /// world, so cheap enough for a voice chat's audio threads.
    pub fn position(&self) -> Result<PlayerPosition> {
        raw::players::position(self.0)
    }

    /// [`Player::position`] of every online player in a world, in one call.
    pub fn positions() -> Result<Vec<PlayerPosition>> {
        raw::values(raw::players::positions)
    }

    /// Sends it a packet body (id as `VarInt`, then the fields).
    pub fn send_packet(&self, body: &[u8]) -> Result<()> {
        raw::network::send(self.0, body, 0)
    }

    /// Shows it the real entity with network id `entity` ([`crate::prop::NETWORK_ID`]) as
    /// `view` says; [`EntityView::default`] shows it as it is again. A new view of this plugin
    /// replaces its old one.
    pub fn entity_view(&self, entity: i32, view: &EntityView) -> Result<()> {
        raw::client::entity_view(self.0, entity, &view.nbt()?)
    }
}

/// A link of the pause menu ([`Player::server_links`]).
#[derive(Clone, Copy, Debug)]
pub struct ServerLink<'a> {
    label: LinkLabel<'a>,
    url: &'a str,
}

#[derive(Clone, Copy, Debug)]
enum LinkLabel<'a> {
    Known(u32),
    Custom(&'a Text),
}

impl<'a> ServerLink<'a> {
    /// A link with one of the client's own labels ([`abi::client::server_link`]).
    pub const fn known(kind: u32, url: &'a str) -> ServerLink<'a> {
        ServerLink {
            label: LinkLabel::Known(kind),
            url,
        }
    }

    /// A link with a label of its own.
    pub const fn custom(label: &'a Text, url: &'a str) -> ServerLink<'a> {
        ServerLink {
            label: LinkLabel::Custom(label),
            url,
        }
    }
}

/// A player on the owner of the context: its movement state, statistics, advancements,
/// inventory and menus; as an entity through [`PlayerMut::entity`], whose methods it has too
/// (`ctx.player(p).health()`).
#[derive(Clone, Copy, Debug)]
pub struct PlayerMut<'c> {
    ctx: &'c Ctx<'c>,
    uuid: Uuid,
    entity: EntityMut<'c>,
}

impl<'c> std::ops::Deref for PlayerMut<'c> {
    type Target = EntityMut<'c>;

    fn deref(&self) -> &EntityMut<'c> {
        &self.entity
    }
}

impl Props for PlayerMut<'_> {
    fn prop(&self, prop: u32) -> Result<crate::Value> {
        self.entity.get(prop)
    }

    fn set_prop(&self, prop: u32, value: &crate::Value) -> Result<()> {
        self.entity.set(prop, value)
    }
}

impl<'c> PlayerMut<'c> {
    pub(crate) fn new(ctx: &'c Ctx<'c>, uuid: Uuid) -> Self {
        PlayerMut {
            ctx,
            uuid,
            entity: EntityMut::new(ctx, uuid),
        }
    }

    /// The player for calls from any thread.
    pub fn player(&self) -> Player {
        Player(self.uuid)
    }

    /// The player as an entity.
    pub fn entity(&self) -> EntityMut<'c> {
        self.entity
    }

    /// Its movement state as the server sees it.
    pub fn state(&self) -> Result<PlayerState> {
        raw::players::state(self.ctx, self.uuid)
    }

    /// Resends the player's current menu to its client.
    pub fn resend_inventory(&self) -> Result<()> {
        raw::players::resend_inventory(self.ctx, self.uuid)
    }

    /// Drops `count` items from an inventory slot (0 to 42) as one item entity at `at`; its
    /// UUID. The slot must still hold `expected`, else nothing happens. `nbt` is the entity's data
    /// as `/summon` takes it, with the dropped stack as its `Item`.
    pub fn drop_slot(
        &self,
        slot: u32,
        expected: &ItemStack,
        count: u32,
        at: Vec3,
        nbt: &str,
    ) -> Result<Uuid> {
        let kind = Key::named(crate::keys::entity_type::ITEM)?;
        let spec = spawn_spec(kind, at, (0.0, 0.0), nbt);
        let expected = expected.handle();
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::entities::drop_slot(self.ctx, self.uuid, slot, expected, count, &spec) }
    }

    /// Requests a respawn as the client would after death.
    pub fn request_respawn(&self) -> Result<()> {
        raw::players::request_respawn(self.ctx, self.uuid)
    }

    /// Moves to another loaded world synchronously in an exclusive task.
    pub fn move_now(&self, to: &Location) -> Result<()> {
        raw::players::move_now(self.ctx, self.uuid, to)
    }

    /// The entity the player spectates; `NotFound` for the player's own view.
    pub fn spectator_target(&self) -> Result<Uuid> {
        raw::players::spectator_target(self.ctx, self.uuid)
    }

    /// A statistic by its scoreboard criteria name, with dots within the ids:
    /// `minecraft.custom:minecraft.jump`, `minecraft.mined:minecraft.stone`.
    pub fn statistic(&self, name: &str) -> Result<i32> {
        raw::players::statistic(self.ctx, self.uuid, name)
    }

    /// Sets a statistic, named as in [`statistic`](Self::statistic).
    pub fn set_statistic(&self, name: &str, value: i32) -> Result<()> {
        raw::players::set_statistic(self.ctx, self.uuid, name, value)
    }

    /// Its respawn point, also one in a world that is not loaded; `None` without one. Loads no
    /// chunk. Since `soulshale.players` 1.34, as the calls that set and clear it.
    pub fn respawn_point(&self) -> Result<Option<RespawnPoint>> {
        let mut found = None;
        raw::players::respawn_point(self.ctx, self.uuid, &mut |at| {
            found = Some(RespawnPoint {
                dimension: string(at.dimension),
                pos: at.pos,
                yaw: at.yaw,
                pitch: at.pitch,
                forced: at.forced != 0,
            });
        })?;
        Ok(found)
    }

    /// Sets its respawn point, in any loaded world and without loading a chunk. Plugins are asked
    /// first ([`event::PlayerSpawnChange`](crate::event::PlayerSpawnChange)): when one refuses
    /// it, this is an error and the old point stays.
    ///
    /// ```no_run
    /// # use soulshale_plugin::{PlayerMut, RespawnPoint, World, prelude::*};
    /// # fn f(player: &PlayerMut<'_>, arena: World, pos: BlockPos) -> Result<()> {
    /// let before = player.respawn_point()?;
    /// player.set_respawn_point(&RespawnPoint {
    ///     dimension: arena.dimension()?,
    ///     pos,
    ///     yaw: 90.0,
    ///     pitch: 0.0,
    ///     forced: true,
    /// })?;
    /// # Ok(()) }
    /// ```
    pub fn set_respawn_point(&self, point: &RespawnPoint) -> Result<()> {
        let point = RawRespawnPoint {
            size: abi::size_of::<RawRespawnPoint>(),
            dimension: abi::Str::new(&point.dimension),
            pos: point.pos,
            yaw: point.yaw,
            pitch: point.pitch,
            forced: point.forced.into(),
        };
        // SAFETY: the dimension in the record is borrowed for the call.
        unsafe { raw::players::set_respawn_point(self.ctx, self.uuid, &point) }
    }

    /// Clears its respawn point, also one in a world that is gone; asks the plugins as
    /// [`set_respawn_point`](Self::set_respawn_point) does.
    pub fn clear_respawn_point(&self) -> Result<()> {
        raw::players::clear_respawn_point(self.ctx, self.uuid)
    }

    /// Every statistic and obtained advancement criterion in one call, as a JSON object:
    /// `{"stats": {"minecraft.custom:minecraft.jump": 12}, "advancements":
    /// {"minecraft:story/root": {"crafting_table": 1766456000000}}}` (epoch milliseconds).
    pub fn records(&self) -> Result<String> {
        raw::players::records(self.ctx, self.uuid)
    }

    /// Whether it has an advancement.
    pub fn advancement_done(&self, advancement: &str) -> Result<bool> {
        raw::players::advancement_done(self.ctx, self.uuid, advancement)
    }

    /// Grants or revokes a criterion of an advancement (empty: all).
    pub fn set_advancement(&self, advancement: &str, criterion: &str, granted: bool) -> Result<()> {
        raw::players::set_advancement(self.ctx, self.uuid, advancement, criterion, granted)
    }

    /// Gives it a copy of a stack (dropped when the inventory is full).
    ///
    /// A dead player loses it at the respawn, unless it keeps its inventory: check `health()` first
    /// or wait for [`PlayerRespawn`](crate::event::PlayerRespawn).
    pub fn give(&self, stack: &ItemStack) -> Result<()> {
        raw::inventories::give(self.ctx, self.uuid, stack.handle())
    }

    /// Opens a menu ([`crate::Menu`]); its container id.
    pub fn open(&self, menu: &crate::Menu) -> Result<u32> {
        menu.open(self.ctx, self.uuid)
    }

    /// The stack in a slot of its open menu.
    pub fn menu_slot(&self, slot: u32) -> Result<ItemStack> {
        raw::inventories::menu_slot(self.ctx, self.uuid, slot).map(ItemStack::from_handle)
    }

    /// Puts a copy of a stack into a slot of its open menu.
    pub fn set_menu_slot(&self, slot: u32, stack: &ItemStack) -> Result<()> {
        raw::inventories::set_menu_slot(self.ctx, self.uuid, slot, stack.handle())
    }

    /// Closes its menu.
    pub fn close_menu(&self) -> Result<()> {
        raw::inventories::close_menu(self.ctx, self.uuid)
    }

    /// Its open menu: cursor, title, data slots, anvil and merchant.
    pub fn menu(&self) -> crate::menu::OpenMenu<'c> {
        crate::menu::OpenMenu::new(self.ctx, self.uuid)
    }

    /// Its ender chest, whose 27 slots one call reads or writes (`soulshale.inventories` 1.16).
    pub fn ender_chest(&self) -> crate::menu::EnderChest<'c> {
        crate::menu::EnderChest::new(self.ctx, self.uuid)
    }

    /// Copies of the stacks of all its 73 slots in one call: 0 to 35 the hotbar and the inventory,
    /// 36 to 39 the armour from the feet up, 40 the off hand, 41 the cursor, 42 to 45 the crafting
    /// grid, 46 to 72 the ender chest (`soulshale.inventories` 1.16).
    pub fn all_slots(&self) -> Result<Vec<ItemStack>> {
        crate::container::read_slots(self.ctx, &self.slot_holder(), 73)
    }

    /// Puts copies of `stacks` into the slots [`all_slots`](Self::all_slots) reads, from `first` on,
    /// in one call: all of them or, with an error, none.
    pub fn set_all_slots<'s>(
        &self,
        first: u32,
        stacks: impl IntoIterator<Item = &'s ItemStack>,
    ) -> Result<()> {
        let handles: Vec<abi::ItemStack> = stacks.into_iter().map(ItemStack::handle).collect();
        raw::inventories::set_slots(self.ctx, &self.slot_holder(), first, &handles)
    }

    fn slot_holder(&self) -> abi::inventories::Holder {
        crate::container::holder_record(abi::inventories::holder::PLAYER, self.uuid, 0)
    }

    /// The type of its open menu, such as `minecraft:generic_9x3`; `None` without one. A client
    /// does not tell that it opened its own inventory, so that counts as none
    /// (`soulshale.inventories` 1.16).
    pub fn open_menu_type(&self) -> Result<Option<String>> {
        let menu_type = raw::inventories::open_menu_type(self.ctx, self.uuid)?;
        Ok((!menu_type.is_empty()).then_some(menu_type))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_details_copy_the_texts_the_record_has() {
        let mut info = ClientInfo {
            size: abi::size_of::<ClientInfo>(),
            edition: 0,
            protocol: 780,
            flags: 0,
            input_mode: 0,
            device_os: 0,
            version: abi::Str::new("26.4.1"),
            brand: abi::Str::new("vanilla"),
            address: abi::Str::new("[::1]:5000"),
            virtual_host: abi::Str::new("mc.example.org:25565"),
            handshake_host: abi::Str::new("MC.example.org:25565"),
        };
        let details = ClientDetails::read(&info);
        assert_eq!(details.brand, "vanilla");
        assert_eq!(details.address, "[::1]:5000");
        assert_eq!(details.handshake_host, "MC.example.org:25565");
        // A server before `handshake_host` was added.
        info.size = u32::try_from(std::mem::offset_of!(ClientInfo, handshake_host)).unwrap();
        let details = ClientDetails::read(&info);
        assert_eq!(details.virtual_host, "mc.example.org:25565");
        assert_eq!(details.handshake_host, "");
    }
}
