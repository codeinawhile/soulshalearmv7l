//! `soulshale.data`: the plugin's configuration, the server's rules, registries, tags, keys and
//! data packs.

use super::prelude::*;

decl! {
    types {
        /// Since 1.7. Changes an entry of a data-driven registry while the server loads its data
        /// packs (`modify_registry`): `json` is the entry as merged from every pack; a handler
        /// writes its replacement to `out` (an empty text: unchanged). An error status keeps
        /// the entry.
        pub type RegistryEntryFn = unsafe extern "C" fn(
            user: *mut c_void,
            registry: Str,
            entry: Str,
            json: Str,
            out: *const TextOut,
        ) -> Status;
    }
    consts {
        /// Flags of [`BlockTypeInfo`].
        pub mod block_type_flag: u32 {
            /// An air block.
            AIR = 1,
            /// Blocks motion (`BlockState.blocksMotion`).
            SOLID = 2,
            /// A redstone conductor (a full, opaque block).
            OCCLUDING = 4,
            /// Ignited by lava.
            FLAMMABLE = 8,
            /// Fire can spread to it (ignite odds above 0).
            BURNABLE = 16,
            /// Falls when unsupported (`Fallable`).
            GRAVITY = 32,
            /// Has a block entity.
            BLOCK_ENTITY = 64,
            /// Replaceable when placing a block.
            REPLACEABLE = 128,
            /// A liquid.
            LIQUID = 256,
            /// Has an item.
            ITEM = 512,
            /// Since 1.2. Collides in some state (Vanilla's `hasCollision`: a block without
            /// `noCollision`), read from the states' collision shapes.
            COLLISION = 1024,
            /// Since 1.4. Using it can do something: its class (or the class it extends)
            /// declares `useWithoutItem` or `useItemOn` (Bukkit's `Material.isInteractable`).
            INTERACTABLE = 2048,
        }
        /// Flags of [`ItemTypeInfo`].
        pub mod item_type_flag: u32 {
            /// Has a default `food` component.
            EDIBLE = 1,
            /// Has a default `jukebox_playable` component (a music disc).
            RECORD = 2,
            /// Has a default `compostable` component.
            COMPOSTABLE = 4,
        }
        /// Flags of [`BlockStateInfo`]. Since 1.1.
        pub mod block_state_flag: u32 {
            /// Ticks randomly (`isRandomlyTicking`).
            RANDOM_TICKS = 1,
            /// Drops only with the correct tool (`requiresCorrectToolForDrops`).
            REQUIRES_TOOL = 2,
            /// Can occlude (`canOcclude`).
            OCCLUDING = 4,
            /// A redstone signal source (`isSignalSource`).
            SIGNAL_SOURCE = 8,
            /// Has an analog output for comparators (`hasAnalogOutputSignal`).
            ANALOG_OUTPUT = 16,
            /// A redstone conductor (`isRedstoneConductor`).
            REDSTONE_CONDUCTOR = 32,
        }
        /// Special values of [`BlockStateFacts::map_rgb`]. Since 1.11.
        pub mod map_rgb: u32 {
            /// The state has no map colour (id 0: air, glass): maps show what is below it.
            NONE = u32::MAX,
        }
        /// How pistons treat a block state (`PushReaction`). Since 1.1.
        pub mod push_reaction: u32 {
            /// Moves with the piston.
            NORMAL = 0,
            /// Breaks and drops.
            DESTROY = 1,
            /// Stops the piston.
            BLOCK = 2,
            /// Pushed, but never pulled.
            PUSH_ONLY = 3,
        }
        /// Vanilla's `MobCategory`, in its order. Since 1.3.
        pub mod mob_category: u32 {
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
            /// `misc`.
            MISC = 7,
        }
        /// What `upgrade_nbt` upgrades. Since 1.9.
        pub mod upgrade_kind: u32 {
            /// An entity with its passengers and everything in it.
            ENTITY = 0,
            /// A block entity with everything in it; its position may be missing.
            BLOCK_ENTITY = 1,
            /// An item stack with everything in it.
            ITEM = 2,
        }
        /// Limits of `upgrade_nbt`. Since 1.9.
        pub mod upgrade_limits: u32 {
            /// The largest record it takes, in bytes. Its result may be larger.
            MAX_NBT = 1 << 21,
        }
        /// The generator of the dimension a chunk of `upgrade_chunk` is of. Since 1.11.
        pub mod chunk_generator: u32 {
            /// Terrain from noise (`minecraft:noise`): the overworld, nether and end of a normal
            /// world.
            NOISE = 0,
            /// A flat world (`minecraft:flat`).
            FLAT = 1,
            /// The debug world of all block states (`minecraft:debug`).
            DEBUG = 2,
        }
        /// Limits of `upgrade_chunk`. Since 1.11.
        pub mod upgrade_chunk_limits: u32 {
            /// The largest chunk it takes, in bytes. Its result may be larger.
            MAX_NBT = 1 << 22,
        }
        /// Flags of [`EntityTypeInfo`]. Since 1.3.
        pub mod entity_type_flag: u32 {
            /// Immune to fire (`fireImmune`).
            FIRE_IMMUNE = 1,
            /// `/summon` can spawn it (`canSummon`).
            SUMMONABLE = 2,
            /// Its size does not scale (`fixed` dimensions).
            FIXED_SIZE = 4,
            /// May spawn far from players (`canSpawnFarFromPlayer`).
            SPAWNS_FAR = 8,
        }
    }
    structs {
        /// Since 1.7. A change of registry entries (`modify_registry`).
        pub struct RegistryModifierSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// The data-driven registry (`minecraft:enchantment`).
            pub registry: Str,
            /// The one entry it changes (`minecraft:sharpness`); empty for every entry.
            pub entry: Str,
            /// Called once per entry.
            pub run: RegistryEntryFn,
            /// Frees `user` when the plugin is unloaded.
            pub drop: Option<DropFn>,
            /// Passed to `run` and `drop`.
            pub user: *mut c_void,
        }
        /// Static facts of an entity type (`entity_type`). Since 1.3.
        pub struct EntityTypeInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// From [`mob_category`].
            pub category: u32,
            /// From [`entity_type_flag`].
            pub flags: u32,
            /// The width of its default dimensions.
            pub width: f32,
            /// The height of its default dimensions.
            pub height: f32,
            /// The eye height of its default dimensions.
            pub eye_height: f32,
        }
        /// Static facts of an attribute (`attribute`). Since 1.3.
        pub struct AttributeInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// Whether clients get its value (`isClientSyncable`).
            pub syncable: u32,
            /// The attribute's own default (`Attribute.getDefaultValue`).
            pub default_value: f64,
            /// The lowest value (`RangedAttribute.minValue`).
            pub min: f64,
            /// The highest value in force (`RangedAttribute.maxValue`; `set_attribute_max`).
            pub max: f64,
        }
        /// Static facts of a block type (`block_type`).
        pub struct BlockTypeInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// Its default block state.
            pub default_state: BlockState,
            /// The number of its block states.
            pub state_count: u32,
            /// Flags from [`block_type_flag`] (of the default state).
            pub flags: u32,
            /// Destroy time (`-1` for unbreakable blocks).
            pub hardness: f32,
            /// Explosion resistance.
            pub blast_resistance: f32,
            /// Friction (slipperiness).
            pub friction: f32,
            /// Speed factor of entities on it.
            pub speed_factor: f32,
            /// Jump factor of entities on it.
            pub jump_factor: f32,
            /// Since 1.8. Its first block state: a type's states have consecutive ids,
            /// `first_state` to `first_state + state_count - 1`.
            pub first_state: BlockState,
        }
        /// Static facts of an item type (`item_type`).
        pub struct ItemTypeInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The default maximum stack size.
            pub max_stack_size: u32,
            /// The default durability, 0 without one.
            pub max_damage: u32,
            /// The default state of the block it places, [`block_state::NONE`] for none.
            pub block_state: BlockState,
            /// Flags from [`item_type_flag`] (of its default components).
            pub flags: u32,
            /// The default rarity: 0 common, 1 uncommon, 2 rare, 3 epic.
            pub rarity: u32,
            /// The `EquipmentSlot` ordinal of the default `equippable` component (mainhand,
            /// offhand, feet, legs, chest, head, body, saddle), `u32::MAX` for none.
            pub equip_slot: u32,
        }
        /// What the server is (`game`). Since 1.8.
        pub struct GameInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The data version of what it saves (`DataVersion`), e.g. 5023.
            pub data_version: i32,
            /// The protocol version of the clients it serves (Minecraft Java Edition).
            pub protocol: i32,
            /// The Minecraft version it implements, e.g. `26.3`.
            pub minecraft: Str,
            /// The server software's name, e.g. `Soulshale`.
            pub brand: Str,
            /// The server software's version.
            pub version: Str,
        }
        /// Static facts of a block state (`block_state_info`), from Vanilla's block data. Since 1.1.
        /// It stays as it is; newer facts are in [`BlockStateFacts`].
        pub struct BlockStateInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// Flags from [`block_state_flag`].
            pub flags: u32,
            /// Light it emits, 0 to 15.
            pub light_emission: u32,
            /// Its map colour id (`MapColor.id`, 0 to 63).
            pub map_color: u32,
            /// From [`push_reaction`].
            pub push_reaction: u32,
            /// Destroy time (`-1` for unbreakable blocks).
            pub destroy_speed: f32,
            /// Volume of its sound type (`SoundType.volume`).
            pub sound_volume: f32,
            /// Pitch of its sound type (`SoundType.pitch`).
            pub sound_pitch: f32,
            /// Its break sound event.
            pub break_sound: Key,
            /// Its step sound event.
            pub step_sound: Key,
            /// Its place sound event.
            pub place_sound: Key,
            /// Its hit sound event.
            pub hit_sound: Key,
            /// Its fall sound event.
            pub fall_sound: Key,
        }
        /// Static facts of consecutive block states (`block_state_facts`), one array per fact.
        /// Entry `i` of an array is about state `first + i`; an array is as long as the caller
        /// wants, and an empty one is skipped. Since 1.11. Later minors append arrays; the host
        /// fills those the caller's `size` covers.
        pub struct BlockStateFacts {
            /// Size of this record in bytes, set by the caller.
            pub size: u32,
            /// The state the arrays begin with.
            pub first: BlockState,
            /// Set by the call: the number of block states. Their ids are 0 to `total - 1`.
            pub total: u32,
            /// How much light the state takes, 0 to 15 (`getLightDampening`): 15 lets none
            /// through (stone), 1 is water and leaves, 0 air and glass. Light loses at least 1
            /// from block to block also where this is 0; only full sky light falls straight down
            /// through such states without a loss.
            ///
            /// For a state whose light depends on its shape (slabs, stairs, snow layers) this is
            /// only what light loses on its way through the open sides. The sides its shape
            /// closes let none through, which the number does not tell: a single slab is 0, a
            /// double slab 15.
            pub light_opacity: ItemsMut<u8>,
            /// The colour of the state's map colour id (`BlockStateInfo::map_color`) as
            /// `0xRRGGBB`: the base colour, before a map shades it by height or water depth.
            /// [`map_rgb::NONE`] for a state without one.
            pub map_rgb: ItemsMut<u32>,
        }
    }
}

output_by_pointer!(
    BlockTypeInfo,
    ItemTypeInfo,
    BlockStateInfo,
    EntityTypeInfo,
    AttributeInfo
);

interface! {
    /// Configuration, rules, registries, tags, keys and data packs.
    pub interface Data = "soulshale.data" (1, 13), export soulshale_data {
        /// Loads `config.toml` from the data folder; writes `defaults` there first when the
        /// file does not exist. Keys are read with the `config_*` functions.
        fn config_load(plugin: PluginId, defaults: Str) [host];
        /// A string value (dotted key, e.g. `messages.join`).
        fn config_string(plugin: PluginId, key: Str) -> Str [host];
        /// An integer value.
        fn config_int(plugin: PluginId, key: Str) -> i64 [host];
        /// A float value (integers are converted).
        fn config_float(plugin: PluginId, key: Str) -> f64 [host];
        /// A boolean value (0 or 1).
        fn config_bool(plugin: PluginId, key: Str) -> Bool [host];
        /// A value as TOML text (also lists and tables).
        fn config_toml(plugin: PluginId, key: Str) -> Str [host];
        /// Sets a key to a value in TOML (`5`, `"text"`, `[1, 2]`); dotted keys create tables.
        fn config_set(plugin: PluginId, key: Str, toml: Str) [host];
        /// Writes the loaded configuration to `config.toml`.
        fn config_save(plugin: PluginId) [host];
        /// The value of a `soulshale.toml` rule as TOML text (e.g.
        /// `chat.max-pending-messages`).
        /// Also in `load`.
        fn server_rule(plugin: PluginId, name: Str) -> Str [global];
        /// The key of a name (`minecraft:stone`; without a namespace `minecraft`): the same key
        /// for the same name until the server stops. Any well-formed name has a key, known to the
        /// game or not.
        fn key(plugin: PluginId, name: Str) -> Key [host];
        /// The name of a key.
        fn key_name(plugin: PluginId, key: Key) -> Str [host];
        /// The entry names of a registry (e.g. `minecraft:enchantment`), static or loaded from
        /// the data packs, in protocol id order; [`status::NOT_FOUND`] for an unknown registry.
        fn registry_entries(plugin: PluginId, registry: Str) -> Each<Str> [global];
        /// The data of an entry of a data-driven registry as loaded from the data packs, as
        /// JSON; [`status::NOT_FOUND`] for an unknown registry or entry. Since 1.5 also the
        /// static facts of entries of three built-in registries: `minecraft:game_rule`
        /// (`{"type": "bool" | "int", "default", "min", "max"}`, the bounds for numbers),
        /// `minecraft:mob_effect` (`{"category": "beneficial" | "harmful" | "neutral",
        /// "color", "instantaneous", "attribute_modifiers": [{"attribute", "id", "amount",
        /// "operation": "add_value" | "add_multiplied_base" | "add_multiplied_total"}]}`, the
        /// amounts for amplifier 0) and `minecraft:game_event` (`{"notification_radius",
        /// "vibration_frequency"}`, 0 for events without one). Since 1.6 also
        /// `minecraft:attribute` (`{"default", "min", "max", "sentiment": "positive" |
        /// "neutral" | "negative"}`), `minecraft:point_of_interest_type` (`{"states": [block
        /// state texts], "max_tickets", "valid_range"}`), `minecraft:item`
        /// (`{"crafting_remainder"}`: the item key, missing for none), `minecraft:block`
        /// (`{"instrument"}`: the note block instrument of its default state, e.g. `"harp"`)
        /// and `minecraft:data_component_type` (`{"persistent"}`: saved with item stacks).
        /// Servers newer than 0.1.0-beta.35 also `minecraft:potion` (`{"effects": [{"id",
        /// "duration", "amplifier", "ambient", "show_particles", "show_icon"}]}`) and
        /// `minecraft:entity_type` (`{"attributes": {attribute key: default base}}`, empty for
        /// a type that is not living).
        fn registry_entry(plugin: PluginId, registry: Str, entry: Str) -> Str [global];
        /// The tag names of a registry in the data packs, after a reload
        /// (`RESOURCES_RELOADED`) those of the new ones.
        fn registry_tags(plugin: PluginId, registry: Str) -> Each<Str> [global];
        /// The entries of a tag of a registry (resolved), after a reload those of the new data
        /// packs; [`status::NOT_FOUND`] for an unknown registry or tag.
        fn tag_entries(plugin: PluginId, registry: Str, tag: Str) -> Each<Str> [global];
        /// The world's `datapacks` folder.
        fn data_pack_dir(plugin: PluginId) -> Str [global];
        /// The selected data packs in load order (`vanilla`, a feature pack's name,
        /// `file/<name>` for a pack in the folder), as in `level.dat`.
        fn data_packs(plugin: PluginId) -> Each<Str> [global];
        /// Static facts of a block type; [`status::NOT_FOUND`] for an unknown block.
        /// Also in `load`.
        fn block_type(plugin: PluginId, block: Key) -> BlockTypeInfo [global];
        /// Static facts of an item type; [`status::NOT_FOUND`] for an unknown item.
        /// Also in `load`.
        fn item_type(plugin: PluginId, item: Key) -> ItemTypeInfo [global];
        /// Since 1.1. Static facts of a block state (light, map colour, piston reaction,
        /// sounds, flags), as `BlockData` reports them.
        /// Also in `load`.
        fn block_state_info(plugin: PluginId, state: BlockState) -> BlockStateInfo [global];
        /// Since 1.3. Static facts of an entity type (`minecraft:entity_type`);
        /// [`status::NOT_FOUND`] for an unknown type.
        /// Also in `load`.
        fn entity_type(plugin: PluginId, kind: Key) -> EntityTypeInfo [global];
        /// Since 1.3. Static facts of an attribute (`minecraft:attribute`);
        /// [`status::NOT_FOUND`] for an unknown attribute.
        /// Also in `load`.
        fn attribute(plugin: PluginId, attribute: Key) -> AttributeInfo [global];
        /// Since 1.7. Changes entries of a data-driven registry before it is frozen (Paper's
        /// `RegistryEntryAddEvent`); in `load` only. Once per server start, after the data
        /// packs (with the plugins' own) are merged, the host calls `run` for the entry (or
        /// every entry) on the starting thread, plugins in load order, each seeing the change
        /// of the one before. A replacement is read like a pack file (broken JSON: a warning,
        /// the entry stays) and its whole data is sent to clients. `/reload` keeps the
        /// registries, like Vanilla, so `run` never runs again. [`status::NOT_FOUND`] for a
        /// registry that is not data-driven.
        fn modify_registry(plugin: PluginId, spec: In<RegistryModifierSpec>) [host];
        /// Since 1.8. What the server is: Minecraft and data version, protocol, its name and
        /// version; one element.
        fn game(plugin: PluginId) -> Each<GameInfo> [host];
        /// Since 1.9. A record of an older data version in this server's format, with all items,
        /// entities, block entities and texts in it; `kind` from [`upgrade_kind`]. `nbt` and the
        /// result are binary NBT (an uncompressed compound with an empty name); a record of the
        /// server's own version is checked like any other and comes back as it was. Data in,
        /// data out: nothing enters a world, and UUIDs stay.
        ///
        /// OK means that every fix the server knows was applied, not that it knows the content:
        /// unknown ids and fields, e.g. of mods, come back unchanged. Below 704 (block entities)
        /// and 705 (entities) that includes everything in a record whose `id` is of a later
        /// version (`minecraft:chest`, then `Chest`): pass the version that saved it.
        ///
        /// [`status::UNSUPPORTED`]: an unknown kind, or a data version below 165 (Minecraft 1.9
        /// has 169; before 1.12 of this interface 1139, Minecraft 1.12) or above the server's.
        /// [`status::INVALID_ARGUMENT`]: no NBT, no `id`, or an
        /// item stack from before 1.20.5 without `Count`. [`status::LIMIT`]: more than
        /// [`upgrade_limits::MAX_NBT`] bytes, more than 32 MiB in memory (estimated as Vanilla
        /// does), or nested deeper than 512 levels; also for the result's depth, and when the
        /// copies some fixes leave behind take more than 8 MiB. [`status::ERROR`]: the system
        /// starts no thread for a deeply nested record now; try again later. Keep the original
        /// on every error.
        ///
        /// The caller waits until it is done: tens of microseconds for a common record, one to
        /// two seconds and 200 MiB of memory for the worst one within the limits, several
        /// seconds on a slow or busy machine. Upgrade at most a few small records in a
        /// callback; whatever comes from players or in bulk belongs into a background task. Any
        /// thread, several at once; also in `load`.
        fn upgrade_nbt(plugin: PluginId, kind: u32, data_version: i32, nbt: Bytes) -> Bytes [global];
        /// Since 1.9. The name a biome of an older data version has now, always with its
        /// namespace (`plains` is `minecraft:plains`). A name no version renamed stays, also
        /// one the server does not know. [`status::INVALID_ARGUMENT`] for text that is no valid
        /// name, [`status::UNSUPPORTED`] for a data version below 1139 (Minecraft 1.12) or above
        /// the server's. Any thread; also in `load`.
        fn upgrade_biome(plugin: PluginId, data_version: i32, biome: Str) -> Str [global];
        /// Since 1.10. This start does not look for `name` in the world's `datapacks` folder, in
        /// `load` only: a pack put there after a server like Paper would have read the folder.
        /// The first reload finds it. A pack the world enabled before is loaded all the same.
        fn defer_data_pack(plugin: PluginId, name: Str) [host];
        /// Since 1.11. Static facts of many block states in one call: how much light each takes
        /// and the RGB value of its map colour ([`BlockStateFacts`]). They never change while the
        /// server runs, so read all states once: a call with empty arrays answers `total`, a
        /// second one fills arrays of that length from state 0. [`status::INVALID_ARGUMENT`] when
        /// an array reaches past the last state, or for a record shorter than that of 1.11;
        /// nothing is written then.
        /// Also in `load`.
        fn block_state_facts(plugin: PluginId, facts: InOut<BlockStateFacts>) [global];
        /// Since 1.11. A chunk record of an older data version (as in `region/` files) in this
        /// server's format, for chunk data a plugin already has, such as its own backups or
        /// schematics; not a way to convert worlds, which the server does itself. The version is
        /// the record's `DataVersion`. `dimension` is the name of the dimension the chunk is of
        /// (`minecraft:overworld`), `generator` the kind of its generator from
        /// [`chunk_generator`]: some fixes depend on them. `nbt` and the result are binary NBT
        /// (an uncompressed compound with an empty name); the result can be several times as
        /// large as `nbt` (35 MiB from 4 MiB). A chunk of the server's own version is checked
        /// like any other and comes back as it was. Data in, data out: nothing enters a world.
        ///
        /// OK means that every fix the server knows was applied, not that it knows everything
        /// in the chunk: unknown blocks, entities and fields, e.g. of mods, come back unchanged,
        /// although the server refuses to load a world with such a chunk. Not in the result:
        /// structures that worlds from before 1.13 keep in `data/`, and entities from 1.17 and
        /// points of interest from 1.14 on, which are records of their own. The shapes of panes,
        /// fences, wires, stairs and double chests from before 1.13 depend on their neighbours;
        /// the result lists their places in `UpgradeData`.
        ///
        /// [`status::UNSUPPORTED`]: an unknown generator, or a `DataVersion` that is missing,
        /// below 1139 (Minecraft 1.12) or above the server's. [`status::INVALID_ARGUMENT`]: no
        /// NBT, no chunk position (`xPos`, `zPos`), no valid dimension name, or a chunk that
        /// does not have the form of its version; the message says where and why.
        /// [`status::LIMIT`]: more than [`upgrade_chunk_limits::MAX_NBT`] bytes, more than 64 MiB
        /// in memory (estimated as Vanilla does), or nested deeper than 512 levels; also for the
        /// result's depth, and when the copies some fixes leave behind take more than 8 MiB or
        /// what old ticks, sections and carving masks become more than 32 MiB.
        /// [`status::ERROR`]: the system starts no thread for a deeply nested chunk now; try
        /// again later. Keep the original on every error.
        ///
        /// The caller waits until it is done: up to about 10 seconds and 350 MiB of memory for the
        /// worst chunks within the limits, longer on a slow or busy machine, and several calls at
        /// once add up. Call it in a background task only, one at a time unless the chunks are
        /// known to be small. Any thread; also in `load`.
        fn upgrade_chunk(plugin: PluginId, dimension: Str, generator: u32, nbt: Bytes) -> Bytes [global];
        /// Since 1.13. Sets the highest value of an attribute (`RangedAttribute.maxValue`) for the
        /// whole server until it stops; `soulshale.toml` keeps its own (`[attributes.max]`). Base
        /// values and modifiers stay as they are, only the value computed from them is limited.
        /// The value of a player follows at once, that of a mob when something changes one of its
        /// attributes. `attribute` answers the new maximum. [`status::NOT_FOUND`] for an unknown
        /// attribute, [`status::INVALID_ARGUMENT`] for a maximum that is not finite or below the
        /// lowest value, which never changes. Any thread; also in `load`.
        fn set_attribute_max(plugin: PluginId, attribute: Key, max: f64) [global];
    }
}

unit!(Data);
