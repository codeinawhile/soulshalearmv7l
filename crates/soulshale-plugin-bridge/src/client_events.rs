//! The plugins' say on connections and commands (`soulshale.events` 1.3): where a joining
//! player appears, closed connections, console and RCON commands, unknown commands.

use soulshale_data::names;
use std::borrow::Cow;

use soulshale_abi::events::event;
use soulshale_base::Vec3;
use soulshale_plugin_host::{GameEvent, GlobalWorlds, Location, NewText};
use soulshale_protocol::text::Component;

use super::player_events::{is_empty, new_component};
use crate::PluginFrame;
use soulshale_server_state::WorldId;

/// Paper's `AsyncPlayerSpawnLocationEvent` and Spigot's `PlayerSpawnLocationEvent`
/// (`PLAYER_SPAWN_LOCATION`): where a joining player appears, its saved place or the world
/// spawn. A plugin's place in a loaded world goes into the arrival: the saved place of a known
/// player (changed in `saved`), the exact landing place of a new one (returned: dimension,
/// position, yaw and pitch). The vehicle a known player rode comes along; on Paper it stays at
/// its saved coordinates, so it does when a Java plugin chose the place. A player whose saved world is not loaded appears at the main world's
/// spawn.
pub fn spawn_location(
    global: &dyn PluginFrame,
    uuid: u128,
    name: &str,
    mut saved: Option<&mut soulshale_storage::player_data::PlayerData>,
) -> Option<(String, Vec3, (f32, f32))> {
    let host = &global.plugin().plugins;
    if !host.wants(event::PLAYER_SPAWN_LOCATION) {
        return None;
    }
    let last = saved.as_deref().map(|s| {
        let world = global.parts().world.dimensions.world(&s.dimension);
        (s, world)
    });
    let not_loaded = matches!(last, Some((_, None)));
    let (world, pos, yaw, pitch) = if let Some((s, Some(world))) = last {
        (world, s.pos, s.rotation[0], s.rotation[1])
    } else {
        let spawn = global.parts().systems.game.spawn();
        (WorldId(0), [spawn.x, spawn.y, spawn.z], 0.0, 0.0)
    };
    let from = Location {
        world: u32::from(world.0),
        pos,
        yaw,
        pitch,
    };
    let mut ev = GameEvent {
        kind: event::PLAYER_SPAWN_LOCATION,
        entity: uuid,
        entity_type: names::entity_type::PLAYER,
        key: name,
        text: last.map_or("", |(s, _)| &s.dimension),
        flags: u32::from(last.is_none()) | u32::from(not_loaded) << 1,
        to: from,
        ..GameEvent::default()
    };
    host.game_event(None, &mut ev);
    let (to, by_java) = (ev.to, ev.cause != 0);
    if to == from || !super::bounds::valid_position(to.pos) {
        return None;
    }
    let world = u16::try_from(to.world).ok().map(WorldId)?;
    let dimension = global
        .parts()
        .world
        .dimensions
        .is_loaded(world)
        .then(|| global.parts().world.dimensions.name(world))
        .flatten()?;
    let (yaw, pitch) = (to.yaw, to.pitch.clamp(-90.0, 90.0));
    match &mut saved {
        Some(saved) => {
            let moved = saved.pos != to.pos || saved.dimension != dimension;
            if moved && !by_java {
                saved.move_vehicle(to.pos);
            }
            dimension.clone_into(&mut saved.dimension);
            saved.pos = to.pos;
            saved.rotation = [yaw, pitch];
            None
        }
        None => Some((
            dimension.to_owned(),
            Vec3::new(to.pos[0], to.pos[1], to.pos[2]),
            (yaw, pitch),
        )),
    }
}

/// A connection that ended, for [`connection_close`].
#[derive(Clone, Copy, Debug)]
pub struct ClosedConnection<'a> {
    /// The player's UUID.
    pub player: u128,
    /// The player's name.
    pub name: &'a str,
    /// The remote IP address.
    pub ip: &'a str,
    /// Whether the player joined the game (`PLAYER_JOIN`).
    pub joined: bool,
}

/// Paper's `PlayerConnectionCloseEvent` (`PLAYER_CONNECTION_CLOSE`): a player who joined is
/// gone from the player list, or a login ended before that. `worlds` are the worlds the caller has
/// lent to the handlers.
pub fn connection_close(
    global: &dyn PluginFrame,
    closed: &ClosedConnection<'_>,
    worlds: Option<&mut dyn GlobalWorlds>,
) {
    let host = &global.plugin().plugins;
    if !host.wants(event::PLAYER_CONNECTION_CLOSE) {
        return;
    }
    let mut ev = GameEvent {
        kind: event::PLAYER_CONNECTION_CLOSE,
        entity: closed.player,
        entity_type: names::entity_type::PLAYER,
        key: closed.name,
        text: closed.ip,
        flags: u32::from(closed.joined),
        ..GameEvent::default()
    };
    match worlds {
        Some(worlds) => host.menu_event(worlds, &mut ev),
        None => host.game_event(None, &mut ev),
    };
}

/// Bukkit's `ServerCommandEvent` and `RemoteServerCommandEvent` (`SERVER_COMMAND`): the
/// command line that runs and whether a sandboxed plugin put it there, `None` when a plugin
/// cancelled it. A line a handler set is owned, the one that came in borrowed. `address` and
/// `answer` are the RCON client's address and the id of its answer, `typed` tells whether the line
/// was typed at the server console.
pub fn server_command<'a>(
    global: &dyn PluginFrame,
    sender: u32,
    (address, answer): (&str, u64),
    typed: bool,
    command: &'a str,
) -> Option<(Cow<'a, str>, bool)> {
    let ev = GameEvent {
        kind: event::SERVER_COMMAND,
        flags: u32::from(typed),
        cause: sender,
        key: address,
        value: answer.cast_signed(),
        ..GameEvent::default()
    };
    fire_server_command(global, None, ev, command)
}

/// Paper's `ServerCommandEvent` of a command block or command block minecart
/// (`BaseCommandBlock.performCommand`; `BLOCK_COMMAND`) in `world`, whose level the handlers
/// read: `pos` the block's corner or the minecart's position, `minecart` its UUID (0 for a
/// block). Answers like [`server_command`].
pub fn block_command<'a>(
    global: &dyn PluginFrame,
    world: (&mut dyn soulshale_plugin_host::api::World, WorldId),
    (pos, minecart): ([f64; 3], u128),
    command: &'a str,
) -> Option<(Cow<'a, str>, bool)> {
    let (view, id) = world;
    let ev = GameEvent {
        kind: event::BLOCK_COMMAND,
        entity: minecart,
        to: Location {
            world: u32::from(id.0),
            pos,
            yaw: 0.0,
            pitch: 0.0,
        },
        ..GameEvent::default()
    };
    fire_server_command(global, Some(view), ev, command)
}

fn fire_server_command<'a: 'b, 'b>(
    global: &dyn PluginFrame,
    world: Option<&mut dyn soulshale_plugin_host::api::World>,
    mut ev: GameEvent<'b>,
    command: &'a str,
) -> Option<(Cow<'a, str>, bool)> {
    let host = &global.plugin().plugins;
    if !host.wants(ev.kind) {
        return Some((Cow::Borrowed(command), false));
    }
    ev.text = command;
    host.game_event(world, &mut ev);
    if ev.cancelled {
        return None;
    }
    Some(match ev.text_out {
        Some(NewText::Plain(s) | NewText::Json(s)) => (
            Cow::Owned(s.trim().trim_start_matches('/').to_owned()),
            ev.text_sandboxed,
        ),
        None => (Cow::Borrowed(command), false),
    })
}

pub use soulshale_command_exec::UnknownCommand as UnknownCommandMessage;

/// Bukkit's `UnknownCommandEvent` (`UNKNOWN_COMMAND`) for a command no command of the tree
/// matched, with Vanilla's error `message`; `world` is the command's world for the handlers,
/// `answer` the id of the RCON answer its output goes to (0: none).
pub fn unknown_command(
    global: &dyn PluginFrame,
    world: Option<&mut dyn soulshale_plugin_host::api::World>,
    (player, answer): (Option<u128>, u64),
    command: &str,
    message: &Component,
) -> UnknownCommandMessage {
    let host = &global.plugin().plugins;
    if !host.wants(event::UNKNOWN_COMMAND) {
        return UnknownCommandMessage::Vanilla;
    }
    let json = message.to_json_string();
    let mut ev = GameEvent {
        kind: event::UNKNOWN_COMMAND,
        entity: player.unwrap_or(0),
        entity_type: names::entity_type::PLAYER,
        key: command,
        text: &json,
        value: answer.cast_signed(),
        ..GameEvent::default()
    };
    host.game_event(world, &mut ev);
    match ev.text_out {
        None => UnknownCommandMessage::Vanilla,
        Some(text) if is_empty(&text) => UnknownCommandMessage::Hidden,
        Some(text) => UnknownCommandMessage::Plugin(Box::new(new_component(&text))),
    }
}

/// Paper's `AsyncChatCommandDecorateEvent` (`COMMAND_MESSAGE`) of the `message` a command sends as
/// the `player` it runs as; `world` is the command's world for the handlers. The message a plugin
/// put in its place.
pub fn command_message(
    global: &dyn PluginFrame,
    world: &mut dyn soulshale_plugin_host::api::World,
    player: Option<u128>,
    message: &Component,
) -> Option<Component> {
    let json = message.to_json_string();
    let mut ev = GameEvent {
        kind: event::COMMAND_MESSAGE,
        entity: player.unwrap_or(0),
        entity_type: names::entity_type::PLAYER,
        text: &json,
        ..GameEvent::default()
    };
    global.plugin().plugins.game_event(Some(world), &mut ev);
    ev.text_out.map(|text| new_component(&text))
}
