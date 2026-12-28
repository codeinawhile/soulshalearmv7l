//! `soulshale.chunks`: chunks of a world: how far they are loaded, loading and keeping them,
//! snapshots for other threads and whole-section batches for world editors.

pub use super::events::EditSource;
use super::prelude::*;
use super::scheduler::TaskFn;

decl! {
    types {}
    consts {
        /// How far a chunk is loaded, Vanilla's `FullChunkStatus`.
        pub mod chunk_state: u32 {
            /// Not loaded.
            UNLOADED = 0,
            /// Loaded at the border: blocks readable, nothing ticks.
            FULL = 1,
            /// Blocks tick.
            BLOCK_TICKING = 2,
            /// Blocks and entities tick.
            ENTITY_TICKING = 3,
        }
        /// Options of `read` and `write` ([`ChunkData::flags`]).
        pub mod batch_flag: u32 {
            /// Loads the chunk first when it is not loaded (generating it if needed); without it
            /// a chunk that is not loaded fails with [`status::NOT_LOADED`].
            LOAD = 1,
            /// Writes with Vanilla's updates for every changed block (neighbour and shape
            /// updates, `onPlace` and drops). Without it the blocks are set as they are, like a
            /// world editor's fast mode; block entities, points of interest, heightmaps and
            /// light follow the new blocks either way.
            UPDATE = 2,
            /// Since 1.5. Writes load each compound of [`ChunkData::block_entities_in`] as the
            /// whole data of its block entity (`BlockEntity.loadWithComponents`: what it leaves
            /// out gets its default) instead of merging it. Position and type are the block's;
            /// what the old data held is gone, not dropped. A compound without a position inside
            /// the chunk is [`status::INVALID_ARGUMENT`], nothing is written then.
            REPLACE_BLOCK_ENTITIES = 4,
        }
        /// Since 1.4. Limits of the chunks interface.
        pub mod chunk_limits: u32 {
            /// The most chunks one `capture_queued` call captures.
            MAX_CAPTURE_BATCH = 4096,
            /// Since 1.8. The most holds ([`chunk_request_flag::HOLD`]) a plugin has at once, in
            /// all worlds together.
            MAX_HOLDS = 512,
            /// Since 1.9. The most blocks one `update_blocks` call updates (16 whole sections).
            MAX_UPDATE_BLOCKS = 65536,
            /// Since 1.10. The most chunks one `on_disk` call answers for.
            MAX_ON_DISK_BATCH = 1024,
            /// Since 1.14. The most captures of `capture_share` a plugin holds at a time.
            MAX_SHARED_CAPTURES = 1024,
        }
        /// Since 1.9. What `update_blocks` runs.
        pub mod block_update_flag: u32 {
            /// Every marked block takes its shape from its six neighbours
            /// (`Block.updateFromNeighbourShapes`): fences and walls connect, water and sand
            /// start to move, a block that cannot stay breaks and drops its items.
            SHAPES = 1,
            /// Every marked block and its six neighbours get a neighbour update
            /// (`neighborChanged`): redstone, pistons and rails without support react.
            NEIGHBORS = 2,
        }
        /// Since 1.17. What keeps chunks of a world loaded ([`ChunkHold::kind`]).
        pub mod chunk_hold: u32 {
            /// Force-loaded chunks (`/forceload`, `set_force_loaded`), whoever did it.
            FORCED = 1,
            /// The tickets (`set_ticket`), holds and open requests (`request`) of one plugin.
            PLUGIN = 2,
            /// Chunks kept for a time (`keep_loaded`), whichever plugin asked.
            KEPT = 3,
            /// Players, entities and ender pearls that come, or just came, through a portal or
            /// from elsewhere.
            TRAVEL = 4,
        }
        /// Options of `request`.
        pub mod chunk_request_flag: u32 {
            /// Generates the chunk when it never was; without it a chunk that was never
            /// generated is not loaded.
            GENERATE = 1,
            /// Since 1.8. Holds the chunk loaded after `run` until [`Chunks::release`] ends the
            /// hold, without letting it tick: the hold alone gives it [`chunk_state::FULL`], and
            /// the eight chunks around it come only as far as its light needs them. Each request
            /// is a hold of its own. It also ends when the request ends without the chunk, when
            /// the world unloads and when the plugin is disabled or reloaded.
            HOLD = 2,
        }
    }
    structs {
        /// One 16×16×16 section of a [`ChunkData`]: block states as a palette with 4096
        /// indices, and the biomes.
        pub struct ChunkSection {
            /// Size of this record in bytes.
            pub size: u32,
            /// Section Y (block Y >> 4), inside the world's height.
            pub y: i32,
            /// Numeric block states. Reads: room for 4096 entries, `palette_len` set to the
            /// entries written. Writes: an entry of [`block_state::NONE`] keeps the block that
            /// is there.
            pub palette: ItemsMut<BlockState>,
            /// Entries of `palette` written by a read.
            pub palette_len: u32,
            /// 4096 indices into `palette`, at `(y * 16 + z) * 16 + x` in section coordinates.
            /// Empty in a write that changes only biomes; reads always need it.
            pub indices: ItemsMut<u16>,
            /// 64 numeric biome ids (the order of `data.registry_entries` for
            /// `minecraft:worldgen/biome`) at `(y * 4 + z) * 4 + x` in quart coordinates; empty
            /// to skip them. In writes an entry of `u32::MAX` keeps the biome that is there. A
            /// read gives a cell the biome of its first block, a write sets all 64 blocks of it.
            /// Since 1.5 also 4096 entries, the biome of each block at `(y * 16 + z) * 16 + x`
            /// like `indices`; the length tells which.
            pub biomes: ItemsMut<u32>,
        }
        /// A batch of whole sections of one chunk for `read` and `write`.
        pub struct ChunkData {
            /// Size of this record in bytes.
            pub size: u32,
            /// Chunk X.
            pub x: i32,
            /// Chunk Z.
            pub z: i32,
            /// Flags from [`batch_flag`].
            pub flags: u32,
            /// The sections.
            pub sections: ItemsMut<ChunkSection>,
            /// Reads: receives the chunk's block entities as `/data get block` shows them (with
            /// `x`, `y`, `z` and `id`) as binary NBT: an uncompressed compound with an empty name
            /// holding the list `block_entities`; null to skip them.
            pub block_entities_out: *const ByteSink,
            /// Writes: block entity data in the same binary form, compounds with absolute `x`,
            /// `y`, `z`, merged after the blocks are written as `/data merge block`; empty for
            /// none.
            pub block_entities_in: Bytes,
            /// Writes: set to the number of blocks that changed.
            pub changed: u32,
        }
        /// What runs when a chunk `request` ended.
        pub struct ChunkRequestSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// Runs once on the owner of the chunk when the request ended, while the chunk is
            /// held loaded: `state` tells whether it is loaded (not when it was never generated
            /// and the request did not generate it, or it could not be read).
            pub run: TaskFn,
            /// Frees `user` after `run`, or when the request is dropped with its plugin.
            pub drop: Option<DropFn>,
            /// Passed to `run` and `drop`.
            pub user: *mut c_void,
        }
        /// Since 1.3. A structure that reaches into a chunk (`structures`).
        pub struct StructureRef {
            /// Size of this record in bytes.
            pub size: u32,
            /// The structure (`minecraft:worldgen/structure`).
            pub structure: Key,
            /// The lowest corner of the box around its pieces.
            pub min: BlockPos,
            /// The highest corner of the box around its pieces (inclusive).
            pub max: BlockPos,
        }
        /// Since 1.17. What keeps chunks of a world loaded (`holds`).
        pub struct ChunkHold {
            /// Size of this record in bytes.
            pub size: u32,
            /// The kind, from [`chunk_hold`].
            pub kind: u32,
            /// The id of the plugin for [`chunk_hold::PLUGIN`], else empty.
            pub plugin: Str,
            /// How many chunks it asks for, each counted once. The chunks around them that load
            /// with them are not counted.
            pub chunks: u64,
        }
        /// Since 1.9. The blocks of one section that `update_blocks` updates.
        pub struct SectionMask {
            /// Size of this record in bytes.
            pub size: u32,
            /// Section Y (block Y >> 4), inside the world's height.
            pub y: i32,
            /// 64 words, a bit per block: bit `i & 63` of word `i >> 6` for the block at
            /// `i = (y * 16 + z) * 16 + x` in section coordinates.
            pub blocks: Items<u64>,
        }
    }
}

interface! {
    /// Chunks of a world.
    pub interface Chunks = "soulshale.chunks" (1, 17), export soulshale_chunks {
        /// How far a chunk is loaded ([`chunk_state`]).
        fn state(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> u32 [read(world)];
        /// Loads a chunk now, generating it when it never was: the owner waits. It stays loaded
        /// only as long as the world keeps it (a ticket keeps it longer).
        fn load(ctx: Ctx, world: WorldHandle, x: i32, z: i32) [write(world)];
        /// Force-loads (non-zero) a chunk or ends it, as `/forceload` (saved with the world).
        fn set_force_loaded(ctx: Ctx, world: WorldHandle, x: i32, z: i32, loaded: Bool) [write(world)];
        /// Adds (non-zero) or removes the plugin's ticket on a chunk: it stays loaded and
        /// ticking while a plugin holds one (not saved; dropped when the plugin is disabled).
        fn set_ticket(ctx: Ctx, world: WorldHandle, x: i32, z: i32, held: Bool) [write(world)];
        /// Captures a chunk for `capture_nbt`: a full chunk in memory as it is now, with its
        /// current block entities (the blocks are a shared copy, only the block entities are
        /// copied on the owner), any other as it was last saved. Writes the capture's handle.
        /// [`status::INVALID_ARGUMENT`] outside the world's coordinate limits.
        fn capture(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> u64 [read(world)];
        /// Completes a capture: the chunk as Vanilla's chunk NBT, as a region file holds it (a
        /// named root with an empty name, uncompressed); [`status::NOT_FOUND`] for a chunk
        /// that was never saved, an unknown handle or another plugin's. Frees the handle, also on failure. From
        /// any thread but a world's owner: it may wait for storage.
        fn capture_nbt(plugin: PluginId, capture: u64) -> Bytes [global];
        /// Reads whole sections of a chunk ([`ChunkData`]: blocks as palette and indices,
        /// biomes, block entities). [`status::NOT_LOADED`] for a chunk that is not loaded (see
        /// [`batch_flag::LOAD`]), [`status::INVALID_ARGUMENT`] for a section outside the
        /// world's height. A read-only context (an event fired while the world ticks, such as a
        /// chunk's load event) reads a chunk that is loaded too; one that `LOAD` would
        /// have to load first is [`status::WRONG_OWNER`] there.
        fn read(ctx: Ctx, world: WorldHandle, data: InOut<ChunkData>) [write(world)];
        /// Writes whole sections of a chunk ([`ChunkData`]): blocks, biomes and block entity
        /// data. Light and heightmaps are recomputed; players get each changed section once
        /// (`refresh` after a write that replaces most of a chunk sends them less).
        /// [`status::NOT_LOADED`] for a chunk that is not loaded (see [`batch_flag::LOAD`]).
        /// [`status::INVALID_ARGUMENT`] for an unknown block state or biome id, a palette index
        /// out of range or a section outside the world's height; nothing is written then. An
        /// event that lends its world for writing (a chunk's load event) writes chunks that are
        /// loaded; one that only reads, and a chunk `LOAD` would have to load first, is
        /// [`status::WRONG_OWNER`].
        fn write(ctx: Ctx, world: WorldHandle, data: InOut<ChunkData>) [write(world)];
        /// `read` from a thread that runs no plugin callback (the plugin's own threads): it is
        /// queued to the world's owner, runs between the world's ticks and the call waits. The
        /// owner takes new queued calls for at most 20 ms, then the world's next tick runs
        /// first. [`status::WRONG_OWNER`] from a callback (waiting there could deadlock); a
        /// task on [`owner::BACKGROUND`] is one too.
        fn read_queued(plugin: PluginId, world: WorldHandle, data: InOut<ChunkData>) [host];
        /// `write` from a thread that runs no plugin callback, as `read_queued`.
        fn write_queued(plugin: PluginId, world: WorldHandle, data: InOut<ChunkData>) [host];
        /// Loads a chunk without waiting, from any thread (1.1): the world loads it, or
        /// generates it with [`chunk_request_flag::GENERATE`], in its parallel chunk pipeline
        /// like the chunks of its players, and `spec.run` runs on the chunk's owner once the
        /// request ended. When the world unloads first, the request ends without the chunk and
        /// `spec.run` runs on the global owner. Writes the request's id. [`status::INVALID_ARGUMENT`] outside the
        /// world's coordinate limits, [`status::LIMIT`] for a hold beyond
        /// [`chunk_limits::MAX_HOLDS`]; when refused, `spec.drop` does not run. A chunk that is
        /// requested again before the world let it go was never unloaded: its entities are still
        /// there, and neither `CHUNK_LOAD` nor `ENTITIES_LOAD` comes again.
        fn request(plugin: PluginId, world: WorldHandle, x: i32, z: i32, flags: u32, spec: In<ChunkRequestSpec>) -> u64 [host];
        /// Since 1.2. Unloads a chunk soon (`World.unloadChunk`): one that no ticket keeps
        /// loaded (no player sees it, not force-loaded, no plugin ticket) unloads within the
        /// next two ticks instead of after the world's unload delay, its entities and block
        /// entities written back first; without `save` its block changes since the last save
        /// are not saved. Answers 0 when a ticket keeps it loaded, non-zero otherwise (also for
        /// a chunk that is not loaded).
        fn unload(ctx: Ctx, world: WorldHandle, x: i32, z: i32, save: Bool) -> Bool [write(world)];
        /// Since 1.2. Whether a chunk is force-loaded (`/forceload`, `set_force_loaded`).
        fn is_force_loaded(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Bool [read(world)];
        /// Since 1.2. The force-loaded chunks, each packed as Vanilla's `ChunkPos.toLong`: x in
        /// the low 32 bits, z in the high ones.
        fn force_loaded(ctx: Ctx, world: WorldHandle) -> Each<i64> [read(world)];
        /// Since 1.2. Sends a chunk again to the players that see it (`World.refreshChunk`),
        /// with their next chunk batch, instead of its large changes of this tick. Answers
        /// whether the chunk is loaded.
        fn refresh(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Bool [write(world)];
        /// Since 1.3. The structures whose starts reach into a chunk (Bukkit's
        /// `Chunk.getStructures`: the chunk's structure references), each with the box of its
        /// pieces; only starts in loaded chunks. [`status::NOT_LOADED`] for a chunk that is not
        /// loaded.
        fn structures(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Each<StructureRef> [read(world)];
        /// Since 1.3. Sets the ticks players spent in a loaded chunk (`InhabitedTime`, which
        /// makes local difficulty grow); saved with the chunk. [`status::NOT_LOADED`] for a
        /// chunk that is not loaded, [`status::INVALID_ARGUMENT`] for a negative time.
        fn set_inhabited_time(ctx: Ctx, world: WorldHandle, x: i32, z: i32, ticks: i64) [write(world)];
        /// Since 1.3. The light of a loaded chunk: for each section from the bottom up 2048
        /// bytes of sky light, then for each section 2048 bytes of block light, as Vanilla's
        /// `DataLayer` packs them (index `y << 8 | z << 4 | x`, the low nibble first). Sky
        /// light reads as the client reads it (full light above the highest data, none in a
        /// world without sky). [`status::NOT_LOADED`] for a chunk that is not loaded.
        fn light(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Bytes [read(world)];
        /// Since 1.3. The loaded (full) chunks, packed as [`Chunks::force_loaded`] packs them.
        fn loaded(ctx: Ctx, world: WorldHandle) -> Each<i64> [read(world)];
        /// Since 1.4. `capture` of many chunks from a thread that runs no plugin callback (a
        /// map renderer's threads): one task on the world's owner captures every chunk of
        /// `chunks` (packed as [`Chunks::force_loaded`] packs them) between its ticks, the
        /// call waits and writes one capture handle per chunk to `out`, which has the same
        /// length. Complete each with `capture_nbt` (on any thread, in parallel) or free it
        /// with `release_capture`. At most [`chunk_limits::MAX_CAPTURE_BATCH`] chunks
        /// ([`status::LIMIT`]); [`status::INVALID_ARGUMENT`] for a chunk outside the world's
        /// coordinate limits or `out` of another length; [`status::WRONG_OWNER`] from a
        /// callback, as `read_queued`. Nothing is captured when it fails.
        fn capture_queued(plugin: PluginId, world: WorldHandle, chunks: Items<i64>, out: ItemsMut<u64>) [host];
        /// Since 1.4. Frees a capture without completing it; nothing for an unknown handle,
        /// [`status::NOT_FOUND`] for another plugin's.
        fn release_capture(plugin: PluginId, capture: u64) [host];
        /// Since 1.6. The chunk part of Vanilla's `level_chunk_with_light` packet of a loaded
        /// chunk (`ClientboundLevelChunkPacketData`): heightmaps, section data and block
        /// entities with their update tags, for a plugin that builds chunk packets itself. The
        /// bytes have the format of the server's newest Minecraft version and may change with
        /// each one: nothing to store. The position and the light are not part of them (see
        /// `light`). They show every block, also those Anti-Xray hides from players.
        /// [`status::NOT_LOADED`] for a chunk that is not loaded.
        fn packet_data(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Bytes [read(world)];
        /// Since 1.7. Reads whole sections of a capture as `read` reads a loaded chunk
        /// (blocks, biomes and, with `block_entities_out`, the block entities as of the
        /// capture) and keeps the capture: it can be read several times, also by several
        /// threads at once. `data.x` and `data.z` are set to the captured chunk's position;
        /// `data.flags` must be 0, no other flag has a meaning here.
        ///
        /// A capture of a chunk that was in memory reads on any thread, also in a callback.
        /// Any other is read from storage at its first `capture_read` and kept until the
        /// capture is freed; that first read may wait and is [`status::WRONG_OWNER`] in a
        /// callback, background tasks excepted.
        ///
        /// [`status::NOT_FOUND`] for an unknown handle, one of another plugin and a chunk that
        /// was never generated to the end; [`status::INVALID_ARGUMENT`] for a flag or a section
        /// outside the world's height. Free the capture with `release_capture` or
        /// `capture_nbt`; those a plugin still holds are freed when it is disabled.
        fn capture_read(plugin: PluginId, capture: u64, data: InOut<ChunkData>) [global];
        /// Since 1.8. Ends the hold of a `request` with [`chunk_request_flag::HOLD`], from any
        /// thread; `request` is the id that call wrote. The world lets go of the chunk between
        /// its ticks: when nothing else keeps it loaded, it unloads after the world's unload
        /// delay, with non-zero `unload` within the next ticks as by `unload` with `save`.
        /// Before the request ended, it goes on and `run` runs, only the hold is gone. Nothing
        /// for an id that holds nothing (any more).
        fn release(plugin: PluginId, request: u64, unload: Bool) [host];
        /// Since 1.9. Runs Vanilla's updates for blocks that are already there, for example after
        /// a `write` without [`batch_flag::UPDATE`]: `flags` from [`block_update_flag`], the
        /// marked blocks of one chunk in `sections`. First [`block_update_flag::SHAPES`] for all
        /// of them, then [`block_update_flag::NEIGHBORS`]; the sections in the given order, the
        /// blocks of each by y, z and x. For several chunks call it with `SHAPES` for all of them
        /// first, then with `NEIGHBORS`. Every block is read when its turn comes, so what an
        /// earlier update or an event handler changed counts.
        ///
        /// Answers how many marked blocks changed their own shape or broke when their turn came in
        /// the `SHAPES` pass. What their updates changed in turn is not counted, also not where that
        /// is a marked block: one that an earlier marked block already changed has nothing left to
        /// do. A full section of unconnected fences answers 16, not 4096. What `NEIGHBORS` changed
        /// is not counted either.
        ///
        /// It is not a placement: `onPlace` does not run, so rails do not reconnect. A marked
        /// observer pulses in the `SHAPES` pass, whether the block it watches changed or not.
        ///
        /// The updates fire the events they always do, no event lists them all. A fence that
        /// connects fires only `BLOCK_PHYSICS`, after the change and without a player: ask
        /// `services.may_area` before, for the marked blocks and one block around them.
        ///
        /// [`status::NOT_LOADED`] when the chunk, or one beside it that a marked block touches, is
        /// not loaded. Updates can run on further than that and load chunks as they do in
        /// Vanilla: hold the 3x3 chunks around it. [`status::LIMIT`] for more than
        /// [`chunk_limits::MAX_UPDATE_BLOCKS`] marked blocks. [`status::INVALID_ARGUMENT`] for an
        /// unknown flag, a mask without 64 words, a section named twice or outside the world's
        /// height. Nothing runs when it fails. Events answer as for `write`.
        fn update_blocks(ctx: Ctx, world: WorldHandle, x: i32, z: i32, sections: Items<SectionMask>, flags: u32) -> u64 [write(world)];
        /// Since 1.10. Whether each of `chunks` (packed as [`Chunks::force_loaded`] packs them)
        /// is on disk with everything that changed in it up to this call, its blocks, block
        /// entities and entities, so it survives a kill of the server; loaded or not, also when
        /// only entities changed. Writes non-zero or 0 for each to `out`, which has the same
        /// length. For a plugin that keeps data of its own until the world has a change: ask
        /// every few seconds until it is non-zero.
        ///
        /// 0 while something of the chunk is unsaved or waits for its write, also while a full
        /// disk refuses it and for a chunk that cannot be saved or is left out of the saves
        /// ([`Chunks::set_persistent`]). Each call answers for the
        /// chunk as it is then: what changes afterwards takes no answer back, but the next call
        /// is 0 again until that is saved too. The call saves nothing (the autosave, a commit,
        /// `/save-all` and unloading do; after `/save-off` the answer can stay 0) and never
        /// waits for the disk. A chunk nobody changed, or that was never generated, has
        /// nothing to save: non-zero.
        ///
        /// Of an entity counts that it is there, in this chunk, its stacks, its riders, and all
        /// that plugins, players' interactions and `/data` set. What the game changes on its own
        /// or by other commands and holds no item (where it stands within the chunk, its motion,
        /// health, age and timers) may be on disk as of a moment before; so may the timers of a
        /// block entity. Not in the answer: players and a vehicle with exactly one player aboard,
        /// which are in the player's data (`players.data_on_disk`), and light, which is computed
        /// again.
        ///
        /// Ask in a task. Inside an event all answers can be 0: while a step has the world's
        /// entities or a write of a plugin waits for its end, nobody can tell.
        ///
        /// On disk means written to the world's files. That survives a crash or a kill of the
        /// server; a power loss or a crash of the operating system only with
        /// `sync-chunk-writes`. 0 in a world that is never saved, and with a chunk store of an
        /// embedder that does not tell.
        ///
        /// At most [`chunk_limits::MAX_ON_DISK_BATCH`] chunks ([`status::LIMIT`]);
        /// [`status::INVALID_ARGUMENT`] for a chunk outside the world's coordinate limits or
        /// `out` of another length.
        fn on_disk(ctx: Ctx, world: WorldHandle, chunks: Items<i64>, out: ItemsMut<Bool>) [read(world)];
        /// Since 1.11. Whether a loaded chunk is saved: with 0 nothing writes it any more, neither
        /// autosave, `/save-all`, its unload, a world's unload nor the server's stop, for terrain
        /// that its generator makes again at any time. The mark ends when the chunk unloads, not
        /// when the plugin is disabled; the last call wins. **Everything in the chunk is lost when
        /// it unloads or the server stops**: blocks, containers and the items in them, also those
        /// players carried in, items on the ground, pets, vehicles, and what other plugins
        /// changed. It is generated again when it loads, with new loot. Non-zero saves the chunk
        /// again, with everything in it. [`Chunks::on_disk`] is 0 for the chunk meanwhile.
        ///
        /// Answers 1 when the chunk is as asked. Answers 0, and changes nothing, for a chunk that
        /// was saved before, finished or with entities, or may be while an earlier save of it is
        /// written: its old record would bring back what players took from it since. So mark a
        /// chunk in the `CHUNK_LOAD` that generated it; that works in each, also in one that cannot
        /// write blocks. What changed before the call is lost too. Chunks at the edge of the generated
        /// area that are not finished are saved as always; finished later, they can be marked.
        /// [`status::NOT_LOADED`] for a chunk that is not loaded.
        fn set_persistent(ctx: Ctx, world: WorldHandle, x: i32, z: i32, persistent: Bool) -> Bool [write(world)];
        /// Since 1.12. Whether the entities of a chunk are in the world
        /// (`ServerLevel.areEntitiesLoaded`), also when it has none. They can come up to a few
        /// ticks after its blocks, for example in `run` of a `request`: whoever reads or counts
        /// entities before that finds none. 0 also for a chunk that is not loaded.
        /// The event `ENTITIES_LOAD` tells when they come. [`status::INVALID_ARGUMENT`] outside
        /// the world's coordinate limits.
        fn entities_loaded(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Bool [read(world)];
        /// Since 1.13. Keeps a chunk loaded for `ticks` ticks of the world from now on (Paper's
        /// `World.loadChunk` does so for 600), its blocks ticking but not its entities. It counts
        /// for all plugins together: another call sets the time anew, 0 ends it, and so does
        /// `unload`, after which the chunk unloads when nothing else keeps it. It is not saved. To
        /// have the chunk at once, `load` it first.
        fn keep_loaded(ctx: Ctx, world: WorldHandle, x: i32, z: i32, ticks: u32) [write(world)];
        /// Since 1.14. `write` that names its edit for the plugins that hear of it
        /// ([`BLOCKS_EDITED`](crate::events::event::BLOCKS_EDITED), which `write` fires too).
        /// [`status::INVALID_ARGUMENT`] for an unknown [`EditSource::cause`] or a label that is
        /// too long or has control characters; nothing is written then.
        /// [`status::WRONG_OWNER`] in a read-only context, as `write`.
        fn write_as(ctx: Ctx, world: WorldHandle, data: InOut<ChunkData>, source: In<EditSource>) [write(world)];
        /// Since 1.14. `write_queued` that names its edit, as `write_as`.
        fn write_as_queued(plugin: PluginId, world: WorldHandle, data: InOut<ChunkData>, source: In<EditSource>) [host];
        /// Since 1.14. Another handle of a capture, the calling plugin's own: of one an event
        /// lends its handler ([`EditedChunk::before`](crate::events::EditedChunk::before)), to
        /// keep it, or of one the plugin holds. Both show the same chunk, nothing is copied.
        /// Free it like any capture, with `release_capture`; `capture_nbt` answers
        /// [`status::UNSUPPORTED`] for one that an event lent, which is no whole chunk.
        /// [`status::LIMIT`] while the plugin holds
        /// [`chunk_limits::MAX_SHARED_CAPTURES`] of them, [`status::NOT_FOUND`] for an unknown
        /// handle, one of another plugin and a lent one after its handler.
        fn capture_share(plugin: PluginId, capture: u64) -> u64 [host];
        /// Since 1.15. A mark of this moment for [`Chunks::on_disk_since`]: everything that
        /// changed in the world up to this call counts, also what a plugin wrote before it in
        /// the same task. The mark is for this world alone and ends when it unloads, so also
        /// with the server; it needs no release. Marks can be equal. The first one of a world
        /// makes its saves note their chunks, until then they do not.
        fn save_mark(ctx: Ctx, world: WorldHandle) -> u64 [read(world)];
        /// Since 1.15. Whether each of `chunks` is on disk as it was at `mark`
        /// ([`Chunks::save_mark`]) or later, so that a server killed now starts with it. For
        /// chunks that change all the time (a redstone clock, a hopper), for which
        /// [`Chunks::on_disk`] is hardly ever non-zero: here changes after the mark do not matter.
        /// Take a mark after the change that must not get lost, then ask every few seconds until
        /// all are non-zero.
        ///
        /// Non-zero also when [`Chunks::on_disk`] is, so for a chunk without any change. What
        /// counts as in the chunk, what "on disk" means, the packing, the limits and the errors are
        /// those of [`Chunks::on_disk`]. 0 until a save that began after the mark is on disk: a
        /// save under way at the mark may have taken the chunk before it. 0 for a chunk that is
        /// left out of the saves ([`Chunks::set_persistent`]), and for one that cannot be saved
        /// until a later save has it; the others do not wait for it. What was non-zero for a mark
        /// stays true, but the answer can be 0 again for a moment while the chunk unloads or a
        /// chunk that shares its region file is written.
        ///
        /// [`status::INVALID_ARGUMENT`] also for a mark that is not of this world, or of before it
        /// loaded: the marks of an earlier run tell nothing.
        fn on_disk_since(ctx: Ctx, world: WorldHandle, mark: u64, chunks: Items<i64>, out: ItemsMut<Bool>) [read(world)];
        /// Since 1.16. Leaves a loaded chunk out of the saves like [`Chunks::set_persistent`] with
        /// 0, but only until something in it changes. For terrain that its generator makes again
        /// at any time: only chunks that differ from it take space on the disk, and nothing that
        /// happens in one is lost. With the first change the chunk is saved as always, whole, in
        /// the same save as the change.
        ///
        /// A change is everything but light, which comes also from the chunks around it, and the
        /// marks of the generator for blocks that settle after it (the blocks that change then do
        /// count): a block or biome, a container, an entity that is in the chunk when it is saved
        /// or unloads, POI, a scheduled tick, what a plugin writes. Not the time players spent in
        /// it. Call it in the `CHUNK_LOAD` that generated the chunk, before anything is written
        /// there; it works in each, also in one that cannot write blocks.
        ///
        /// Answers 1 when the chunk is as asked. Answers 0, and changes nothing, where
        /// [`Chunks::set_persistent`] does, for a chunk in which anything changed since it was
        /// generated, also in the same tick, for one that started with animals (a new one would
        /// have others), and for one that was generated before this tick. Such a chunk is saved as
        /// always, so no change is lost. It ends with the first
        /// change, with [`Chunks::set_persistent`] and when the chunk unloads. [`Chunks::on_disk`]
        /// is non-zero while nothing changed: a server that starts again has the same chunk.
        ///
        /// Only for a generator whose terrain does not reach into neighbouring chunks. Of a tree
        /// that stands in two chunks, a saved one keeps its half as it is, and the other half
        /// comes from the generator as it is then: after a new version of it the tree is cut at
        /// the border. [`status::NOT_LOADED`] for a chunk that is not loaded.
        fn save_from_first_change(ctx: Ctx, world: WorldHandle, x: i32, z: i32) -> Bool [write(world)];
        /// Since 1.17. What keeps chunks of the world loaded besides its players: at most one entry
        /// each for [`chunk_hold::FORCED`], [`chunk_hold::KEPT`] and [`chunk_hold::TRAVEL`], and one
        /// for each plugin ([`chunk_hold::PLUGIN`]), in the order of their ids. What holds nothing
        /// has no entry. A chunk that several of them hold counts for each. Loads nothing.
        ///
        /// Only [`chunk_hold::PLUGIN`] has a name: the server does not know who forced a chunk or
        /// called `keep_loaded`. Not in the answer: the chunks around players and around the spawn
        /// of players who are joining, and what the game itself loads for a moment. Chunks also
        /// stay for the world's unload delay after the last hold is gone.
        ///
        /// Ask in a task. [`status::WRONG_OWNER`] in an event or a command that lends only the
        /// world's level.
        fn holds(ctx: Ctx, world: WorldHandle) -> Each<ChunkHold> [read(world)];
    }
}

unit!(Chunks);
