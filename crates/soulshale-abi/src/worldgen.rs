//! `soulshale.worldgen`: a plugin's callbacks while chunks generate: the block and entity
//! transformers of a structure's part in a chunk (Bukkit's `AsyncStructureGenerateEvent`); and
//! areas, chunks the generator of a world makes apart from it.
//!
//! The callbacks run on the world generation threads, on many at once, with no world: they must not
//! call world, chunk, block or entity functions (those are refused there). Records and texts
//! are valid only during a call.

use super::chunks::ChunkData;
use super::prelude::*;
use super::worlds::FeatureBlock;

decl! {
    types {
        /// A block transformer: the block `current` (the structure's, or what an earlier
        /// transformer made of it) is about to be placed at `pos`, where `world` is now; writes
        /// the block to place to `out` (pre-filled with `current`).
        pub type TransformBlockFn = unsafe extern "C" fn(
            user: *mut c_void,
            pos: BlockPos,
            current: BlockState,
            world: BlockState,
            out: *mut BlockState,
        ) -> Status;
        /// An entity transformer: the structure is about to add an entity, `data` its SNBT
        /// with `id` and `Pos`; writes to `keep` (pre-filled with true) whether it is added,
        /// and may replace its SNBT through `data_out` (an unreadable one keeps the old).
        pub type TransformEntityFn = unsafe extern "C" fn(
            user: *mut c_void,
            data: Str,
            data_out: *const TextOut,
            keep: *mut Bool,
        ) -> Status;
    }
    consts {
        /// Since 1.1. Bits of [`AreaSpec::flags`].
        pub mod area_flag: u32 {
            /// Generates with [`AreaSpec::seed`] instead of the world's seed.
            SEED = 1,
            /// Without structures.
            NO_STRUCTURES = 2,
            /// Since 1.2, for `area_copy` only: with the block entities the chunks have now, else
            /// their data is not in the area. Copying them costs the world's owner time for each.
            BLOCK_ENTITIES = 4,
        }
        /// Since 1.2. Bits of [`AreaFeature::flags`].
        pub mod area_feature_flag: u32 {
            /// The key is a placed feature's (`minecraft:worldgen/placed_feature`): its placement
            /// rules (count, height, spread) run from the origin, a chunk's lowest X and Z. Without
            /// it, it is a configured feature's (`minecraft:worldgen/feature`), placed at the
            /// origin itself.
            PLACED = 1,
            /// The biome rule of a placed feature accepts every biome.
            ANY_BIOME = 2,
            /// The area stays as it was; only the result is given.
            DISCARD = 4,
        }
        /// Since 1.1. Answers of the `area_` functions beside those of [`crate::status`].
        pub mod area_status: Status {
            /// The limits of areas ([`area_limits`]) or another call on the area are in the way
            /// now: the same call can succeed later, when areas were released or the other call
            /// ended. The same value as [`crate::interop::interop_status::BUSY`].
            BUSY = 13,
            /// The server has the function, but this world cannot do it, now or later.
            WORLD_UNSUPPORTED = 16,
            /// The data packs have nothing with the key the call names.
            UNKNOWN_KEY = 17,
            /// Since 1.3. The structure cannot start in this chunk (`structure_start`), as when
            /// `/place structure` fails there; in another one it may.
            CANNOT_START = 18,
        }
        /// Since 1.3. Bits of [`StructurePlan::flags`].
        pub mod structure_plan_flag: u32 {
            /// At least one piece looks for the ground only while it is placed (desert and jungle
            /// temples, swamp huts, igloos, shipwrecks, ocean ruins, buried treasure): the heights
            /// of the box are the layout's, the structure can end up at others.
            SETTLES = 1,
        }
        /// Since 1.1. The limits of areas. An area that is beyond one by itself is never possible
        /// ([`crate::status::LIMIT`]); one that is beyond it with the areas there are is possible
        /// once some are released ([`area_status::BUSY`]).
        ///
        /// The memory of all areas together is limited too, by an eighth of the server's memory
        /// limit, but at least 64 and at most 256 MiB ([`area_status::BUSY`]). An area counts from
        /// `area_open` with what it needs while it generates, about 9 MiB for one chunk, 24 MiB for
        /// 16 × 16 and 57 MiB for 32 × 32; finished or copied with 36 KiB per chunk.
        ///
        /// How many of the server's `area_generate` calls work at the same time is limited as well:
        /// at most half as many as it has chunk workers, at least one.
        pub mod area_limits: u32 {
            /// The most chunks an area has on each side.
            MAX_SIDE = 32,
            /// The most areas a plugin holds at once.
            MAX_OPEN = 64,
            /// The most chunks all areas of a plugin have together.
            MAX_CHUNKS = 2048,
            /// The most chunks all areas of the server have together.
            MAX_SERVER_CHUNKS = 4096,
            /// The most other seeds ([`area_flag::SEED`]) all areas of the server have together;
            /// areas of one world with the same seed share it. The areas of a world whose built-in
            /// parts ask a plugin's generator (for biomes at single cells, density functions or
            /// factors of features) count as one too: they have tables of their own.
            MAX_SERVER_SEEDS = 2,
            /// The longest one `area_generate` call works, in milliseconds.
            MAX_MILLIS = 1000,
            /// Since 1.2. The most chunks one `area_copy` takes.
            MAX_COPY = 400,
            /// Since 1.2. The most block entities the chunks of one `area_copy` with
            /// [`area_flag::BLOCK_ENTITIES`] have: it copies them on the world's owner, in its tick.
            MAX_COPY_BLOCK_ENTITIES = 4096,
            /// Since 1.3. The most structure starts a plugin holds at once.
            MAX_STARTS = 64,
        }
        /// Since 1.1. What a finished chunk of an area leaves to the live world
        /// ([`AreaUpdate::kind`]).
        pub mod area_update: u32 {
            /// The block or fluid at the position is to be worked out from its neighbours, as
            /// Vanilla does when the chunk becomes live: a fluid flows, a fence connects.
            MARK = 0,
            /// The block ticks as soon as the chunk is live ([`crate::tick_kind::SCHEDULED`]).
            BLOCK_TICK = 1,
            /// The fluid ticks as soon as the chunk is live ([`crate::tick_kind::FLUID`]).
            FLUID_TICK = 2,
        }
    }
    structs {
        /// Since 1.1. An area to open (`area_open`).
        pub struct AreaSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// The X of the lowest chunk.
            pub x: i32,
            /// The Z of the lowest chunk.
            pub z: i32,
            /// Chunks along X, 1 to [`area_limits::MAX_SIDE`].
            pub width: u32,
            /// Chunks along Z, 1 to [`area_limits::MAX_SIDE`].
            pub depth: u32,
            /// Bits of [`area_flag`].
            pub flags: u32,
            /// The seed with [`area_flag::SEED`], else ignored.
            pub seed: i64,
        }
        /// Since 1.2. A feature to run on an area (`area_feature`).
        pub struct AreaFeature {
            /// Size of this record in bytes.
            pub size: u32,
            /// Bits of [`area_feature_flag`].
            pub flags: u32,
            /// The feature's key.
            pub feature: Str,
            /// Where it is placed.
            pub origin: BlockPos,
            /// The seed of its random.
            pub seed: i64,
            /// Receives the block entities it created or gave new data, in the form of
            /// [`ChunkData::block_entities_out`]; null to skip.
            pub block_entities_out: *const ByteSink,
            /// Receives the entities it added in the form of `area_entities`; null to skip.
            pub entities_out: *const ByteSink,
        }
        /// Since 1.3. A structure to lay out (`structure_start`).
        pub struct StructureSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// 0.
            pub flags: u32,
            /// The structure's key (`minecraft:worldgen/structure`).
            pub structure: Str,
            /// The X of the chunk it starts in.
            pub x: i32,
            /// The Z of that chunk.
            pub z: i32,
        }
        /// Since 1.3. A structure laid out (`structure_start`).
        pub struct StructurePlan {
            /// Size of this record in bytes.
            pub size: u32,
            /// Bits of [`structure_plan_flag`].
            pub flags: u32,
            /// The start's handle, for `area_structure` or `structure_release`.
            pub start: u64,
            /// The number of its pieces.
            pub pieces: u32,
            /// The lowest block of the box around them.
            pub min: BlockPos,
            /// The highest block of that box.
            pub max: BlockPos,
        }
        /// Since 1.3. How a structure is placed on an area (`area_structure`).
        pub struct AreaStructure {
            /// Size of this record in bytes.
            pub size: u32,
            /// [`area_feature_flag::DISCARD`] or 0.
            pub flags: u32,
            /// The seed of its random.
            pub seed: i64,
            /// Blocks the pieces are moved up (negative: down).
            pub offset_y: i32,
            /// As [`AreaFeature::block_entities_out`].
            pub block_entities_out: *const ByteSink,
            /// As [`AreaFeature::entities_out`].
            pub entities_out: *const ByteSink,
        }
        /// Since 1.1. How far an area is (`area_generate`).
        pub struct AreaProgress {
            /// Size of this record in bytes.
            pub size: u32,
            /// The steps done, each of one chunk.
            pub done: u32,
            /// All steps, those of the chunks around the area included; the area is finished
            /// when as many are done.
            pub total: u32,
        }
        /// Since 1.1. Something a chunk of an area leaves to the live world (`area_updates`).
        pub struct AreaUpdate {
            /// Size of this record in bytes.
            pub size: u32,
            /// One of [`area_update`].
            pub kind: u32,
            /// The block.
            pub pos: BlockPos,
        }
        /// Transformers of one structure part ([`Worldgen`]'s `transform`).
        pub struct StructureTransformer {
            /// Size of this record in bytes.
            pub size: u32,
            /// Passed to the functions.
            pub user: *mut c_void,
            /// The block transformer; none: blocks are placed as they are.
            pub block: Option<TransformBlockFn>,
            /// The entity transformer; none: entities are added as they are.
            pub entity: Option<TransformEntityFn>,
            /// Called once with `user` when the part is placed or its placing is given up.
            pub drop: Option<DropFn>,
        }
    }
}

output_by_pointer!(AreaProgress);
output_by_pointer!(StructurePlan);

interface! {
    /// Callbacks into a plugin while chunks generate, and chunks generated apart from a world.
    ///
    /// An area (since 1.1) is a rectangle of chunks the generator of a world makes for a plugin
    /// without the world: nothing is loaded, stored, lit or ticked, and no event fires. Open it,
    /// call `area_generate` until it is finished, read it, release it. The `area_` functions are
    /// thread-safe; every handle belongs to the plugin that opened it, for any other it is
    /// unknown. It ends with `area_release`, before the plugin's `disable`, and with its world: when the world
    /// is unloaded, its areas are gone before its generator is.
    ///
    /// Since 1.2 an area can also be a copy of loaded chunks (`area_copy`), and features can be
    /// planned on either kind (`area_feature`); since 1.3 structures too (`structure_start`,
    /// `area_structure`).
    ///
    /// The answers of the functions for areas and structure starts mean the same in each of them, so that a plugin can
    /// tell people what to do:
    ///
    /// - [`status::UNSUPPORTED`]: the server is too old for the function. Nothing else.
    /// - [`area_status::WORLD_UNSUPPORTED`]: the server has the function, but not for this
    ///   world.
    /// - [`status::NOT_FOUND`]: the world, the area or the start is not there (any more).
    /// - [`area_status::UNKNOWN_KEY`]: the world is there, the data packs have no such key.
    /// - [`area_status::CANNOT_START`]: a structure cannot start in the chunk; another may do.
    /// - [`status::LIMIT`]: too much for one call; it never succeeds as it is.
    /// - [`area_status::BUSY`]: too much together with what is open or working now; try later.
    /// - [`status::NOT_LOADED`]: chunks or contents the call needs are missing: those of the world
    ///   (`area_copy`) or of the area.
    /// - [`status::WRONG_PHASE`]: the area is not finished yet.
    /// - [`status::ERROR`]: it failed.
    pub interface Worldgen = "soulshale.worldgen" (1, 3), export soulshale_worldgen {
        /// Adds transformers to the structure part whose `STRUCTURE_GENERATE` event the
        /// calling handler runs for, after those added before (each gets what the earlier
        /// made); [`status::WRONG_PHASE`] outside such a handler. The part is placed with them
        /// unless the event ends cancelled; `drop` is called either way.
        fn transform(plugin: PluginId, spec: In<StructureTransformer>) [host];
        /// Since 1.1. Opens an area for the generator of `world` and writes its handle; cheap,
        /// generates nothing yet. [`status::INVALID_ARGUMENT`] for a side of 0, an unknown flag
        /// or chunks outside the world's coordinate limits, [`status::LIMIT`] for more than
        /// [`area_limits::MAX_SIDE`] chunks on a side, [`area_status::BUSY`] beyond one of the
        /// other [`area_limits`] with the areas there are, [`status::NOT_FOUND`] for an unknown
        /// world. [`area_status::WORLD_UNSUPPORTED`] when the generator cannot run apart from its
        /// world: a debug world's, a plugin's without [`crate::slots::generator_flag::AREAS`], and
        /// a plugin's with another seed (its own seed may work).
        fn area_open(plugin: PluginId, world: WorldHandle, spec: In<AreaSpec>) -> u64 [host];
        /// Since 1.1. Generates the area on the calling thread, up to and including the
        /// features, for about `max_ms` milliseconds (1 to [`area_limits::MAX_MILLIS`], else
        /// [`status::INVALID_ARGUMENT`]), and writes how far it is. Call it again until it is
        /// finished, on a thread of the plugin or in a background task: in a tick it costs the
        /// tick its time.
        ///
        /// It ends between two steps, so it takes up to one step longer: mostly a few
        /// milliseconds, but the first call for another seed builds that seed's generator and
        /// the first search for strongholds is one step (each up to about a second). When as
        /// many calls work as may ([`area_limits`]), it waits for a place within `max_ms`; its
        /// progress is then unchanged if none got free.
        ///
        /// [`area_status::BUSY`] while another thread works on the area.
        /// [`status::WRONG_OWNER`] in a plugin callback, background tasks included, when the
        /// world's generation calls plugins (a plugin's generator, chunk populators): use a
        /// thread of the plugin's own there. [`status::ERROR`] once a step failed: the area has
        /// lost its chunks and can only be released. [`status::NOT_FOUND`] also when the area
        /// was released or its world unloaded meanwhile.
        fn area_generate(plugin: PluginId, area: u64, max_ms: u32) -> AreaProgress [host];
        /// Since 1.1. Reads sections of a chunk of a finished area as `chunks.read` reads a
        /// loaded one; `data.flags` is 0. The chunk has no light, and its block entities are
        /// those a new chunk has (containers carry a loot table, not items); those of a copy are
        /// at `area_copy`.
        /// [`status::WRONG_PHASE`] before the area is finished, [`area_status::BUSY`] while
        /// `area_generate` or `area_feature` works on it, [`status::INVALID_ARGUMENT`] for a chunk
        /// or section outside it.
        fn area_read(plugin: PluginId, area: u64, data: InOut<ChunkData>) [host];
        /// Since 1.1. Lists what the chunk (`x`, `z`) of a finished area leaves to the live
        /// world: the blocks Vanilla updates and the ticks it runs when the chunk becomes live.
        /// Without them a spring does not flow and some fences do not connect. Fails as
        /// `area_read`.
        fn area_updates(plugin: PluginId, area: u64, x: i32, z: i32) -> Each<AreaUpdate> [host];
        /// Since 1.1. The entities generation put into the chunk (`x`, `z`) of a finished area
        /// (villagers, shulkers, item frames), as binary NBT: a compound with the list
        /// `entities`, each with its `id` and `Pos` and without a `UUID`. Not the animals a new
        /// chunk of the world gets, which are spawned after the features, and of a copy only what
        /// `area_feature` added. Fails as `area_read`.
        fn area_entities(plugin: PluginId, area: u64, x: i32, z: i32) -> Bytes [host];
        /// Since 1.1. Frees an area; an `area_generate` that runs for it ends after its step
        /// with [`status::NOT_FOUND`]. [`status::NOT_FOUND`] for an unknown handle.
        fn area_release(plugin: PluginId, area: u64) [host];
        /// Since 1.2. Copies loaded chunks of `world` into a new area, which counts as finished,
        /// and writes its handle. The copy shares the chunks' memory until either side is
        /// written, so it costs the world's owner little. Later changes of the world do not reach
        /// it. Scheduled ticks and entities are not copied, and block entities only with
        /// [`area_flag::BLOCK_ENTITIES`], the one flag allowed here; without it `area_read` refuses
        /// `block_entities_out` with [`status::NOT_LOADED`], so that a container whose contents
        /// were not copied is never taken for an empty one. With it they are the containers' real
        /// contents, as `chunks.read` gives them; chunks with more than
        /// [`area_limits::MAX_COPY_BLOCK_ENTITIES`] need several copies, best in different ticks.
        ///
        /// [`status::NOT_LOADED`] when one of the chunks is not loaded, [`status::LIMIT`] for more
        /// chunks or block entities than one copy takes, [`area_status::BUSY`] and
        /// [`status::INVALID_ARGUMENT`] as `area_open`.
        fn area_copy(ctx: Ctx, world: WorldHandle, spec: In<AreaSpec>) -> u64 [read(world)];
        /// Since 1.2. Runs a configured or placed feature of the data packs on a finished area, on
        /// the calling thread, and gives each block it changed once, with its state after. The
        /// area keeps the changes, so the next feature sees them. No blocks when it was not
        /// placed; the area is unchanged then, as after every error. The world is not touched.
        ///
        /// It writes into the 3 × 3 chunks around `spec.origin`, which the area must hold; writes
        /// beyond them are dropped, as in generation. It reads the area's other chunks up to 8
        /// chunks away. Mobs have their start values already: do not finalize them again.
        ///
        /// [`area_status::UNKNOWN_KEY`] for a feature the data packs do not have,
        /// [`status::NOT_FOUND`] when the area was released or its world unloaded,
        /// [`status::INVALID_ARGUMENT`] for an unknown flag,
        /// [`area_feature_flag::ANY_BIOME`] without [`area_feature_flag::PLACED`], an origin
        /// outside the world's height or whose 3 × 3 chunks are not in the area, and with
        /// [`area_feature_flag::PLACED`] one whose X or Z is not a multiple of 16.
        /// [`status::WRONG_PHASE`] before the area is finished, [`area_status::BUSY`] while another
        /// call uses it. [`status::NOT_LOADED`] when the feature reads a chunk the area does not
        /// have: a larger area helps. [`area_status::WORLD_UNSUPPORTED`] in a world without data
        /// packs. [`status::ERROR`] when the feature's definition cannot be read or it failed.
        fn area_feature(plugin: PluginId, area: u64, spec: In<AreaFeature>) -> Each<FeatureBlock> [host];
        /// Since 1.3. Lays out any structure of the data packs with the generator of `world`, as
        /// `/place structure` does in the chunk (`spec.x`, `spec.z`) and in every biome, and gives
        /// its box and a start for `area_structure`. Thread-safe; the world is not touched, no
        /// event fires, and `/locate` will not find it.
        ///
        /// It cannot be broken off: a village or a trial chamber takes a few milliseconds, the
        /// first use of a world's generator and very large ones of data packs longer. Call it on a
        /// thread of the plugin or in a background task, never in a tick.
        ///
        /// A start belongs to the plugin and the world and holds the structure's pieces in memory
        /// until it is placed or released, and at the latest until the plugin's `disable` or the
        /// world's unloading.
        ///
        /// [`area_status::UNKNOWN_KEY`] for a structure the data packs do not have,
        /// [`area_status::CANNOT_START`] when it cannot start in this chunk (an end city without
        /// land, a fossil without room): try another one. [`area_status::WORLD_UNSUPPORTED`] in a
        /// world without a built-in generator (debug worlds, plugins' generators without built-in
        /// parts) and where the built-in parts ask a plugin's generator without
        /// [`crate::slots::generator_flag::AREAS`] for biomes or heights. Where it has the flag,
        /// [`status::WRONG_OWNER`] in a plugin callback, as `area_generate`.
        /// [`area_status::BUSY`] beyond [`area_limits::MAX_STARTS`] or, where the starts need tables
        /// of their own, [`area_limits::MAX_SERVER_SEEDS`]. [`status::NOT_FOUND`] for an unknown
        /// world, [`status::INVALID_ARGUMENT`] for a flag or a chunk outside the world's coordinate
        /// limits, [`status::ERROR`] when the layout failed.
        fn structure_start(plugin: PluginId, world: WorldHandle, spec: In<StructureSpec>) -> StructurePlan [host];
        /// Since 1.3. Places a structure on a finished area of its world, on the calling thread,
        /// moved up by `spec.offset_y`, and gives each block it changed once, with its state after.
        /// The start is used up by every call, also by one that fails: lay it out again. The area
        /// keeps the changes; after an error it is unchanged. The world is not touched.
        ///
        /// The area must hold every chunk of the structure's box, moved as asked. Pieces read and
        /// decorate up to 2 chunks around it as far as the area has them: with one chunk more on
        /// each side a structure is the same as in the world. Blocks beyond the area or the
        /// world's height are dropped. The water of a moved ocean monument still ends at the world's
        /// sea level; above it the monument is dry. Mobs have their start values already.
        ///
        /// It cannot be broken off either; a woodland mansion takes some ten milliseconds. The
        /// list can be long: an empty sink is allowed, `area_read` then gives the result.
        ///
        /// [`status::INVALID_ARGUMENT`] for an unknown flag, a box that is not in the area, a
        /// start of another world, an `offset_y` that moves the whole box out of the world's
        /// height, and any but 0 for a structure with [`structure_plan_flag::SETTLES`], which
        /// looks for the ground itself. [`status::NOT_FOUND`] for a start that was used or
        /// released and for an unknown area. [`status::WRONG_PHASE`] before the area is finished,
        /// [`area_status::BUSY`] while another call uses it. [`status::NOT_LOADED`] when the
        /// structure reads a chunk the area does not have: a larger area helps. [`status::ERROR`]
        /// when placing it failed.
        fn area_structure(plugin: PluginId, area: u64, start: u64, spec: In<AreaStructure>) -> Each<FeatureBlock> [host];
        /// Since 1.3. Frees a structure start that is not placed. [`status::NOT_FOUND`] for an
        /// unknown one.
        fn structure_release(plugin: PluginId, start: u64) [host];
    }
}

unit!(Worldgen);
