//! `soulshale.fakeplayers`: players a plugin places itself, without a client (Paper's
//! `PlayerList.placeNewPlayer` with a plugin's own connection, as bot plugins use it). Such a
//! player joins and leaves like any other (saved data, join and quit events, player list,
//! player count) but has no network connection: what the server sends it is dropped, except
//! that its teleports are accepted at once, and its moves come from the plugin as serverbound
//! packets ([`crate::network`]'s `receive`), checked like a client's. A host may leave this
//! interface out.

use super::prelude::*;

decl! {
    types {}
    consts {}
    structs {
        /// A player to place ([`FakePlayers::place`]).
        pub struct FakePlayerSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// The player's UUID; no player with it may be online.
            pub id: Uuid,
            /// The player's name (1 to 16 characters).
            pub name: Str,
            /// The profile's properties (skin) as a JSON array of `name`, `value` and
            /// `signature`; empty for none.
            pub properties: Str,
            /// Where a player without saved data stands; one with saved data joins where it
            /// left, as on joining.
            pub at: Location,
            /// The client's view distance in chunks; 0 for the server's.
            pub view_distance: i32,
        }
    }
}

interface! {
    /// Players a plugin places itself.
    pub interface FakePlayers = "soulshale.fakeplayers" (1, 0), export soulshale_fakeplayers {
        /// Places a player in its world at once, without the login checks (whitelist, bans,
        /// player limit), like `placeNewPlayer`: when the call returns it is online and in the
        /// world. [`status::DENIED`] when a player with its id is online,
        /// [`status::NOT_LOADED`] when its spawn chunks cannot be loaded,
        /// [`status::WRONG_OWNER`] outside a callback that holds every world (global tasks,
        /// the player command, chat and join events).
        fn place(ctx: Ctx, spec: In<FakePlayerSpec>) [host];
        /// Lets a placed player quit at once (`PlayerList.remove`): quit event, saved data,
        /// out of the player list. [`status::NOT_FOUND`] for a player this interface did not
        /// place or one no longer online.
        fn remove(ctx: Ctx, player: Uuid) [host];
    }
}
unit!(FakePlayers);
