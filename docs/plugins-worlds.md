# Worlds, blocks and entities

[Plugin development](plugins.md) › Worlds, blocks and entities

## Worlds

`World` handles work from any thread: `World::all()`, `World::find("minecraft:the_nether")`,
`time`, `set_time`, `weather`, `set_weather`, `game_rule`, `set_game_rule`, `info`. `find` takes a
dimension key or the name of a world's folder (`world`, an extra world's folder). The Nether and the
End of the default world also have Bukkit's names, `<level-name>_nether` and `<level-name>_the_end`
(`world_nether`), unless another world is really called so. `World::folder` answers the default
world's folder (`world`) for all three. `World::create`
creates or loads an extra world with its own folder; `unload` unloads it. The slow part of both runs
beside the ticks, so the server does not pause. `unload(true)` takes the world out within a few ticks
and writes its files afterwards: wait until `World::find` no longer knows it before you use them.
You can `create` it again at once: it opens as soon as it is unloaded. The old handle stays refused,
take the new one from `event::WorldLoad`.

- When a world cannot be loaded or unloaded, the error of the call says why. `create` and `unload`
  do their work after the call: if that fails, `event::WorldLoadFailed` and
  `event::WorldUnloadFailed` (events 1.80) name the world's dimension key and the reason, for example
  that a backup is running or that a plugin cancelled `event::WorldUnload`. The console shows it too,
  with the paths outside the server folder that plugins do not get.
  A world whose files cannot be written loads again with all its changes, after its
  `event::WorldUnload`.
- With `storage.convert-world = true` a world in the other format is converted first. Loaded with
  `create`, that happens in the background and `event::WorldLoad` comes when it is done. `open` waits
  for it, and the server with it.
- `World::delete("arena")` deletes a world that is not loaded, by the name it was created with. An
  error says why it was refused; see [Extra worlds](worlds.md#extra-worlds).
- `World::move_to("arena", "arena-kept")` (`soulshale.worlds` 1.27) gives a world that is not loaded
  another name, for example to keep it for a while instead of deleting it; the way back is the same
  call with the names swapped. It is no full rename: what names the world elsewhere keeps the old
  name; see [Extra worlds](worlds.md#extra-worlds). It waits for the disk a few times, so call it in
  `scheduler::run_async`.
- The copy of an extra world's folder opens under its new name with the dimension and the generator
  of the original.
- `world.snapshot("arena_copy")` copies a loaded world to a new one while players are in it
  (`soulshale.worlds` 1.26); see [Copy a running world](#copy-a-running-world).
- `World::folder` can be a path (`world/dimensions/minecraft/arena`). For a name to show use
  `dimension`.
- `NewWorld::bonus_chest` gives a new world a bonus chest near its spawn (`soulshale.worlds` 1.25).
- `NewWorld::generator_settings` gives a new world the settings of its generator as JSON
  (`soulshale.worlds` 1.28). With `generator("flat")` they are Vanilla's `generator-settings`:
  `{"layers": [{"block": "stone", "height": 3}], "biome": "desert"}`, optionally with `features`,
  `lakes` and `structure_overrides`. With `generator("single_biome_surface")` they name the biome of
  the whole world: `{"biome": "desert"}`. A mistake in them is an error with its reason and creates
  nothing. The world keeps its settings: they are not needed, and not read, when it is opened again.
- `NewWorld::only_new` creates a world only where nothing is (`soulshale.worlds` 1.33). Without it
  `create` loads the world its folder holds. With it the call fails (`DENIED`, with the reason) for a
  world that is loaded, loading, unloading or saved, and for any folder of that name, even an empty
  one; nothing there is touched. When several plugins or threads ask at the same moment, one of them
  creates the world. If the new world then cannot be loaded (`event::WorldLoadFailed`), its folder
  stays: delete it before you try again. For the opposite, only loading, use
  `flags(world_create_flag::EXISTING)`.
- `NewWorld::replace_generator` lets your generator take over an existing world, for example one of a
  plugin the server no longer has (`soulshale.worlds` 1.32); see
  [Take over a world](#take-over-a-world).
- A world of `[extra-worlds]` in `soulshale.toml` has `world_flag::CONFIGURED` in `info`.
- Worlds share their game rules, weather, time and difficulty, or each has its own
  ([`worlds.separate-values`](worlds.md#game-rules-weather-time-and-difficulty)). Since
  `soulshale.worlds` 1.24 `world_flag::SEPARATE_VALUES` in `info` tells which: without it
  `set_game_rule`, `set_weather` and `set_time` change all worlds. A plugin that needs separate values
  sets `separate-values = true` in its `plugin.toml`; the server's owner can still refuse it, so check
  the flag.
- `World::tick_time` (`soulshale.worlds` 1.31) tells which world takes the time of the ticks: the mean
  milliseconds of its last 100 ticks, 0 while nobody and nothing is in it. Worlds can tick at the same
  time, so the values do not add up to the server's `mspt`.
- `World::generators` (`soulshale.worlds` 1.34) lists the generators plugins registered by name, each
  with its plugin and as `NewWorld::generator` takes it (`plugin:<name>`), for example to offer them
  for a new world. Ask in `enable` or later; those of a disabled plugin are not in it.
- `NewWorld::spawn_pitch` (`soulshale.worlds` 1.34) gives the spawn of a new world its pitch beside the
  yaw of `spawn`.
- `World::last_save` (`soulshale.worlds` 1.34) is the time of the last save that is on the disk as a
  whole: what the world's chunks and entities were then survives a crash. There is none before the
  first save since the world was loaded. A save that still runs or failed does not count. Without
  changes there is no new save, so an old time does not mean that something is missing. **Players are
  saved separately**: `event::PlayersSaved` tells of them.
- A handle belongs to one load of a world. Old handles are refused, also when another world got the
  place of an unloaded one.

On the world's owner, `ctx.world(world)` reaches its blocks, entities and chunks.

### Take over a world

A world keeps the generator it was created with, whatever `NewWorld::generator` names when it is
opened again. `replace_generator` changes that (`soulshale.worlds` 1.32):

```rust
NewWorld::new("plots")
    .generator("plugin:myplots")
    .replace_generator("bukkit:OldPlots")
    .flags(world_create_flag::EXISTING)
    .create()?;
```

- **Name the generator the world has now**, so that no world changes by mistake: `bukkit:<Plugin>[:<id>]`,
  `plugin:<name>[:<id>]`, or `server` for the server's own. With an empty name only a generator that
  is missing is replaced. `bukkit:` generators count as missing when the Open Bukkit Layer is not
  there, so name them. If the name is wrong the world stays closed, and the reason says which
  generator it has.
- **The world must not be loaded**, loading or still unloading (`DENIED`), and the new generator must
  be a plugin's (`INVALID_ARGUMENT`).
- **Saved chunks stay as they are.** Only new ones come from your generator, so make sure that they fit
  at the border. The world's `level.dat` changes only once your generator was made for the world; when
  that fails, or the server stops before, the world still has its old one.
- **You cannot [trim](#worlds-of-your-own-generator) such a world**, since your generator did not make
  all of its chunks.
- A world that was never opened by Soulshale has no stored generator yet: it takes the one you name
  without this call.

### Copy a running world

`snapshot` copies any loaded world, also the default one, to a new extra world. The server ticks on
and nobody has to leave. Use it to reset an arena, to try something out on a copy, or to keep a state.

```rust
World::find("arena")?.snapshot("arena_copy")?;

// In load: tells how it ended.
load.on::<event::WorldSnapshotFinish>().handle(|_, _, e| {
    if e.ok() {
        World::create(&NewWorld::new(e.name()))?;
    }
    Ok(())
})?;
```

- **One moment:** the copy shows the world between two ticks: its chunks, entities, points of interest,
  border and spawn, and its own game rules, time and weather if it has them. What happens afterwards is
  not in it.
- **What is not copied:** players and what they carry. The copy has a UUID of its own, but its entities
  keep theirs.
- **The name** is the name of a new world, not a path. A name that a world or a folder already has is
  refused, also if that world is not loaded.
- **The event** `event::WorldSnapshotFinish` (events 1.90) comes when the whole copy is on the disk, or
  with `reason` when there is none. `World::create` opens the copy; give it the environment of the
  original, seed and generator come from the copy.
- **No half copies:** after an error, a stop or a crash there is no world of that name, and you can
  copy again. The event does not come when the server stops.
- **When it starts:** at once, or when the worlds that are being unloaded have left.
- **While it copies** no world can be unloaded, and `save(true)` waits, both as during a backup. While a
  backup runs, `snapshot` is refused with `Denied`.
- **Disk space:** the copy needs as much as the world. It fails if less than 1 GB would stay free.
- `Unsupported` means that a plugin stores the chunks or the players' data itself. Then there is no
  common save to copy from.

### Search for structures and biomes

`locate_structure` finds the nearest structure and `locate_biome` the nearest biome, as `/locate`
does (`soulshale.worlds` 1.29). A search can take 100 ms and more, so start it in a background task:
the world ticks on meanwhile.

```rust
scheduler::run_concurrent(move || {
    if let Ok((pos, village)) = world.locate_structure(from, &["#minecraft:village"], 100) {
        // `pos.y` is not the ground: /locate shows no height for structures either.
    }
})?;
```

- **Radius:** for biomes in blocks, at most 6400. For structures it counts steps of the grid they are
  placed on, for villages 34 chunks each; `/locate` takes 100. A smaller radius ends sooner when
  there is nothing.
- **Errors:** `NotFound` when there is none in reach or the world was not loaded; `NotLoaded` when it
  was unloaded during the search. Unloading does not wait for a search, it ends it.
- **Many at once:** at most half as many searches run as the server has chunk workers; the others wait
  on their own thread. Worlds whose generation calls plugins are not counted.
- **When the world still waits:** if a plugin listens to `event::StructuresLocate`, structure searches
  run in the world as before, because its handlers belong there. So do those with `skip_known`
  (`raw::worlds::locate_structure`), which mark what they find.
- **A plugin's generator** is asked on the thread that searches. While a callback of your plugin waits
  for that thread, a plugin with its own biomes or density functions can block itself.

## Blocks

```rust
let stone = BlockState::parse("minecraft:stone")?;     // once, in load
let w = ctx.world(world);
if w.block(pos)? == BlockState::parse("minecraft:dirt")? {
    w.set_block(pos, stone)?;                           // with Vanilla's updates
}
```

- `set_block_quietly` sets a block without updating its neighbours.
- Outside loaded chunks `block`, `set_block` and `set_block_quietly` fail with `NotLoaded`. In a
  delayed task the chunk may have been unloaded meanwhile: handle the error there, since `?` ends
  the task.
- `blocks(area)` and `set_blocks(area, states)` read and write a whole box in one call (x
  fastest, then z, then y); positions outside loaded chunks read as `BlockState::NONE` and are
  skipped when written. Keep boxes moderate and split [large edits](#large-edits) into slices.
- `block_entity` and `merge_block_entity` read and change a block entity's data as SNBT.
  Since `soulshale.blocks` 1.10 `entity_nbt_bytes` and `merge_entity_nbt_bytes` do the same with
  binary NBT, without formatting and parsing text.
- Since `soulshale.blocks` 1.10 block entities have persistent data as entities and items do,
  saved in `PublicBukkitValues` as Bukkit servers save it: `block_entity_at(pos)` gives the
  block entity as a `DataHolder`.
- Persistent data is the same everywhere: entities, item stacks, block entities
  (`block_entity_at(pos)`), the world (`world_data()`) and loaded chunks (`chunk_data(x, z)`)
  are each a `DataHolder` (in the prelude) with typed values: `get_data::<i32>("kills")`,
  `put_data("kills", 3)`, `has_data`, `remove_data`, `data_keys`, for `i8` to `i64`, `f32`,
  `f64`, `bool`, `String` and `Vec<u8>`/`Vec<i32>`/`Vec<i64>`. Keys without a namespace are the
  plugin's. The world's and chunks' data is Paper's `BukkitValues` and `ChunkBukkitValues`,
  shared with every plugin; its lists and compounds are reached through
  `raw::worlds::plugin_data`.
- `block_entity_at(pos)` also has typed views of the common block entities: `sign_side(front)`
  and `set_sign_side` (lines as `Text`, colour, glow), `sign_waxed`, `contents` and
  `set_contents` of containers (one half of a double chest), `spawner`/`set_spawner` and
  `set_spawned_type` of monster spawners, `skull_profile`/`set_skull_profile` of player heads,
  `banner_patterns`/`set_banner_patterns` and `custom_name`. Each property of
  `abi::blocks::block_prop` is a method (`lid_open`, `set_furnace_cook_speed`, ...) and each
  action of `abi::blocks::block_action` a `BlockAction` for `act`
  (`act(&BlockAction::jukebox_start())`).
- A `BlockState`'s properties: `properties()`, `property("axis")` and
  `with_property("axis", "x")` for the same block with one value changed.
- Since `soulshale.blocks` 1.10 `heights` reads one of Vanilla's four heightmaps
  (`heightmap::WORLD_SURFACE`, `OCEAN_FLOOR`, `MOTION_BLOCKING`, `MOTION_BLOCKING_NO_LEAVES`)
  of a loaded chunk in one call: 256 heights, the first Y above the highest matching block.
- `biome`, `set_biome`, `light`.
- Explosions (`explode`), ray traces (`raytrace`), the border (`border`, `set_border`) and the
  spawn point (`spawn_point`, `set_spawn_point`).

### Light and map colour of block states

What a plugin wants to know of every block state, it reads once, best in `load`:

```rust
let opacity = light_opacities()?; // Vec<u8>, by state id: how much light a state takes, 0 to 15
let colors = map_colors()?;       // Vec<Option<Color>>: its colour on maps
let stone = BlockState::parse("minecraft:stone")?;
assert_eq!(opacity[stone.0 as usize], 15);
```

`BlockState::light_opacity()` and `map_color()` ask for one state. All of them are one function of
the ABI, `data.block_state_facts` (`soulshale.data` 1.11), which fills arrays for a range of states.

- **Light:** stone is 15, water and leaves are 1, air and glass 0. For blocks whose light depends on
  their shape (slabs, stairs, snow layers) the number says what light loses through the open sides,
  not which sides are closed: a single slab is 0, although no light passes its flat side.
- **Colour:** the base colour of the state's map colour. Maps make it lighter or darker by height and
  water depth. States that maps look through, such as air and glass, have none.

## Chunks

`chunk_state`, `is_chunk_loaded`, `load_chunk` (loads or generates a chunk now),
`set_force_loaded`. Whole chunk sections are read and written in bulk with `read_chunk` and
`write_chunk` ([Reading and writing whole sections](#reading-and-writing-whole-sections)).

`World::request_chunk(x, z, generate, f)` loads a chunk without waiting, from any thread: the
world's parallel chunk pipeline loads it (with `generate` also generates and later saves one that
never was, as Vanilla does) after the chunks its players need, and `f` runs once on the chunk's
owner while the chunk is held loaded (`chunk_state` tells whether it could be loaded).

**Open requests do not keep a world from unloading.** They end with it, without their chunks: `f`
still runs exactly once, on the global owner after the world is gone, and calls on the world fail
there. If the unload is refused, for example because a player is about to arrive, the requests go on.
A `World::unload` that saves waits until the chunks being generated right now are done with their
current step.

Delayed tasks of a player or another entity (`Owner::of_entity`) do not keep a world from unloading
either: they go where the entity goes. Tasks of the world itself do.

A chunk that is requested again before the world let it go was never unloaded: its entities are still
there, and `ChunkLoad` and `EntitiesLoad` do not come again.

**Entities can come later than the blocks**, up to a few ticks: a plugin that reads them in `f` may
find none although the chunk has some. `are_entities_loaded(x, z)` (since `soulshale.chunks` 1.12)
tells whether they are there. While it is `false`, wait for `EntitiesLoad` of the chunk or ask again
in the next tick, and keep the chunk loaded meanwhile. It is `false` for a chunk that is not loaded.

**Where a player respawns, without waiting for chunks:** `respawn_position_loaded(&at, forced)` (since
`soulshale.worlds` 1.30) finds the place beside a bed or respawn anchor, or the forced point itself. It
loads nothing: request the chunks within 2 blocks (x and z) of the point first, up to four, and hold
them until all are there. While one is missing the answer is `NotLoaded`. The older
`raw::worlds::respawn_position` loads them itself, and the tick waits for that.

### Keeping a chunk loaded

A chunk that no player is near unloads soon after `request_chunk` called `f`. An edit that reads a
chunk, computes on other threads and writes some ticks later keeps it with
`World::hold_chunk(x, z, generate, f)` (since `soulshale.chunks` 1.8). It works like
`request_chunk` and returns a `ChunkHold`: the chunk stays loaded until the hold is dropped.

```rust
// From any thread. `edits` is the plugin's own list.
let hold = world.hold_chunk(x, z, false, move |ctx| {
    // Read the chunk here and give the content to your threads.
    read(ctx, world, x, z)
})?;
edits.insert((x, z), hold);

// Some ticks later, in a task on the world:
write(ctx, world, x, z)?;
if let Some(hold) = edits.remove(&(x, z)) {
    hold.unload()?; // or drop it: the chunk then unloads after the usual delay
}
```

| | `hold_chunk` | `set_ticket` |
|---|---|---|
| Blocks and entities tick | No | Yes |
| Chunks around it | Only as far as its light needs them; none ticks | Two rings are loaded |
| Ends | The hold is dropped | `set_ticket` with `false` |

- **A hold never makes a chunk tick.** Near players, or with a ticket or `/forceload`, the chunk ticks
  as it would without the hold.
- **Every call is a hold of its own.** A chunk with several holds, of one plugin or of many, stays
  until the last one is dropped.
- **No chunk, no hold.** When the request ends without the chunk (it was never generated, or it cannot
  be read), nothing is held. `chunk_state` in `f` tells. Dropping the hold then does nothing.
- **Dropped early:** when the hold is dropped before `f` ran, the request goes on and `f` runs, but
  the chunk does not stay.
- **At most 512 holds per plugin**, in all worlds together (`chunk_limits::MAX_HOLDS`). Beyond that
  the call fails with `ErrorCode::Limit`: drop some holds first. Held chunks take memory like any
  loaded chunk, so hold only what you work on. 512 chunks next to each other take about 35 MiB; far
  apart they take up to 230 MiB, because each brings the chunks around it.
- **Saving:** autosave, `/save-all` and backups save held chunks like all others.
- **Nothing waits for a hold.** The server stops, an empty server pauses and a world unloads as without
  it. The hold ends with the world.
- **Disabling or reloading the plugin** ends its holds.
- `raw::chunks::unload` answers `false` for a held chunk: use `ChunkHold::unload`.

Other languages set `chunk_request_flag::HOLD` in `chunks.request` and end the hold with
`chunks.release` and the id that `request` wrote.

### What keeps a world loaded

`ctx.world(world).chunk_holds()` (since `soulshale.chunks` 1.17) tells what keeps chunks of a world
loaded besides its players, for example to name the plugin that keeps an empty world busy. Each entry
has a kind of `chunk_hold` and the number of chunks it asks for:

| Kind | What | `plugin` |
|---|---|---|
| `FORCED` | `/forceload` and `set_force_loaded` | None: the server does not know who it was |
| `PLUGIN` | The tickets, holds and open requests of one plugin | Its id |
| `KEPT` | `keep_chunk_loaded` | None: all plugins share it |
| `TRAVEL` | Portals, ender pearls and whoever is on the way here | None |

- The count has every chunk once and leaves out the chunks around it that load with it. A chunk that
  two plugins hold counts for both.
- It loads nothing. Ask in a task: events and commands that have only the world's blocks and entities
  at hand get `ErrorCode::WrongOwner`.

### Chunks that are not saved

Terrain that its generator makes again at any time, such as the empty plots of a plot world, needs no
place on the disk. `WorldMut::set_chunk_persistent(x, z, false)` (since `soulshale.chunks` 1.11) leaves
a loaded chunk out of every save: autosave, `/save-all`, its unload, the world's unload and the
server's stop.

```rust
load.on::<event::ChunkLoad>().handle(|plugin, ctx, e| {
    if e.generated() && !plugin.claimed(e.x(), e.z()) {
        ctx.world(e.world()).set_chunk_persistent(e.x(), e.z(), false)?;
    }
    Ok(())
})?;

// Somebody claims the plot: from now on it is saved, with everything that is in it now.
ctx.world(world).set_chunk_persistent(x, z, true)?;
```

- **Everything in the chunk is lost when it unloads or the server stops:** blocks, containers with
  everything in them, items on the ground, vehicles, pets and other mobs that walked in, and what other
  plugins changed. **Items that players carry into the chunk and leave there are gone for good.** Keep
  players from building and dropping things there, or save the chunk again before they do.
- The chunk is generated again when it loads, with new loot in its chests and new mobs, so players can
  take them again. Generators with neither fit best.
- **The mark ends with the unload.** Set it again in each `ChunkLoad`. The last call wins, also between
  plugins.
- **The mark stays when your plugin is disabled**, until the chunk unloads. Nobody protects the chunk
  then, and what players build in it is lost. A call with `true` for the loaded chunks in `disable` saves
  them, but `disable` also runs at every stop of the server: then these chunks take their space on the
  disk.
- **Only chunks that were never saved.** The call answers `false` and changes nothing when the store
  has the finished chunk or entities of it, or may get them from a save under way. Otherwise a player
  could empty a saved chest, and it would be full again after the next load. A chunk that was
  generated just now is refused too if entities of it were saved before it was finished. For chunks
  that are given up later there is [`remove_chosen`](#removing-chosen-chunks).
- **Unfinished chunks at the edge of the generated area** are saved as always, except those of a generator with
  [`standalone_chunks`](plugins-providers.md#chunk-generators). When they are finished
  later, their `ChunkLoad` comes and they can be marked.
- **What happened before the call is lost too**, unlike with
  [`save_chunk_from_first_change`](#chunks-that-are-saved-from-their-first-change-on). Mark a chunk in
  the `ChunkLoad` that generated it. This works in every `ChunkLoad`, also when a command generated the
  chunk and the event cannot write blocks. In a later task, even one with delay 0, players and commands
  may have changed the chunk already.
- `ChunksSaved` does not name such chunks, `chunks_on_disk` answers `false` for them while they are
  loaded, and a map or an index finds no record of them.

#### Chunks that are saved from their first change on

`WorldMut::save_chunk_from_first_change(x, z)` (since `soulshale.chunks` 1.16) leaves a chunk out of the
saves only until something in it changes. The plugin need not know who builds or drops something where,
and nothing gets lost:

```rust
load.on::<event::ChunkLoad>().handle(|_, ctx, e| {
    if e.generated() {
        ctx.world(e.world()).save_chunk_from_first_change(e.x(), e.z())?;
    }
    Ok(())
})?;
```

- **Everything in the chunk counts as a change:** a block or biome, something in a chest, an item on the
  ground, a mob that is in the chunk when it is saved or unloads, a scheduled tick, what a plugin
  writes. The chunk is then saved whole, in the same save as the change and as the items of the players
  who caused it.
- **Light does not count**, because it is computed again; neither does the time players spent in the
  chunk (`InhabitedTime`). A chest or a mob that the generator itself puts there does.
- **Call it in the `ChunkLoad` that generated the chunk, before you write there.** This works in every
  `ChunkLoad`, also when a command generated the chunk and the event cannot write blocks. It has to be
  set again in each `ChunkLoad`.
- **It answers `false` when anything in the chunk changed since it was generated**, also in the same
  tick and also by your own plugin, and in the same cases as `set_chunk_persistent`. The chunk is saved
  as always then, so no change is lost. `set_chunk_persistent` ends it: `true` saves the chunk at once,
  `false` never.
- **It also answers `false` when the chunk was generated before this tick**, and when it started with
  animals. Such a chunk is saved as always. A plugin that starts later gets this answer for the chunks
  that are loaded already.
- `chunks_on_disk` answers `true` while nothing changed: the next start has the same chunk.
- **Only for terrain that does not reach into neighbouring chunks.** A saved chunk keeps its half of a
  tree. The other half comes from the generator as it is at that time, so after an update of the
  generator the tree can be cut at the border.

### Large edits

Which call fits depends on how many blocks you change. The costs are a rough order, from one
plugin's measurement with 0.1.0-beta.37; they depend on the hardware and on the blocks.

| Blocks | Read | Write | Cost per block |
|---|---|---|---|
| A few | `block` | `set_block`, `set_block_quietly` | One call each |
| Up to a few thousand | `blocks` (`raw::blocks::get_box`) | `set_blocks`, or `raw::blocks::set_box` with `NO_PHYSICS` | Read: about 10 ns. Write: about 100 ns with `NO_PHYSICS`, several times that with updates |
| Whole 16×16×16 sections | `read_chunk` | `write_chunk` | Read: a few ns. Write: about half of `set_box` with `NO_PHYSICS` |

`write_chunk` sets the blocks without updates unless the write has `updates()`. An entry of
`BlockState::NONE` keeps the block that is there, so it also fits edits that are not whole sections
([below](#reading-and-writing-whole-sections)).

**Split a large edit over ticks.** Run a task on the world's owner that works until its time budget
is used up and goes on in the next tick. `tick_time_left` (since `soulshale.worlds` 1.22) tells how
much of the tick is free:

```rust
const MOST: Duration = Duration::from_millis(25);

fn edit(world: World, mut chunks: Vec<ChunkEdit>) -> Result<()> {
    scheduler::run_on(Owner::World(world.0), 1, move |ctx| {
        let start = Instant::now();
        let budget = (ctx.world(world.0).tick_time_left()? / 2).min(MOST);
        // Always one step, also without time left.
        while let Some(chunk) = chunks.pop() {
            chunk.write(ctx, world)?; // WorldMut::write_chunk
            if start.elapsed() >= budget {
                return edit(world, chunks);
            }
        }
        Ok(())
    })?;
    Ok(())
}
```

`tick_time_left` is advice:

- **What it counts.** 80 % of the tick (its length follows `/tick rate`), less the time used, the
  rest of the world's tick and the server's work after the worlds. Worlds that tick one after another
  (`parallel-dimensions = false`) also leave time for the worlds still to come, and a global task for
  all of them. What is still to come counts as the mean of the last 20 ticks, but at least as the
  last one. Between ticks and while the empty server is paused, it is the time until the next tick is
  due.
- **0 does not mean to do nothing.** The server is late, catches up, sprints or has not ticked yet, or
  another world ticks before this one. Do one small step per tick all the same, or the work never
  ends.
- **Take at most half.** The first plugin sees all the time, the next one only what is left.
- **Keep an upper limit of about 25 ms.** The light, sending and saving of what you change follow in
  later ticks, and the mean sees them late.
- **Only slice work with it.** It depends on the machine, so game logic must not.
- It answers in callbacks of the world and of the global owner, `WRONG_OWNER` everywhere else, and
  never waits.

Prepare the sections before, on a background task.

**From a thread the plugin started itself**, `World::read_chunk_queued` and `write_chunk_queued` do
the same as `read_chunk` and `write_chunk`: the call waits until the world's owner has run it
between two ticks.

- They work only on such a thread. A callback gets `WRONG_OWNER`, and a task of
  `scheduler` counts as a callback, also a background one.
- The owner runs queued calls in slices of 20 ms: after that it starts no further one until the
  world's next tick has run. The 20 ms are fixed and come on top of the tick, so many queued calls
  can make the ticks of a busy server too long. For large edits use a task with your own budget, as
  above.
- They also run while a `disable` waits for the thread, so `disable` may join it.

**What players get.** Each changed section goes to the players who see it. When a write replaces most
of a chunk, you can call `raw::chunks::refresh` right after it, in the same task: players then get the
chunk once as a whole, which is much less data. You do not have to: a player whose connection falls
behind gets the changed chunks as a whole anyway.

**What other plugins get.** Plugins that log or map the world hear of every bulk write
([Bulk edits](plugins-events.md#bulk-edits)). Name your edits, so that a log says who made them and
which writes belong together (`soulshale.chunks` 1.14, `soulshale.blocks` 1.20):

```rust
use soulshale_plugin::edit::EditSource;

// `edit` is a random UUID: the same one in every call of the edit, also in other worlds.
let source = EditSource::edit(edit).player(player).label("/set stone");
w.write_chunk(x, z, &mut buf, ChunkWrite::new().source(source))?; // also write_chunk_queued
w.set_blocks_as(area, &states, &source)?;
// Its undo is an edit of its own that names the first one; `redo` and `rollback` do the same.
let source = EditSource::undo(undo, edit).player(player).label("/undo");
```

- The label is at most 256 bytes without control characters. A label that is not is refused with
  `INVALID_ARGUMENT` before anything is written.
- The server does not check the player and keeps nothing of the source. Other plugins get the player as
  `claimed_player()`.
- Do not hold a lock of your own during a write if your event handlers take the same lock: another
  plugin's handler runs inside the write, and so can yours.

### Reading and writing whole sections

World editors, terrain tools and rollbacks read whole 16×16×16 sections, change them and write
them back. `soulshale_plugin::chunk::ChunkSections` is the buffer for it: a palette and 4096
indices per section, optionally biomes (per 4×4×4 cell or per block), and the block entities of
the chunk. Reuse one buffer for many chunks, it keeps its memory.

```rust
use soulshale_plugin::chunk::{ChunkRead, ChunkSections, ChunkWrite};

// In a task on the world (`scheduler::run_on`): replaces stone with air in the sections -4 to 3.
// `buf` is a ChunkSections.
let w = ctx.world(world);
w.read_chunk(x, z, -4..=3, ChunkRead::new().block_entities(), &mut buf)?;
undo.store(x, z, &buf); // the plugin's own: palette(), indices(), block_entities_nbt()
buf.set_block_entities_nbt(&[]); // block entities that stay keep their data
for section in &mut buf {
    let old = section.palette().iter().position(|s| *s == stone);
    let new = section.palette_index(air)?;
    if let (Some(old), Some(indices)) = (old, section.indices_mut()) {
        for i in indices.iter_mut().filter(|i| usize::from(**i) == old) {
            *i = new;
        }
    }
}
let changed = w.write_chunk(x, z, &mut buf, ChunkWrite::new())?;
```

**Block states and biomes are numbers of the running server.** They may mean something else after
a restart, an update or a change of data packs. An undo in memory may keep them; for a file or a
database store `BlockState::text` and the names of the biomes. A biome's number is its place in
the list of names:

```rust
let names = soulshale_plugin::registry_entries("minecraft:worldgen/biome")?;
let name = names.get(id as usize);
let plains = names.iter().position(|n| n == "minecraft:plains");
```

- **Writing part of a section:** `section(y).fill(BlockState::NONE)` keeps every block that is
  there until an index points to another state; `KEEP_BIOME` does the same for biomes. A section
  without blocks writes only its biomes.
- **Updates:** blocks are set as they are, without neighbour updates or drops, unless the write
  has `updates()`. Light and heightmaps follow either way. Without updates the contents of a
  container that is replaced are lost; with them they drop, so writing an earlier read back would
  duplicate them.
- **Block entities** are those of the whole chunk, whatever sections were read. A write merges the
  data it is given; `replace_block_entities()` makes it the whole data, for an undo. An undo of
  some sections leaves out the block entities of the others.
- **Loading:** a chunk that is not loaded is `NotLoaded` unless the read or write has `load()`.
- One call covers one chunk: [spread large edits over ticks](#large-edits) by the number of calls.

| Where | `read_chunk`, `write_chunk` | `World::read_chunk_queued`, `write_chunk_queued` |
|---|---|---|
| Task on the world | at once | `WrongOwner` |
| Command, or event while its world ticks (read-only) | reads a loaded chunk, else `WrongOwner`: write in a task on the world | `WrongOwner` |
| `ChunkLoad` event | reads and writes a loaded chunk, else `WrongOwner` | `WrongOwner` |
| Task of another owner | waits until the world is handed over | `WrongOwner` |
| The plugin's own thread | no `Ctx` there | runs between the world's ticks, the call waits |

Between two queued calls the world ticks on: a chunk that nothing keeps loaded may be unloaded
before the write, which then needs `load()` too. [`hold_chunk`](#keeping-a-chunk-loaded) keeps it.

WebAssembly plugins have no threads of their own, so the queued calls are of no use to them.

### Updates for blocks that are already there

`write_chunk` without `updates()` leaves a fence unconnected and water still. `update_blocks`
(`soulshale.chunks` 1.9) runs the game's updates for such blocks afterwards, when all their
neighbours are in place:

```rust
use soulshale_plugin::chunk::{BlockUpdates, ChunkSection, SectionMask};

// In a task on the world, after everything is written. Marks the blocks of one section.
let mut mask = SectionMask::new(y >> 4);
mask.insert(ChunkSection::index(x, y, z)); // SectionMask::full(y >> 4) marks them all
let changed = ctx.world(world).update_blocks(x >> 4, z >> 4, &[mask], BlockUpdates::Both)?;
```

| `BlockUpdates` | What it runs for each marked block | What follows, for example |
|---|---|---|
| `Shapes` | It takes its shape from its six neighbours | Fences, walls, stairs and chests connect, water and sand start to move, a torch without support drops |
| `Neighbors` | A neighbour update for it and for its six neighbours, comparators included | Redstone, lamps and pistons react, a rail without support drops |
| `Both` | `Shapes` for all blocks of the call, then `Neighbors` | |

- **Several chunks:** call it with `Shapes` for all of them first, then with `Neighbors` for all.
- **Order:** the sections as given, the blocks of each by y, z and x. Every block is read when its
  turn comes, so what an earlier update or an event handler changed counts.
- **The answer** is how many marked blocks changed their own shape or broke when their turn came. A
  marked block that an earlier one already changed through its updates is not counted: a full section
  of unconnected fences answers 16, not 4,096, although all of them connect. What `Neighbors` changed
  is not counted either. So 0 means that `Shapes` had nothing to do, but the number is not the size
  of the change.
- **It is not a placement:** rails do not reconnect. A marked observer pulses with `Shapes`, whether
  the block it watches changed or not.
- **Neighbour chunks:** a marked block at the side of its chunk needs the chunk beside it, else the
  call answers `NotLoaded` and nothing runs. Updates can run on further and then load chunks, which
  holds up the world: [hold](#keeping-a-chunk-loaded) the 3×3 chunks around.
- **Limit:** 65,536 marked blocks per call (16 whole sections). What they set off comes on top, so
  look at `tick_time_left` between the calls ([Large edits](#large-edits)).
- **Protection:** a fence that connects fires only `BLOCK_PHYSICS`, after the change and without a
  player. Ask `may_area` before the call, for the marked blocks and one block around them.
- **Undo:** the updates fire their usual events, but no event lists all changes. An undo that
  restores only the marked blocks does not cover what they set off.

It may be called where `write_chunk` may be.

Two single updates without a marked block are only in the C interface so far (`soulshale.blocks`
1.19): `blocks.update_neighbors` updates the six blocks around a position as if the given block had
changed there, and `blocks.neighbor_changed` updates one block. They are Vanilla's
`updateNeighborsAt` and `neighborChanged`.

### Reading chunks on other threads

Work that reads many chunks (rendering, indexing, exports) belongs on the plugin's own threads,
not on a world's owner. A capture is a loaded chunk as it is now, with the current contents of its
chests and other block entities, or the last save of one that is not loaded. The blocks are a cheap
shared copy; only the block entities are copied on the owner. Entities are not part of it. It is
completed into Vanilla's chunk NBT (blocks, biomes, block entities, heightmaps, light) on any
thread:

```rust
// On a thread the plugin started itself, not in a callback or a background task:
let captures = world.capture_chunks(&[(0, 0), (0, 1), (1, 0)])?; // one hop to the owner
for capture in captures {
    let nbt = capture.nbt()?; // reads storage when needed; may run in parallel
    // decode with any NBT library
}
```

`ChunkCapture::read` (`soulshale.chunks` 1.7) reads whole sections of a capture instead, into the
`ChunkSections` that `read_chunk` fills: blocks as palette and indices, biomes and block entities.
That is much cheaper than NBT, works several times and on several threads at once, and keeps the
capture:

```rust
let capture = ctx.world(world).capture_chunk(x, z)?; // the chunk as it is now
// Later, on any thread, as often as needed:
let mut buf = ChunkSections::new();
capture.read(-4..=19, ChunkRead::new().block_entities(), &mut buf)?;
```

A chunk that was in memory when it was captured reads everywhere, also inside a callback. Any
other is read from storage at the first `read`, which answers `WRONG_OWNER` inside a callback (a
background task may wait for it), and is then as it was last saved at that moment. A capture keeps
the blocks it shares in memory once the world changes them, up to 8 KiB per section, so free it
when you are done. A plugin reads only its own captures, and those it still holds are freed when it
is disabled. The captures an event lends its handler
([Bulk edits](plugins-events.md#bulk-edits)) are read the same way, but only in the handler.

A capture is a copy, no items move. Writing it to a world creates the items in its containers (and
the bees in its hives) a second time wherever the first ones still exist:

- a player or a hopper took them out after the capture,
- they were dropped, by an edit with `updates()` or because someone broke the container,
- the container was picked up with its contents (a shulker box),
- the original is still there, because the capture is written to another place, or the same capture
  is written more than once.

An undo should therefore only put contents back into containers that its own edit emptied or
removed without dropping them.

`World::capture_chunks` captures up to 4096 chunks per call in one task on the world's owner;
`ctx.world(world).capture_chunk(x, z)` captures one inside a callback. A capture that
is dropped is freed. Chunks that were never generated end with `NOT_FOUND`. The region files of a
world lie in the folder `World::dimension_dir` names, which tells which regions exist.

`event::ChunksSaved` reports, once per tick and world, the chunks that were handed to storage
with changed blocks (autosave, `/save-all`, unloading): what a map or an index needs to bring
up to date. Without a handler the world does not track them.

### Knowing that chunks are on disk

`event::ChunksSaved` comes when the server hands chunks to its storage. If the server is killed
in the seconds after it, they can still be as before. A plugin that keeps data of its own to
repair chunks after a crash (a building it moves from one place to another) asks before it deletes
that data (`soulshale.chunks` 1.10):

```rust
// In a task on the world, every few seconds while the plugin still has the data:
if ctx.world(world).chunks_on_disk(&chunks)?.iter().all(|on_disk| *on_disk) {
    // A server killed from now on starts with the moved building.
}
```

- `true` means that everything that changed in the chunk up to the call is in the world's files:
  blocks, block entities and entities, also when only entities changed and when the chunk is not
  loaded. A chunk nobody changed has nothing to save and is `true` as well.
- `false` means that something still waits, also because the disk is full or refuses the write. A
  loaded chunk that is [left out of the saves](#chunks-that-are-not-saved) is always `false`.
- Each call answers for the chunk as it is then. When something changes later, the next call says
  `false` until that is saved too. While players build or hoppers run in a chunk, it can say
  `false` most of the time: ask [with a mark](#chunks-that-change-all-the-time) then.
- The call saves nothing and never waits. Changes are written with the next commit
  (`storage.commit-interval`, 30 seconds). After `/save-off` they wait for a `/save-all`.
- Ask in a task. Inside an event the answer can be `false` for every chunk, because the event's step
  is not finished.
- Up to 1024 chunks per call. One call for many chunks is much cheaper than many calls. A server
  that no plugin asks does nothing for it.

What it does not cover:

- **Power loss:** the files survive a crash or a kill of the server. A power loss or a crash of the
  operating system they survive only with `sync-chunk-writes`.
- **What the game changes on its own without items:** an entity is in the right chunk with its items,
  riders, plugin data and everything a plugin set. Where it stands in the chunk, its motion, health,
  age and timers can be a moment older. So can which beds and workplaces villagers have claimed.
- **Players** and a vehicle with exactly one player aboard are saved with the player's data:
  `OfflinePlayer::data_on_disk`.

#### Chunks that change all the time

A redstone clock or a hopper keeps `chunks_on_disk` at `false`, although the change the plugin waits
for was saved long ago. With a mark, only what happened before it counts (`soulshale.chunks` 1.15):

```rust
// In the task that moves the building, after its last change:
let mark = ctx.world(world).save_mark()?;

// In a task on the world, every few seconds while the plugin still has its data:
if ctx.world(world).chunks_on_disk_since(mark, &chunks)?.iter().all(|on_disk| *on_disk) {
    // A server killed from now on starts with the moved building, or with a later state of it.
}
```

- `true` means that the chunk is on disk as it was at the mark or at some moment after it. It is also
  `true` whenever `chunks_on_disk` is, so for a chunk without any change too.
- Each chunk has its own answer. One that cannot be saved stays `false` until a later save has it, and
  the others do not wait for it.
- A save under way at the mark may have taken the chunk before it. So the answer comes with the next
  save that begins after the mark.
- The chunks are not all from the same moment. Ask for every chunk the plugin changed, also for the
  one it moved an entity out of.
- A mark belongs to its world and ends when the world unloads or the server stops. An older one fails
  with `ErrorCode::InvalidArgument`: do not store it, take a new one after the start.
- While a chunk unloads, or one that shares its region file is written, the answer can be `false`
  again for a moment. What was `true` once for a mark stays true, so a plugin can tick off its chunks
  one by one.
- Everything else is as with `chunks_on_disk`: the limit, what is not covered, and `false` for chunks
  that are [left out of the saves](#chunks-that-are-not-saved). Until a plugin takes the first mark
  of a world, its saves do nothing for them.

### Generating chunks apart from a world

`World::open_area` lets a plugin have chunks made by the generator of a world without the world:
to restore terrain (`//regen`), to preview another seed, to compare a build with what was there.
Nothing is loaded, stored, lit or ticked for it, and no event fires (`soulshale.worldgen` 1.1).

```rust
use soulshale_plugin::area::{AreaChunks, AreaOptions};

// On a thread of the plugin. `buf` is a ChunkSections.
let chunks = AreaChunks { x: 10, z: -4, width: 4, depth: 4 };
let mut area = world.open_area(chunks, AreaOptions::new())?; // or .seed(42), .without_structures()
while !area.generate(Duration::from_millis(50))?.finished() {
    // Report progress, stop when nobody wants it any more.
}
for (x, z) in chunks.iter() {
    area.read_chunk(x, z, -4..=19, ChunkRead::new().block_entities(), &mut buf)?;
    world.write_chunk_queued(x, z, &mut buf, ChunkWrite::new().load())?;
}
```

`generate` works on the calling thread for about the time it is given (at most a second), so an
area belongs on a thread of the plugin or in `scheduler::run_async`. It ends between two steps and
can take up to one step longer: mostly a few milliseconds, but the first call for another seed
builds that seed's generator and the first search for strongholds is one step, each up to about a
second. An area also generates the chunks around it that its structures and decorations need, so
one area of 8×8 chunks costs much less than 64 of one chunk. Until it is finished it holds those
chunks too: about 7 MB for one chunk, 10 MB for 5×5 and 23 MB for 16×16; finished, 9 MB for 16×16.
So finish one area before you start the next. Dropped, an area is freed.

If your plugin has a chunk populator itself, no callback may wait for the thread that generates
(`join`, a channel): the populator needs your plugin, which waits. In `disable` it is allowed: your
areas have ended before it runs, and `generate` answers `NotFound`.

| Where | `Area::generate` |
|---|---|
| The plugin's own thread | works |
| `scheduler::run_async`, a command, an event | works, but not when the world's generation calls plugins (a plugin's generator or a [populator](plugins-providers.md#chunk-generators)): `WrongOwner` |

- **Limits:** 32 chunks on a side; per plugin 64 open areas with 2048 chunks together; on the whole
  server 4096 chunks and 2 other seeds (a world whose generator is a plugin's with `biomes_at`,
  density functions or `feature_factors` counts as one).
- **Memory:** all areas of the server share an eighth of its memory limit, at least 64 and at most
  256 MiB. An unfinished area counts with all it needs while it generates (9 MiB for one chunk,
  24 MiB for 16×16, 57 MiB for 32×32), a finished one and a copy with 36 KiB per chunk. A server
  with 1 GB has room for 14 unfinished areas of one chunk. Beyond that a new area answers `Busy`.
- **Threads:** at most half as many `generate` calls work at once as the server has chunk workers;
  others wait within their time and then return the progress unchanged, so keep calling.
- **Errors** mean the same in every function of an area, so a plugin can tell people what to do:

  | Code | Meaning | What helps |
  |---|---|---|
  | `Unsupported` | The server is too old. | Update the server. |
  | `WorldUnsupported` | Not in this world: a debug world, a plugin's generator that does not allow it ([`.areas()`](plugins-providers.md#chunk-generators)) or gets another seed, a world without data packs. | Another world, or its own seed. |
  | `NotFound` | The world, the area or the structure start is gone. | A new one once the world is loaded. |
  | `UnknownKey` | The data packs have no such feature or structure. | Another key. |
  | `CannotStart` | The structure cannot start in this chunk. | Another chunk. |
  | `Limit` | Too much for one call: more than 32 chunks on a side, a copy of more than 400 chunks or 4096 block entities. It never works. | Ask for less. |
  | `Busy` | Too many areas, chunks, structure starts or other seeds are open now, the areas need too much memory, or another call works on the area. | Drop areas you no longer need, try again later. |
  | `NotLoaded` | A chunk is not loaded, or the area does not have the chunk or the contents the call needs. | Load the chunks, or copy more. |
  | `WrongPhase` | The area is not finished. | `generate` until it is. |
  | `Other` | It failed. | After `generate`: a new area. After `feature` or `structure` the area is as before. |

- **Failures:** a step that fails ends its area, not the world: `generate` and the readers then
  answer `Other`. When the world unloads, its areas end first and every call answers `NotFound`.
- **What an area is not:** the same area always comes out the same, but not always block for block
  as the world. Where decorations of neighbouring chunks meet, the order in which the world's chunks
  were generated decides, and nothing records it. In plains and deserts a few blocks differ; in a
  dense forest or jungle one tree that did not fit moves the next ones, so whole trees stand
  elsewhere. Two worlds with the same seed differ in the same way. `STRUCTURE_GENERATE` does not fire: a structure
  that a plugin cancelled or changed in the world is whole and unchanged in an area.
- **Containers** hold their loot table, not items. Every write of them gives new loot, so restoring
  terrain refills its chests. Pots and suspicious sand are the same. What a container held before
  the write is lost, and an undo that puts it back doubles what players took meanwhile.
- **Entities:** `area.entities(x, z)` gives those that belong to structures (villagers, shulkers, item
  frames) as NBT with `id` and `Pos` and without a UUID. Spawn them once per write, after removing
  the ones that are there: item frames (the elytra of an End ship) and minecarts with chests carry
  items or loot, so each one spawned a second time doubles them. The animals a new chunk gets are
  not among them.
- **Updates:** `area.updates(x, z)` lists what the world does when a new chunk becomes live. Tick
  the `fluid_ticks` and `block_ticks` with `raw::blocks::tick_block` (`tick_kind::FLUID`,
  `tick_kind::SCHEDULED`) once the blocks around are written, or springs stay still. `marks` are
  fluids and blocks to be worked out from their neighbours: tick the fluids among them the same way,
  and give the blocks (some fences, walls and vines) to
  [`update_blocks`](#updates-for-blocks-that-are-already-there) with `BlockUpdates::Shapes`.

WebAssembly plugins can use all of this once their layer offers the functions; they have no threads
of their own, so worlds whose generation calls plugins will stay out of reach for them.

### Planning features

An area can also be a copy of loaded chunks, and any configured or placed feature of the data packs
can run on an area of either kind: a geode, an ore, a dungeon, a tree. The plugin gets what the
feature placed as data and decides what of it goes into the world (`soulshale.worldgen` 1.2). To
let a tree grow in the world at once, `place_feature` stays the short way.

```rust
use soulshale_plugin::area::{AreaChunks, AreaCopy, Feature};

// In a callback on the world: the 3×3 chunks around the block `at`.
let chunks = AreaChunks { x: (at.x >> 4) - 1, z: (at.z >> 4) - 1, width: 3, depth: 3 };
let mut area = ctx.world(world).copy_area(chunks, AreaCopy::new())?;
scheduler::run_async(move || {
    // Any thread. The same seed gives the same feature.
    let plan = area.feature(&Feature::configured("minecraft:amethyst_geode"), at, seed)?;
    // plan.blocks, plan.block_entities, plan.entities; all empty when it found no place.
})?;
```

- **Copy once, plan often.** Features on the same area see each other; `.discard()` leaves the area
  as it was. Plans on copies made one after the other cost the world's owner a copy each.
- **What a copy has:** blocks and biomes as they were at that moment, at most 400 chunks, all of them
  loaded (else `NotLoaded`). It shares the chunks' memory with the world, so making one is quick. It
  counts against the limits of open areas. Live entities and scheduled ticks are not copied:
  `area.entities` and `area.updates` have only what features added.
- **Contents of containers** are not copied, since no feature needs them and each costs the world's
  owner time. `read_chunk` with `ChunkRead::block_entities` then answers `NotLoaded`, so an
  unknown container is never taken for an empty one. `AreaCopy::block_entities()` copies them, at
  most 4096 per copy (else `Limit`): that takes the world's owner about 1.5 ms. For more, copy fewer
  chunks at a time and spread the copies over several ticks; `capture_chunk` takes a single chunk with
  any number. They are the real contents: written to another place, or back after players took them,
  they double the items.
- **Reach:** a feature writes into the 3×3 chunks around its origin, which the area must have. What
  it would write beyond them is dropped, as in generation. It reads up to 8 chunks away; if it needs
  a chunk the area does not have, the call answers `NotLoaded` and the area is unchanged. A larger copy
  helps then.
- **Placed features** (`Feature::placed`) run their placement rules from the lowest X and Z of a chunk;
  another origin is `InvalidArgument`. Their biome rule holds unless `.any_biome()` is set.
- **Place a plan once.** Every write of it gives new chests with new loot and new entities. The
  entities have no UUID, so that a second one does not clash with the first, and mobs have their start
  values (equipment, variant) already: do not finalize them again.
- **The world goes on meanwhile.** Compare its blocks with the copy before writing, or a chest that a
  player placed since is overwritten unseen.

### Planning structures

Any structure of the data packs can be placed on an area too, as `/place structure` would place it in
the world (`soulshale.worldgen` 1.3). It takes two steps, so that the plugin knows which chunks it
needs: `structure_start` lays the structure out and gives its box, `area.structure` places it and
gives the blocks, block entities and entities, like a feature's plan.

```rust
use soulshale_plugin::area::AreaCopy;

// On a thread of the plugin or in `run_async`: where would a village stand?
let start = world.structure_start("minecraft:village_plains", (chunk_x, chunk_z))?;
let (bounds, chunks) = (start.bounds(), start.chunks());
// In a callback on the world, with those chunks loaded.
let mut area = ctx.world(world.0).copy_area(chunks, AreaCopy::new())?;
// On the other thread again.
let plan = area.structure(start, seed, 0)?;
```

- **Never in a tick.** Neither step can be interrupted: a village is laid out in milliseconds, a
  mansion takes some ten to place, and large structures of data packs or the first use of a world's
  generator can take more than half a second. WebAssembly plugins use a background task.
- **The layout** is the same for the same chunk, and is that of the world's generator, in every
  biome. `CannotStart` means that the structure cannot start in this chunk; try another. The `seed` decides
  what the placement draws: damaged blocks, loot, equipment.
- **The area** belongs to the same world, is finished, and has every chunk of the box
  (`InvalidArgument` otherwise). `start.chunks()` has one more on each side: with them the edges are as
  in the world. Of what the structure would write beyond the area the rest is dropped; if it reads
  beyond it, the call answers `NotLoaded` and the area is unchanged.
- **A start is placed once:** `area.structure` uses it up, also when it fails. A plugin holds at most
  64 at once; they end when they are dropped, with the plugin and with their world.
- **Some look for the ground** only while they are placed (`start.settles()`: desert and jungle
  temples, swamp huts, igloos, shipwrecks, ocean ruins, buried treasure). The heights of their box
  are not the final ones, and they take no offset.
- **An offset** moves the others up or down: `area.structure(start, seed, offset_y)`. What leaves the
  world's height is dropped. Parts made for the ground stay on it, such as the paths of a village.
  Damage is drawn per position, so a moved ruin crumbles differently. The water of an ocean monument
  still ends at the sea level: raised above it, a monument is dry and lacks the few blocks that only
  replace water.
- **Large ones:** a copy has at most 400 chunks, which every structure of the game fits into; one of a
  data pack may not (`Limit`). `area.place_structure` gives no lists: `area.read_chunk` and
  `area.entities` then have the result, which is quicker for a mansion.
- **Worlds:** those with a built-in generator, also flat and void ones. Debug worlds and plugins'
  generators without built-in parts answer `WorldUnsupported`. Where a plugin's generator gives the
  biomes or heights, it takes part if it allows [areas](plugins-providers.md), and then only on a thread of your own.
- **Place a plan once,** as a feature's: every write gives new loot, new villagers and another elytra.
  To undo one, remove the entities it spawned too; what players took from its chests stays with them.
- **It is no structure to the world:** `/locate` does not find it, no pillagers or wither skeletons
  spawn in it later, and `STRUCTURE_GENERATE` does not fire.

## Entities

`ctx.entity(uuid)` on the entity's owner: `location`, `kind`, `teleport`, `set_velocity`,
`remove`, properties, names, passengers, attributes and modifiers, effects, persistent data,
equipment slots, and SNBT for import and export.

`move_to_world(to, flags)` (`soulshale.entities` 1.37) sends an entity that is no player to another
loaded world, with everything that rides it, players too. The call only queues the move: all stay
where they are until the chunks there are loaded, then all move in one step, or nobody. Who got off or
logged out by then stays. Nothing moves when the entity died or its chunk unloaded, the other world is
gone, one of the UUIDs is in use there, or a plugin cancels or changes the `PLAYER_TELEPORT` of a
riding player. No call tells you that a move was dropped: `ENTITY_WORLD_CHANGE` shows the arrival. A
newer move of the same entity replaces the one that waits. `entities.move_now` moves at once, but
needs an `Exclusive` task, in which every world stands still; there a rider whose `PLAYER_TELEPORT` is
cancelled stays behind and the others go.

The highest value of an attribute (`max_health` 1024) is the server's, `[attributes.max]` in
`soulshale.toml`; `set_attribute_max` (`soulshale.data` 1.13, also in `load`) changes it until the
server stops.

An attribute modifier of `add_modifier` is saved with the entity. For one that your plugin gives anew
each time, for example at every join, use `add_transient_modifier` (plugin ABI `soulshale.entities`
1.32): it counts the same and is never saved. It ends when a player leaves, when a mob's chunk unloads
or a mob moves to another world, and with the server. A death takes both kinds from a player, as in
Vanilla; with the Open Bukkit Layer installed the player keeps both, as on Paper. A second modifier
with the same id on the same attribute is refused.

Every property of `entities::prop` has a named, typed method (`health()`, `set_glowing(true)`,
`set_fire_ticks(100)`): `bool` for flags, `i64` for counts and ticks, `f64` for other numbers,
`Option<Uuid>` and `Option<Vec3>` for entities and positions. The `PLAYER_*` properties are on
`ctx.player(uuid)` without the prefix (`food()`, `set_may_fly(true)`, `set_walk_speed(0.2)`),
which has every entity method too. The world properties of `worlds::world_prop` are on
`ctx.world(world)` (`set_void_damage(false)`, `difficulty()`). The methods are generated from
the ABI's definition, so each new property gets one; `get(prop::X)` and `set(prop::X, &value)`
stay for codes the SDK does not know yet. Entity actions take an `Action` named after the
action, with what it takes: `ctx.entity(goat).act(&Action::goat_ram().target(victim))`.
`damage(amount, &Damage::of(kind).by(attacker))` hurts an entity as any damage does. `ctx.world(world).spawn(kind, pos, yaw, pitch, nbt)` spawns one;
`entities_near` and `entities_in` find them.
`leash_holder()` (`soulshale.entities` 1.34) tells what leads a mob or boat: a player, another entity
or the knot on a fence, `None` when nothing does; `Action::leash()` ties and unties.

Since `soulshale.entities` 1.17 `get_many` reads several properties in one call, and
`nbt_bytes` and `merge_nbt_bytes` read and merge an entity's data as binary NBT. Since 1.25
`load_nbt_bytes` replaces the data as Vanilla's `Entity.load` does: what the NBT leaves out gets
its default, only the UUID and the passengers stay.

Since 1.34 `effects()` lists the effects of a living entity: level, ticks left (-1 without an end) and
flags. A stronger effect hides a weaker one of the same kind that lasts longer; the weaker one follows
it in the list with `hidden` above 0. To take effects away for a while and give them back:

```rust
let kept = ctx.entity(uuid).effects()?;
for e in &kept {
    ctx.entity(uuid).remove_effect(Key::from_raw(e.effect))?;
}
// Later, the last one first, so that the hidden ones are hidden again:
for e in kept.iter().rev() {
    let effect = Key::from_raw(e.effect);
    ctx.entity(uuid).add_effect(effect, e.duration_ticks, e.amplifier, e.flags)?;
}
```

### Many entities at once

Since 1.30 three calls read, spawn and remove a whole list of entities, for editors, schematics and
rollbacks. A list is binary NBT: `{DataVersion, entities: [...]}`, each entity as a chunk saves it
with `id`, `Pos`, `UUID`, plugin data and `Passengers`.

```rust
use soulshale_plugin::abi::entities::{remove_list_flag, spawn_list_flag, spawn_result};

// In a task of the world. Moves what stands in the box ten blocks east.
// `uuids_in` is the plugin's own: the `UUID` of every entity of the list and its passengers.
let world = ctx.world(world);
let list = world.read_entity_list(area, 4096)?;
world.remove_entity_list(&uuids_in(&list), remove_list_flag::DISCARD_CONTENTS)?;
let by = BlockPos { x: 10, y: 0, z: 0 };
for entity in world.spawn_entity_list(&list, by, spawn_list_flag::KEEP_UUIDS)? {
    if entity.result != spawn_result::SPAWNED {
        // Keep entry `entity.entry` of the list: it is not in the world.
    }
}
```

- **Not in every event.** While the world ticks, as in a `ChunkLoad` handler, all three answer
  `WRONG_OWNER`, although `spawn` works there. Run a task of the world (`scheduler::run_on`).
- **Boxes.** An entity belongs to the box that holds the position of its lowest vehicle (`min`
  included, `max` excluded), with everything that rides it. Slices side by side give every entity
  once if they are read in the same tick. Over several ticks an entity can walk from one slice into
  the next: compare the UUIDs.
- **Limits.** A list has at most 4096 entities, passengers included, and 16 MiB
  (`entities::entity_limits`). A box with more answers `LIMIT` and is never cut short: read it in
  smaller slices. A call runs to its end inside the tick and costs a few microseconds per entity
  (filled chest minecarts about 15 to spawn), so split long lists over ticks.
  `NOT_LOADED` means that a chunk of the box or its entities are not there yet. Entities can come a
  little after the blocks of their chunk.
- **Moving.** Read, remove and spawn in the same callback, otherwise the entities change in between.
  `remove_list` drops what chest minecarts, hopper minecarts and chest boats hold, as `remove` does.
  A list has that already, so pass `DISCARD_CONTENTS` or the items are there twice.
- **Copying.** Without `KEEP_UUIDS` every entity gets a new UUID, and leashes between entities of the
  list hold on to the copies. A copy has a copy of every item its original carries, so a command that
  copies entities belongs to administrators.
- **`KEEP_UUIDS`** is for bringing back what the plugin removed itself. The server finds a UUID in use
  only among the loaded entities of this world. An entity that walked into an unloaded chunk or
  another world is there twice afterwards.
- **Blocks first.** Item frames, paintings and leash knots need the block they hang on: place the
  blocks before the entities.
- **What does not move.** The offset moves the position, the block a hanging entity is attached to and
  the knot of a leash. Homes, beds, hives and what villagers remember stay where they were.
- **Riders** sit on their vehicle as after a chunk loaded: each entity has its spawn event, getting on
  has none.
- **What became of them.** A list with a mistake spawns nothing. After that each entity has its own
  result: `SPAWNED`, `EXISTS`, `CANCELLED` by a plugin, `NOT_LOADED` or `REFUSED`. The
  passengers of a vehicle that was not spawned have its result. To try again, send only the entries
  whose lowest vehicle was not spawned. Never send an entry again whose vehicle is in the world: take
  a passenger that is missing out of its `Passengers` and send it as an entry of its own.
- **Scores and teams** are not part of the data, and an entity that is removed loses them, also when
  it comes back with its old UUID. A `Team` the plugin writes into the data is joined.
- **Commands.** A list can hold command block minecarts. Check the entities of a file you did not
  write yourself.
- **Data version.** A list with the `DataVersion` of another Minecraft version is refused.

In an event of a world that ticks, the three calls answer `WRONG_OWNER`. Run a task of the world.

`World::play_sound` and `World::show_particles` (`soulshale.worlds` 1.17) play a `Sound` or show
`Particles` to the players of a world in range (Vanilla's range, or the plugin's with `range`) in
one call from any thread, as Bukkit's `World.playSound` and `spawnParticle` do. The same values go
to one player with `Player::play_sound` and `Player::show_particles`:

```rust
let ding = Sound::new("minecraft:block.note_block.pling").pitch(2.0);
World::find("world")?.play_sound(&ding, pos)?;
player.show_particles(&Particles::new("minecraft:flame").count(20).speed(0.1), pos)?;
```

Players are entities too: `ctx.player(uuid)` adds their movement state, statistics,
advancements, inventories and menus; `Player::new(uuid)` works from any thread for messages,
titles, sounds, particles, kicks, transfers and moves to other worlds (`move_to`).
`records` (since `soulshale.players` 1.26) reads every statistic and obtained advancement
criterion in one call, as JSON.

### Players without a client

`FakePlayer::new(uuid, "Bot").place(ctx, &at)` (`soulshale.fakeplayers` 1.0) joins a player that has no client, as
bot plugins do with `PlayerList.placeNewPlayer` on Paper: a real player in every respect (saved
data, join and quit events, tab list, player count, chunk loading and ticking, mobs and
redstone see them) without the login checks. It works from every context: global events and
tasks, world tasks and other threads place the player before it returns (`OK`: it is in its
world; another world's owner hands it over). An event in the middle of its world's step (a
player's interaction, a block event) cannot have the whole world before it returns: there `OK`
means the world places the player at the next phase boundary of the same tick, in order with
the event's other writes, and its join event comes then; until then the player is not online,
and writes to it wait behind its placement. On Paper the join event comes inside the call
(known deviation, #1975). It returns
`DENIED` while a player with that id is online and `NOT_LOADED` if the spawn chunks cannot
load. A later real login with the same
id takes the normal duplicate path (the placed player leaves first).

The player's input is client packets: `network::receive` handles them with the same checks as
a real client's (movement, interactions, chat). The only thing the server answers on its own is
a teleport confirmation, so a teleport of the server (or a plugin) lands at once. The plugin
moves the player itself, so the server keeps the motion it gives the player's own entity (the
`set_entity_motion` of a hit, knockback or `setVelocity`, the `add_entity_motion` of an
explosion) for it: `raw::fakeplayers::take_packet` (1.1, from any context) returns the
oldest of these packet bodies, nothing when none is left (at most 64 are kept).
`raw::fakeplayers::remove` lets the player quit (saved, quit event, out of the tab list), in a
world's step at the next phase boundary of its tick, and returns `NOT_FOUND` for players that were not placed this way.

## Loot and raids

`raw::loot::roll` rolls a loot table of the loaded data packs in a world: a chest-like context
at an origin with luck, or an entity's with the looted entity and its killer; a seed makes the
roll reproducible. The stacks are item stack handles of the plugin. `raw::raids` lists a
world's raids (center, state, waves, bad omen level, health of the raiders), their raiders
and heroes, and sets a raid's bad omen level.

## Structure templates

`raw::structures` (`soulshale.structures` 1.1) works with structure templates, the format of
structure blocks and Vanilla's `.nbt` files, each step in one call: `load` reads template NBT
(gzip or not), `capture` copies an area of a world (up to 512×384×512 blocks, with its
entities on request), `find` takes one of the data packs or the world's `generated` folder,
`store` registers one under a key (and saves it with `store_flag::SAVE`), `forget` drops it
again. `place` puts a template into a world like a structure block does: rotation, mirror,
integrity with a seed, a palette and the entities. Block entities placed get the template's
data, entities a new UUID each; what stood there before is replaced without dropping its
contents. `info` tells the size, palettes, blocks and entities, `save` the template's NBT.
A template handle belongs to the plugin until `release`.

`capture` and `place` stop their world until they are done: roughly 0.2 µs per block to capture
and 0.3 to 0.6 µs to place, so 64×64×64 blocks can take longer than a tick. Two ways around that:

- `place_begin` plans the placement on a thread of the server, then `place_part` places about as
  many blocks per call as you say, e.g. once per tick until it returns true. All parts together
  give the same result as one `place`, however you cut them.
- [`read_chunk` and `write_chunk`](#reading-and-writing-whole-sections) move plain blocks of large
  areas faster and chunk by chunk.

```rust
let placement = raw::structures::place_begin(ctx, world, template, &spec)?;
// Then once per tick:
if raw::structures::place_part(ctx, world, placement, 20_000)? {
    raw::structures::place_release(placement)?;
}
```

The world goes on between two parts: water flows and sand falls. Place with `place_flag::STRICT`
where that matters. `place_release` before the end leaves out the
rest; what was placed stays. A placement that
is not complete when the server stops is not continued.

To turn block states without a template (clipboards, palettes), use
`raw::blocks::transform_states(states, rotation, mirror, &mut out)` (`soulshale.blocks` 1.17) for
a list or `BlockState::transformed(rotation, mirror)` for one state, with the constants of
`abi::structures::rotation` and `mirror`. It is the logic templates are placed with: mirrored
first, then rotated clockwise as seen from above. It works on any thread and needs no world.
`BlockState::NONE` stays as it is; an unknown state is an error and nothing is written. Only the
states turn: move the positions, block entity data (such as a jigsaw's) and entities yourself.

## Data of older versions

What a plugin saves itself (schematics, kits, shops, an undo history) is not upgraded with the
world. Save the server's data version with it (`DataVersion::current()`), and on reading let the
server bring the data to its version: the fixes are the ones worlds get.

```rust
let saved = DataVersion(file.data_version);            // e.g. 2586, Minecraft 1.16.5
let state = saved.block_state("minecraft:grass_path")?; // Some(dirt_path); None: block is gone
let biome = saved.biome("minecraft:mountains")?;       // minecraft:windswept_hills
let chest = saved.block_entity(&nbt)?;                 // binary NBT with its `id`
let zombie = saved.entity(&nbt)?;                      // with its passengers
let stack = saved.item(&nbt)?;                         // an ItemStack
```

In other languages: `blocks.upgrade_state` (`soulshale.blocks` 1.18), `data.upgrade_nbt` and
`data.upgrade_biome` (`soulshale.data` 1.9). They work on any thread, also in `load`; only the
`ItemStack` of `item` needs the running server.

- **Versions**: block states and biomes from 1.12 (data version 1139), block entities, entities and
  items from 1.9 (169; the lowest data version taken is 165, shortly before that release) to the
  server's. A server older than `soulshale.data` 1.12 takes nothing from below 1139. Numeric block
  ids (1.12 schematics) are only covered [in a chunk](#chunks-of-older-versions); block states have the
  names 1.12 gave them (`minecraft:stone[variant=granite]`).
- **Data from before 1.12** must come with the version that saved it. Minecraft 1.11 gave block
  entities (704) and entities (705) new ids: `Chest` became `minecraft:chest`, `PigZombie`
  `minecraft:zombie_pigman`. A record with an id its version did not have comes back unchanged as a
  whole, with old items in it and without an error. A file without a data version, such as a
  `.schematic`, tells by these ids which side of 1.11 it is from.
- **What stays unconverted** of such data: records from before 165 (Minecraft 1.8 and older), which
  are refused; block states, biomes and whole chunks from before 1139, which are refused too; the
  copies some fixes leave behind in fields nothing reads any more. Flower pots and note blocks have
  no block entity since 1.13: their records come back with an id that no longer exists, and what
  was in them is only put into the block [in a chunk](#chunks-of-older-versions).
- **Data of the server's own version** goes through the same checks and comes back as it was, so
  call these functions for every file and you find a mistake before the next Minecraft update does.
- **Success** means that every fix the server knows was applied, not that it knows the content.
  Block entities, items and fields of mods come back unchanged. Only `block_state` tells that
  a block does not exist.
- **Errors**: `UNSUPPORTED` for a version outside the range or an unknown kind, `INVALID_ARGUMENT`
  for data that is not what it should be (no NBT, no `id`, an item stack from before 1.20.5
  without `Count`, a text that is no block state), `LIMIT` for a record that is too large, `ERROR`
  when the system starts no thread for a deeply nested record (try again later). Keep the
  original on every error, and whenever something is missing from the result.
- **Limits**: a record has at most 2 MiB, takes at most 32 MiB in memory when it is read and is
  nested at most 512 levels deep; the result may be larger than 2 MiB, but not deeper. The upgrade
  itself needs more memory than that, see **Time and memory**.
- **Save the text of a block state, never its number**: a `BlockState` is valid until the server
  stops.
- **Newer data** is refused. A plugin may pass the server's version for it instead: then nothing
  is changed, and what the older server does not know is lost when the data is used.
- **What a single record cannot know**: some fixes of 1.13 look at the block and its block entity
  together. The colour of a 1.12 bed is in its block entity, so its state gives a red bed; a
  trapped chest from before 1.13.1 has the id of a normal one.
- **Time and memory**: tens of microseconds for a common record, but one to two seconds and 200 MiB of memory
  for the worst one within the limits, several seconds on a slow or busy machine. A few small
  records are fine in a callback; whatever comes from players or in bulk belongs into
  `scheduler::run_concurrent`. A WebAssembly plugin's record and result count towards its memory limit
  (64 MiB by default); the time inside the server does not count towards its deadline, but a
  callback on a world thread ends after 10 seconds in all, and a plugin that holds up ticks for too
  long is stopped.

### Chunks of older versions

`upgrade_chunk` (`soulshale.data` 1.11) brings a whole chunk record to the server's version. It is
for chunk data the plugin already has, such as its own backups or schematics (the numeric blocks
of a 1.12 schematic, put into a chunk record). It does not convert worlds: the server
[does that itself](worlds.md), and this function neither reads nor writes files.

```rust
scheduler::run_concurrent(move || {
    let chunk = upgrade_chunk("minecraft:overworld", GeneratorType::Noise, &nbt);
    // ...
})?;
```

- **The chunk** is binary NBT as in `region/` files, uncompressed, with its `DataVersion` (1139,
  Minecraft 1.12, to the server's), its position (`xPos`, `zPos`) and the sections, block entities
  and entities where its version has them. What single records cannot know is right here: beds,
  banners, skulls, flower pots, note blocks and doors of 1.12 get their states.
- **Dimension and generator** are those of the world the chunk was saved in, since some fixes depend
  on them: chunks of the overworld from before 1.18 become 24 sections high, and only those of the
  noise generator are marked to get terrain below Y 0. For a schematic take `Flat`: nothing is
  to be generated below it.
- **Success** means that every fix the server knows was applied, not that it knows everything in
  the chunk. Blocks, entities and fields of mods come back unchanged, although the server refuses
  to load a world with such a chunk.
- **What is missing from the result**: the structures that worlds from before 1.13 keep in `data/`;
  entities from 1.17 on and points of interest from 1.14 on, which are records of their own
  (upgrade the entities with `DataVersion::entity`). Panes, fences, wires, stairs and double chests from
  before 1.13 get their shapes from the blocks around them, which the server works out when it ticks
  a chunk; the result only lists their places in `UpgradeData`.
- **Errors**: as above. `UNSUPPORTED` also for a missing `DataVersion` or an unknown generator,
  `INVALID_ARGUMENT` for a chunk without a position, for no valid dimension name and for a chunk that
  does not have the form of its version. The message says where and why: `chunk 3, -2: ...`.
- **Limits**: at most 4 MiB, 64 MiB in memory when it is read and 512 levels. What the fixes add is
  limited too: 8 MiB for the copies some leave behind, 32 MiB for what old ticks, sections and carving
  masks become. If a chunk has too many entities, take them out and upgrade them one by one.
- **Time and memory**: the worst chunks within the limits take about 10 seconds and 350 MiB of
  memory, longer on a slow or busy machine, and several at once add up. Call it only in
  `scheduler::run_concurrent`, one at a time (a `Mutex` around the call) unless you know that the chunks are small.
- **The result can be larger than the chunk**, up to 35 MiB from 4 MiB in our measurements. A
  WebAssembly plugin has 64 MiB of memory by default, and the chunk and the result both count.

## Reading backups

A plugin can read single chunks out of the server's [backups](worlds.md#backups) while the server
runs, for example to bring back a built-over area. Nothing has to be restored for it, and the plugin
cannot change a backup (`soulshale.backups` 1.1).

```rust
use soulshale_plugin::{backups, nbt::Compound, scheduler};

scheduler::run_concurrent(|| {
    let read = || -> Result<()> {
        for backup in backups::list()? {               // newest first
            soulshale_plugin::info!("{} {:?}", backup.id, backup.label);
        }
        let backup = backups::open(&id)?;
        if !backup.has_world("minecraft:overworld")? { return Ok(()); }
        if let Some(nbt) = backup.chunk_nbt("minecraft:overworld", 4, -2)? {
            let chunk = Compound::from_bytes(&nbt)?;   // sections, block_entities, ...
        }
        let entities = backup.entities_nbt("minecraft:overworld", 4, -2)?;
        Ok(())
    };                                                 // `backup` is closed here
    // ...
})?;
```

- **What you get:** Vanilla's chunk NBT of the server's version, the same for incremental and zip
  backups and for both [world formats](worlds.md). Chunks of an older version are upgraded first;
  those from before 1.20 only with `storage.upgrade-old-worlds`, as in the world itself.
- **`None` or an error:** `None` means that the chunk was not generated then (or had no entities). A
  chunk that is there and cannot be read is always an error, and its code says why:

  | Code | What happened |
  |---|---|
  | `NotFound` | The backup is not open any more. Open it again. |
  | `NotLoaded` | The world is not loaded. |
  | `InvalidArgument` | The backup does not have this world. |
  | `Unsupported` | The chunk is from before 1.20, and `storage.upgrade-old-worlds` is off. |
  | `Limit` | The server has too little free disk space. |
  | `Other` | The chunk or the backup is damaged, or the file cannot be read. |

- **Which worlds:** those that are loaded now. `has_world` tells whether an open backup has one, without
  reading a chunk.
- **Only in a background task** (`scheduler::run_concurrent`) or on a thread of your own. Inside an event
  or a command the answer is `WrongOwner`: reading would hold up the tick.
- **Read region by region.** The first chunk of a region (32 by 32 chunks) unpacks the region's file, the
  next ones come from it. An open backup keeps up to 8 such files, about 1 GiB at most, in the backup folder;
  they are gone when it is closed. With less than 512 MiB of free disk space left over nothing is unpacked, and
  the call fails.
- **An open backup is not deleted** by `backup.keep`. So close it (drop `OpenBackup`) when you are done. The
  server closes it when the plugin stops or no chunk was read for 10 minutes. A plugin has at most 4
  open at once.
- **Nothing twice:** entities in a backup have the UUIDs they had, and containers are as full as they
  were. Remove what is in the world now before you put the old state there, or items and animals exist
  twice.
- **What you do not get:** the files of a backup, its folder and the data of players.

`commands.blocked` with `soulshale backup list` also keeps plugins from listing and opening backups.
WebAssembly plugins need the capability `backups.read`.

## Maps

`raw::maps` reads and changes a map by its id (scale, centre, dimension, tracking, lock),
creates maps, reads their colours and the players their updates go to. A plugin that draws a
map itself (Bukkit's `MapRenderer`s) sets `set_plugin_drawn`: the server then sends no
colours of its own for that map, and the plugin sends its pixels and cursors with
`player.view().map(id, &MapCanvas::new().pixels(x, z, width, &colors))` ([Client views](plugins-packets.md#client-views)).

## Trimming chunks

`raw::trim` (`soulshale.trim` 1.2) is the world storage side of removing barely visited
chunks; the trim plugin (`soulshale-trim`) is its user. A plugin never writes region
files: `scan_region` judges the stored chunks of a region (time players spent near them, block
entities and entities of players, unknown or unreadable data) and gives each a fingerprint of
its records; `places` and `poi_places` name the chunks that stay around places of players, the
spawn and online players. `remove` takes the chunks of one region with their fingerprints:
the server reads them again, keeps every chunk whose records changed since the scan or that
the rules keep now, writes the others into the undo store (`trim/` in the server folder) and
syncs it, and only then deletes, on the world's thread, those that are not loaded, have no
player near and were not saved meanwhile. `restore` puts an undo file back where the world
holds no chunk now, each chunk once; `run_create`, `runs`, `run_read`, `run_write` and
`run_remove` keep a trim's state (`run.json`), `backup` makes a named backup, `busy` tells when
ticks are slow. A trim belongs to the plugin that made it: no other plugin sees, restores or
deletes it. It also belongs to the world with the UUID it was made in: another world that gets the
name later does not see it (trims of older servers note no UUID and go by the name).
Worlds of plugin generators are refused, except for
[the generator's own plugin](#worlds-of-your-own-generator).

**Where you may call it.** These functions read files and wait for the world. A plugin that holds its
lock at that moment and a tick that needs the plugin would wait for each other, so the server refuses
such calls with `WrongOwner` before anything happens:

| Called from | `places`, `run_create`, `remove`, `remove_chosen`, `restore`, `backup` |
| --- | --- |
| a thread of your own, `scheduler::run_concurrent` | work |
| `scheduler::run_async` of a `concurrent` plugin | work |
| `scheduler::run_async` of a `serialized` plugin | `WrongOwner` |
| an event, a command, any other callback | `WrongOwner` |
| a WebAssembly plugin | `WrongOwner` |

`regions`, `scan_region`, `poi_places` and `run_remove` are not refused, but use them in the same
places: with the plugin's lock they can hold up a world for up to a minute.

### Removing chosen chunks

`remove_chosen` (since 1.1) removes exactly the chunks an operator chose, so that new terrain is
generated there (`//delchunks` of a world editor): up to 1024 chunks of one region per call, with
everything in them, buildings and full containers too. It saves and unloads those that are still
loaded, puts the chunk, entity and POI records into the undo store and then deletes them.
`results` says for each chunk what happened:

| `trim_keep` | The chunk |
| --- | --- |
| `NONE` | was removed |
| `PLAYER` | stays: a player is within the view distance and two chunks |
| `LOADED` | stays: a ticket keeps it loaded (`/forceload`, a portal, a plugin; also the ring of chunks around it), or it did not unload within some seconds, e.g. with `/save-off` or while the server does not tick |
| `CHANGED` | stays: it was saved in between, try again |
| `UNREADABLE` | stays: a record of it cannot be read, so it could not be put back |
| `MISSING` | was not stored: nothing to do |

- **The server asks nobody.** Give the command a permission of its own and a confirmation that
  shows the number of chunks.
- **Call it from a thread of the plugin's own** or in `run_concurrent`. It waits for the world and the disk, some seconds
  for a region of loaded chunks, which unload in small groups. It needs a server that ticks.
- **Use one trim per command**, `run_remove` it when nobody will undo the command any more, and
  compare `world().free_bytes` with the size of the chunks (`scan_region`) first: the undo store is
  a full copy.
- **Beds, last positions of offline players, lit portals and lodestones are not protected.**
  `places` and `poi_places` name them; warn before removing them.
- **New terrain does not match its old neighbours exactly:** trees, double chests and portals can
  be cut at the border, and generated chests have new loot.
- **The End's exit portal does not come back.** Its chunks (around 0 0) are generated without it, and
  the dragon fight places it only when a dragon dies or is summoned again. Keep those chunks.
- **A crash or a stop in the middle (`gone`) loses and doubles nothing.** The world is saved before
  the undo store is written. A chunk that is in both afterwards is taken out of the undo store when
  the world opens again, before anybody can change it.

### Worlds of your own generator

Since `soulshale.trim` 1.2 `run_create` and `remove_chosen` also work in a world whose generator
your plugin registered itself, by name (`plugin:<name>[:<id>]`) or as the generator of worlds that
name none (`replace`): it knows which chunks nobody needs and what its generator makes in their
place, e.g. the unclaimed plots of a plot world. Ask for 1.2 before you offer the command; older
servers answer `UNSUPPORTED`. `UNSUPPORTED` stays the answer

- for `remove` in every world of a plugin generator: its rules keep what players left, but not a
  building of plain blocks;
- for the generator of another plugin and for every `bukkit:` generator;
- in a world that had another generator before yours, since yours would not make those chunks the
  same way again: one [taken over](#take-over-a-world), or one from before Soulshale stored its
  generator. Where the server's owner switched the generator (`generation.switch = true`), it works;
- while the generator is missing or has failed in that world: the chunks would stay holes.

`TrimWorld::plugin_generator` is set in these worlds as before. `generator` names a `replace`
generator `chunk-generator:<plugin id>`, in the worlds it really generates: one it leaves to the
server's own generator is trimmed like any other. Up to 0.1.0-beta.39 such worlds were not protected.

## AI

Mobs follow goals: `ctx.entity(mob).add_goal(Goal::new(priority, flags, can_use, tick))` adds
one that reads the mob's state each tick and answers with actions (move, look, jump, target).
`set_target`, `navigate`, `move_to`, `attack` and `clear_goals` steer a mob directly;
A goal that has to ask the API implements `MobGoal`: its functions get a context that reads the
world and steers the mob (`add_context_goal(ContextGoal::new(key, priority, flags, goal))`).

`ctx.world(world).spawn_npc(&Npc::player("Guard").ai(true), pos, yaw, pitch)` spawns an NPC that
clients see as a player (with a `skin`), `Npc::mob(kind)` one of another type. See the example
`npc`.
