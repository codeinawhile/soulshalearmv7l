# Providers and services

[Plugin development](plugins.md) › Providers and services

## Chunk generators

`slots::generator(name, replace, create)` registers a generator; worlds choose it with
`generator = "plugin:<name>[:<id>]"` ([Worlds](worlds.md#world-generators)), and `replace`
makes it the generator of worlds that name none. `create` makes one `ChunkGenerator` per world
from its `GenWorldView` (name, seed, height, biomes, and the `<id>` as `generator_id()`);
its `steps` say which of the server's own steps still run (biomes, caves, decorations,
structures, mobs) and which the plugin does. Generators run on many threads at once and get
whole chunks as arrays of numeric block state ids (`BlockState::parse(..).0`).

```rust
slots::generator("flat", false, |_world| {
    Ok(Box::new(Flat { layers: vec![BlockState::parse("bedrock")?.0] }) as Box<dyn ChunkGenerator>)
})?;
```

`slots::Generator::named(name)` registers one with optional calls, which its `ChunkGenerator`
answers through default methods; each is made only when chosen:

- `.replace()`: as `replace` above.
- `.biomes_at()`: a generator with its own biome step answers `biomes_at` for single 4×4×4
  cells. The server's structures (villages, monuments, strongholds), carvers and
  `/locate biome` then follow the plugin's biomes instead of the built-in biome source. It is
  called from many threads at once; an error stops the world's generation.
- `.population()`: `populate` gets the 3×3 areas of the populate step (blocks as in `step`) and
  a `Population` that adds entities as SNBT with `id` and an absolute `Pos` inside an area.
  Without it, `populate` runs `step(gen_step::POPULATE, ..)`.
- `.block_entities()`: `Population::block_entity(cx, cz, snbt)` also adds block entities (with
  `id` and absolute `x`, `y`, `z`) to the area of chunk `cx`, `cz`; the block there must have
  that type.
- `.existing_block_entities()`: `Population::existing()` lists the block entities the areas hold
  (type, position, network NBT); the server copies them out for every call.
- `.spawn()`: `spawn` names the column where the spawn search of a new world starts (Vanilla's
  generator origin, the role of Bukkit's `getFixedSpawnLocation`), for example dry land the
  generator knows of. The server searches that chunk first, then the chunks around it, for a
  column a player can spawn on. Without it, or when `spawn` returns `None`, the search starts
  at chunk 0, 0.

```rust
slots::Generator::named("lands").biomes_at().population().register(|world| {
    Ok(Box::new(Lands::new(world)?) as Box<dyn ChunkGenerator>)
})?;
```

A record the server cannot place (outside the call's areas, a block entity on the wrong block)
stops the world's generation.

### Density functions

A generator that keeps the server's terrain steps can still shape the terrain and the climate:
`slots::density_function(name, create)` registers the density function type
`<plugin>:<name>`, and a generator registered with `.densities()` names in
`ChunkGenerator::densities` which density functions of the world's noise settings its types
replace, as (target, type) pairs. A target is a noise router field (`final_density`, `depth`,
`continents`, `erosion`, `ridges`, `temperature`, `vegetation`, `chunk_surface_level`) or a
`worldgen/density_function` entry (`minecraft:overworld/sloped_cheese`), which is then replaced
wherever the settings use it. Everything else of the built-in generator follows: biomes, noise
caves, aquifers, ore veins, surface rules, carvers, structure heights and their terrain
adaptation, `/locate` and the spawn search.

`create` makes one `DensityFunction` per world, with the least and greatest value it can have
(`Density::new(f, min, max)`; the server skips sampling where these bounds show the result
cannot change, so values outside them generate wrong terrain) and, with `.columns()`, that it
does not depend on Y. `sample(grid, out)` gets regular grids of block positions (the corners of
the interpolation cells, one point per column for column functions; single points where the
server looks values up one by one) and writes one value per point, Y fastest, then X, then Z.
It runs on many threads at once, must give the same value for the same position every time,
and an error stops the world's generation.

```rust
slots::density_function("height", |world| {
    Ok(Density::new(Height::new(world.seed()), -1.0, 1.0).columns())
})?;
slots::Generator::named("lands").densities().register(|world| {
    Ok(Box::new(Lands::new(world)?) as Box<dyn ChunkGenerator>)
})?;
// In Lands: fn densities(&self) -> Vec<(String, String)> {
//     vec![("minecraft:overworld/continents".into(), "lands:height".into())]
// }
```

### Feature rules

A generator that keeps the server's features step can change how often it places single
placed features: registered with `.feature_rules()`, it returns from
`ChunkGenerator::feature_rules` (feature, scale) rules for its world. The feature is a
`worldgen/placed_feature` key as the biomes list it (`minecraft:ore_diamond`,
`minecraft:trees_plains`) or `#` and a tag of them; the scale is 0 (skipped) to 64: 1 keeps
Vanilla's placements, 0.5 places each with probability one half, 2.5 runs the placement twice
and a third time at half the positions. A later rule overrides an earlier one, so a tag can be
scaled and single features of it set apart. Every other feature keeps its Vanilla random, and an
unknown key or tag or a scale out of range stops the world from starting (`soulshale.slots`
1.9).

```rust
slots::Generator::named("lands").feature_rules().register(|world| {
    Ok(Box::new(Lands::new(world)?) as Box<dyn ChunkGenerator>)
})?;
// In Lands: fn feature_rules(&self) -> Vec<(String, f32)> {
//     vec![("minecraft:ore_diamond".into(), 0.5), ("minecraft:trees_plains".into(), 0.0)]
// }
```

`slots::populator(stage, f)` adds blocks after a stage of every world's generation.
Declare `provides = ["chunk-generator"]` in `plugin.toml`.

Blocks a generator writes are stored as they are. Water or lava it places next to air would
stay still, and fences, walls or vines would keep the shape they were written with, so
`GenChunkView::mark_post_processing(&positions)` marks them, as Vanilla's generation does: when
the chunk becomes full, a marked fluid flows and a marked block takes its shape from its
neighbours. It accepts absolute positions in the view's area, in its terrain steps and in
population, not in the biome step (`soulshale.slots` 1.7).

## Permission provider

`slots::permission_provider(|player, node| Permission::Allow)` answers every permission check
of the server; `Permission::Undefined` leaves the decision to the node's default. One plugin
provides it.

## Player data store

`slots::player_data(store)` makes the server keep its players' records in the plugin's store
instead of the world's files in `players/`, e.g. in a database shared by several servers.
Declare `provides = ["player-data"]` in `plugin.toml`; one plugin provides it. A
`PlayerDataStore` reads and writes whole records per player: `PlayerRecord::Data` (named NBT,
uncompressed, in Vanilla's player file layout; the server upgrades old versions) and the
statistics and advancements (UTF-8 JSON).

- `open` comes once at startup with the world's name and folder; an error stops the start.
- Writes come one after another, in the server's order, from one thread that is never a tick's.
  Reads come from any thread, also while a write runs, and see every write made before them.
- `Ok(None)` is "no such record"; every failure is an `Err`: the player's join is refused and
  nothing is written over its record. A join waits for `read`, so answer fast or from a cache.
- At shutdown the plugins' `disable` comes first, then the players are saved; the store keeps
  answering until `close`, which comes once after the last write.

## Services

Plugins offer each other C tables:

```rust
#[repr(C)]
pub struct Greeter { pub greet: unsafe extern "C" fn(name: Str, out: *mut u8, len: usize) -> usize }
static GREETER: Greeter = Greeter { greet };

soulshale_plugin::provide_service("greeter", 1, &GREETER)?;
// in another plugin:
if let Some((greeter, 1)) = unsafe { soulshale_plugin::find_service::<Greeter>("greeter") }? { /* ... */ }
```

A service has a name and a version its provider chooses; consumers check the version before
they use the table. List `depends` or `soft-depends` in `plugin.toml` so the provider loads first.
