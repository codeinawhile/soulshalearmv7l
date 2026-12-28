//! Worlds: [`World`] for what any thread may do, [`WorldMut`] on the world's owner (blocks,
//! entities, explosions, ray traces, chunks).

use soulshale_abi::blocks::Light;
use soulshale_abi::chunks::chunk_state;
use soulshale_abi::entities::{EntityInfo, SpawnSpec, SpawnedEntity};
use soulshale_abi::worlds::{BorderInfo, ExplosionSpec, RayHit, RaySpec, WeatherInfo, WorldInfo};
use soulshale_abi::{self as abi, Aabb, BlockBox, BlockPos, Location, Uuid, Vec3, WorldHandle};

use crate::ctx::Ctx;
use crate::data_holder::{BlockEntityMut, PluginData};
use crate::error::Result;
use crate::key::Key;
use crate::nbt::Compound;
use crate::new_world::NewWorld;
use crate::props::Props;
use crate::raw;
use crate::text::str;
use crate::value::Value;

/// A loaded world, usable from any thread. A handle of an unloaded world answers `NotFound`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct World(pub WorldHandle);

/// A generator a plugin registered by name ([`World::generators`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredGenerator {
    /// Its full name, to which `:<id>` may be added: `plugin:<name>`. `plugin:bukkit` is the one of
    /// the Open Bukkit Layer, which needs the name of a Bukkit plugin: `bukkit:<Plugin>[:<id>]`.
    pub name: String,
    /// The id of its plugin.
    pub plugin: String,
}

impl World {
    /// Every loaded world.
    pub fn all() -> Result<Vec<World>> {
        let mut worlds: Vec<World> = raw::values(raw::worlds::list)?
            .into_iter()
            .map(World)
            .collect();
        worlds.retain(|world| world.is_loaded());
        Ok(worlds)
    }

    /// [`raw::worlds::list`] names the unloaded worlds too.
    fn is_loaded(self) -> bool {
        let mut loaded = false;
        self.info(|info| loaded = info.flags & abi::worlds::world_flag::LOADED != 0)
            .is_ok()
            && loaded
    }

    /// The loaded world with a dimension key (`minecraft:the_nether`) or a folder name (`world`,
    /// an extra world's folder). The default world's Nether and End also answer to Bukkit's
    /// names, `<level name>_nether` and `<level name>_the_end` (`world_nether`), unless another
    /// world has that name.
    pub fn find(name: &str) -> Result<World> {
        raw::worlds::find(name).map(World)
    }

    /// Creates or loads an extra world (`environment` from [`abi::worlds::environment`]);
    /// it is ready in the next tick. [`NewWorld`] has further settings.
    pub fn create(
        name: &str,
        environment: u32,
        generator: &str,
        seed: Option<i64>,
    ) -> Result<World> {
        let world = NewWorld::new(name)
            .environment(environment)
            .generator(generator);
        seed.map_or(world, |seed| world.seed(seed)).create()
    }

    /// Its dimension key, e.g. `minecraft:the_nether`.
    pub fn dimension(&self) -> Result<String> {
        self.text(|info| info.dimension)
    }

    /// Its folder in the server folder (the default world's for its dimensions). It can be a path
    /// (`world/dimensions/minecraft/arena`): for a name to show use [`World::dimension`].
    pub fn folder(&self) -> Result<String> {
        self.text(|info| info.folder)
    }

    /// Its dimension type key, e.g. `minecraft:overworld`.
    pub fn dimension_type(&self) -> Result<String> {
        self.text(|info| info.dimension_type)
    }

    /// The folder of its chunks (`region/`, `entities/`, `poi/`, `data/`), relative to the server
    /// folder: `world/dimensions/minecraft/overworld`. Empty before the world was first loaded and
    /// on a server before `soulshale.worlds` 1.16.
    pub fn dimension_dir(&self) -> Result<String> {
        const END: usize = std::mem::offset_of!(WorldInfo, dimension_dir) + size_of::<abi::Str>();
        self.text(|info| {
            if info.size as usize >= END {
                info.dimension_dir
            } else {
                abi::Str::EMPTY
            }
        })
    }

    fn text(self, field: impl Fn(&WorldInfo) -> abi::Str) -> Result<String> {
        let mut text = String::new();
        // SAFETY: the host's strings are valid during the push.
        self.info(|info| unsafe { str(field(info)) }.clone_into(&mut text))?;
        Ok(text)
    }

    /// Its dimension, folder, seed and height. For the texts use [`World::dimension`],
    /// [`World::folder`], [`World::dimension_type`] and [`World::dimension_dir`].
    pub fn info(&self, f: impl FnOnce(&WorldInfo)) -> Result<()> {
        let mut f = Some(f);
        raw::worlds::info(self.0, &mut |info| {
            if let Some(f) = f.take() {
                f(info);
            }
        })
    }

    /// Unloads an extra world in one of the next global phases
    /// ([`WorldUnload`](crate::event::WorldUnload)). With `save` its changes are written while the
    /// server ticks on: its files are complete once [`World::find`] no longer
    /// knows it; [`WorldUnloadFailed`](crate::event::WorldUnloadFailed) tells why it stays loaded.
    pub fn unload(&self, save: bool) -> Result<()> {
        raw::worlds::unload(self.0, save)
    }

    /// Deletes an extra world that is not loaded, for good, by the name it was created with, also
    /// one that was not loaded since the start. After [`World::unload`] wait until [`World::find`]
    /// no longer knows it. `NotFound` when there is no such world; `Denied`, with the reason,
    /// while it is loaded or a backup runs, for the default world and for the worlds of
    /// `[extra-worlds]`.
    pub fn delete(name: &str) -> Result<()> {
        raw::worlds::delete_world(name)
    }

    /// Copies this loaded world to the new extra world `name` while it ticks on with its players:
    /// one single point in time of its chunks, entities and data. Returns at once;
    /// [`WorldSnapshotFinish`](crate::event::WorldSnapshotFinish) tells that the copy is complete,
    /// so that [`World::create`] can open it, or why there is none. `Denied`, with the reason,
    /// when there is a world `name` and while a backup runs; `Unsupported` while a plugin stores
    /// the chunks or the players' data. Since `soulshale.worlds` 1.26.
    pub fn snapshot(&self, name: &str) -> Result<()> {
        raw::worlds::snapshot(self.0, name)
    }

    /// Gives an extra world that is not loaded another name, for example to keep it instead of
    /// deleting it: `World::move_to("arena", "arena-kept")`, and back with the names swapped. Both
    /// are names as for [`World::create`], which also opens it under the new one. Its UUID, its
    /// generator and what `/trim undo` can put back stay. The places of players, maps, lodestone
    /// compasses and the server's configuration keep the old name.
    ///
    /// `Denied`, with the reason, where [`World::delete`] refuses one of the names and when there
    /// is something called `to` already. It waits for the disk a few times: call it in
    /// [`scheduler::run_async`](crate::scheduler::run_async). Since `soulshale.worlds` 1.27.
    pub fn move_to(name: &str, to: &str) -> Result<()> {
        raw::worlds::move_world(name, to)
    }

    /// How long its ticks take: the mean milliseconds of its last 100 ticks, 0 while it rests with
    /// nobody and nothing in it. Never waits for the world. Worlds can tick at the same time, so
    /// the values do not add up to the server's `mspt`. Since `soulshale.worlds` 1.31.
    pub fn tick_time(&self) -> Result<f64> {
        raw::worlds::tick_time(self.0)
    }

    /// The time of its last save that is on the disk as a whole, in milliseconds since the Unix
    /// epoch; `None` for none since it was loaded. What its chunks and entities were then survives
    /// a crash of the server. A save that still runs or failed does not count, and without changes
    /// the server does not save again, so an old time does not mean that changes are missing.
    /// Players are saved separately ([`event::PlayersSaved`](crate::event::PlayersSaved)). Since
    /// `soulshale.worlds` 1.34.
    pub fn last_save(&self) -> Result<Option<i64>> {
        let millis = raw::worlds::last_save(self.0)?;
        Ok(Some(millis).filter(|&millis| millis > 0))
    }

    /// The generators plugins registered by name, each as [`NewWorld::generator`](crate::NewWorld::generator)
    /// takes it, for example to let somebody choose one for a new world. Those of a disabled plugin
    /// are not in it. Ask in `enable` or later, when every plugin is loaded. Since
    /// `soulshale.worlds` 1.34.
    pub fn generators() -> Result<Vec<RegisteredGenerator>> {
        let mut found = Vec::new();
        raw::worlds::generators(&mut |entry: &abi::worlds::GeneratorEntry| {
            let [name, plugin] = [entry.name, entry.plugin].map(crate::text::string);
            found.push(RegisteredGenerator { name, plugin });
        })?;
        Ok(found)
    }

    /// Its time of day in ticks.
    pub fn time(&self) -> Result<i64> {
        raw::worlds::time(self.0)
    }

    /// Sets its time of day.
    pub fn set_time(&self, time: i64) -> Result<()> {
        raw::worlds::set_time(self.0, time)
    }

    /// Its weather.
    pub fn weather(&self) -> Result<WeatherInfo> {
        raw::worlds::weather(self.0)
    }

    /// Sets its weather ([`abi::worlds::weather`]) for a duration (0: random).
    pub fn set_weather(&self, weather: u32, duration_ticks: i32) -> Result<()> {
        raw::worlds::set_weather(self.0, weather, duration_ticks)
    }

    /// A game rule as text.
    pub fn game_rule(&self, rule: &str) -> Result<String> {
        raw::worlds::game_rule(self.0, rule)
    }

    /// Sets a game rule.
    pub fn set_game_rule(&self, rule: &str, value: &str) -> Result<()> {
        raw::worlds::set_game_rule(self.0, rule, value)
    }
}

/// A block state as a number of this server run (`blocks.parse_state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct BlockState(pub abi::BlockState);

impl BlockState {
    /// No state (outside loaded chunks).
    pub const NONE: BlockState = BlockState(abi::block_state::NONE);

    /// The state of a text: `minecraft:oak_log[axis=y]`; `stone` is its default state.
    pub fn parse(text: &str) -> Result<BlockState> {
        raw::blocks::parse_state(text).map(BlockState)
    }

    /// The state as text.
    pub fn text(self) -> Result<String> {
        raw::blocks::state_text(self.0)
    }

    /// Its block type.
    pub fn kind(self) -> Result<Key> {
        raw::blocks::state_type(self.0).map(Key::from_raw)
    }

    /// Its properties and their values (Bukkit's `BlockData`): `[("axis", "y")]`, in the
    /// block's order.
    pub fn properties(self) -> Result<Vec<(String, String)>> {
        let text = self.text()?;
        Ok(split_state(&text)
            .1
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect())
    }

    /// The value of one property; none for a property the block does not have.
    pub fn property(self, name: &str) -> Result<Option<String>> {
        let text = self.text()?;
        Ok(split_state(&text)
            .1
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_owned()))
    }

    /// The same block with one property changed (`with_property("axis", "x")`);
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for a property or
    /// value the block does not have.
    pub fn with_property(self, name: &str, value: &str) -> Result<BlockState> {
        let text = self.text()?;
        let (block, props) = split_state(&text);
        let mut found = false;
        let props: Vec<String> = props
            .map(|(k, v)| {
                if k == name {
                    found = true;
                    format!("{k}={value}")
                } else {
                    format!("{k}={v}")
                }
            })
            .collect();
        if !found {
            return Err(crate::Error::new(
                crate::ErrorCode::InvalidArgument,
                format!("{block} has no property {name}"),
            ));
        }
        BlockState::parse(&format!("{block}[{}]", props.join(",")))
    }

    /// The state mirrored and then rotated, as in a placed structure template: `rotation` from
    /// [`abi::structures::rotation`], `mirror` from [`abi::structures::mirror`]. Block entity
    /// data is not part of a state. [`raw::blocks::transform_states`] turns a whole palette in
    /// one call.
    pub fn transformed(self, rotation: u32, mirror: u32) -> Result<BlockState> {
        let mut out = [self.0];
        raw::blocks::transform_states(&[self.0], rotation, mirror, &mut out)?;
        Ok(BlockState(out[0]))
    }

    /// How much light the state takes, 0 (air, glass) to 15 (stone). A slab, stairs or another
    /// state whose light depends on its shape tells only what light loses through its open sides,
    /// not which sides it closes ([`abi::data::BlockStateFacts::light_opacity`]).
    /// [`light_opacities`](crate::light_opacities) reads all states in one call.
    pub fn light_opacity(self) -> Result<u8> {
        let mut out = [0];
        crate::data::block_state_facts(self, &mut out, &mut [])?;
        Ok(out[0])
    }

    /// The state's colour on maps before they shade it, `None` for a state maps look through (air,
    /// glass). [`map_colors`](crate::map_colors) reads all states in one call.
    pub fn map_color(self) -> Result<Option<crate::Color>> {
        let mut out = [0];
        crate::data::block_state_facts(self, &mut [], &mut out)?;
        Ok(crate::data::map_color(out[0]))
    }
}

/// The block and the properties of a state's text (`minecraft:oak_log[axis=y]`).
fn split_state(text: &str) -> (&str, impl Iterator<Item = (&str, &str)>) {
    let (block, props) = text.split_once('[').unwrap_or((text, ""));
    let props = props
        .trim_end_matches(']')
        .split(',')
        .filter_map(|p| p.split_once('='));
    (block, props)
}

/// A world on the owner of the context.
#[derive(Clone, Copy, Debug)]
pub struct WorldMut<'c> {
    pub(crate) ctx: &'c Ctx<'c>,
    pub(crate) world: WorldHandle,
}

impl Props for WorldMut<'_> {
    fn prop(&self, prop: u32) -> Result<Value> {
        // SAFETY: the host has just written the value.
        raw::worlds::prop(self.ctx, self.world, prop).map(|v| unsafe { Value::from_raw(&v) })
    }

    fn set_prop(&self, prop: u32, value: &Value) -> Result<()> {
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::worlds::set_prop(self.ctx, self.world, prop, &value.to_raw()) }
    }
}

/// The record of an entity to spawn, which borrows the SNBT.
pub(crate) fn spawn_spec(kind: Key, at: Vec3, (yaw, pitch): (f32, f32), nbt: &str) -> SpawnSpec {
    SpawnSpec {
        size: abi::size_of::<SpawnSpec>(),
        kind: kind.raw(),
        pos: at,
        yaw,
        pitch,
        nbt: abi::Str::new(nbt),
    }
}

impl<'c> WorldMut<'c> {
    pub(crate) fn new(ctx: &'c Ctx<'c>, world: WorldHandle) -> Self {
        WorldMut { ctx, world }
    }

    pub(crate) fn ctx(&self) -> &'c Ctx<'c> {
        self.ctx
    }

    /// The world for calls from any thread.
    pub fn world(&self) -> World {
        World(self.world)
    }

    /// How long this callback should go on at most, so that the world's tick does not get too
    /// long (`soulshale.worlds` 1.22): for slicing long work, never for game logic. Advice: take
    /// at most half of it and no more than about 25 ms, and do one small step per tick also at
    /// zero. In callbacks of this world and of the global owner; elsewhere it fails with
    /// [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner).
    pub fn tick_time_left(&self) -> Result<std::time::Duration> {
        raw::worlds::tick_time_left(self.ctx, self.world).map(std::time::Duration::from_nanos)
    }

    /// The block state at a position. Fails with
    /// [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) outside loaded chunks, also when the
    /// chunk was unloaded before a delayed task runs; [`WorldMut::blocks`] reads
    /// [`BlockState::NONE`] there.
    pub fn block(&self, pos: BlockPos) -> Result<BlockState> {
        raw::blocks::get(self.ctx, self.world, pos).map(BlockState)
    }

    /// Sets a block with Vanilla's updates; whether it changed. Fails with
    /// [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) outside loaded chunks.
    pub fn set_block(&self, pos: BlockPos, state: BlockState) -> Result<bool> {
        raw::blocks::set(
            self.ctx,
            self.world,
            pos,
            state.0,
            abi::blocks::set_mode::UPDATE,
        )
    }

    /// Sets a block without physics (no updates of neighbours, no `onPlace` of the new block).
    /// Fails with [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) outside loaded chunks.
    pub fn set_block_quietly(&self, pos: BlockPos, state: BlockState) -> Result<bool> {
        raw::blocks::set(
            self.ctx,
            self.world,
            pos,
            state.0,
            abi::blocks::set_mode::NO_PHYSICS,
        )
    }

    /// Sets a block together with the data of its block entity (a chest with its items, a sign
    /// with its text) before neighbours are updated; whether it did. `data` replaces the entries
    /// it names. A container that stood there does not drop its contents, they are replaced.
    ///
    /// `id`, `x`, `y` and `z` in `data` are ignored: data read from a block can be written back as
    /// they are. What an entry leaves out gets its default (a sign with only its lines is black).
    /// Data the block would not keep, such as an unknown entry or two stacks in one slot, fail with
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) and a message that names
    /// the entry; nothing is set then. `false`: the position is above or
    /// below the world.
    pub fn set_block_with_data(
        &self,
        pos: BlockPos,
        state: BlockState,
        data: &Compound,
    ) -> Result<bool> {
        let nbt = data.to_bytes();
        let spec = abi::blocks::BlockUpdate {
            size: abi::size_of::<abi::blocks::BlockUpdate>(),
            state: state.0,
            mode: abi::blocks::set_mode::UPDATE,
            force: 1,
            identity: 0,
            nbt: abi::Bytes::new(&nbt),
            remove: abi::Items::EMPTY,
        };
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::blocks::update_state(self.ctx, self.world, pos, &spec) }
    }

    /// Runs a command line (without `/`) now on this world as `sender` (the console: on the
    /// overworld) and tells how it ended: whether it parsed, its successes and result value.
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for a
    /// [`Sender::Unknown`](crate::command::Sender::Unknown): nothing runs.
    pub fn run_command(
        &self,
        sender: crate::command::Sender,
        line: &str,
    ) -> Result<abi::commands::CommandResult> {
        use abi::commands::sender as kind;
        let none = Uuid::from_u128(0);
        let mut answer = 0;
        let (kind, entity, pos) = match sender {
            crate::command::Sender::Console => (
                kind::CONSOLE,
                none,
                Vec3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            ),
            crate::command::Sender::Player(uuid) => (
                kind::PLAYER,
                uuid,
                Vec3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            ),
            crate::command::Sender::Entity(uuid) => (
                kind::ENTITY,
                uuid,
                Vec3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            ),
            crate::command::Sender::CommandBlock(_, pos) => (kind::COMMAND_BLOCK, none, pos),
            crate::command::Sender::Program(program) => {
                answer = program.id();
                let pos = Vec3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                };
                (kind::PROGRAM, none, pos)
            }
            crate::command::Sender::Unknown(_) => {
                return Err(crate::Error::new(
                    crate::ErrorCode::InvalidArgument,
                    "a sender of an unknown kind cannot run commands",
                ));
            }
        };
        let sender = abi::commands::Sender {
            size: abi::size_of::<abi::commands::Sender>(),
            kind,
            entity,
            world: self.world,
            pos,
            answer,
            typed: abi::commands::typed::UNKNOWN,
        };
        raw::commands::run(self.ctx, self.world, &sender, line)
    }

    /// The states of a box, x fastest, then z, then y; [`BlockState::NONE`] outside loaded chunks.
    pub fn blocks(&self, area: BlockBox) -> Result<Vec<abi::BlockState>> {
        let volume = area_volume(area);
        let mut out = vec![abi::block_state::NONE; volume];
        raw::blocks::get_box(self.ctx, self.world, area, &mut out)?;
        Ok(out)
    }

    /// Sets the states of a box (order as [`WorldMut::blocks`]); how many changed. Positions
    /// outside loaded chunks are skipped. [`WorldMut::set_blocks_as`] names the edit.
    pub fn set_blocks(&self, area: BlockBox, states: &[abi::BlockState]) -> Result<u64> {
        raw::blocks::set_box(
            self.ctx,
            self.world,
            area,
            states,
            abi::blocks::set_mode::UPDATE,
        )
    }

    /// A block entity's data as SNBT.
    pub fn block_entity(&self, pos: BlockPos) -> Result<String> {
        raw::blocks::entity_nbt(self.ctx, self.world, pos)
    }

    /// Merges SNBT into a block entity's data.
    pub fn merge_block_entity(&self, pos: BlockPos, snbt: &str) -> Result<()> {
        raw::blocks::merge_entity_nbt(self.ctx, self.world, pos, snbt)
    }

    /// The block entity at a position, with its persistent data ([`crate::DataHolder`]).
    pub fn block_entity_at(&self, pos: BlockPos) -> BlockEntityMut<'c> {
        BlockEntityMut::new(self.ctx, self.world, pos)
    }

    /// The world's plugin data ([`crate::DataHolder`]; Paper's `World` container).
    pub fn world_data(&self) -> PluginData<'c> {
        PluginData::new(self.ctx, self.world, abi::worlds::data_scope::WORLD, 0, 0)
    }

    /// The plugin data of a loaded chunk ([`crate::DataHolder`]; Paper's `Chunk` container).
    pub fn chunk_data(&self, x: i32, z: i32) -> PluginData<'c> {
        PluginData::new(self.ctx, self.world, abi::worlds::data_scope::CHUNK, x, z)
    }

    /// The biome at a position.
    pub fn biome(&self, pos: BlockPos) -> Result<Key> {
        raw::blocks::biome(self.ctx, self.world, pos).map(Key::from_raw)
    }

    /// Sets the biome of a box.
    pub fn set_biome(&self, area: BlockBox, biome: Key) -> Result<()> {
        raw::blocks::set_biome(self.ctx, self.world, area, biome.raw())
    }

    /// The light at a position.
    pub fn light(&self, pos: BlockPos) -> Result<Light> {
        raw::blocks::light(self.ctx, self.world, pos)
    }

    /// Spawns an entity of a type with optional SNBT; its UUID.
    pub fn spawn(&self, kind: Key, at: Vec3, yaw: f32, pitch: f32, nbt: &str) -> Result<Uuid> {
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe {
            raw::entities::spawn(
                self.ctx,
                self.world,
                &spawn_spec(kind, at, (yaw, pitch), nbt),
            )
        }
    }

    /// Spawns the mob of a `draft` made with
    /// [`raw::entities::prepare_mob`](crate::raw::entities::prepare_mob), which ends the draft.
    /// `kind` is the draft's, and the SNBT names the mob's UUID (`{UUID:[I;1,2,3,4]}`) and may
    /// hold more data but no passengers.
    pub fn spawn_prepared(
        &self,
        draft: u64,
        kind: Key,
        at: Vec3,
        yaw: f32,
        pitch: f32,
        nbt: &str,
    ) -> Result<Uuid> {
        let spec = spawn_spec(kind, at, (yaw, pitch), nbt);
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::entities::spawn_prepared(self.ctx, self.world, draft, &spec) }
    }

    /// The entities of a box with their whole data and passengers as one list (binary NBT, form
    /// and limits at [`raw::entities::read_box`](crate::raw::entities::read_box)), for a copy, a
    /// move or an undo. An error instead of a part of them: `Limit` above `max` entities or
    /// 16 MiB, `NotLoaded` while a chunk or its entities are missing. `WrongOwner` in an event
    /// while the world ticks, such as [`ChunkLoad`](crate::event::ChunkLoad), although
    /// [`WorldMut::spawn`] works there: run a task of the world
    /// ([`scheduler::run_on`](crate::scheduler::run_on)).
    pub fn read_entity_list(&self, area: Aabb, max: u32) -> Result<Vec<u8>> {
        raw::entities::read_box(self.ctx, self.world, area, max)
    }

    /// Spawns the entities of a list moved by whole blocks and tells what became of each
    /// ([`abi::entities::spawn_result`]). They get new UUIDs, or with
    /// [`KEEP_UUIDS`](abi::entities::spawn_list_flag::KEEP_UUIDS) those of the list.
    /// `WrongOwner` in a [`ChunkLoad`](crate::event::ChunkLoad) handler, as for
    /// [`WorldMut::read_entity_list`].
    pub fn spawn_entity_list(
        &self,
        list: &[u8],
        offset: BlockPos,
        flags: u32,
    ) -> Result<Vec<SpawnedEntity>> {
        raw::values(|out| raw::entities::spawn_list(self.ctx, self.world, list, offset, flags, out))
    }

    /// Removes entities; how many there were. With
    /// [`DISCARD_CONTENTS`](abi::entities::remove_list_flag::DISCARD_CONTENTS) chest minecarts
    /// and chest boats drop nothing: what they hold is in the list read before. `WrongOwner` in a
    /// [`ChunkLoad`](crate::event::ChunkLoad) handler, as for [`WorldMut::read_entity_list`].
    pub fn remove_entity_list(&self, entities: &[Uuid], flags: u32) -> Result<u32> {
        raw::entities::remove_list(self.ctx, self.world, entities, flags)
    }

    /// Whether an entity that left this world with its chunk is still the same one: the plugin
    /// watched its removal (`entities.watch_removal`), and the chunk stayed in memory. It is
    /// stored there ([`remove_unloaded`](Self::remove_unloaded)) or back in the world.
    pub fn is_unloaded(&self, entity: Uuid) -> Result<bool> {
        raw::entities::is_unloaded(self.ctx, self.world, entity)
    }

    /// Removes such an entity from the saved entities of its chunk without loading the chunk, so it
    /// does not come back. Whether it was there.
    pub fn remove_unloaded(&self, entity: Uuid) -> Result<bool> {
        raw::entities::remove_unloaded(self.ctx, self.world, entity)
    }

    /// Runs `change` with such an entity in the world, though its chunk is not loaded, and stores
    /// it again as it is then. `None` when it was not there.
    pub fn change_unloaded<R>(
        &self,
        entity: Uuid,
        change: impl FnOnce(&Self) -> R,
    ) -> Result<Option<R>> {
        if !raw::entities::open_unloaded(self.ctx, self.world, entity)? {
            return Ok(None);
        }
        let result = change(self);
        raw::entities::close_unloaded(self.ctx, self.world, entity)?;
        Ok(Some(result))
    }

    /// Entities within a radius (`kind` [`Key::NONE`] for every type).
    pub fn entities_near(&self, center: Vec3, radius: f64, kind: Key) -> Result<Vec<Uuid>> {
        raw::values(|out| {
            raw::entities::near(self.ctx, self.world, center, radius, kind.raw(), out)
        })
    }

    /// Entities in a box, with their position, rotation and type.
    pub fn entities_in(&self, area: Aabb, kind: Key) -> Result<Vec<EntityInfo>> {
        raw::values(|out| raw::entities::in_box(self.ctx, self.world, area, kind.raw(), out))
    }

    /// Its spawn point.
    pub fn spawn_point(&self) -> Result<Location> {
        raw::worlds::spawn(self.ctx, self.world)
    }

    /// Sets its spawn point.
    pub fn set_spawn_point(&self, to: &Location) -> Result<()> {
        raw::worlds::set_spawn(self.ctx, self.world, to)
    }

    /// Where a player with the respawn point `at` (its block, yaw and pitch) respawns: beside
    /// its bed or charged respawn anchor, or there if the point is `forced`, as `/spawnpoint`
    /// sets it. [`ErrorCode::NotFound`](crate::ErrorCode::NotFound) when nobody can respawn
    /// there. Loads no chunk: [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) while one
    /// within 2 blocks (x and z) is missing, so ask in the task of [`World::request_chunk`].
    /// `raw::worlds::respawn_position` loads them and waits for it.
    pub fn respawn_position_loaded(&self, at: &Location, forced: bool) -> Result<Location> {
        raw::worlds::respawn_position_loaded(self.ctx, self.world, at, forced)
    }

    /// Its border.
    pub fn border(&self) -> Result<BorderInfo> {
        raw::worlds::border(self.ctx, self.world)
    }

    /// Changes its border.
    pub fn set_border(&self, border: &BorderInfo) -> Result<()> {
        raw::worlds::set_border(self.ctx, self.world, border)
    }

    /// An explosion (`flags` from [`abi::worlds::explode_flag`]).
    pub fn explode(&self, center: Vec3, radius: f32, flags: u32, source: Uuid) -> Result<()> {
        let spec = ExplosionSpec {
            size: soulshale_abi::size_of::<ExplosionSpec>(),
            center,
            radius,
            flags,
            source,
        };
        raw::worlds::explode(self.ctx, self.world, &spec)
    }

    /// A ray trace (`flags` from [`abi::worlds::raytrace_flag`]).
    pub fn raytrace(&self, from: Vec3, to: Vec3, flags: u32, ignore: Uuid) -> Result<RayHit> {
        let spec = RaySpec {
            size: soulshale_abi::size_of::<RaySpec>(),
            from,
            to,
            flags,
            ignore,
        };
        raw::worlds::raytrace(self.ctx, self.world, &spec)
    }

    /// Whether a chunk is loaded (and how far: [`abi::chunks::chunk_state`]).
    pub fn chunk_state(&self, x: i32, z: i32) -> Result<u32> {
        raw::chunks::state(self.ctx, self.world, x, z)
    }

    /// Whether a chunk is loaded.
    pub fn is_chunk_loaded(&self, x: i32, z: i32) -> Result<bool> {
        Ok(self.chunk_state(x, z)? != chunk_state::UNLOADED)
    }

    /// Whether the entities of a chunk are in the world. They can come up to a few ticks after
    /// its blocks (in the task of [`World::request_chunk`]): entities read before that are
    /// missing, not gone. `false` also for a chunk that is not loaded;
    /// [`EntitiesLoad`](crate::event::EntitiesLoad) tells when they come.
    pub fn are_entities_loaded(&self, x: i32, z: i32) -> Result<bool> {
        raw::chunks::entities_loaded(self.ctx, self.world, x, z)
    }

    /// Loads (or generates) a chunk now, on this owner.
    pub fn load_chunk(&self, x: i32, z: i32) -> Result<()> {
        raw::chunks::load(self.ctx, self.world, x, z)
    }

    /// Keeps a chunk loaded or lets it go.
    pub fn set_force_loaded(&self, x: i32, z: i32, loaded: bool) -> Result<()> {
        raw::chunks::set_force_loaded(self.ctx, self.world, x, z, loaded)
    }

    /// What keeps chunks of this world loaded besides its players: force-loaded chunks, each
    /// plugin by its id, chunks kept for a time, and portals and ender pearls. Loads nothing.
    /// Since `soulshale.chunks` 1.17.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner) in an event or a command that lends
    /// only the world's level: ask in a task.
    pub fn chunk_holds(&self) -> Result<Vec<HeldChunks>> {
        let mut out = Vec::new();
        raw::chunks::holds(self.ctx, self.world, &mut |hold| {
            out.push(HeldChunks {
                kind: hold.kind,
                plugin: Some(crate::text::string(hold.plugin)).filter(|id| !id.is_empty()),
                chunks: hold.chunks,
            });
        })?;
        Ok(out)
    }

    /// Whether each of `chunks` (x and z, loaded or not) is on disk with everything that changed
    /// in it so far, its blocks, block entities and entities, so it survives a kill of the
    /// server. Answers at once and saves nothing. Before a plugin deletes data of its own that
    /// could repair the chunks (a building it moved), it asks this every few seconds until all
    /// are `true`; a later change makes the next answer `false` until it is saved too. At most
    /// [`abi::chunks::chunk_limits::MAX_ON_DISK_BATCH`] chunks per call, one call for many is
    /// much cheaper than many calls. What it does not cover: `on_disk` of [`abi::chunks`].
    pub fn chunks_on_disk(&self, chunks: &[(i32, i32)]) -> Result<Vec<bool>> {
        let mut out = vec![0; chunks.len()];
        raw::chunks::on_disk(self.ctx, self.world, &pack_chunks(chunks), &mut out)?;
        Ok(out.into_iter().map(|on_disk| on_disk != 0).collect())
    }

    /// A mark of this moment for [`chunks_on_disk_since`](Self::chunks_on_disk_since), for this
    /// world until it unloads (`soulshale.chunks` 1.15).
    pub fn save_mark(&self) -> Result<SaveMark> {
        raw::chunks::save_mark(self.ctx, self.world).map(SaveMark)
    }

    /// Whether each of `chunks` (x and z, loaded or not) is on disk as it was at `mark` or later,
    /// so it survives a kill of the server. Unlike [`chunks_on_disk`](Self::chunks_on_disk) it also
    /// gets `true` for a chunk that changes all the time, such as one with a redstone clock. A
    /// plugin takes the mark after its own change and asks every few seconds until all are `true`.
    /// Answers at once and saves nothing. At most
    /// [`abi::chunks::chunk_limits::MAX_ON_DISK_BATCH`] chunks per call.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for a mark of another world
    /// or from before this one loaded.
    pub fn chunks_on_disk_since(&self, mark: SaveMark, chunks: &[(i32, i32)]) -> Result<Vec<bool>> {
        let mut out = vec![0; chunks.len()];
        let packed = pack_chunks(chunks);
        raw::chunks::on_disk_since(self.ctx, self.world, mark.0, &packed, &mut out)?;
        Ok(out.into_iter().map(|on_disk| on_disk != 0).collect())
    }

    /// Whether a loaded chunk is saved (`soulshale.chunks` 1.11): with `false` nothing writes it any
    /// more, neither autosave, `/save-all`, its unload, the world's unload nor the server's stop,
    /// for terrain that its generator makes again at any time. It ends when the chunk unloads, not
    /// when the plugin is disabled, and **everything in the chunk is lost then**: blocks,
    /// containers, items players carried in, pets, vehicles, and what other plugins changed. `true`
    /// saves it again, with everything in it.
    ///
    /// `Ok(false)`, and no change: the chunk was saved before or may be right now, and its old
    /// record would bring back what players took from it since. Mark new chunks in the
    /// [`ChunkLoad`](crate::event::ChunkLoad) that generated them
    /// ([`ChunkEvent::generated`](crate::event::ChunkEvent::generated)), also in one that cannot
    /// write blocks: what changed before the call is lost too.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) for a chunk that is not loaded,
    /// [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner) in an event that lends the world for
    /// reading only.
    pub fn set_chunk_persistent(&self, x: i32, z: i32, persistent: bool) -> Result<bool> {
        raw::chunks::set_persistent(self.ctx, self.world, x, z, persistent)
    }

    /// Keeps a chunk loaded for `ticks` ticks from now on, its blocks ticking but not its entities.
    /// Another call sets the time anew, for all plugins together; 0 or unloading the chunk ends it.
    pub fn keep_chunk_loaded(&self, x: i32, z: i32, ticks: u32) -> Result<()> {
        raw::chunks::keep_loaded(self.ctx, self.world, x, z, ticks)
    }

    /// Leaves a loaded chunk out of the saves until something in it changes
    /// (`soulshale.chunks` 1.16), for terrain that its generator makes again at any time. From the
    /// first change on it is saved as always, whole and in the same save as the change: a block, a
    /// container, an entity in the chunk, what a plugin writes. Only light does not count. Call it in
    /// the [`ChunkLoad`](crate::event::ChunkLoad) that generated the chunk, before writing there; it
    /// works in each, also in one that cannot write blocks. Not for generators whose terrain reaches into
    /// neighbouring chunks: a tree can be cut at the border of a saved chunk after an update.
    ///
    /// `Ok(false)`, and no change: as with [`set_chunk_persistent`](Self::set_chunk_persistent), or
    /// anything in the chunk changed since it was generated, also in the same tick, or it started
    /// with animals or was generated before this tick. It is saved as always then.
    ///
    /// # Errors
    ///
    /// As [`set_chunk_persistent`](Self::set_chunk_persistent).
    pub fn save_chunk_from_first_change(&self, x: i32, z: i32) -> Result<bool> {
        raw::chunks::save_from_first_change(self.ctx, self.world, x, z)
    }

    /// Captures a chunk for reading on another thread ([`ChunkCapture::read`]): a loaded one
    /// as it is now with its current block entities (the blocks are a shared copy, only the
    /// block entities are copied here), any other as it was last saved.
    pub fn capture_chunk(&self, x: i32, z: i32) -> Result<ChunkCapture> {
        raw::chunks::capture(self.ctx, self.world, x, z).map(ChunkCapture)
    }
}

impl World {
    /// [`WorldMut::capture_chunk`] of many chunks from a thread the plugin started itself (never
    /// from a callback or a [`scheduler::run_async`](crate::scheduler::run_async) task, where it
    /// fails with [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner)): one task on the world's owner captures them all between its ticks
    /// while this call waits. At most [`abi::chunks::chunk_limits::MAX_CAPTURE_BATCH`] chunks.
    pub fn capture_chunks(&self, chunks: &[(i32, i32)]) -> Result<Vec<ChunkCapture>> {
        let packed = pack_chunks(chunks);
        let mut handles = vec![0u64; packed.len()];
        raw::chunks::capture_queued(self.0, &packed, &mut handles)?;
        Ok(handles.into_iter().map(ChunkCapture).collect())
    }

    /// Loads a chunk without waiting, from any thread (also the plugin's own): the world loads
    /// it in its parallel chunk pipeline after the chunks its players need, and with `generate`
    /// generates (and later saves) it when it never was, as Vanilla does. `f` runs once on the
    /// chunk's owner when the request ended, while the chunk is held loaded; it is not loaded
    /// then when it was never generated to the end (without `generate`) or could not be read.
    /// An open request does not keep the world from unloading: once the world is gone, `f` runs on
    /// the global owner, where every call on the world fails. Dropped unrun with the plugin.
    pub fn request_chunk(
        &self,
        x: i32,
        z: i32,
        generate: bool,
        f: impl FnOnce(&Ctx<'_>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        crate::scheduler::request_chunk(self.0, (x, z), generate_flag(generate), f).map(drop)
    }

    /// [`World::request_chunk`] that keeps the chunk loaded after `f` until the returned
    /// [`ChunkHold`] is dropped, for an edit that reads the chunk, computes on other threads and
    /// writes it some ticks later. The hold alone lets nothing in the chunk tick. When the request
    /// ends without the chunk, nothing is held. At most
    /// [`abi::chunks::chunk_limits::MAX_HOLDS`] holds per plugin, else
    /// [`ErrorCode::Limit`](crate::ErrorCode::Limit): release some first.
    pub fn hold_chunk(
        &self,
        x: i32,
        z: i32,
        generate: bool,
        f: impl FnOnce(&Ctx<'_>) -> Result<()> + Send + 'static,
    ) -> Result<ChunkHold> {
        let flags = generate_flag(generate) | abi::chunks::chunk_request_flag::HOLD;
        crate::scheduler::request_chunk(self.0, (x, z), flags, f).map(ChunkHold)
    }
}

/// Chunks as Vanilla's `ChunkPos.toLong`.
fn pack_chunks(chunks: &[(i32, i32)]) -> Vec<i64> {
    chunks
        .iter()
        .map(|&(x, z)| (i64::from(x) & 0xFFFF_FFFF) | (i64::from(z) << 32))
        .collect()
}

fn generate_flag(generate: bool) -> u32 {
    if generate {
        abi::chunks::chunk_request_flag::GENERATE
    } else {
        0
    }
}

/// What keeps chunks of a world loaded ([`WorldMut::chunk_holds`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldChunks {
    /// The kind, from [`abi::chunks::chunk_hold`].
    pub kind: u32,
    /// The id of the plugin that holds them; `None` for the other kinds: the server does not know
    /// who forced a chunk or keeps it for a time.
    pub plugin: Option<String>,
    /// How many chunks it asks for, without the ones around them that load with them.
    pub chunks: u64,
}

/// Keeps a chunk loaded without letting it tick ([`World::hold_chunk`]) until it is dropped, on
/// any thread. Dropped before the request ended, the request goes on without a hold.
#[derive(Debug)]
#[must_use = "dropped, it lets go of the chunk"]
pub struct ChunkHold(u64);

impl ChunkHold {
    /// Lets go of the chunk and unloads it in the next ticks when nothing else keeps it loaded,
    /// its changes saved, instead of after the world's unload delay.
    pub fn unload(self) -> Result<()> {
        let request = self.0;
        std::mem::forget(self);
        raw::chunks::release(request, true)
    }
}

impl Drop for ChunkHold {
    fn drop(&mut self) {
        let _ = raw::chunks::release(self.0, false);
    }
}

/// A moment of a world ([`World::save_mark`]) for [`World::chunks_on_disk_since`]. It is worth
/// nothing after the world unloaded or the server stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveMark(u64);

/// A captured chunk ([`WorldMut::capture_chunk`], [`World::capture_chunks`]): read its sections
/// on any thread, as often as needed, with [`ChunkCapture::read`], or complete it with
/// [`ChunkCapture::nbt`]; dropped, it is freed, at the latest when the plugin is disabled.
#[derive(Debug)]
pub struct ChunkCapture(u64);

impl ChunkCapture {
    /// The capture of a handle the plugin got for itself.
    pub(crate) fn own(handle: u64) -> ChunkCapture {
        ChunkCapture(handle)
    }

    /// The capture's handle for [`raw::chunks::capture_read`]; [`ChunkCapture::read`] is the safe
    /// call. It is valid while `self` lives.
    pub fn handle(&self) -> u64 {
        self.0
    }

    /// The chunk as Vanilla's chunk NBT, as a region file holds it (blocks, biomes, block
    /// entities, heightmaps, light; a named root with an empty name, uncompressed). May wait
    /// for storage, so call it off the tick (in parallel is fine). An error with
    /// [`abi::status::NOT_FOUND`] for a chunk that was never generated.
    pub fn nbt(self) -> Result<Vec<u8>> {
        let handle = self.0;
        std::mem::forget(self);
        raw::chunks::capture_nbt(handle)
    }
}

impl Drop for ChunkCapture {
    fn drop(&mut self) {
        let _ = raw::chunks::release_capture(self.0);
    }
}

fn area_volume(area: BlockBox) -> usize {
    let side = |a: i32, b: i32| usize::try_from(i64::from(b) - i64::from(a) + 1).unwrap_or(0);
    side(area.min.x, area.max.x) * side(area.min.y, area.max.y) * side(area.min.z, area.max.z)
}
