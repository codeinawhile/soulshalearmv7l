# Plugin concepts

[Plugin development](plugins.md) › Concepts

## Owners and contexts

There is no main thread. The game is split into owners, and every piece of game state has
exactly one owner at a time:

| Owner | Owns |
|---|---|
| Global | Server-wide state: the player list, scoreboards, boss bars, configuration. No world. |
| World | One world: its blocks, chunks and entities. |
| Region | The owner of a block (today its world). |
| Entity | The owner of any entity (its world), following it from world to world until it is removed or unloaded. |
| Exclusive | Every world while no world ticks. Only for what needs it, see below. |
| Background | Nothing of the game: files, databases, the network. |

A callback (an event handler, a command, a task) runs on an owner and gets a context, `Ctx`,
that is valid only during the call. Functions that touch game state take the context and name
their subject: `ctx.entity(uuid).teleport(..)`, `ctx.world(world).set_block(..)`. They work
from every callback: the server runs them on the subject's world, at once when the context holds
it, otherwise the world hands itself over to the caller at its next safe point (usually within
microseconds). Code outside every callback (the plugin's own threads) gets a context for its
thread from the scheduler (`thread_ctx`, ABI 1.2). To do several things on another owner
without waiting, schedule a task there ([Scheduler](plugins-scheduler.md)):

```rust
scheduler::run_on(Owner::of_entity(target), 0, move |ctx| ctx.entity(target).teleport(&spawn))?;
```

Functions that do not touch the state of a world (messages, titles, kicks, scoreboards, world
time and weather, item stacks, configuration) work from any thread and need no context:
`Player::new(uuid).send("Hi")`.

Event handlers run on the owner of the event's subject, so the subject is always reachable
through their context. Some events fire while their world is ticking (a player's movement); their
context lends the world read-only, so a handler's writes apply right after the current step (the
entity's tick, the packet) and the handler reads them back at once. Player interactions, clicks, drags
and crafts in a container's menu and hopper moves lend their world's blocks: a handler's block,
block entity and block container writes apply at once, it reads them back, and the click or move
after it runs on them (one that no longer fits, e.g. on a removed chest, does nothing).

`enable` and `disable` run on the global owner, which owns no world. A plugin that needs every
world in `enable` (a host for another plugin API) sets `EXCLUSIVE_LIFECYCLE`: the server then
stops all worlds for the call and logs it. Such a host sets `NAMED_LOG` (ABI 1.3) to log its
plugins' lines under their own names (`[Plugin] …`): the server then logs its messages as they
are, without `[id]` in front.

## Lifecycle

- `load`: the plugin registers event handlers, commands, permissions, providers and services,
  reads its configuration and resolves the keys it needs. Most registrations work only here.
- `enable`: the worlds exist; the plugin starts its tasks.
- `disable`: at shutdown, before a development reload, or when an operator turns the plugin off
  ([`/soulshale plugins disable`](plugins.md#turning-plugins-off-and-on)). End your own threads here:
  tell them to stop, then join them. A world call such a thread waits in still runs while `disable`
  waits, but do not wait for work that takes long: a stopping server goes on without the plugin after
  2 minutes.
  After it the server drops what the plugin registered and calls it no more.

An operator can turn the plugin on again: the server then loads a fresh copy of the library, so
`load` and `enable` run as at a start, with new statics. Players who are online do not join again:
look them up in `enable`.

### Managing other plugins

A native plugin can do what `/soulshale plugins` does, for example for a control panel:

```rust
use soulshale_plugin::plugins::{self, ChangeResult, PluginState};

for plugin in plugins::all()? {
    if plugin.state == PluginState::Failed {
        soulshale_plugin::warn!("{} does not run: {}", plugin.name, plugin.reason);
    }
}
plugins::set_enabled("wasm:shop", false, |_ctx, end| {
    match end.result {
        ChangeResult::Off => soulshale_plugin::info!("The shop is off. {}", end.text),
        _ => soulshale_plugin::warn!("The shop stays on: {}", end.text),
    }
    Ok(())
})?;
```

| Function | What it does |
|---|---|
| `plugins::all()` | Every native, WebAssembly and Java plugin: id, name, version, kind, state (running, disabled, failed, starts with the next start, starting), the reason it does not run, and its file in `plugins/` |
| `plugins::set_enabled(plugin, on, done)` | Turns a plugin on or off, also after a restart |
| `plugins::load(file, done)` | Loads a new Java plugin from `plugins/`; new native plugins load at the next start |

- **It happens after your call.** The server does it between two ticks, and `done` gets the end: off,
  on, at the next start, or the reason why not.
- **The rules of the command hold.** An error comes at once when a plugin turns itself off, when
  `commands.blocked` has the command, or when the plugin is unknown. A native plugin that others need
  stays on; a Java plugin takes the ones that need it along.
- While a plugin is being turned on or off, a second change of it fails.
- If you turn off a [required plugin](plugins.md#required-plugins), only operators can join. The text
  of the end says so.
- `plugins::load` takes only the name of a jar, no folder, and checks `plugins.openbukkit.pins` like
  the command.
- WebAssembly plugins cannot do this.

It needs `soulshale.lifecycle` 1.3. For WebAssembly and Java plugins it also needs the versions of
their layers made for this server version; an older layer still does what the command asks, but a
plugin gets an error that asks for an update.

### When the server stops

The server calls each plugin's `disable`, the last loaded first, and saves the worlds after the last
one: what a plugin changes in `disable` is saved. `disable` may take its time, but it has to return.
While one runs:

| Time | What the server does |
|---|---|
| 10 s in the same plugin | The console names the plugin. |
| Every 30 s | All worlds and players are saved as they are now. The plugin goes on. |
| 2 min in the same plugin | The server saves once more, then ends without the plugin. The plugins after it get no `disable`. The console names them all. |

```text
Plugin my-plugin is still being disabled after 10 s. The server waits up to 120 s for it before it stops
```

Paper plugins have these times each, and the console shows their own names. Once the server ends
without a plugin, its calls that use a world do not return any more.

A process manager may end the server earlier: Docker after 10 seconds (`--stop-timeout`), systemd
after 90 (`TimeoutStopSec`). Give it more time if a plugin of yours needs long.

Libraries are never unloaded. With `plugins.development = true` a new build can be loaded at
runtime; `save_state` and `restore_state` carry the plugin's state across.

## Threading

`threading` in `plugin.toml` says how the server calls the plugin:

- `serialized` (default): never on two threads at once. The plugin type implements `Plugin` and
  its handlers get `&mut Self`. Only tasks of `run_concurrent` and `every_concurrent` run beside
  them ([Background tasks](plugins-scheduler.md#background-tasks)).
- `concurrent`: from every owner at once. The plugin type implements `ConcurrentPlugin`
  (`export_plugin!(concurrent MyPlugin)`) and its handlers get `&Self`; mutable state lives in
  atomics, locks or `OwnerLocal<T>`, a value per owner without contention between owners.

Packet listeners run on the network threads and get no plugin state; they share what they need
through `Arc` and atomics.

## Values and handles

- Players and entities are `Uuid`s. Worlds are `World` handles: a handle of an unloaded world
  answers `NotFound`, also after a world of the same name was loaded again.
- Types of blocks, items, entities, effects, attributes, biomes are `Key`s: numbers for names
  (`Key::of("minecraft:stone")`), valid for one server run. Resolve them once in `load` and
  compare them as numbers; store names, never the numbers. Vanilla's names are typed constants
  in `soulshale_plugin::keys` (the `soulshale-keys` crate, also for WebAssembly plugins):
  `Key::named(keys::block::STONE)`, `keys::tag::block::LOGS`, `keys::worldgen::biome::LUSH_CAVES`.
  A misspelt name does not compile; a name a later Minecraft version removes stays, deprecated,
  and resolving it fails like any unknown name.
- Block states are `BlockState`s (`BlockState::parse("oak_log[axis=y]")`), numbers of the run as
  well.
- Item stacks are `ItemStack` handles the server keeps for the plugin; dropping one releases it.
  SNBT is for import and export only ([Items](plugins-items.md)).
- Text for players is `Text`: plain, a JSON text component, a `Component` built in code
  (colour, decorations, `ClickEvent`, `HoverEvent`, insertion, font; translations, key bindings,
  scores, selectors, NBT, sprites and heads), MiniMessage markup (`text!("<gold>Hi {}", name)`,
  `Text::mini`) or legacy codes (`Text::legacy("&6Hi")`). Markup and legacy codes give the same
  components as Paper's Adventure: gradients, rainbows and transitions colour each letter alike,
  `<click>`, `<hover>`, `<lang>`, `<key>`, `<newline>` and the other standard tags included.
- A translation (`Component::translatable`, `<lang:key>`) of Minecraft's own keys is shown by
  the client in its language. The plugin's own keys (`myplugin.help.header`) the server renders
  for each player from the plugin's patterns, as Paper renders Adventure's global translator:
  ship `lang/<locale>.json` in the package or register them with
  `soulshale_plugin::translations` ([Plugin translations](plugins.md#plugin-translations)). A
  key no plugin has reaches the client as it is, which shows it raw unless a resource pack has
  it or it has a fallback (`<lang_or:key:fallback>`, `Component::translatable(key).fallback(..)`).

## Errors

Every call returns `Result<_, Error>`. An error has a code (`ErrorCode::NotFound`,
`WrongOwner`, `InvalidArgument`, `NotLoaded`, `Limit`, ...) and the server's message
(`unknown block state minecraft:stne`). Handlers return `Result` too: an error a handler returns
is logged under the plugin's name. A panic in an event handler
[cancels the event](plugins-events.md#when-a-handler-panics) and the plugin stays enabled; a panic
anywhere else disables the plugin. The server keeps running.
Build plugins with `panic = "unwind"` (the default); the server refuses other builds.

## Raw functions

The views cover the common calls. Every function of the API is also available as a function of
`soulshale_plugin::raw`, generated from the API's definition, e.g.
`raw::server::start_backup()`. Those that take a record with pointers or functions in it are
`unsafe`: the server trusts what is in it, so a wrong pointer would break the whole server. Nearly
all of them have a safe call in the views ([list](plugins-sdk-2.md#safe-calls-instead-of-raw-ones)).
