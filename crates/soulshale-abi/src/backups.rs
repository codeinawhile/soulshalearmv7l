//! `soulshale.backups`: reading chunks out of the server's backups while it runs, e.g. to bring an
//! area back.

use super::prelude::*;

decl! {
    types {}
    consts {
        /// How a backup is stored ([`BackupInfo::format`]). Both are read alike.
        pub mod backup_format: u32 {
            /// Files that did not change are stored once for all backups.
            INCREMENTAL = 0,
            /// A zip archive with every file.
            ZIP = 1,
        }
        /// Limits of open backups ([`Backups::open`]).
        pub mod backup_limits: u32 {
            /// Backups a plugin has open at once, the same one twice counted twice.
            OPEN = 4,
            /// Seconds without a call after which the server closes a backup itself.
            IDLE_SECONDS = 600,
        }
    }
    structs {
        /// A backup of the server ([`Backups::list`]).
        pub struct BackupInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// One of [`backup_format`]; later versions may add others.
            pub format: u32,
            /// When it was made, in seconds since 1970.
            pub created: u64,
            /// Bytes of the worlds in it; of the archive for [`backup_format::ZIP`].
            pub bytes: u64,
            /// Bytes it added to the backup folder.
            pub added_bytes: u64,
            /// What [`Backups::open`] takes. Unique among the backups there are; its form is no
            /// promise.
            pub id: Str,
            /// The name it was given; empty for one without a name, which the server deletes when
            /// there are enough newer ones (`backup.keep`).
            pub label: Str,
        }
    }
}

interface! {
    /// The server's backups, only to read. A plugin gets chunks, never the files of a backup, and
    /// changes nothing.
    ///
    /// Every function but [`Backups::close`] reads the disk and works only where a plugin may
    /// wait: in a background task or on a thread of its own. Inside any other call into a plugin
    /// it answers [`status::WRONG_OWNER`]. None of them holds up a world.
    pub interface Backups = "soulshale.backups" (1, 1), export soulshale_backups {
        /// The backups of the server's worlds, newest first, as `/soulshale backup list` shows
        /// them. [`status::DENIED`] where the server's owner blocked that command, as for
        /// [`Backups::open`].
        fn list(plugin: PluginId) -> Each<BackupInfo> [global];
        /// Opens the backup `id` ([`BackupInfo::id`]) and writes its handle. The server does not
        /// delete an open backup. It is open until [`Backups::close`], the end of the plugin, or
        /// [`backup_limits::IDLE_SECONDS`] without a call on it. [`status::NOT_FOUND`] for an
        /// unknown one, [`status::LIMIT`] with [`backup_limits::OPEN`] open, [`status::ERROR`] for a
        /// damaged one.
        fn open(plugin: PluginId, id: Str) -> u64 [global];
        /// Closes a backup, from any thread. A call on it that still runs is not cut off.
        /// [`status::NOT_FOUND`] when it is not open (any more).
        fn close(plugin: PluginId, backup: u64) [global];
        /// The chunk at `x`, `z` of the world `dimension` (its key, e.g. `minecraft:overworld`) as
        /// it is in the backup: Vanilla's chunk NBT, as a region file holds it (a named root with
        /// an empty name, uncompressed), brought to the server's version. Empty for a chunk that
        /// is not in the backup, because it was not generated then.
        ///
        /// Each failure has its own status, and none is taken for a chunk that is not there:
        /// - [`status::NOT_FOUND`]: the backup is not open (any more). Open it again.
        /// - [`status::NOT_LOADED`]: the world is not loaded.
        /// - [`status::INVALID_ARGUMENT`]: the backup does not hold the world
        ///   ([`Backups::has_world`]).
        /// - [`status::UNSUPPORTED`]: the chunk is from before 1.20, and the server's owner turned
        ///   `storage.upgrade-old-worlds` off.
        /// - [`status::LIMIT`]: too little free disk space to unpack the region.
        /// - [`status::ERROR`]: anything else, e.g. a damaged chunk or a file the backup lacks.
        ///
        /// The first chunk of a region (32 by 32 chunks) takes longest, so read chunk after chunk
        /// of one region. Calls on the same handle wait for each other.
        fn chunk_nbt(plugin: PluginId, backup: u64, dimension: Str, x: i32, z: i32) -> Bytes [global];
        /// The entities of a chunk, like [`Backups::chunk_nbt`]: NBT with `DataVersion`, `Position`
        /// and the list `Entities`. Empty where none were saved. They have the UUIDs they had, so
        /// one that is still in the world has to go before its copy comes, or it is there twice.
        /// Old entities are always upgraded, so never [`status::UNSUPPORTED`].
        fn entities_nbt(plugin: PluginId, backup: u64, dimension: Str, x: i32, z: i32) -> Bytes [global];
        /// Since 1.1. Whether the backup holds the world `dimension`, so that
        /// [`Backups::chunk_nbt`] can read it. Unpacks nothing. [`status::NOT_LOADED`] when the
        /// world is not loaded, [`status::NOT_FOUND`] when the backup is not open (any more).
        fn has_world(plugin: PluginId, backup: u64, dimension: Str) -> Bool [global];
    }
}

unit!(Backups);
