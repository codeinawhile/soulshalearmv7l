//! `soulshale.fakeplayers` on the server: a player a plugin places itself joins like a player
//! whose client finished its configuration (saved data, join event, player list), without the
//! login checks, and is online and in its world when the plugin's call returns, as after
//! Paper's `placeNewPlayer`. Its connection is a [`MemoryConnection`]. A real client that logs
//! in with its UUID takes the normal duplicate path: the placed player is kicked (its
//! connection closes, it leaves and is saved) before the client joins.

use std::sync::Arc;

use soulshale_abi::{Status, status};
use soulshale_base::Vec3;
use soulshale_game::player::PacketSink;
use soulshale_plugin_host::FakePlayer;

use super::LentWorlds;
use crate::player_list::Uuid;
use crate::players::{Arrival, MemoryConnection, PACKETS_PER_TICK, SpawnAt};
use crate::world::WorldId;

/// The players plugins placed themselves and that may still be online, with their connections
/// ([`LentWorlds::place_fake_now`]).
pub(crate) type FakePlayers = Vec<(u128, std::sync::Weak<MemoryConnection>)>;

impl LentWorlds<'_> {
    /// Places `fake` in its world now; see the module.
    pub(super) fn place_fake_now(&mut self, fake: &FakePlayer<'_>) -> Result<(), Status> {
        let uuid = fake.id;
        let global = Arc::clone(&self.global);
        let at = fake.at;
        let pos = Vec3::new(at.pos.x, at.pos.y, at.pos.z);
        if !crate::world::travel::valid_destination(pos)
            || !at.yaw.is_finite()
            || !at.pitch.is_finite()
        {
            return Err(status::INVALID_ARGUMENT);
        }
        let properties = crate::plugins::profile_properties(fake.properties)
            .map_err(|_| status::INVALID_ARGUMENT)?;
        let handle = self.handle(at.world.index).ok_or(status::NOT_FOUND)?;
        let home = u16::try_from(handle.index).map_err(|_| status::NOT_FOUND)?;
        if handle.generation != at.world.generation {
            return Err(status::NOT_FOUND);
        }
        let dimension = global
            .world
            .dimensions
            .name(WorldId(home))
            .ok_or(status::NOT_FOUND)?
            .to_owned();
        if global.roster.players.contains(Uuid(uuid)) {
            return Err(status::DENIED);
        }
        // Until the player is online, plugins cannot change its saved data.
        let _joining = self.server.player_store.joining(uuid);
        let records = self.server.player_store.load_join(uuid).map_err(|e| {
            log::error!("Failed to load player data of {}: {e}", fake.name);
            status::ERROR
        })?;
        let saved = records.data;
        // `placeNewPlayer`: the saved dimension, else the level the plugin made the player in.
        let world = saved
            .as_ref()
            .and_then(|s| global.world.dimensions.world(&s.dimension))
            .unwrap_or(WorldId(home));
        let default_mode = crate::players::game_mode_by_id(global.world.level.default_game_type())
            .unwrap_or(self.server.config.properties.gamemode);
        let game_mode = crate::net::join_game_mode(
            saved.as_ref(),
            default_mode,
            &self.server.config.properties,
        );
        let (connection, inbound) = MemoryConnection::new(PACKETS_PER_TICK, true);
        let sink: Arc<dyn PacketSink> = connection.clone();
        let client = soulshale_game::player::ClientInformation {
            view_distance: if fake.view_distance == 0 {
                soulshale_game::player::ClientInformation::default().view_distance
            } else {
                fake.view_distance
            },
            ..Default::default()
        };
        let arrival = Arrival {
            uuid,
            profile: soulshale_game::player::GameProfile {
                name: fake.name.to_owned(),
                properties,
            },
            inbox: Arc::new(std::sync::Mutex::new(
                soulshale_game::player::ChatInbox::new(client.chat_visibility),
            )),
            client,
            game_mode,
            sink,
            inbound,
            memory_connection: true,
            virtual_connection: true,
            saved,
            stats: records.stats,
            advancements: records.advancements,
            address: "127.0.0.1".to_owned(),
            transferred: false,
            details: None,
            spawn_at: Some(SpawnAt {
                dimension,
                pos,
                rot: (at.yaw, at.pitch),
            }),
        };
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
        if !global
            .roster
            .players
            .add(crate::players::player_entry(&arrival, world, address))
        {
            return Err(status::DENIED);
        }
        let placed = self.visit_world_framed(world.index(), |w, _| w.place_now(&global, arrival));
        if !matches!(placed, Some(Ok(()))) {
            global.roster.players.remove(Uuid(uuid));
            return Err(status::NOT_LOADED);
        }
        self.server
            .fake_players
            .retain(|(_, c)| c.upgrade().is_some_and(|c| !c.is_closed()));
        self.server
            .fake_players
            .push((uuid, Arc::downgrade(&connection)));
        Ok(())
    }

    /// The connection of the online player `uuid` if [`LentWorlds::place_fake_now`] placed it;
    /// not a client that logged in with its UUID since.
    fn placed_fake(&self, uuid: u128) -> Option<Arc<MemoryConnection>> {
        let (online, _) = self.global.roster.players.connection(Uuid(uuid))?;
        self.server.fake_players.iter().find_map(|(id, c)| {
            c.upgrade()
                .filter(|c| *id == uuid && std::ptr::addr_eq(Arc::as_ptr(c), Arc::as_ptr(&online)))
        })
    }

    /// Takes the oldest packet the connection of a player [`LentWorlds::place_fake_now`]
    /// placed keeps ([`MemoryConnection::take_kept`]).
    pub(super) fn take_fake_packet_now(&mut self, uuid: u128) -> Result<Option<Vec<u8>>, Status> {
        let connection = self.placed_fake(uuid).ok_or(status::NOT_FOUND)?;
        Ok(connection.take_kept())
    }

    /// Lets a player [`LentWorlds::place_fake_now`] placed quit now; not a client that logged
    /// in with its UUID since.
    pub(super) fn remove_fake_now(&mut self, uuid: u128) -> Result<(), Status> {
        let global = Arc::clone(&self.global);
        if self.placed_fake(uuid).is_none() {
            return Err(status::NOT_FOUND);
        }
        let world = soulshale_plugin_host::GlobalWorlds::entity_world(self, uuid)
            .ok_or(status::NOT_FOUND)?;
        let index = usize::try_from(world).map_err(|_| status::NOT_FOUND)?;
        let removed = self.visit_world_framed(index, |w, _| w.remove_now(&global, uuid));
        self.server.fake_players.retain(|(id, _)| *id != uuid);
        if removed == Some(true) {
            Ok(())
        } else {
            Err(status::NOT_FOUND)
        }
    }
}
