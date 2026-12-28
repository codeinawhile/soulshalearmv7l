# Events

[Plugin development](plugins.md) › Events

Every event kind has a marker type in `soulshale_plugin::event` (`event::PlayerJoin`,
`event::BlockBreak`, `event::EntityDamage`, ...) and a typed view of its record
(`PlayerJoinEvent`, `PlayerBlockEvent`, `EntityDamageEvent`, ...). Subscribe in `load`:

```rust
load.on::<event::BlockBreak>()
    .priority(Priority::HIGH)
    .ignore_cancelled()
    .handle(|this, ctx, e| {
        if this.protected(e.pos()) {
            e.cancel();
        }
        Ok(())
    })?;
```

- **Priority**: lower runs first (`Priority::LOWEST` ... `Priority::HIGHEST`, any `i32`);
  `Priority::MONITOR` runs last and must not change the event.
- **Cancelling**: `e.cancel()` and `e.set_cancelled(false)` on cancellable kinds;
  `ignore_cancelled()` skips events a handler before cancelled.
- **Changing**: fields a handler may change have setters (`e.set_amount(..)` of a damage,
  `e.set_to(..)` of a move, `e.set_message(..)` of a join message, `e.set_drops(..)`,
  `e.set_item(..)` of a hopper's move). Item stacks of an event are lent for the call (`ItemRef`); copy one with `to_owned()` to keep it.
- **Several handlers**: a handler reads what the ones before it set, also when they took everything
  (an empty list, no message), whether they are native, WebAssembly or Bukkit plugins. So read,
  change and set again: `e.drops()` holds only what still drops.
- **Context**: the handler runs on the owner of the event's subject; `ctx` owns it.
- **Nested events**: by default a handler does not run for an event the plugin's own call
  caused on the same thread; `nested()` lets it. The server logs the first such event of a kind, in
  case the plugin expected it. A plugin that wants none of them says so with `skip_own()` (events
  1.84), and nothing is logged.
- **Later**: through the C ABI (`events.subscribe`, `soulshale.events` 1.14) a handler can also
  be added while the plugin is enabled, from any thread; the next event of its kind reaches it.
  The Rust SDK does it for events of other plugins:
  [`ctx.on_plugin_event`](plugins-calls.md#tell-other-plugins-that-something-happened).
- **Resting**: `Subscription::set_armed` (`events.set_armed`, `soulshale.events` 1.40) rests a
  handler by what `handle` returned and arms it again, at any time. While every handler of a kind rests, the server builds no event
  of it, as if nobody had subscribed; a layer that subscribes for listeners of its own rests
  its handlers while it has none. `rested()` before `handle` starts a handler at rest (events 1.67).
- **Watched removals**: `entities.watch_removal` (`soulshale.entities` 1.22) makes the server
  fire `REMOVE_FROM_WORLD` of one entity also while every `ENTITY_WORLD_CHANGE` handler rests;
  a layer keeps the last state of the entities it handed out without hearing every removal.
  When such an entity leaves with its chunk, `entities.remove_unloaded` (1.35) still removes it
  while the chunk is in memory. For an entity a plugin made that is at least 10 seconds after a
  player left, and longer within 11 chunks of a loaded chunk: a plugin that takes its hologram away just
  after the last player left does not find it again when the chunk loads.
  To change such an entity, `entities.open_unloaded` (1.36) puts it back into the world with its
  passengers for a few calls and `entities.close_unloaded` stores it again; the Rust SDK has
  `change_unloaded` for both.

The smaller actions of entities share one record (`ActionEvent`, the kind `GAMEPLAY_ACTION`
and a few own kinds for frequent ones); `event::action` has one kind per action
(`load.on::<event::action::HangingPlace>()`, `ArmorStandManipulate`, `EntityPlace`,
`BucketEntity`, `OpenSign`, ...), whose handler gets only that action. Each says which fields
of the record it fills; it is generated from the ABI's definition, so new actions get one.

The kinds cover players (join, leave, login, chat, commands, movement, interaction, items,
deaths, respawns, game modes, advancements, plugin messages, ...), entities (damage, death,
spawn, drops, targets, explosions, taming, breeding, portals, ...), projectiles, vehicles,
blocks (break, place, drops, growth, fluids, fire, pistons, signs, dispensers, ...),
inventories (open, click, drag, close, crafting, anvils, furnaces, hoppers, enchanting,
brewing), worlds (chunks, saves, weather, time, portals, loading and unloading, since events 1.80
also why that failed with `event::WorldLoadFailed` and `event::WorldUnloadFailed`, since 1.90
the end of a world's copy with `event::WorldSnapshotFinish`, pregeneration) and the server's
operator tools (restarts, backups, since events 1.89 also why one failed with
`event::ServerBackupFinish`, since 1.74 the whitelist
turned on or off with `event::WhitelistToggle`, since 1.78 who is put on it or taken off with the
cancellable `event::WhitelistChange`, since 1.103 bans with `event::BanChange` and the end of a lag or
profile measurement with `event::ReportFinish`;
they can also be used through `soulshale.server` 1.2) and the [voice chat plugin](voice.md)
(`event::VoiceConnected`, `event::VoiceDisconnected`, `event::VoiceSpeak`, events 1.13; the plugin
fires them with `events.fire_voice`, 1.33). Events 1.30
add the server list ping (`event::ServerListPing`: MOTD, player counts and sample, icon,
version; or no answer at all; texts that make the answer longer than the 32,767 characters a client
reads are left out; while its plugin is reloaded or crashed, and once the server stops,
the answer names no players), whole-line suggestions (`event::TabComplete`), the tick's start
and end (`event::TickStart`, `event::TickEnd`, with the tick's time), other plugins being
enabled or disabled, reloaded data packs (`event::ResourcesReloaded`), the entities of a chunk
loaded or about to unload (`event::EntitiesLoad`, `event::EntitiesUnload`), book edits,
harvests of berry bushes and cave vines, item frame changes, cookie answers
(`event::CookieResponse`) and permission changes (`event::PermissionsChanged`; since events 1.69
with an empty node when the permission plugin says that any node of the player may have changed,
since 1.72 also when the player's operator level changed, and since 1.83 with the list `nodes` when
a plugin granted several at once, see
[Permissions](plugins-commands.md#permissions)). Without a handler none of them costs more
than a bit test.

`event::ResourcesReloaded` comes after `/reload` and `/datapack`, once the new data packs are in use.
`registry_tags`, `tag_entries` and `in_tag` answer from the new tags then, and recipes, loot tables,
advancements and functions are the new ones too. The registries (blocks, biomes, enchantments, ...)
stay as they were at the start, as in Vanilla: `registry_entries` and `registry_entry` change only
with a restart.

The crate
documentation of `soulshale_plugin::event` lists every kind with its record.

## Pushes, and who lit an explosion

`event::action::Knockback` comes for hits, explosions and the smash of a mace; `cause` tells them
apart. It carries the push that will be added to the entity's speed: change it, or cancel the event
and the entity stays where it is. The damage has its own event.

While a plugin listens to the damage or the push, an explosion takes one entity after the other:
first its damage, then its push, then the next entity. What your handler does counts at once. An
entity whose damage you cancel is not pushed, and one you move away or remove is not hit any more.

For an explosion (since events 1.75), `other` is what exploded and `holder` is who caused it. To find
out who lit something that has not exploded yet, read the entity property `OWNER`
(`soulshale.entities` 1.33): of primed TNT, of a projectile, or of a sulfur cube with lit TNT inside.
It is nil when nobody did, or when a world with lit TNT in a sulfur cube was loaded again.

## Spears

A spear can hit several entities at once. Since events 1.79 a plugin can refuse it at two places:

| Event | When | Cancelled |
| --- | --- | --- |
| `event::action::PiercingAttack` | once, before a player jabs | the jab does nothing: no hit, no Lunge, no durability or hunger lost |
| `event::PlayerAttackEntity` | for each entity a jab or a charge reaches | this entity is spared, the others are not |

- Lunge moves the player also when every target is spared, as in Vanilla. To stop it, cancel
  `PiercingAttack`.
- After a cancelled jab the player still sees its own swing and cooldown, because the client shows them
  without asking. Nobody else sees or hears anything, and the server keeps the attack strength.
- `e.will_attack()` of `PlayerAttackEntity` is false for paintings, item frames, cushions and
  interactions: they react to the attack themselves. Cancel the event and nothing happens to them either.

## Clicks: the block or the item

A right click on a block asks two things: does the block react (a door opens), and does the item in
the hand do something (a block is placed)? `PlayerInteract` with the action `USE_ON_BLOCK` lets a
plugin refuse them apart (events 1.67):

```rust
load.on::<event::PlayerInteract>().handle(|this, _ctx, e| {
    if e.action() == interact::USE_ON_BLOCK && this.is_protected(e.pos()) {
        e.refuse_block(); // the door stays shut, the item is left alone
    }
    Ok(())
})?;
```

| Call | The block | The item |
| --- | --- | --- |
| `e.refuse_block()` | does nothing | is not used on the block; the client's own use in the air right after still works |
| `e.refuse_item()` | reacts | does nothing, also not in the air for this click |
| `e.cancel()` | does nothing | does nothing on the block; a use in the air is asked again |

- The server corrects the client for what is refused: the block, the stack in the hand, an item it
  has begun to use.
- Later handlers see what earlier ones refused (`e.refuses_block()`, `e.refuses_item()`, or the bits
  of `e.refused()`, `click_part`), also across Java plugins of the Open Bukkit Layer.
- **When does a refused block let the player eat?** When the client sends the item's use
  (`USE_ITEM`) after the click. The game client does that only when it expects the block to do
  nothing (stone, an iron door). It expects a wooden door or a chest to open and sends nothing more:
  a plugin that wants the player to eat there starts the use itself (the entity property `ITEM_USE_START`).
- For a left click (`LEFT_CLICK_BLOCK`), a refused item hits the block but does not dig it; a refused
  block is the same as a cancelled click.

## Riders

A riding player does not move by itself, so `PlayerMove` and `PlayersMoved` do not come for it. Two
events do (events 1.78):

| Event | When | Use it to |
| --- | --- | --- |
| `VehicleSteer` | before a vehicle takes a step its rider's client asks for | refuse the step |
| `PlayersCarried` | once per world and tick, after the entities ticked | follow riders: regions entered, distances, maps |

```rust
load.on::<event::VehicleSteer>().handle(|this, _ctx, e| {
    if !this.may_go(e.player(), e.from(), e.to()) {
        e.cancel(); // the vehicle stays, and its riders on it
    }
    Ok(())
})?;
```

- **Which vehicles are asked:** everything a client steers: boats, horses and their kin, camels, happy
  ghasts, nautiluses, and pigs and striders while the rider holds the stick. Minecarts, drifting boats
  and mobs that walk by themselves move on the server and cannot be refused; their riders are in
  `PlayersCarried`, too.
- **Check the way, not only the end.** The server keeps the last step a client sent in a tick, so `from`
  and `to` can be several blocks apart. A client that stands still asks nothing. In rare cases a vehicle
  is asked twice in a tick (the packet had to wait for another action of the player): each time for a new
  step, from where the vehicle is then.
- **Cancelled**, it is as if Vanilla refused the step: the client gets the old place back, and
  the vehicle keeps only its turn, so a boat can turn round at a border. The client's packets on their
  way ask again, from the same place.
- `to` is read-only. To send a vehicle elsewhere, teleport it in the handler. A handler may change the
  whole world: when it moves or removes the vehicle or takes the rider off, that counts at once and
  the step is dropped.
- `PlayersCarried` lists who rode at the start or the end of the tick and is not where the tick's packets
  left it: `from` goes on where the `to` of `PlayersMoved` ended. Who was
  taken along when a command or plugin teleported the vehicle inside the world is in it once as well, with
  the place before that as `from`, also when it came before the tick or its packets. `vehicle` and `root` (the lowest one)
  are nil for who got off in this tick. Who changed worlds is not in it.

## Entities that enter another block

`EntitiesMoved` (events 1.99) lists the entities of a world that are in another block than a tick
before: mobs, items, minecarts, arrows and everything else, in one call per world and tick. Use it to
notice who leaves a plot or region, or to count entities per area.

```rust
load.on::<event::EntitiesMoved>().handle(|this, ctx, e| {
    for m in e.moves() {
        if this.plot_at(m.from) != this.plot_at(m.to) {
            this.left_plot(ctx, m.entity)?; // m.kind is its type
        }
    }
    Ok(())
})?;
```

- **Each entity once per tick**, with the block its feet were in and the one they are in now. These can
  be far apart: a fast arrow, a piston, a ride on a minecart and a teleport inside the world all count.
  An entity that moves inside its block, or is back in it at the end of the tick, is not listed.
- **It comes after the move** and cannot be cancelled. The handler may change the world, so it can
  remove an entity or put it back.
- **Not listed:** players (`PlayersMoved`, and `PlayersCarried` while they ride), and entities that come
  or go: spawns, deaths, chunks that load or unload, and changes of world (`EntityWorldChange`). A new
  entity is compared with the block it was added in.
- **The first tick only takes notes.** After the first handler was added, or all of them rested, the list
  starts one tick later. While nobody listens, nothing is noted and nothing is compared.

To refuse the step of a mob, use `EntityMove`: it comes for each moving mob on its own and can be
cancelled.

## Items that hoppers and droppers move

`InventoryMoveItem` comes before a hopper, hopper minecart, dropper, crafter or copper golem moves an
item, and since events 1.102 before a jukebox swaps its disc with the chest above. `e.set_item(..)`
puts another stack in its place. What the source gives for it:

| Source | Gives |
| --- | --- |
| Hopper, or the container a hopper takes from | One item, whatever you set. |
| Dropper | One item with `set_item` of the Rust SDK since events 1.100. With `e.set_takes_own(false)` after it, or without `takes_own` in other languages, the dropper **keeps its item**, so there is one more. |
| Crafter | Its ingredients, whatever you set. |
| Copper golem, jukebox | Its item cannot be changed. |

- **Set no item** (`e.set_item(&[])`), and the moved one is gone. Cancel the event to leave it where it is.
- **No room for what you set:** the source keeps its own item unchanged. A crafter drops the stack.
- **More items than fit:** a hopper keeps the rest if it is the same item, else the rest is gone. A
  dropper keeps its own item and the rest is gone.
- **Several handlers:** what the last one says counts, for the stack and for `takes_own`.
- **A jukebox asks twice:** for the disc out of the chest (`pushed` is false), then for its own one into
  the chest. Cancel either, and both discs stay where they are.

Java plugins see what Paper does: a dropper gives its item for one changed in place (`getItem()`), and
keeps it after `setItem` with another one.

## Kicks

`PlayerKick` comes before the server kicks a player, and `cause` says why (`kick_cause`). A handler can
replace the reason, and cancelling keeps the player, with three things to know:

- **A bad packet never counts.** When a client broke the rules, for example with an impossible move or an
  invalid chat signature, and you keep the player, the server goes on with the packets after it.
- **One kick cannot be cancelled**: `TOO_MANY_PENDING_CHATS`. The server would have to remember ever more
  chat messages.
- **Cancelling does not solve the problem.** A client that does not answer the keep-alive (`TIMEOUT`)
  is asked about again every second. After `DUPLICATE_LOGIN` the new login waits for the old player to
  leave and gives up after 30 seconds.

There is no event when a connection is lost or silent, sends too much or something unreadable, and when
the server stops.

## When a handler panics

A handler that returns an error changes nothing: the error is logged and the event goes on, like an
exception in a Bukkit listener. A **panic** in a handler of a native plugin means that the plugin
could not decide. The plugin stays enabled and gets the next events, and the event is **cancelled**,
so a protection plugin never lets something pass because it failed. The console names the plugin and
the event, at most once a minute per kind of event.

This holds for every cancellable event of the server, except where cancelling would do harm of its
own. These go on as the handlers before left them:

| Events | Why |
|---|---|
| `PlayerKick` | The player would stay. |
| `ServerCommand`, `ServerRestartSchedule`, `ServerBackupStart`, `ServerListPing`, `WorldPregenStart`, `WorldUnload` | They are the operator's and the server's own work. |
| `EntitySpawn`, `EntityDropItem`, `ProjectileLaunch`, `BlockDrop`, `BlockDispenseLoot`, `LootGenerate`, `DragonEggForm` | Items would be lost. |
| `EntityResurrect` | The player would die. |
| `StructureGenerate` | The structure would be missing for good. |
| `PlayerAdvancementCriterion`, `PlayerStatistic`, `RecipeDiscover` | Progress would be lost. |
| Handlers with `Priority::MONITOR` | They only watch. |
| Events of plugins (`ctx.fire`) | Only that plugin knows what cancelling means. |

A panic anywhere else (a command, a task, a packet listener, `load` or `enable`) disables the plugin.
WebAssembly plugins stop at every panic; `cancel-on-crash` in their manifest names the events that
stay cancelled until they run again.

## Structures in your own chunk loads

`StructureGenerate` comes from a world generation thread. A `serialized` plugin that loads a chunk
in a handler, a command or a task gets the event of that chunk while its own call waits, so your
handler may run in the middle of that call.

A `serialized` plugin written with the Rust SDK cannot do that in an event handler or a command:
its `&mut self` is in use there. `load_chunk` then fails with `ErrorCode::NotLoaded`, and the
console says why. No structure is placed without your handler: the chunk is generated the next time
it is needed, and your handler is asked then. To load such a chunk, choose one of these:

- `World::request_chunk`, which loads it without waiting and calls you when it is there,
- `load_chunk` in a task of `scheduler::run_on`,
- `threading = "concurrent"`.

## Resource packs before the join

`event::PlayerConfigure` (events 1.44, like Paper's `AsyncPlayerConnectionConfigureEvent`) fires
while a client is logged in but not in the world yet. A handler offers resource packs for exactly
this player: the client loads them first, so the player never stands in the world with missing
models. The event has the player's UUID and name, its address, the host name it connected to, its
language and its protocol version.

```rust
load.on::<event::PlayerConfigure>().handle(|this, _ctx, e| {
    let url = format!("http://{}/pack.zip", e.hostname());
    e.add_resource_pack(&event::ResourcePack {
        id: PACK,
        url: &url,
        hash: &this.sha1,
        prompt: None,
        required: true,
    })
})?;
```

- **Threads and time:** the handler runs on a thread of its own and may wait, for example for a
  database. After 10 seconds in all the player joins without the plugins' packs. The player is not
  online yet, and the handler touches no world. A `serialized` plugin's other calls wait for the
  handler unless it subscribes with `subscribe_flag::CONCURRENT`.
- **Order:** the client gets the server's own pack first (`resource-pack` or
  [`multiversion-resource-packs.toml`](configuration.md#resource-packs-per-minecraft-version)),
  then the plugins' packs in the order they were offered. Later packs lie on top.
- **Same pack twice:** an offer with the id, or the URL and hash, of an earlier pack replaces it. The
  client gets it once, under the new id. If either one was required, it stays required.
- **Answers:** they arrive as `event::PlayerResourcePack` right after the join. A client that
  declines a required pack is disconnected and never joins, so no event comes. A client that has
  not answered after 60 seconds joins if the open packs are optional (a later answer still arrives),
  else it is disconnected.
- **After the join:** `push_resource_pack` with the same id replaces such a pack,
  `pop_resource_pack` removes it.
- **Older clients:** before 1.20.3 a client holds one pack, so it gets only the last one. Before
  1.20.2 there is no configuration phase, so the pack follows right after the join. `e.protocol()`
  tells the versions apart (764 is 1.20.2, 765 is 1.20.3).
- **Bedrock:** the event does not fire for Bedrock players, who cannot load Java packs.
- **Proxies:** it works behind the [Soulshale proxy](proxy.md) and others. Behind the Soulshale
  proxy `e.protocol()` is the client's own version, behind another proxy that translates versions it
  is the proxy's.

Without a handler a join takes no extra step and no extra time.

## Chat

`event::PlayerChat` (events 1.36) carries the online players the message may go to
(`e.recipients()`, Bukkit's recipients and Paper's viewers) and one flag per player
(`e.receives()`): clear a flag to hide the message from that player. `e.set_text(..)` replaces
what players see, `e.set_line(..)` the whole line with the name in it. The last one set wins.
`e.set_renderer(ctx, render)` sets a renderer like Paper's `ChatRenderer`: after the handlers the
server calls it once per player who sees the message and once for the console, and each line it
returns goes to that viewer as the whole line. The message stays signed in every case.
`e.set_unlogged(true)` (events 1.101) keeps the message out of the server's log, for example for a
private channel; players still get it.

`e.signature()` (events 1.93) is the message's signature, empty when it is unsigned. Keep it to
delete the message later: `raw::players::delete_chat(player, signature)` removes it from that
player's chat, so call it for every player who got it. Do so after the event, since the message is
sent only then. The signature stays the same when a plugin replaces the text; `e.timestamp()` and
`e.salt()` are the time and the random number the client signed with it. Messages of clients
without chat signing have none, and with `profile = "vanilla"` a line that a plugin sets or renders
goes out as a system message, which cannot be deleted.

```rust
fn line(_ctx: &Ctx<'_>, msg: &ChatRender<'_>) -> Option<Text> {
    let to_console = msg.viewer().is_none();
    Some(Text::plain(format!("[{}] {}", if to_console { "log" } else { "chat" }, msg.name())))
}
load.on::<event::PlayerChat>().handle(|_, ctx, e| {
    e.set_renderer(ctx, line);
    Ok(())
})?;
```

## Growing trees and bone meal

`event::GrowthBlocks` (events 1.71) fires before a tree, a huge mushroom or fungus, or bone meal
changes the world. It names every block that would be set and the state it would get: logs, leaves,
vines and bee nests, the ground below, the saplings of a 2 × 2 tree, and the grass, flowers, moss or
corals that bone meal spreads. `keep` takes single blocks out, so a protected region stays as it is
while the rest of the tree grows; `states` changes what a block becomes:

```rust
load.on::<event::GrowthBlocks>().handle(|this, _ctx, e| {
    let blocks = e.blocks();
    for (keep, pos) in e.keep().iter_mut().zip(blocks) {
        if this.protected(*pos) {
            *keep = 0;
        }
    }
    Ok(())
})?;
```

`cause` tells what made it grow (`grow_cause`), and `feature` which tree, huge mushroom or huge
fungus it is, for example `minecraft:fancy_oak`:

| Case | Fires | `cause` | `feature` |
|---|---|---|---|
| A sapling grows into a tree on its own | yes | `RANDOM_TICK` | the tree |
| Bone meal grows a tree, a huge mushroom or a huge fungus | yes | `PLAYER`, `DISPENSER` or `PLUGIN` | the tree or huge plant |
| Bone meal on a sapling that only gets older | yes, one block | as above | empty |
| Bone meal on grass, moss, nylium, crops, bamboo, vines and all other plants, or in water | yes | as above | empty |
| A tree or huge mushroom has no room | yes, only its saplings with the state they have | as above | the tree |
| Bone meal has no effect | no | | |
| Bone meal only drops an item (tall flowers, full flower beds) | no | | |
| Farmer villagers, `place_feature`, `/place`, world generation | no | | |
| A single plant grows on its own (`BlockGrow`, `BlockSpread`) | no | | |

- **Order:** `BlockFertilize` and `StructureGrow` come first and name only the block that grows: cancel
  there what needs no list. Bone meal on crops, stems, cocoa and pitcher crops then asks `BlockGrow`
  too, and the spread of a plant `BlockSpread`. Nothing has changed yet when `GrowthBlocks` fires, so the world still shows
  the blocks as they are.
- **Blocks that stay the same** can be in the list, for example the dirt below a tree or the sapling of
  a tree without room. Compare the state with the block in the world to see what really changes.
- **Cancelled**, nothing grows, also not in the water next to the block. A player keeps the bone meal,
  a dispenser uses it up, and the plugin function `bone_meal` answers false. A sapling may try again
  later.
- **With single blocks taken out**, the use counts as done, even if no block is left: one bone meal is
  taken.
- **Every block stands alone,** as in Bukkit's block lists. The two halves of a tall plant, the parts of
  a vine and each sapling of a 2 × 2 are entries of their own, and nothing is taken out or added because
  its neighbour was. What cannot stand then breaks by the normal rules. A protection that wants no half
  plants takes out both halves. A sapling that is taken out stays and can grow again.
- **Changed states** are placed as given; one that does not exist is ignored, and the planned one is
  placed. The bees of a nest come only with the nest: a nest that is taken out or replaced has none.
- A block that is a different one by the time the growth is placed stays as it is.
- `pos` is the block the bone meal was used on, also when plants grow in the water next to it. For a
  dispenser it is the block or water in front of it.
- The list is made only while a plugin listens. Neighbour updates that follow, as after any change of
  a block, are not in it.

## Block updates in batches

`event::BlockPhysics` is very frequent: one changed block asks for each of its neighbours. With
`.batched()` (events 1.69) the server hands those events over in one call, which saves most of what a
handler costs that does little. The handler stays the same and runs once per event:

```rust
load.on::<event::BlockPhysics>().batched().handle(|this, _ctx, e| {
    if this.frozen(e.pos()) {
        e.cancel();
    }
    Ok(())
})?;
```

- The server batches only while this is the only handler of the event. With another one, of your
  plugin or of a different one, the events come one by one, and nothing changes for the handler. A
  plugin with several rules checks them in one handler. A WebAssembly plugin always gets single
  events.
- The handler may change the world. The batch ends after that event, and the server asks again for
  the rest.
- Set the priority and `ignore_cancelled` before `.batched()`.

## Keep a single block as it is

When a block changes, the blocks beside it follow: a fence connects, a torch without its wall breaks,
a Nether portal without its frame goes out. `event::BlockShape` (events 1.94) asks for each block that
would really change, so a plugin can keep one of them while the others follow as always:

```rust
load.on::<event::BlockShape>().nested().handle(|this, _ctx, e| {
    // A portal of ours has no frame and stays when a stone beside it is set or removed.
    if this.is_own_portal(e.pos()) {
        e.cancel();
    }
    Ok(())
})?;
```

- `e.state()` is the block now, `e.new_state()` what it becomes (air when it breaks), `e.source()` and
  `e.source_state()` the block it follows.
- `nested()` is needed for changes your own plugin makes while it handles something else.
- **Cancelled**, the block stays and drops nothing. The next change beside it asks again.
- **Double blocks** are asked half by half. A half that is kept stands alone when the other one is
  gone. The item belongs to one half, so nothing drops twice.
- It comes after `event::BlockPhysics` of the changed block, and only when no plugin cancelled that
  one, because then no neighbour follows.
- The world is read-only in the handler, except for the plugin data of chunks: other writes wait.
- **Not covered** is what does not follow the shape of a neighbour: redstone power, rails and doors that
  open (`event::BlockPhysics`), sand that falls, sugar cane or cactus that breaks a tick later
  (`event::BlockDestroy`), water that flows, and blocks a piston moves.
- Without a plugin that listens it costs nothing. Listen only if you need it, as big builds change
  many shapes.

## Where players appear

Two events decide where a player appears before anybody sees it there and before its client gets
a chunk of the place, so nothing has to be teleported afterwards:

- `event::PlayerSpawnLocation` for a player that joins (`e.location()`, `e.set_location(..)`). When the
  world it was last in is not loaded, `e.not_loaded()` is true, the location is the main world's spawn
  and `e.saved_dimension()` names that world.
- `event::PlayerRespawnLocation` (events 1.45) for a player that respawns: `e.reason()`
  (`respawn_reason`: death, the End's exit portal, a plugin), whether its bed (`e.bed()`) or
  respawn anchor (`e.anchor()`) gives the place or is gone (`e.missing()`), and `e.location()`,
  which `e.set_location(..)` changes, also to another loaded world.

```rust
load.on::<event::PlayerRespawnLocation>().handle(|this, _, e| {
    if e.reason() != respawn_reason::END_PORTAL
        && let Some(base) = this.base_of(e.player())
    {
        e.set_location(base);
    }
    Ok(())
})?;
```

While the handlers run, the player is still dead and in the world it died in (or in the End).
Items they give it stay with it; health, food, effects and experience are reset afterwards, so
set those in `event::PlayerRespawn`, which reports the final place. A respawn anchor keeps its
charge when a handler moves the player. A place that is not finite, lies outside the world's
limits or in a world that is not loaded is ignored with a warning in the log: the player respawns
at its usual place. A player that a handler kicks respawns first and leaves then. Leaving the End
through the exit portal without the credits is no respawn for the client: `event::PlayerTeleport`
and `event::PlayerChangeWorld` follow instead of `event::PlayerRespawn`.

## Logins that end before the join

A plugin that prepares something in `event::PlayerPreLogin`, such as a player's data or world, can
let go of it in `event::PlayerConnectionClose`. Since events 1.98 it comes for every login that passed
`PlayerPreLogin`, also when the player never joins: the client goes away while it is configured or loads
resource packs, or the server or a plugin refuses it.

```rust
load.on::<event::PlayerConnectionClose>().handle(|this, _, e| {
    if !e.joined() {
        this.release_prepared(e.player());
    }
    Ok(())
})?;
```

- **Once per login.** `e.joined()` tells whether the player joined with it.
- **Without `joined` the player can still be online** through another connection: a second login of a
  player in the game may break off as well. Do not take the event as the end of the player then.
- **A login refused in `PlayerPreLogin` has none:** it did not pass. A handler that prepares something
  there runs last (`Priority::MONITOR`) and looks whether the event is cancelled.
- When the server stops, the plugins are turned off before the connections end: clean up in `disable`.
- A player the server sends back to its configuration leaves the game (`event::PlayerLeave`), but its
  connection goes on. The event comes when that ends.

## Setting a respawn point

`event::PlayerSpawnChange` asks before a player's respawn point is set. Since events 1.81 it also
comes for `/spawnpoint`, once per player, and says more:

- `e.spawn_cause()` (`spawn_change_cause`): a bed, a respawn anchor, the command or a plugin
  (`OTHER`).
- `e.spawn()` is the new point. `e.set_spawn(..)` moves it, also to another loaded world; a place
  that does not exist is ignored with a warning in the log.
- `e.spawn_forced()`: the player respawns there also without a bed or anchor (`/spawnpoint`).
- `e.spawn_notify()`: the player is told "Respawn point set". `/spawnpoint` tells nobody. A handler
  changes it, and the text.

- `e.spawn_cleared()` (events 1.87): the player respawns, but the bed or anchor of its point is
  missing (`spawn_change_cause::RESPAWN`). The point is about to be cleared and `e.spawn()` is the old
  one. The same comes with `OTHER` when a plugin clears the point. Call `e.set_spawn_cleared(false)`
  with `e.set_spawn(..)` to set another point instead.

A cancelled event keeps the old point. The command counts only the players whose point was set.

`ctx.player(p)` has `respawn_point()`, `set_respawn_point(..)` and `clear_respawn_point()` (since
`soulshale.players` 1.34). They load no chunk, and setting or clearing asks all plugins with this
event. A point set through `merge_nbt` still comes without an event.

## Setting up a world before its first chunk

`event::WorldInit` (events 1.47) fires for an extra world that a plugin or the config opens, once
it is built and before it has a chunk (Paper's `WorldInitEvent`). The handler runs with that world:
spawn limits and flags, distances and the world border set there hold from the first chunk on. A
new world's spawn is searched afterwards and replaces one set here. `event::WorldLoad` follows when
the world is loaded.

## Bulk edits

`event::BlocksEdited` (events 1.88) tells of blocks that a plugin changed in bulk, with each chunk
as it was before. It is made for logs, rollbacks and maps. The server fires it inside the call, once
the call has changed something:

| Reports | Does not report |
|---|---|
| `write_chunk`, `write_chunk_queued` (`chunks.write`, `write_queued`, `write_as`, `write_as_queued`) | single blocks (`set_block`, `destroy`, ...) and single block entities |
| `set_blocks`, `set_blocks_as` (`blocks.set_box`, `set_box_as`) | `set_biome`, structure templates (`structures.place`, `place_part`) |
| | `update_blocks` (`chunks.update_blocks`) and what it sets off |
| | what players, commands and the game itself change, and what an edit sets off (updates in other blocks, drops) |

```rust
use soulshale_plugin::chunk::{ChunkRead, ChunkSections};

load.on::<event::BlocksEdited>().nested().handle(|this, ctx, e| {
    let world = ctx.world(e.world());
    for chunk in e.edited() {
        let sections = || chunk.sections().iter().copied();
        let read = ChunkRead::new().block_entities();
        let mut now = ChunkSections::new();
        world.read_chunk(chunk.x(), chunk.z(), sections(), read, &mut now)?;
        // The old state is a capture: it goes to the plugin's own thread, which compares.
        this.log(e.plugin(), e.edit(), e.label(), chunk.before().share()?, now);
    }
    Ok(())
})?;
```

**What it says**

- `plugin()` is the id of the plugin that made the call, set by the server. Edits of Paper plugins
  come through the Open Bukkit Layer and have its id, `openbukkit`.
- `edit()`, `claimed_player()`, `cause()`, `of()` and `label()` are what that plugin says about the
  edit ([how it names one](plugins-worlds.md#large-edits)). The server checks none of them: a log
  should show the player as named by the plugin, not as a fact. A call that names nothing reports too,
  with empty values.
- `edited()` has the chunks in which blocks, biomes or block entity data changed. `sections()` of a
  chunk are those the call wrote, also those it wrote only block entity data in; compare them to see
  which blocks differ. A call that fails after its first change reports as well.
- One call is one event for one world. An edit of more than 1024 chunks in one call comes in several
  events, and an edit in several calls as several events with the same `edit()`.
- `number()` counts the events of this kind in the world, from 1 when it loads. A jump means that the
  handler missed some.

**Miss nothing**

- Write the listener as a [concurrent plugin](plugins-concepts.md) (`export_plugin!(concurrent MyPlugin)`).
  An event for a serialized plugin whose lock cannot be had without a deadlock is dropped, and the
  plugin sees only the jump in `number()`. The subscription flag `CONCURRENT` of the C ABI does not
  change that: it has no effect for events of a world.
- Subscribe with `nested()`, or the handler does not hear of the plugin's own edits (it always hears
  of its `write_chunk_queued`, which runs on the world's thread).

**In the handler**

- The world is as the edit left it, and read-only. Single block writes wait until the
  edit's call is over, or the world's step when the edit is made in an event. Bulk writes answer `WRONG_OWNER`: make them in a task on the world.
- A handler runs inside the edit, so its time is taken from the editing plugin and the tick. Share
  the captures and do the work on another thread.
- `chunk.before()` is valid only in the handler. `read` reads it at once, and `share` keeps it as a
  capture of the plugin's own ([reading captures](plugins-worlds.md#reading-chunks-on-other-threads)).
- `chunk.before()` has the block entities of `chunk.sections()`; those of other sections may be
  missing, so compare only these sections. It is no whole chunk to restore: `nbt()` of a shared one
  answers `UNSUPPORTED`.
- All captures of a call stay in memory until its events are done. A plugin may hold 1024 shared ones
  (`chunk_limits::MAX_SHARED_CAPTURES`), then `share` answers `LIMIT`: read the chunk in the handler
  instead. Captures of 1024 chunks with 24 replaced sections each hold about 200 MB of old blocks
  (8 KiB per section), and their block entities on top.

**A rollback can duplicate items.** The event and the captures move no items, but writing old block
entities back creates their items again. Two cases are easy to miss:

- somebody took items out of a container after the edit, and the rollback puts them back in,
- the edit had `updates()`, so the containers it replaced dropped their contents, and the undo
  restores them as well.

Without a handler the event costs one check per call: nothing is captured or counted. With
one, each call copies the block entities of the sections it writes. So an editor sets many blocks in
one call: a call per block is slow in a section full of chests.

## The console's lines

`event::ServerLog` (events 1.96) brings the lines of the console, for example to tell a team of errors
or to wait for the next warning:

```rust
load.on::<event::ServerLog>().handle(|this, _ctx, e| {
    for line in e.lines() {
        if line.level() <= log_level::WARN && !line.is_command() && !line.has_address() {
            this.report(line.plugin(), line.text());
        }
    }
    Ok(())
})?;
```

- **Batches:** they come at most every 100 ms, in no tick and with no world, on a thread of the server
  that serves the plugins one after the other. A handler that takes long delays only the next batches,
  of every plugin. The other calls of a `serialized` plugin wait for it, as for every handler.
- **Bounds:** a batch has at most 1,000 lines and 256 KiB of text. A quarter of both is kept for
  warnings and errors. `e.dropped()` counts the lines that did not fit. A text longer than 8 KiB is cut
  (`is_cut()`). A thread that logs never waits for a plugin.
- **Not your own lines:** a plugin does not get what it logs itself, from any thread, nor what is
  logged on the delivering thread while its handler runs. `line.seq()` has a gap where lines are
  missing.
- **Never log or run a command for each line.** The server does not know when a line on another thread
  comes from what your handler did, or when two plugins answer each other's lines. Then only the bounds
  hold the lines back.
- **What is in them:** the text as the console shows it, without time, thread, level and colours. With
  `log-ips=false` the addresses are left out. Otherwise `has_address()` marks lines with an IP
  address. `is_command()` marks the server's lines about issued commands, which may hold what players
  typed. Both help to leave lines out, but guarantee nothing: plugins log what they like. Think of that
  before you send lines to another service.
- **Whose line:** `line.plugin()` is the id of the plugin that logged it, empty for the server. Lines of
  Java plugins come from `openbukkit`, with `[Name]` in the text.
- **Earlier lines** are in `logs/latest.log`. A line may reach the handler before it is in the file.

While no handler is armed the logger looks at one flag and copies nothing.

### Show something only on the console

What a plugin logs also stands in `logs/latest.log`, a file that people pass on when they ask for help.
`server::show_on_console` (`soulshale.server` 1.19) shows one text on the console and writes another one
to the log:

```rust
server::show_on_console(
    &format!("{name} would have {balance} coins. Type 'yes' to go on."),
    "Asked at the console about a change of a balance.",
)?;
```

- **The text for the log is required.** The log shows it with your plugin's id, so nobody is shown
  something without a trace. Empty text, or only spaces and colour codes, is an error.
- **Only the console gets the first text.** The log file, `event::ServerLog` of other plugins and the
  control socket get the second one.
- **Others may record the console.** Docker (`docker logs`), systemd (`journalctl`) and many panels keep
  everything the console shows, the first text too. The same goes for output you send to a file yourself.
  Never show passwords or keys this way.
- Line breaks and control characters are handled as in every message of a plugin. The lines have the
  level `INFO`: when `SOULSHALE_LOG` leaves it out, the call answers `Unsupported` and shows nothing.
- It works from any thread once the server runs, not in `load`. A program that runs the server inside
  itself only gets the text for the log.

## Know when a player is saved

A shop that takes items may only pay once they are gone from the disk as well. Otherwise a crash gives
them back, and the money stays. `Player::save_soon` (players 1.36) saves soon without holding up the
game, and `event::PlayersSaved` (events 1.97) tells when it is done:

```rust
// The items go, and a mark is set in the player's persistent data. Then:
let number = player.save_soon()?;
this.waiting.lock().insert(number, sale);

// In `load`:
load.on::<event::PlayersSaved>().handle(|this, _ctx, e| {
    // Every sale up to this number is on disk.
    this.pay_up_to(e.upto());
    Ok(())
})?;
```

- **Compare with `>=`.** The event tells the newest number that is done, and numbers may be left out.
  Every plugin gets the event, also for the calls of others.
- **All worlds and players are saved together,** as they are at one moment. An item that went from a
  chest to the player is in one of the two, never in both.
- **At most once a second** for all plugins together. Calls in between share the next save, so a call
  per sale is fine. While nobody calls it, it costs nothing.
- **`/save-off`** does not stop it.
- **When the disk refuses the write,** no event comes. The server tries again, at first after two
  seconds and later every 32, and a later number answers for this one.
- **From a thread of your own** the event may come before `save_soon` returns. Keep the highest `upto`
  and compare a new number with it as well.
- **Not included:** statistics, advancements, the saved data of worlds, and changes that still wait
  for their turn in another world or in a task.

**After a stop or a crash** the numbers start again from 1, and no event comes for the old ones. A
stop saves everything. After a crash the sale may be on disk or not. So write a note to your own file
before the sale and set a mark with it in the player's persistent data. At the next start, or when the
player joins, compare both.

If a plugin stores the players ([player data store](plugins-providers.md#player-data-store)), there is
no save at one moment. Every world and player is saved on its own, and the event comes once the worlds
are written and the store took the players. A crash before the event can then leave an item twice or
not at all; after the event it is in one place.

## Click callbacks

`soulshale_plugin::click_callback(uses, ttl_seconds, player, f)` (players 1.22, Paper's
`ClickEvent.callback`) returns the id of a custom click action; a text whose click event is
`{"action":"custom","id":<id>}` runs `f` when a player clicks it, on the player's owner. It
runs at most `uses` times (0: any number), ends after `ttl_seconds` (0: never) and, with a
`player`, only for that player. Ids cannot be guessed; such clicks fire no
`event::PlayerCustomClick`.

## Plugin events

Plugins define their own events by name and fire them with data of their own format:

```rust
let kind = load.event_kind("economy:payment")?;
load.on_custom("economy:payment")?.handle(|_, _ctx, e| {
    let data = e.data();
    Ok(())
})?;
// later, in any callback:
let cancelled = ctx.fire(kind, &payload)?;
```

Handlers of a plugin event run on the firing context, so they may touch what it owns.

Any plugin can fire any name this way. When it matters who did, the plugin `economy` publishes its
event, and the others listen to genuine ones only. What another plugin fires under the name does not
reach them:

```rust
load.on_custom("economy:payment")?.genuine().handle(|me, _ctx, e| me.paid(e.data()))?;
// later, in the plugin `economy`:
let cancelled = ctx.publish_raw("economy:payment", &payload)?;
```

`ctx.publish("economy:paid", data!({ "amount": 5 }))` and `load.on_plugin_event("economy:paid", ..)`
do the same with named fields, for plugins of every kind, and only the plugin `economy` can publish
that event: [Functions other plugins call](plugins-calls.md#tell-other-plugins-that-something-happened).

### Only when somebody listens

Some events are costly to prepare, such as "a player enters a region", which needs work for every
step of every player. `soulshale_plugin::has_handlers(kind)` (events 1.66) tells whether another
plugin has an armed handler for a plugin event. It is cheap and works from any thread.
`event::HandlersChanged` tells when the first such handler comes and when the last one goes or
rests. So the plugin can rest its own handlers while nobody listens:

```rust
fn load(load: &mut Load<Self>) -> Result<Self> {
    let enter = load.event_kind("guard:enter")?;
    let moves = load.on::<event::PlayerMove>().handle(|this, ctx, e| this.moved(ctx, e))?;
    load.on::<event::HandlersChanged>().handle(|this, _, e| {
        if e.kind() == this.enter {
            this.moves.set_armed(e.handled())?;
        }
        Ok(())
    })?;
    Ok(Guard { enter, moves })
}

fn enable(&mut self, _ctx: &Ctx<'_>) -> Result<()> {
    // The state so far; the event tells what changes from here on.
    self.moves.set_armed(soulshale_plugin::has_handlers(self.enter)?)
}
```

- The plugin's own handlers do not count, because `ctx.fire` does not call them either.
- The event comes at the start of the next tick. What comes and goes within a tick is not told. A
  plugin that is turned off or reloaded takes its handlers along.
- A handler may be there before the plugin that fires the event is loaded: the name is the same for
  all. In `load`, `has_handlers` knows only the plugins loaded before, so ask in `enable`.
- A WebAssembly plugin asks and hears only about events whose name begins with its own id
  (`myplugin:...`).
