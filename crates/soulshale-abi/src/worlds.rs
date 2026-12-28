//! `soulshale.worlds`: the worlds: listing, creating, loading and unloading them, time,
//! weather, game rules, spawn, border, explosions, ray traces and the physics queries of the
//! server's own movement checks.

pub use super::players::{ParticleSpec, SoundSpec};
use super::prelude::*;

decl! {
    types {}
    consts {
        /// Since 1.8. Properties of a world for `prop` and `set_prop`.
        pub mod world_prop: u32 {
            /// Whether entities below the world take void damage (Paper's
            /// `isVoidDamageEnabled`, on by default). Not saved.
            VOID_DAMAGE = 1,
            /// The void damage per tick ([`value_tag::FLOAT`], 4 by default). Not saved.
            VOID_DAMAGE_AMOUNT = 2,
            /// Where void damage starts, relative to the world's lowest block
            /// ([`value_tag::FLOAT`], -64 by default). Not saved.
            VOID_DAMAGE_OFFSET = 3,
            /// The block entities in the world's loaded chunks, read only.
            BLOCK_ENTITIES = 4,
            /// The ticking block entities among them, read only.
            TICKING_BLOCK_ENTITIES = 5,
            /// Since 1.10. Whether the world is hardcore (`LevelData.isHardcore`; Bukkit's
            /// `World.setHardcore`): players who join or respawn see it, a hardcore death
            /// respawns as a spectator. Not saved: after a restart the server's `hardcore`
            /// setting applies again.
            HARDCORE = 6,
            /// Since 1.11. The difficulty ([`value_tag::INT`], 0 peaceful to 3 hard; Bukkit's
            /// `World.setDifficulty`): set, it changes without a command and plugins get
            /// `DIFFICULTY_CHANGE` of this world.
            DIFFICULTY = 7,
            /// Since 1.12. The rain flag alone (`isRaining`; Bukkit's `World.hasStorm`):
            /// set, it changes without an event, keeps the thunder flag and starts the rain
            /// and clear weather durations at 0 (Bukkit's `setStorm`). The weather is the
            /// server's, as the overworld's.
            RAINING = 8,
            /// Since 1.12. The thunder flag alone (`isThundering`, also while it does not
            /// rain; Bukkit's `World.isThundering`): set, it changes without an event, keeps
            /// the rain flag and starts the thunder and clear weather durations at 0 (Bukkit's
            /// `setThundering`).
            THUNDERING = 9,
            /// Since 1.13. How many primed TNT the world ticks per tick ([`value_tag::INT`];
            /// Spigot's `maxTntTicksPerTick`, the world rule
            /// `performance.explosions.max-tnt-per-tick`): the rest waits for a later tick.
            /// 0 is no limit, which `prop` also reads while the rule is off (the `vanilla`
            /// profile); a negative value is [`status::INVALID_ARGUMENT`]. Set, it applies to
            /// this world from its next tick. Not saved: a config reload sets the rule's
            /// value again.
            MAX_TNT_PER_TICK = 10,
        }
        /// Since 1.10. Which points of interest `poi` finds (Paper's `PoiType.Occupancy`,
        /// Vanilla's `PoiManager.Occupancy`).
        pub mod poi_occupancy: u32 {
            /// Those with a free ticket (`HAS_SPACE`).
            HAS_SPACE = 0,
            /// Those with a taken ticket (`IS_OCCUPIED`).
            IS_OCCUPIED = 1,
            /// All (`ANY`).
            ANY = 2,
        }
        /// Since 1.8. Whose plugin data `plugin_data` and `set_plugin_data` mean.
        pub mod data_scope: u32 {
            /// The world's (Paper's `BukkitValues` of its `level.dat`).
            WORLD = 0,
            /// A loaded chunk's (Paper's `ChunkBukkitValues`, saved with the chunk).
            CHUNK = 1,
        }
        /// Weather.
        pub mod weather: u32 {
            /// Clear.
            CLEAR = 0,
            /// Rain.
            RAIN = 1,
            /// Thunder.
            THUNDER = 2,
        }
        /// The environment of a world: its dimension type.
        pub mod environment: u32 {
            /// `minecraft:overworld`.
            NORMAL = 0,
            /// `minecraft:the_nether`.
            NETHER = 1,
            /// `minecraft:the_end`.
            THE_END = 2,
            /// Another dimension type (a data pack's).
            CUSTOM = 3,
        }
        /// Since 1.5. The categories of natural spawning (`MobCategory` without `misc`, in
        /// Vanilla's order): `spawn_limit`, `ticks_per_spawn`.
        pub mod spawn_category: u32 {
            /// `monster`.
            MONSTER = 0,
            /// `creature`.
            CREATURE = 1,
            /// `ambient`.
            AMBIENT = 2,
            /// `axolotls`.
            AXOLOTLS = 3,
            /// `underground_water_creature`.
            UNDERGROUND_WATER_CREATURE = 4,
            /// `water_creature`.
            WATER_CREATURE = 5,
            /// `water_ambient`.
            WATER_AMBIENT = 6,
        }
        /// Since 1.5. What natural spawning spawns in a world (`spawn_flags`, Bukkit's
        /// `setSpawnFlags`); both by default.
        pub mod spawn_flag: u32 {
            /// Monsters (the `monster` category).
            MONSTERS = 1,
            /// Animals (every other category).
            ANIMALS = 2,
        }
        /// Since 1.5. Actions of `dragon_fight_act` (Bukkit's `DragonBattle`).
        pub mod dragon_fight_action: u32 {
            /// Places the exit portal (`spawnExitPortal`): `arg` 1 with its portal blocks,
            /// 0 without. Writes true.
            GENERATE_PORTAL = 1,
            /// The pillars' crystals become vulnerable and stop beaming (`resetSpikeCrystals`).
            /// Writes true.
            RESET_CRYSTALS = 2,
            /// The respawn goes on at stage `arg` ([`DragonFightInfo::respawn_phase`]); the
            /// last stage (4) summons the dragon in the fight's next tick. Writes false when
            /// no respawn runs or `arg` is no stage.
            SET_RESPAWN_PHASE = 3,
            /// Starts the respawn with the four crystals on the exit portal (`tryRespawn`).
            /// Writes whether a respawn runs now.
            INITIATE_RESPAWN = 4,
            /// Sets whether the dragon was killed before (`arg` 1 or 0). Writes true.
            SET_PREVIOUSLY_KILLED = 5,
            /// Places the next end gateway (`spawnNewGateway`). Writes false when all twenty
            /// are placed.
            SPAWN_GATEWAY = 6,
        }
        /// Flags of [`WorldCreate`].
        pub mod world_create_flag: u32 {
            /// `seed` is set; without it the seed is random.
            SEED = 1,
            /// No structures are generated.
            NO_STRUCTURES = 2,
            /// Only load a world its folder holds; [`status::NOT_FOUND`] when it holds none.
            EXISTING = 4,
            /// Since 1.9. `spawn` and `spawn_yaw` are set: a new world takes them as its spawn
            /// instead of searching one (Bukkit's `ChunkGenerator.getFixedSpawnLocation`), so
            /// creating it generates no chunks. A world created before keeps its spawn.
            SPAWN = 8,
            /// Since 1.14. With a plugin `generator`: its built-in parts (terrain, structures)
            /// are those of the flat world type, as Bukkit's `WorldCreator.type(FLAT)` makes
            /// them on Paper (the flat layers, only villages and strongholds). Without a plugin
            /// generator `generator` names the type.
            FLAT_BASE = 16,
            /// Since 1.14. [`FLAT_BASE`] for the amplified world type.
            AMPLIFIED_BASE = 32,
            /// Since 1.14. [`FLAT_BASE`] for the large biomes world type.
            LARGE_BIOMES_BASE = 64,
            /// Since 1.25. A new world gets a bonus chest near its spawn, as Bukkit's
            /// `WorldCreator.bonusChest`; none with `SPAWN`.
            BONUS_CHEST = 128,
            /// Since 1.32. `generator`, which has to be a plugin's (else
            /// [`status::INVALID_ARGUMENT`]), takes a world its folder holds over from the
            /// generator stored for it: from the one [`WorldCreate::replaces`] names, or from a
            /// missing one. The world does not open with any other, and the reason names it.
            /// [`status::DENIED`] for a world that is loaded, loading or still unloading.
            ///
            /// The saved chunks stay as they are, new ones come from `generator`. It is stored
            /// once it was made for the world: when that fails, nothing about the world has
            /// changed. `trim` lets no plugin remove chunks of such a world, since `generator`
            /// did not make all of them.
            REPLACE_GENERATOR = 256,
            /// Since 1.33. Only creates: [`status::DENIED`], with the reason, when there is anything
            /// under the name, and nothing there is read, moved or changed: a world that is loaded,
            /// loading or unloading, a saved one, or a folder without a (finished) world, also an
            /// empty one and one of another case. Of several calls at the same moment one creates
            /// the world; until its files are written, every other call for the name fails. Not
            /// with [`EXISTING`] or [`REPLACE_GENERATOR`] ([`status::INVALID_ARGUMENT`]).
            ///
            /// When the new world cannot be loaded after the call (`WORLD_LOAD_FAILED`), its folder
            /// stays and counts from then on. Servers before 1.33 ignore the flag and load what is
            /// there: check the interface's `minor`.
            ONLY_NEW = 512,
        }
        /// Flags of [`WorldInfo`].
        pub mod world_flag: u32 {
            /// The world is loaded.
            LOADED = 1,
            /// An extra world (own folder); otherwise a dimension of the default world.
            EXTRA = 2,
            /// Since 1.21. Its built-in generator is the flat one (Bukkit's `WorldType.FLAT`),
            /// also when a plugin generator replaces it. Not set before the world was first
            /// loaded.
            FLAT = 4,
            /// Since 1.23. The server's configuration names it (`[extra-worlds]` in
            /// `soulshale.toml`): it loads at every start and `delete_world` refuses it.
            CONFIGURED = 8,
            /// Since 1.24. Each world has its own game rules, weather, time and difficulty
            /// (`worlds.separate-values`): all worlds have the flag or none. Without it they
            /// share those of the main world, and a change in one world changes all. The mode
            /// stays the same while the server runs. A plugin asks for separate values with
            /// `separate-values = true` in its `plugin.toml`; the server's owner has the last
            /// word.
            SEPARATE_VALUES = 16,
        }
        /// Flags of an explosion (`explode`, the event `ENTITY_EXPLODE`).
        pub mod explode_flag: u32 {
            /// It breaks blocks.
            BREAK_BLOCKS = 1,
            /// It sets fire.
            FIRE = 2,
        }
        /// What a ray stops at (`raytrace`).
        pub mod raytrace_flag: u32 {
            /// Block collision shapes.
            BLOCKS = 1,
            /// Fluids (sources and flowing).
            FLUIDS = 2,
            /// Entities that can be hit (not spectators).
            ENTITIES = 4,
            /// Since 1.4. Blocks by their outline shape (`ClipContext.Block.OUTLINE`, what a
            /// player's cursor hits: also blocks without collision, such as grass) instead of
            /// their collision shape.
            OUTLINE = 8,
            /// Since 1.4. With [`FLUIDS`]: only fluid sources.
            SOURCE_FLUIDS = 16,
        }
        /// What `place_feature` does ([`FeatureSpec::flags`]).
        pub mod feature_flag: u32 {
            /// The feature's random is [`FeatureSpec::seed`] (Java's `Random` algorithm,
            /// `LegacyRandomSource`); without it the world's random.
            SEEDED = 1,
            /// Changes nothing: the result lists the blocks the feature would set.
            CAPTURE = 2,
        }
        /// What a ray hit ([`RayHit::kind`]).
        pub mod ray_hit: u32 {
            /// Nothing.
            MISS = 0,
            /// A block.
            BLOCK = 1,
            /// An entity.
            ENTITY = 2,
        }
        /// What collision queries collide with besides blocks (`collision_boxes`, `box_check`).
        pub mod collide_flag: u32 {
            /// The world border, as entities collide with it.
            BORDER = 1,
        }
        /// What `box_check` found in a box.
        pub mod box_hit: u32 {
            /// A block's collision shape overlaps the box (touching faces do not count), or the
            /// world border with [`collide_flag::BORDER`].
            COLLISION = 1,
            /// A block the box touches holds a fluid.
            LIQUID = 2,
        }
        /// Bits of [`MoveQuery::flags`], [`MoveResult::flags`] and of the event `PLAYER_MOVE`.
        pub mod move_flag: u32 {
            /// Query: the box stands on the ground, so it may step up. Result: the movement ends
            /// on the ground. Event: the client says so.
            ON_GROUND = 1,
            /// Result: the movement was cut along X.
            COLLIDED_X = 2,
            /// Result: the movement was cut along Y.
            COLLIDED_Y = 4,
            /// Result: the movement was cut along Z.
            COLLIDED_Z = 8,
            /// Result: cut along X or Z. Event: the client says so.
            HORIZONTAL_COLLISION = 16,
        }
        /// How `strike_lightning` strikes. Since 1.1.
        pub mod lightning_flag: u32 {
            /// Only the flash and the sound: no fire, no damage, no conversions
            /// (`LightningBolt.setVisualOnly`).
            VISUAL_ONLY = 1,
        }
        /// Limits of `set_view_distance` and `set_simulation_distance` in chunks. Since 1.3.
        pub mod distance_limits: i32 {
            /// The shortest distance.
            MIN = 2,
            /// The longest distance.
            MAX = 32,
        }
        /// Limits of the physics queries.
        pub mod query_limits: u32 {
            /// The longest side of a box `collision_boxes` and `box_check` take, and the longest
            /// movement `collide_move` takes along an axis, in blocks.
            MAX_EXTENT = 64,
            /// Since 1.10. The largest radius `poi` searches in, in blocks.
            MAX_POI_RADIUS = 256,
        }
    }
    structs {
        /// A new extra world for `create`.
        pub struct WorldCreate {
            /// Size of this record in bytes.
            pub size: u32,
            /// Its name and folder (letters, digits, `_`, `-`, `.`); the dimension key is
            /// `minecraft:<name in lower case>`. Since 1.7 also a namespaced key of another
            /// namespace (`iris:name`, a Bukkit `WorldCreator` key): the dimension key itself, a
            /// dimension of the default world (`<level>/dimensions/<namespace>/<path>/`), as
            /// Paper keeps such worlds.
            pub name: Str,
            /// One of [`environment`] (not `CUSTOM`).
            pub environment: u32,
            /// `normal`, `flat`, `void`, `amplified`, `large_biomes`, since 1.28
            /// `single_biome_surface` (Vanilla's preset: plains in the overworld), the key of a
            /// dimension whose generator it takes, or a named plugin generator
            /// (`plugin:<name>[:<id>]`); empty for `normal`.
            pub generator: Str,
            /// The seed with [`world_create_flag::SEED`].
            pub seed: i64,
            /// Flags from [`world_create_flag`].
            pub flags: u32,
            /// Since 1.7. The dimension type of a new world, a data pack's key (e.g. one of a
            /// world generator plugin, which needs its own heights); empty for the type of
            /// `environment`. A world created before keeps its type.
            pub dimension_type: Str,
            /// Since 1.9. The spawn of a new world with [`world_create_flag::SPAWN`] (its block
            /// is the one that contains it).
            pub spawn: Vec3,
            /// Since 1.9. The spawn's yaw in degrees with [`world_create_flag::SPAWN`].
            pub spawn_yaw: f32,
            /// Since 1.28. The settings of a new world's `generator`, a JSON object; empty or
            /// `{}` for those of its preset.
            ///
            /// With `flat` (also [`world_create_flag::FLAT_BASE`]) they are Vanilla's
            /// `generator-settings` (Bukkit's `WorldCreator.generatorSettings`): `layers` from
            /// the bottom up (`[{"block": "minecraft:stone", "height": 3}]`, 4064 blocks at
            /// most), and optionally `biome` (else plains), `features`, `lakes` and
            /// `structure_overrides` (structure sets; without it every set of the biome). With
            /// `single_biome_surface` they are `{"biome": "minecraft:desert"}`: the terrain of
            /// `environment` with this biome everywhere. As on Paper, a plugin generator leaves
            /// `structure_overrides` out.
            ///
            /// Any mistake in them is [`status::INVALID_ARGUMENT`] with the reason before a file
            /// is written: no JSON object or more than 1 MiB, an unknown field, block, biome or
            /// structure set, a wrong type or height, or a generator without settings. The world
            /// keeps them in its `world_gen_settings.dat` as Vanilla does. A world created before
            /// keeps its own; they are not read then.
            pub generator_settings: Str,
            /// Since 1.32. With [`world_create_flag::REPLACE_GENERATOR`] the generator the world
            /// has until now, as it is stored: `bukkit:<Plugin>[:<id>]`, `plugin:<name>[:<id>]`,
            /// or `server` for the server's own. Empty: only a generator that is missing, since
            /// no plugin registered it, is replaced.
            pub replaces: Str,
            /// Since 1.34. The spawn's pitch in degrees with [`world_create_flag::SPAWN`]: -90 looks
            /// up, 90 down, and what is beyond counts as the nearer of them.
            pub spawn_pitch: f32,
        }
        /// Since 1.34. A generator a plugin registered by name (`generators`).
        pub struct GeneratorEntry {
            /// Size of this record in bytes.
            pub size: u32,
            /// The id of the plugin that registered it.
            pub plugin: Str,
            /// Its full name as [`WorldCreate::generator`] takes it: `plugin:<name>`, to which
            /// `:<id>` may be added. The Open Bukkit Layer's is `plugin:bukkit`, which makes a world
            /// only with the name of a Bukkit plugin that has a generator:
            /// `plugin:bukkit:<Plugin>[:<id>]`, for short `bukkit:<Plugin>[:<id>]`.
            pub name: Str,
        }
        /// What `info` tells about a world.
        pub struct WorldInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The world.
            pub world: WorldHandle,
            /// One of [`environment`].
            pub environment: u32,
            /// Flags from [`world_flag`].
            pub flags: u32,
            /// Its seed.
            pub seed: i64,
            /// Its dimension key, e.g. `minecraft:overworld`.
            pub dimension: Str,
            /// Its folder in the server folder (the default world's `level-name` for its
            /// dimensions). It can be a path: a world plugins create lies in the default world,
            /// `world/dimensions/minecraft/<name>`. For a name to show use `dimension`.
            pub folder: Str,
            /// Lowest block Y.
            pub min_y: i32,
            /// Height in blocks.
            pub height: u32,
            /// Since 1.7. Its dimension type key, e.g. `minecraft:overworld`.
            pub dimension_type: Str,
            /// Since 1.16. The folder of its chunks (`region/`, `entities/`, `poi/`, `data/`),
            /// relative to the server folder: `world/dimensions/minecraft/overworld` for the
            /// default world's overworld (Paper's `World.getWorldPath`). Empty before the world
            /// was first loaded.
            pub dimension_dir: Str,
            /// Since 1.20, present when `size` covers it. The UUID plugins know the world by
            /// (Bukkit's `World.getUID`): the one Paper keeps in its folder. It stays the same
            /// over restarts. Nil before the world was first loaded.
            pub uid: Uuid,
        }
        /// A world's weather as `level.dat` keeps it: times in ticks, 0 when not set (Vanilla
        /// then rolls a new one).
        pub struct WeatherInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The weather now, one of [`weather`].
            pub weather: u32,
            /// Ticks until the rain starts or stops (`rainTime`).
            pub rain_time: i32,
            /// Ticks until the thunder starts or stops (`thunderTime`).
            pub thunder_time: i32,
            /// Ticks of clear weather left that `/weather clear` set (`clearWeatherTime`).
            pub clear_time: i32,
            /// Since 1.12. The rain flag (`isRaining`).
            pub raining: Bool,
            /// Since 1.12. The thunder flag (`isThundering`), kept also while it does not rain
            /// (`weather` is then [`weather::CLEAR`]).
            pub thundering: Bool,
        }
        /// A world border, as `/worldborder` shows it.
        pub struct BorderInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// Centre X.
            pub center_x: f64,
            /// Centre Z.
            pub center_z: f64,
            /// The diameter now.
            pub diameter: f64,
            /// The diameter it grows or shrinks to (`set`: equal to `diameter` for none).
            pub target: f64,
            /// Ticks until it reaches `target`.
            pub lerp_ticks: i64,
            /// Damage per block outside the safe zone per second.
            pub damage_per_block: f64,
            /// Blocks outside the border without damage.
            pub safe_zone: f64,
            /// Warning distance in blocks.
            pub warning_blocks: i32,
            /// Warning time in seconds.
            pub warning_time: i32,
        }
        /// An explosion (`explode`).
        pub struct ExplosionSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// Its centre.
            pub center: Vec3,
            /// Its radius (power).
            pub radius: f32,
            /// Bits of [`explode_flag`].
            pub flags: u32,
            /// Its source entity, [`Uuid::NIL`] for none.
            pub source: Uuid,
        }
        /// A ray (`raytrace`).
        pub struct RaySpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// Where it starts.
            pub from: Vec3,
            /// Where it ends.
            pub to: Vec3,
            /// Bits of [`raytrace_flag`].
            pub flags: u32,
            /// An entity it passes through, [`Uuid::NIL`] for none.
            pub ignore: Uuid,
        }
        /// What a ray hit.
        pub struct RayHit {
            /// Size of this record in bytes.
            pub size: u32,
            /// One of [`ray_hit`].
            pub kind: u32,
            /// The point hit.
            pub pos: Vec3,
            /// The block hit (`BLOCK`).
            pub block: BlockPos,
            /// The face hit (`BLOCK`), one of [`face`].
            pub face: u32,
            /// The entity hit (`ENTITY`).
            pub entity: Uuid,
        }
        /// A configured feature to place (`place_feature`).
        pub struct FeatureSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// The configured feature's key (`minecraft:worldgen/feature`), e.g.
            /// `minecraft:fancy_oak`.
            pub feature: Str,
            /// Where it grows from, as a sapling's position.
            pub origin: BlockPos,
            /// Bits of [`feature_flag`].
            pub flags: u32,
            /// The random's seed with [`feature_flag::SEEDED`].
            pub seed: i64,
        }
        /// A block a feature set (`place_feature`).
        pub struct FeatureBlock {
            /// Size of this record in bytes.
            pub size: u32,
            /// Where.
            pub pos: BlockPos,
            /// Its numeric block state after the feature.
            pub state: BlockState,
        }
        /// Since 1.5. A structure `locate_structure` found.
        pub struct StructureHit {
            /// Size of this record in bytes.
            pub size: u32,
            /// Where it is (`/locate`'s position: the start chunk's, at y 64 for most).
            pub pos: BlockPos,
            /// The structure (`minecraft:worldgen/structure`).
            pub structure: Key,
        }
        /// Since 1.5. The state of a world's dragon fight (`dragon_fight`).
        pub struct DragonFightInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The fight's dragon, [`Uuid::NIL`] when there is none.
            pub dragon: Uuid,
            /// Where the exit portal is (valid with `has_portal`).
            pub portal: BlockPos,
            /// Whether the fight knows its exit portal.
            pub has_portal: Bool,
            /// Whether the dragon was killed before (`previouslyKilled`).
            pub previously_killed: Bool,
            /// Whether the dragon is dead now (`dragonKilled`).
            pub dragon_killed: Bool,
            /// The respawn stage (`DragonRespawnStage`: 0 start, 1 preparing to summon the
            /// pillars, 2 summoning the pillars, 3 summoning the dragon, 4 end), -1 without a
            /// respawn.
            pub respawn_phase: i32,
            /// The end gateways still to place (of twenty).
            pub gateways_left: u32,
            /// The crystals alive on the pillars (as the fight last counted them).
            pub crystals: u32,
        }
        /// A movement to collide (`collide_move`).
        pub struct MoveQuery {
            /// Size of this record in bytes.
            pub size: u32,
            /// [`move_flag::ON_GROUND`] when the box stands on the ground.
            pub flags: u32,
            /// The moving box, e.g. a player's bounding box.
            pub bounds: Aabb,
            /// The movement in blocks, at most [`query_limits::MAX_EXTENT`] along each axis.
            pub movement: Vec3,
            /// How high the box steps up onto blocks (0.6 for players), 0 for no step.
            pub step_height: f32,
        }
        /// What `collide_move` answers.
        pub struct MoveResult {
            /// Size of this record in bytes.
            pub size: u32,
            /// [`move_flag`] bits.
            pub flags: u32,
            /// The movement that is left after the collisions, including a step up.
            pub movement: Vec3,
        }
        /// Since 1.6. A biome search (`locate_biome`).
        pub struct BiomeSearch {
            /// Size of this record in bytes.
            pub size: u32,
            /// Where the search starts.
            pub from: BlockPos,
            /// The biomes to find: ids or `#tag`s (`minecraft:worldgen/biome`), separated by
            /// spaces.
            pub biomes: Str,
            /// How far to search, in blocks (at most 6400, `/locate biome`'s radius).
            pub radius: i32,
            /// Blocks between two sampled columns (`/locate biome`: 32); at least 1.
            pub horizontal_step: i32,
            /// Blocks between two sampled heights (`/locate biome`: 64); at least 1.
            pub vertical_step: i32,
        }
        /// Since 1.6. A biome `locate_biome` found.
        pub struct BiomeHit {
            /// Size of this record in bytes.
            pub size: u32,
            /// Where it is (the sampled position).
            pub pos: BlockPos,
            /// The biome (`minecraft:worldgen/biome`).
            pub biome: Key,
        }
        /// Since 1.10. A point of interest `poi` found.
        pub struct PoiHit {
            /// Its block.
            pub pos: BlockPos,
            /// Its type (`minecraft:point_of_interest_type`).
            pub kind: Key,
        }
        /// Since 1.10. A world clock of a world (`clock`, `set_clock`).
        pub struct ClockInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The ticks the clock has run (`WorldClock` total ticks).
            pub total_ticks: i64,
            /// The clock ticks per game tick (its rate).
            pub rate: f32,
            /// Non-zero while the clock is paused.
            pub paused: Bool,
        }
        /// Since 1.17. Which players of a world see particles or hear a sound (`particles`,
        /// `play_sound`).
        pub struct Broadcast {
            /// Size of this record in bytes.
            pub size: u32,
            /// The players within this many blocks of the position; 0 or less for Vanilla's
            /// range: 32 blocks for particles (512 with `force`), for a sound 16 blocks times
            /// its volume when above 1.
            pub range: f64,
            /// A player who gets nothing (Vanilla's `except` of a sound its player made
            /// itself), [`Uuid::NIL`] for none.
            pub except: Uuid,
        }
    }
}

output_by_pointer!(
    ClockInfo,
    WeatherInfo,
    BorderInfo,
    RayHit,
    MoveResult,
    StructureHit,
    DragonFightInfo,
    BiomeHit
);

interface! {
    /// The worlds.
    pub interface Worlds = "soulshale.worlds" (1, 34), export soulshale_worlds {
        /// The worlds, loaded or not, in index order: the `flags` of [`WorldInfo`] (`info`) have
        /// [`world_flag::LOADED`] for the loaded ones.
        fn list(plugin: PluginId) -> Each<WorldHandle> [global];
        /// What a world is (one element).
        fn info(plugin: PluginId, world: WorldHandle) -> Each<WorldInfo> [global];
        /// The loaded world of a dimension key or folder name, also one that is about to load;
        /// [`status::NOT_FOUND`] for none (servers up to 0.1.0-beta.39 also find unloaded ones).
        fn find(plugin: PluginId, name: Str) -> WorldHandle [global];
        /// Creates an extra world, or loads it when its folder holds one (which keeps its seed
        /// and generator), and writes its handle. It loads in the next global phase (the event
        /// `WORLD_LOAD`); until then it is not usable. When it cannot be loaded then, the event
        /// `WORLD_LOAD_FAILED` tells why (events 1.80).
        fn create(plugin: PluginId, spec: In<WorldCreate>) -> WorldHandle [global];
        /// `create` that opens the world before it returns: an exclusive context can use it at
        /// once. Its `WORLD_LOAD` follows in the next global phase. Elsewhere (a world's
        /// callback) it is `create`.
        fn open(ctx: Ctx, spec: In<WorldCreate>) -> WorldHandle [host];
        /// Unloads an extra world in one of the next global phases: until its event `WORLD_UNLOAD`
        /// it stays loaded. With `save` non-zero all changes up to then are saved, and written
        /// while the server ticks on. To use its files, wait until `find` no longer knows it. When
        /// it has to stay, also because its files cannot be written, the event
        /// `WORLD_UNLOAD_FAILED` tells why (events 1.80). [`status::DENIED`] for the default
        /// world's dimensions, [`status::INVALID_ARGUMENT`] while players are in it.
        fn unload(plugin: PluginId, world: WorldHandle, save: Bool) [global];
        /// The time of day in ticks (`/time query daytime` without the modulo).
        fn time(plugin: PluginId, world: WorldHandle) -> i64 [global];
        /// Sets the time of day (`/time set`).
        fn set_time(plugin: PluginId, world: WorldHandle, time: i64) [global];
        /// The weather: the world's own, or that of the main world while all worlds share it
        /// (`worlds.separate-values`).
        fn weather(plugin: PluginId, world: WorldHandle) -> WeatherInfo [global];
        /// Sets the weather ([`weather`]) for a duration in ticks (-1: Vanilla's random
        /// duration), as `/weather`.
        fn set_weather(plugin: PluginId, world: WorldHandle, weather: u32, duration_ticks: i32) [global];
        /// A game rule's value as `/gamerule` shows it, by its name (e.g. `keep_inventory`).
        fn game_rule(plugin: PluginId, world: WorldHandle, rule: Str) -> Str [global];
        /// Sets a game rule (`true`, `false` or a number).
        fn set_game_rule(plugin: PluginId, world: WorldHandle, rule: Str, value: Str) [global];
        /// The world's spawn: where players without a respawn point appear in it.
        fn spawn(ctx: Ctx, world: WorldHandle) -> Location [read(world)];
        /// Sets the world's spawn (`to.world` is ignored), as `/setworldspawn` there.
        fn set_spawn(ctx: Ctx, world: WorldHandle, to: In<Location>) [write(world)];
        /// The world border.
        fn border(ctx: Ctx, world: WorldHandle) -> BorderInfo [read(world)];
        /// Changes the world border as `/worldborder` (clients are told).
        fn set_border(ctx: Ctx, world: WorldHandle, border: In<BorderInfo>) [write(world)];
        /// An explosion. Since 1.73 of the events its blocks drop as those of its source: all
        /// without one, by `tnt_explosion_drop_decay` for TNT and its minecart, by
        /// `mob_explosion_drop_decay` for any other entity.
        fn explode(ctx: Ctx, world: WorldHandle, spec: In<ExplosionSpec>) [write(world)];
        /// Traces a ray and writes the nearest hit (`kind` [`ray_hit::MISS`] for none).
        fn raytrace(ctx: Ctx, world: WorldHandle, ray: In<RaySpec>) -> RayHit [read(world)];
        /// The collision boxes of the blocks that intersect `area`, as entities collide with
        /// them (Vanilla's `getBlockCollisions`; flags from [`collide_flag`]: the world
        /// border's too, cut to the area). Chunks that are not loaded have none.
        /// [`status::INVALID_ARGUMENT`] for a side longer than [`query_limits::MAX_EXTENT`].
        fn collision_boxes(ctx: Ctx, world: WorldHandle, area: Aabb, flags: u32) -> Each<Aabb> [read(world)];
        /// What a box overlaps ([`box_hit`] bits; flags from [`collide_flag`]).
        fn box_check(ctx: Ctx, world: WorldHandle, area: Aabb, flags: u32) -> u32 [read(world)];
        /// Collides a movement of a box as Vanilla's `Entity.collide` does (blocks, the world
        /// border, the step up), the same physics the server's own movement check uses.
        fn collide_move(ctx: Ctx, world: WorldHandle, query: In<MoveQuery>) -> MoveResult [read(world)];
        /// Since 1.1. Strikes a lightning bolt at `pos` (`flags` from [`lightning_flag`]); writes
        /// the bolt's UUID.
        fn strike_lightning(ctx: Ctx, world: WorldHandle, pos: Vec3, flags: u32) -> Uuid [write(world)];
        /// Since 1.2. The game time (`Level.getGameTime`): ticks the world has run, which
        /// `set_time` does not change.
        fn game_time(ctx: Ctx, world: WorldHandle) -> i64 [read(world)];
        /// Since 1.2. How much this tick darkens the sky light (`skyDarken`, 0 to 11: the time
        /// of day and the weather).
        fn sky_darken(ctx: Ctx, world: WorldHandle) -> i32 [read(world)];
        /// Since 1.3. The world's view distance in chunks (`World.getViewDistance`): its
        /// configured one or the last a plugin set; memory pressure
        /// (`performance.overload.memory-percent`) may send less for a while.
        /// [`status::NOT_FOUND`] for a world that is not loaded.
        fn view_distance(plugin: PluginId, world: WorldHandle) -> i32 [global];
        /// Since 1.3. Sets the world's view distance in chunks, [`distance_limits::MIN`] to
        /// [`distance_limits::MAX`] (`World.setViewDistance`): the players' chunks follow in
        /// the world's next tick and their clients learn it. [`status::INVALID_ARGUMENT`]
        /// outside the limits, [`status::NOT_FOUND`] for a world that is not loaded.
        fn set_view_distance(plugin: PluginId, world: WorldHandle, distance: i32) [global];
        /// Since 1.3. The world's simulation distance in chunks (`World.getSimulationDistance`):
        /// its configured one or the last a plugin set; the overload regulator
        /// (`performance.overload`) may tick less for a while. [`status::NOT_FOUND`] for a
        /// world that is not loaded.
        fn simulation_distance(plugin: PluginId, world: WorldHandle) -> i32 [global];
        /// Since 1.3. Sets the world's simulation distance in chunks, [`distance_limits::MIN`]
        /// to [`distance_limits::MAX`] (`World.setSimulationDistance`), in the world's next
        /// tick. [`status::INVALID_ARGUMENT`] outside the limits, [`status::NOT_FOUND`] for a
        /// world that is not loaded.
        fn set_simulation_distance(plugin: PluginId, world: WorldHandle, distance: i32) [global];
        /// Since 1.4. Places a tree-like configured feature of the data packs (types `tree`,
        /// `huge_fungus`, `huge_red_mushroom`, `huge_brown_mushroom` and `chorus_plant`) at
        /// `origin` as a growing sapling does (`ConfiguredFeature.place` on the live world, its
        /// blocks set with neighbour updates); [`feature_flag::CAPTURE`] only answers what it
        /// would set. The result lists each block it set once, in order, with its state after;
        /// none when it did not place (no soil or room, or a chunk of the 3 × 3 around `origin`
        /// is not loaded). [`status::NOT_FOUND`] for another feature,
        /// [`status::INVALID_ARGUMENT`] for an origin outside the world.
        fn place_feature(ctx: Ctx, world: WorldHandle, spec: In<FeatureSpec>) -> Each<FeatureBlock> [write(world)];
        /// Since 1.5. The mob cap of a [`spawn_category`] in a world (Bukkit's
        /// `getSpawnLimit`): a plugin's, else the configured one.
        fn spawn_limit(ctx: Ctx, world: WorldHandle, category: u32) -> i32 [read(world)];
        /// Since 1.5. Sets the mob cap of a [`spawn_category`] (Bukkit's `setSpawnLimit`, not
        /// saved); a negative limit goes back to the configured one.
        fn set_spawn_limit(ctx: Ctx, world: WorldHandle, category: u32, limit: i32) [write(world)];
        /// Since 1.5. Ticks between the natural spawn rounds of a [`spawn_category`] (Bukkit's
        /// `getTicksPerSpawns`): a plugin's, else the configured interval; 0 when a plugin
        /// turned the category off.
        fn ticks_per_spawn(ctx: Ctx, world: WorldHandle, category: u32) -> i32 [read(world)];
        /// Since 1.5. Sets the ticks between natural spawn rounds of a [`spawn_category`]
        /// (Bukkit's `setTicksPerSpawns`, not saved): 0 spawns none of it, a negative value
        /// goes back to the configured interval.
        fn set_ticks_per_spawn(ctx: Ctx, world: WorldHandle, category: u32, ticks: i32) [write(world)];
        /// Since 1.5. The [`spawn_flag`] bits of what natural spawning spawns in a world.
        fn spawn_flags(ctx: Ctx, world: WorldHandle) -> u32 [read(world)];
        /// Since 1.5. Sets what natural spawning spawns (Bukkit's `setSpawnFlags`, not saved);
        /// the difficulty and the game rules still apply.
        fn set_spawn_flags(ctx: Ctx, world: WorldHandle, flags: u32) [write(world)];
        /// Since 1.5. Whether the world's generation settings ask for a bonus chest
        /// (`world_gen_settings.dat`'s `bonus_chest`).
        fn bonus_chest(ctx: Ctx, world: WorldHandle) -> Bool [read(world)];
        /// Since 1.5. A game event at `pos` (`Level.gameEvent`: vibrations, sculk, wardens),
        /// caused by the entity `source` of this world ([`Uuid::NIL`]: none).
        /// [`status::NOT_FOUND`] for an unknown event (`minecraft:game_event`).
        fn game_event(ctx: Ctx, world: WorldHandle, event: Key, pos: Vec3, source: Uuid) [write(world)];
        /// Since 1.5. The nearest structure of `structure` (a structure id or `#tag`) within
        /// `radius` chunks of `from`, as `/locate structure` finds it; `skip_known` skips
        /// structures found before and marks the one found (an explorer map's search).
        /// [`status::NOT_FOUND`] when there is none, the world generates no structures or the
        /// structure is unknown. Since 1.15 `structure` may name several, separated by spaces:
        /// one search for all of them (one `STRUCTURES_LOCATE` event). It reads what the
        /// generator gives, not the stored chunks. In a world whose climate a plugin computes it
        /// is [`status::NOT_FOUND`] too while the strongholds are still searched for.
        ///
        /// Since 1.29, without `skip_known`, in a callback that does not have the world and on a
        /// thread of the plugin, it runs on the calling thread and the world ticks on. Not while
        /// a plugin listens to `STRUCTURES_LOCATE`: the search then holds up the world as in
        /// a callback of the world. [`status::NOT_LOADED`] when the world is unloaded
        /// during the search, which ends it.
        ///
        /// At most half as many searches as the server has chunk workers run at once in worlds
        /// whose generation calls no plugin; a caller that has no world waits for its turn.
        fn locate_structure(ctx: Ctx, world: WorldHandle, from: BlockPos, structure: Str, radius: i32, skip_known: Bool) -> StructureHit [write(world)];
        /// Since 1.5. The state of the world's dragon fight; [`status::NOT_FOUND`] in a world
        /// without one.
        fn dragon_fight(ctx: Ctx, world: WorldHandle) -> DragonFightInfo [read(world)];
        /// Since 1.5. An action of the world's dragon fight ([`dragon_fight_action`]);
        /// [`status::NOT_FOUND`] in a world without one.
        fn dragon_fight_act(ctx: Ctx, world: WorldHandle, action: u32, arg: i64) -> Bool [write(world)];
        /// Since 1.6. The nearest of the biomes of `search` around its start, as `/locate biome`
        /// finds it (`BiomeSource.findClosestBiome3d`; Paper's `locateNearestBiome`).
        /// [`status::NOT_FOUND`] when there is none in reach or the world has no generator;
        /// [`status::INVALID_ARGUMENT`] for a start beyond the world's 30 million blocks. In a
        /// callback that does not have the world and on a thread of the plugin it runs on the
        /// calling thread and the world ticks on; since 1.29 with the limit and the
        /// [`status::NOT_LOADED`] of `locate_structure`.
        fn locate_biome(ctx: Ctx, world: WorldHandle, search: In<BiomeSearch>) -> BiomeHit [read(world)];
        /// Since 1.8. A property of the world ([`world_prop`]).
        fn prop(ctx: Ctx, world: WorldHandle, prop: u32) -> Value [read(world)];
        /// Since 1.8. Sets a property of the world ([`world_prop`]).
        fn set_prop(ctx: Ctx, world: WorldHandle, prop: u32, value: In<Value>) [write(world)];
        /// Since 1.8. Where lightning near `pos` strikes (`findLightningTargetAround`: a
        /// lightning rod in reach, else a living entity under the open sky in reach, else the
        /// top of the column), a [`value_tag::VEC3`] block position; with `rod_only` only a
        /// rod, none without one. Uses the world's random.
        fn lightning_target(ctx: Ctx, world: WorldHandle, pos: BlockPos, rod_only: Bool) -> Value [write(world)];
        /// Since 1.8. The plugin data of the world or of the loaded chunk `x`, `z`
        /// ([`data_scope`]): uncompressed NBT with a named root compound, empty without any.
        /// [`status::NOT_FOUND`] for a chunk that is not loaded.
        fn plugin_data(ctx: Ctx, world: WorldHandle, scope: u32, x: i32, z: i32) -> Bytes [read(world)];
        /// Since 1.8. Replaces that plugin data (an empty compound removes it); saved with the
        /// world or the chunk. A chunk's also inside the in-tick events whose world lends its
        /// level (block change and fluid flow events included, see the crate docs); the
        /// world's there answers [`status::WRONG_OWNER`].
        fn set_plugin_data(ctx: Ctx, world: WorldHandle, scope: u32, x: i32, z: i32, nbt: Bytes) [write(world)];
        /// Since 1.8. Where a player with the respawn point `at` (its block position, yaw and
        /// pitch; `forced` as `/spawnpoint` sets it) respawns in this world
        /// (`findRespawnAndUseSpawnBlock` without using an anchor charge): beside a usable bed
        /// or charged anchor, or on a free forced position. [`status::NOT_FOUND`] when the
        /// bed or anchor is gone or the forced position is blocked. Loads the chunks there.
        fn respawn_position(ctx: Ctx, world: WorldHandle, at: In<Location>, forced: Bool) -> Location [write(world)];
        /// Since 1.10. The points of interest within `radius` blocks of `center` (at most
        /// [`query_limits::MAX_POI_RADIUS`]; a square of loaded POI sections, then the
        /// distance) that `occupancy` ([`poi_occupancy`]) accepts, nearest first. Only loaded
        /// chunks are searched; no chunk is loaded.
        fn poi(ctx: Ctx, world: WorldHandle, center: BlockPos, radius: i32, occupancy: u32) -> Each<PoiHit> [read(world)];
        /// Since 1.10. A world clock (`minecraft:world_clock`) as the world sees it;
        /// [`status::NOT_FOUND`] for an unknown clock.
        fn clock(ctx: Ctx, world: WorldHandle, clock: Key) -> ClockInfo [read(world)];
        /// Since 1.10. Sets a world clock's ticks, rate (above 0) and pause as `/time` does;
        /// the players get the clock anew. [`status::NOT_FOUND`] for an unknown clock,
        /// [`status::INVALID_ARGUMENT`] for a rate of 0 or less.
        fn set_clock(ctx: Ctx, world: WorldHandle, clock: Key, info: In<ClockInfo>) [write(world)];
        /// Since 1.10. Whether a naturally generated `structure` (`minecraft:worldgen/structure`)
        /// covers `pos` (`StructureManager.getStructureWithPieceAt`: inside one of its
        /// pieces), from the structure starts of the loaded chunks (no chunk is loaded or
        /// generated); [`status::NOT_LOADED`] when the chunk at `pos` is not loaded,
        /// [`status::NOT_FOUND`] for an unknown structure.
        fn structure_at(ctx: Ctx, world: WorldHandle, pos: BlockPos, structure: Str) -> Bool [write(world)];
        /// Since 1.17. Shows particles to the players of the world `to` selects, in one call
        /// from any thread (Bukkit's `World.spawnParticle`); where players are comes from what
        /// the world published at the end of its last tick (`players.positions`).
        fn particles(plugin: PluginId, world: WorldHandle, particles: In<ParticleSpec>, to: In<Broadcast>) [global];
        /// Since 1.17. Plays a sound to the players of the world `to` selects, in one call from
        /// any thread (Bukkit's `World.playSound`), placed as `players.positions` publishes
        /// them.
        fn play_sound(plugin: PluginId, world: WorldHandle, sound: In<SoundSpec>, to: In<Broadcast>) [global];
        /// Since 1.18. Plans a feature with [`feature_flag::SEEDED`] on a generator's 3 by 3
        /// chunk area, without touching the live world ([`feature_flag::CAPTURE`] changes
        /// nothing here; servers up to 0.1.0-beta.39 require it). `min` is the lowest block
        /// corner. `states` contains the numeric block states in generator order (X fastest,
        /// then Z, then Y). Returns each position once with its final state, or no blocks if
        /// placement failed.
        /// The feature's `origin` must lie in the middle chunk of the area; outside it, or for
        /// an invalid area, the call answers [`status::INVALID_ARGUMENT`]. Beyond the area the
        /// feature finds air and sets nothing. [`status::NOT_FOUND`] for another feature than
        /// those of `place_feature`. Any feature, on chunks of a world and with its block
        /// entities and entities: `area_feature` of `soulshale.worldgen`.
        fn plan_feature(plugin: PluginId, spec: In<FeatureSpec>, min: BlockPos, states: Items<u32>) -> Each<FeatureBlock> [global];
        /// Since 1.19. Exclusive global callbacks only. Saves this generation. What changed in
        /// the other worlds and the players' data is written with it, so that a crash leaves no
        /// moved item twice; without flush all saves of a tick share that one write.
        /// Without flush, success confirms acceptance. With flush, it confirms the writes.
        fn save_now(ctx: Ctx, world: WorldHandle, flush: Bool) [host];
        /// Since 1.19. Removes this extra world during an exclusive global callback.
        /// With save, all writes of this world must succeed first. Failure leaves the world loaded.
        /// Its folder is free then: nothing writes into it any more, also not after a crash.
        fn unload_now(ctx: Ctx, world: WorldHandle, save: Bool) [host];
        /// Since 1.22. The nanoseconds this callback should use at most from now on, so that the
        /// tick of `world` does not get too long: a plugin that slices long work asks before each
        /// slice. Advice, and only for that: it depends on the machine, so game logic must not.
        ///
        /// In a tick it is 80 % of the tick's length (`/tick rate`), less the time used, the
        /// rest of the world's tick and the server's work after the worlds; less the other
        /// worlds as well where they tick one after another, and less all of them in a global
        /// task, which runs before them. What is still to come counts as the mean of the last 20
        /// ticks, but at least as the last one. Between ticks, and while the empty server is
        /// paused, it is the time until the next tick is due. 0 when the server is late, sprints
        /// or has not ticked yet, and for a world that waits while another one ticks.
        ///
        /// 0 does not mean to do nothing: do one small step per tick, or the work never ends.
        /// The first plugin sees all the time, the next one what is left: take at most half, and
        /// no more than about 25 ms, because light, sending and saving follow in later ticks.
        ///
        /// For callbacks of the world and of the global owner. [`status::WRONG_OWNER`] at once
        /// on every other thread and for another world than the callback's,
        /// [`status::NOT_FOUND`] for a world that is not loaded.
        fn tick_time_left(ctx: Ctx, world: WorldHandle) -> u64 [host];
        /// Since 1.23. Deletes an extra world that is not loaded, for good: its folder and the
        /// undo stores of its trims. `name` is the one `create` takes, also of a world that was
        /// not loaded since the start; handles of the world are refused afterwards. When it
        /// succeeds the world is gone as a whole and its name is free. After an error or a crash
        /// it is there as a whole or gone as a whole.
        ///
        /// [`status::NOT_FOUND`] when no folder holds such a world. [`status::DENIED`], with the
        /// reason in the error, while the world is loaded, opened or unloading (wait until `find`
        /// no longer knows it), while a backup reads the worlds, for the default world and its
        /// dimensions, for a world of the server's configuration ([`world_flag::CONFIGURED`]) and
        /// for a folder with links or another world in it.
        fn delete_world(plugin: PluginId, name: Str) [global];
        /// Since 1.26. Copies the loaded world `world`, any one, to the new extra world `name` (as
        /// `create` takes it) while the worlds tick on and players are in it. The copy shows one
        /// single point in time between two ticks: chunks, entities, points of interest and the
        /// world's own data. It gets a UUID of its own, has no players, and is not loaded:
        /// `create` opens it.
        ///
        /// The call returns at once. The event `WORLD_SNAPSHOT_FINISH` (events 1.90) tells that
        /// the copy is complete, or why there is none. An error, a stop or a crash leaves no part
        /// of it under `name`. Until the event no world unloads (`unload` answers as during a
        /// backup) and a save with `flush` waits for the copy.
        ///
        /// [`status::INVALID_ARGUMENT`] for an invalid name, [`status::NOT_FOUND`] for a world
        /// that is not loaded. [`status::DENIED`], with the reason in the error, for the name of
        /// a world that is there, loaded or not, and while a backup reads the worlds.
        /// [`status::UNSUPPORTED`] while a plugin stores the chunks or the players' data itself.
        fn snapshot(plugin: PluginId, world: WorldHandle, name: Str) [global];
        /// Since 1.27. Gives an extra world that is not loaded the name `to`; both are names as
        /// `create` takes them. It stays an ordinary world, which `create` opens under the new
        /// name; the way back is the same call with the names swapped. It keeps its folder's
        /// place (one of its own, or in the default world), its UUID, its generator and the undo
        /// stores of its trims. Handles of the world are refused afterwards and the name `name`
        /// is free. After an error it is there as before; after a crash the next start finishes
        /// the move, so that it is whole under exactly one of the names.
        ///
        /// What names the world elsewhere keeps the old name: rules of the server's
        /// configuration, the places and respawn points of players, maps, lodestone compasses.
        ///
        /// It waits for the disk a few times: call it from a background task.
        ///
        /// [`status::NOT_FOUND`] when no folder holds the world `name`. [`status::DENIED`], with
        /// the reason in the error, where `delete_world` refuses one of the two names, when there
        /// is something at `to` in either place a world can lie, for a world in a folder of its
        /// own and a `to` with a namespace, and for a world that could not be opened either.
        /// [`status::INVALID_ARGUMENT`] when both names are the same world.
        fn move_world(plugin: PluginId, name: Str, to: Str) [global];
        /// Since 1.30. `respawn_position` without loading a chunk, so it never waits: the same
        /// answers while the chunks within 2 blocks (x and z) of the block of `at` are
        /// loaded, [`status::NOT_LOADED`] while one of them is not. Request those first
        /// (`chunks.request`).
        fn respawn_position_loaded(ctx: Ctx, world: WorldHandle, at: In<Location>, forced: Bool) -> Location [read(world)];
        /// Since 1.31. How long the ticks of the loaded world `world` take: the mean milliseconds
        /// of its last 100 ticks, or of those since it last rested or was loaded. 0 before the
        /// first of them and while it rests, with nobody and nothing in it. Never waits for the
        /// world's tick.
        ///
        /// Worlds can tick at the same time (`performance.tick.parallel-dimensions`) and the
        /// server works outside of them too, so the values do not add up to `mspt` of the server's
        /// information. While the server is paused they stay as they were.
        ///
        /// [`status::NOT_FOUND`] for a world that is not loaded.
        fn tick_time(plugin: PluginId, world: WorldHandle) -> f64 [global];
        /// Since 1.34. The generators plugins registered by name (`slots.register_generator`), in
        /// the order they came. Those of a disabled plugin are not in it. A plugin that loads later
        /// can add more: ask in `enable` or later.
        fn generators(plugin: PluginId) -> Each<GeneratorEntry> [global];
        /// Since 1.34. The time of the last save of the loaded world `world` that is on the disk as a
        /// whole, in milliseconds since the Unix epoch; 0 for none since the world was loaded. What
        /// its chunks and entities were at that time survives a crash of the server.
        ///
        /// It is the time the save took the world, not the one its last file was written. A save
        /// that still runs or failed does not count, nor one that had to leave out a chunk of any
        /// world. The server also saves on its own, as `storage.commit-interval` says, but only
        /// when something changed: an old time does not mean that changes are missing. The players
        /// are saved separately (`PLAYERS_SAVED`).
        ///
        /// [`status::NOT_FOUND`] for a world that is not loaded.
        fn last_save(plugin: PluginId, world: WorldHandle) -> i64 [global];
    }
}

unit!(Worlds);
