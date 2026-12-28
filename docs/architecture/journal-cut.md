# Journal cut: what a commit writes of entities and block entities

With the built-in stores, every commit (`storage.commit-interval`, the autosave, `save-all`)
publishes one group of records that recovery applies whole or not at all. Blocks, scheduled
ticks and POI already reach the group as changed chunks. Entities and block entities live
outside the chunks, so a save point writes them back into their chunk's stored lists first.
Writing all of them costs time linear in the size of the world. With
`storage.journal-cut = "incremental"` (the default) a cut writes only what decides items. Save
rounds between the ticks write everything else.

## The invariant

For every record, the cut at time T leaves in the group the items its live owner has at T. The
items are stacks, inventories, the entities a chunk holds (chunk membership), riding and the data
plugins keep. Everything else may come from an earlier moment at which these items were already
the same: position inside the chunk, motion, age, AI, cooldowns and cook times. Such a record
is a real past state of its owner whose items equal the present ones. Recovering it neither
copies nor loses an item, because every other record agrees with it on the items.

## Who marks what

Changes are captured where the state is stored, so a new write path cannot bypass them:

| Change | Where it is marked | Code |
|---|---|---|
| An item field of an entity (stack, equipment, inventory, offers, carried block, sheared) | `Tracked<T>`: `DerefMut` sets the field's bit; reads through `Deref` do not | `soulshale_game::state::cut` |
| Every field of an entity's kind data | `#[derive(CutTracked)]`: a field takes part by its type. An untracked `ItemStack` or `Compound` counts as always changed. A field of any other type compiles only if the type is `Copy`, `CutTracked` or `CutState` (a promise that it holds no stack, written next to the trait); leaving a field out needs `#[cut(state = "why")]` | `soulshale-macros` `cut.rs` |
| A kind store without `CutTracked` | does not compile (`CutRows for Dense<T: CutTracked>`) | `soulshale_game::entities::cut` |
| Tags, persistent and Paper data, foreign keys, kept keys, leashes | `TrackedMap` notes every inserted, removed or mutably reached key | `soulshale_game::state::cut::TrackedMap` |
| An entity entering or leaving a chunk (spawn, despawn, move, UUID change) | the section index marks the chunk; moves inside the chunk do not | `soulshale_world::entity::SectionIndex` |
| Riding | `add_passenger` / `remove_passenger` mark the records of both roots | `soulshale_game::entities::access` |
| State that goes with items without being one (a chicken's egg timer, a goat's horns, an allay's duplication cooldown) | the mob tick's watch marks a mob whose tick spawned or removed an entity or emitted an item-relevant effect or world action (exhaustive matches) | `TickWatch`, `effect_changes_items`, `action_changes_items` |
| Player interactions with an entity, NBT merges, experience orb merges | explicit `Entities::cut_mark` | `entity_action.rs`, `apply_entity_nbt`, `experience_orb.rs` |
| Block entities | the change sequence of every entry (`get_mut`, `mark_changed`, insert, remove, kept data) against the sequence its chunk was last written at. `get_mut_unchanged` is only for timers whose ticks change no item | `BlockEntities::cut_chunks` |

Completeness is enforced by these types, not by the access path. This is why
`Entities::store` may stay public: every write through it either goes through the section index
(positions only change through `EntityMut::set_pos`, spawn and despawn, and the columns cannot
be written from outside the crate) or reaches an item field through `Tracked`. Every new
`Tracked` (`new`, `Default`, `Clone`) starts marked, so replacing kind data whole or taking a
field out marks it. An entity's tick that works on a copy of its data and writes it back takes
the copy with `cut::lent_copy`, which keeps the original's marks; otherwise every resting item or
trident would be marked in each tick. The one way past the bits is to move a written wrapper to
another entity (`mem::swap`, a lent copy). No code does that, and the shadow check finds it
(`swapped_wrappers_are_found_by_the_shadow_check`).

The marks belong to the record that holds the entity now: the root vehicle's chunk. A root
vehicle with exactly one player aboard is saved with that player's data, and players are
checkpointed whole at every cut. A player's own changes therefore mark no chunk, and the cut
drops them.

`chunks.on_disk` (`Level::chunks_on_disk`) answers plugins from the same marks. It also looks at
`CutMarks::touched`: the entities a plugin set something of that holds no item. They are no work for
the cut, the next record round writes them; until then their chunk does not count as on disk. While
a step has the entities out of the level, no chunk does.

`chunks.on_disk_since` (`Level::chunks_on_disk_since`) answers for chunks that change all the time.
A mark names the next time the game writes its records back into the chunks
(`Chunks::written_back`, once per cut and full write). A chunk captured after that has everything
from before the mark. Its save counts once all its records are encoded and the store no longer owes
the batch (`ChunkStore::unsaved_since`), so not before the group of the journal is published and
installed. While somebody holds a mark in a world, its cut also writes the entities in
`CutMarks::touched`.

## The cut

`Level::save_cut`, between the ticks:

1. The block entity chunks with a newer change are serialized on the pool and written back.
2. Entities that moved into hidden chunks are unloaded, as in a full cut. If such a chunk cannot
   load (an unreadable record), they are stored with the nearest chunk that can be saved
   (`Level::store_stranded`): their data keeps their own position, and the unreadable record is not
   touched. They come back with the chunk that stores them. A cut waits for a visible chunk whose
   entities still load; after 60 seconds, and at the stop, what is in it joins its stored
   entities instead (`Level::store_waiting_entities`).
3. The marked entity chunks are serialized on the pool and written back. Their marks, and those
   of every entity in their records, are cleared.
4. POI and the chunk capture follow as before. Dense chunks being generated are packed by their
   encode job on the pool, not on the tick.

Loading a chunk's entities or block entities clears the entities' marks but marks the chunk: the
load can change what a full write would write (legacy fields the upgrade keeps, text in another
form, items a loot table replaces, a duplicate UUID, an entity lying in another chunk), so the
record as loaded is not yet what the journal must hold. The record round or the cut writes it
once. A chunk whose entities unload is written and cleared.

## Record rounds

The save rounds before a cut (`start_pre_rounds`, every 100 ticks in the second half of the
interval, every 20 in its last 100) also start a record round (`Level::start_record_round`).
The round writes every chunk with entities or block entities back from the time left in the ticks,
at most 2 ms per tick. A chunk's entity records are worked out in parts of 16 on the tick helper
threads, and a chunk whose records would not fit the step's remaining budget at the recent time
per record waits for the next tick; every step writes at least one chunk. A cut with fewer chunks
than one part of its fork splits their records among the threads the same way. Its records join
the next group like any record written before the cut.
On an overloaded server the round falls behind. The cut stays correct, only the positions and
timers in the journal get older.

## Checks

- **Shadow check** (`Level::cut_divergence`): after an incremental cut, a full cut is worked out
  and compared in a projection of items, UUIDs, riding, leashes and kept data. It always runs in
  debug builds and fails tests on a difference. On a server it runs with
  `storage.journal-cut-verify = true`. A difference is logged as an error, and that cut is
  written in full.
- **Fallback:** `storage.journal-cut = "full"` writes every record at every cut, as before.
- Shutdown, `save-all flush`, `save-all`, plugin world saves, session checkpoints and every save
  without the journal (a storage slot of a plugin, no record rounds) always write in full.

Journal format, groups, `SaveFence`, recovery and the files are the same in both modes. A world
moves between them without a conversion.
