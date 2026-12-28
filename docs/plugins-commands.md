# Commands and permissions

[Plugin development](plugins.md) › Commands and permissions

Commands are Brigadier trees: literal words and typed arguments, each node with optional
requirements, an action and suggestions. They run on the owner of their sender.

```rust
load.command(
    Command::<Self>::literal("warp")
        .requires("warps.use")
        .then(
            Command::<Self>::argument("name", ArgType::Word)
                .suggests(|this, _ctx, _req| Ok(this.warps.keys().cloned().collect()))
                .executes(|this, ctx, inv| {
                    let to = this.warps.get(inv.string("name").unwrap_or_default());
                    // ...
                    Ok(1)
                }),
        ),
)?;
```

- Callbacks that use the plugin's state name the plugin type on their node
  (`Command::<Self>::literal`), so the compiler knows what `this` is.
- `executes` returns the command's result; an error's message is sent to the sender.
- An action works on its sender's world at once, as a task of that world does: it opens and closes
  menus, moves items, places blocks and spawns entities, and it gets the answer of every call. A
  few writes apply right after the step the command runs in: `World` settings, explosions, and the
  calls that change how a player is shown to others (`set_profile`, hiding).
- A call that gives an answer cannot pass a write that waits. After an explosion in the same
  command these calls answer `WRONG_OWNER`: breaking a block as a player, actions of the dragon
  fight, `restore_saved`, and opening a menu once the player's items changed too. So do breaking a
  block as a player and `restore_saved` in a command that runs while a player acts (a clicked
  sign). Run a task of the world for them. The console names the plugin, the command and the call
  when a call is refused.
- `raw::menu_storage::restore_saved` answers `DENIED` in a command while the player's items are not
  on disk as they are now: a world cannot be saved in the middle of its step. The server then saves
  all worlds soon. Keep the stack and its receipt, and make the call again with the same receipt,
  best in a task of the world, which can save the world itself. For a dead player it answers `false`
  (no room) everywhere: the player would lose the stack at the respawn.
- Arguments: `inv.string`, `int`, `float`, `bool`, `players`, `entities`, `block_pos`, `vec3`;
  `inv.sender()` tells who runs it (console, player, command block, entity,
  [program](#commands-for-programs)), `inv.player()` fails for anything but a player. A kind of sender that is newer than the SDK is
  `Sender::Unknown` (SDK 2.1): it is not the console, so do not give it the console's rights.
- Argument types follow Paper's and parse exactly like Vanilla's: besides words, strings,
  numbers, players, entities, positions, rotations, identifiers, block states, items, text,
  SNBT, game modes, durations and UUIDs there are `World`, `FinePosition`, `Resource(registry)`
  (an entry that must exist, e.g. `Resource("minecraft:enchantment")`), `ResourceKey(registry)`,
  `NamedColor`, `HexColor`, `ItemPredicate`, `BlockPredicate`, `IntegerRange`, `DoubleRange`,
  `SignedMessage`, `ScoreboardDisplaySlot`, `ObjectiveCriteria`, `Angle`, `Axes`,
  `ColumnBlockPos`, `ColumnFinePosition`, `PlayerProfiles`, `TemplateMirror`,
  `TemplateRotation`, `Heightmap`, `EntityAnchor` and `Style` (commands 1.8). `inv.world_arg`
  reads a world, `inv.range` the bounds of a range; the `ArgType` docs say which accessor
  reads the others. Predicates and styles arrive as typed.
- `requires_level(2)` asks for an operator level, `requires("node")` for a permission node.
- `soulshale_plugin::run_console("say hi")` runs any command as the console in the next
  global phase. `WorldMut::run_command(Sender::Console, "say hi")` runs it now, in the
  callback's context, and tells whether it parsed, its successes and its result value (Paper's
  `dispatchCommand`), also inside a player's own event (a click, an interaction, a block
  break): what it gives or clears is there when the call returns. In events in the middle of the
  world's tick the line waits until the end of that step, and its result only tells whether the
  command exists and parses. A world the context does not own answers `WRONG_OWNER`.

## Select players from text

A command whose arguments cannot be declared, for example because an optional list of players comes
first, takes its line as text (`GreedyString`). It asks for the players itself (commands 1.18):

```rust
for entry in target_list(list) { // "Kim,@a[distance=..5]"
    let players = ctx.select_players(entry)?;
    if players.is_empty() {
        return Err(Error::msg(format!("{entry}: no player found")));
    }
    // ...
}
```

- `ctx.select_players` and `ctx.select_entities` take one name or selector (`select_entities` a UUID
  too) and find what an argument of the type `Players` or `Entities` would find there: as who and from
  where the command runs, also after `execute as`, `at` and `positioned`, and with the sender's rights.
- **Nobody found** is an empty list, not an error. A selector of a sender who may not use them is
  `Denied`, a text that does not parse `InvalidArgument`.
- `target_list` splits a list at its commas, but not inside brackets or quotes. Ask for each entry
  alone, so you know which one found nobody.
- **Hidden players are found too**, as with declared arguments. When the sender must not learn of
  them, check `Player::can_see` and answer as if nobody was found.
- Players are found in every world. Other entities of other worlds are found only when the command has
  these worlds at hand, which is never the case with `parallel-dimensions = true`.
- It works only inside the handler of a command, with the context of that handler. Everywhere else,
  such as in an event or a task, it answers `WrongPhase`.

## Only from the console

RCON clients, scheduled tasks and other plugins run commands as the console too. A command that
should only do its work for somebody at the server console asks `inv.attended()` (commands 1.17):

```rust
load.command(Command::literal("approve").executes(|_, _, inv| {
    if inv.attended() != Some(true) {
        return Err(Error::msg("type this at the server console"));
    }
    // ...
    Ok(1)
}))?;
```

- `Some(true)`: somebody typed the line at the console, or it is what `execute ... run` runs of such a
  line, also as an entity.
- `Some(false)`: everything else, so players, command blocks, RCON, the control socket, scheduled
  tasks, plugins of every kind and [programs](#commands-for-programs). Every line of a function is not
  typed either, also when a typed line called the function.
- `None`: the server, or the layer of a WebAssembly plugin, is older and does not tell. A WebAssembly plugin
  needs no permission for it.
- `ServerCommandEvent::attended` tells the same in `event::ServerCommand` (events 1.95). Once a handler
  sets a line, even the same one, it is not typed for the later handlers and for the command.
- The server itself asks the same question for the settings that only the console changes.
- It holds against operators and against plugins that use the server's functions. A native plugin runs
  in the server's process and can get around this check, as any other. What writes to the standard
  input of the server, such as a hosting panel, counts as typing.

## Answer later

`inv.reply` works while the handler runs. A command that goes on in a task takes `inv.later()` with
it and answers through that (SDK 2.2):

```rust
let later = inv.later();
scheduler::run_concurrent(move || {
    let text = match import() {
        Ok(count) => format!("{count} regions imported"),
        Err(e) => format!("The import failed: {e}"),
    };
    let _ = later.reply(&Text::plain(text));
})?;
Ok(1)
```

- It is `Send`, and `reply` works from every thread, as often as you like.
- An RCON client gets its answer once `later` is dropped, so it sees these texts too. Only the
  client waits, no tick. `later` is also dropped when the task panics, is cancelled or never runs.
- The client waits at most 5 seconds. Then it gets what is there, and later texts go to the server
  log. When the same connection runs its next command by then, a late text comes with the answer
  of that command, never with another client's. When the client disconnects while its answer waits,
  the texts of that answer are lost: log yourself what must not be.
- For a [program](#commands-for-programs) `Done` waits the same way, and the texts are its messages.
- Players get the texts as messages; for a player who has left nothing happens. For the console,
  command blocks and entities the server logs them.
- For work of more than a few seconds, reply at once with `inv.reply` that it has begun.
- In a WebAssembly plugin the same code works, but an RCON client neither waits nor sees any reply of
  the plugin: texts for the console and RCON go to the log.

## Commands for programs

A plugin that runs commands for an agent, a web panel or a chat bridge must not run them as the
console, which may do everything. It opens a sender for the program (commands 1.16):

```rust
let panel = NewProgram::new("Panel")
    .permission(|node| match node {
        "minecraft.command.time" => Permission::Allow,
        _ => Permission::Deny,
    })
    .output(move |output| match output {
        ProgramOutput::Message { text, .. } => web.show(text),
        ProgramOutput::Done { line, result, .. } => web.finish(line, result.successes),
        _ => {}
    })
    .open()?;
ctx.world(world).run_command(panel.sender(), "time set day")?;
```

Keep the `OpenProgram`: its sender closes when it is dropped.

**Rights.** The program has what `permission` answers `Allow` for. `Undefined` leaves a node to its
default and to `level` (0 to 4, 0 without a call): from 1 on the program counts as an operator, and
entity selectors need 2. Besides that:

- `execute as` changes nothing: the command still has the rights of the program.
- It reaches a plugin's command only when that command allows it with `.programs()` on its first
  literal, and only with `Allow` for `soulshale.program.<name of the command>`. For that node
  `Undefined` is not enough. All other plugin commands do not exist for programs.
- The commands of Java plugins allow programs with an Open Bukkit Layer that knows
  `soulshale.commands` 1.16. They need `Allow` for `soulshale.program.<label>` (each alias is a
  label of its own) and the permissions the Java plugin asks for, for example `essentials.heal`.
- For Java plugins the program is a sender of its own, neither the console nor a player. It is an
  operator (`isOp`) only with `Allow` for `openbukkit.operator`; its level does not count. Many
  Java plugins let an operator do everything, whatever you deny. Some also let every
  sender that is not a player do everything: allow a label only when its plugin asks for permissions.
- The lines of a function are not checked again, as for players: they run at level 2 or higher.
  Give `minecraft.command.function` only to programs that may do what your functions do. A plugin's
  command without `.programs()` does not run there either.
- `commands.blocked`, settings that only the console changes, and scheduled tasks that run a
  command stay out of reach, whatever `permission` answers.
- An answer that fails, and every answer after the sender closed, denies.

`permission` runs on any thread, also inside your own `run_command`, and beside your other
callbacks. Do not hold a lock it needs while you call `run_command`, and do not wait for a world in it.

**Output.** `output` runs on a thread of the server that belongs to no world, in order. A slow one
holds up no tick, only the plugin's other programs.

- Each `run_command` that succeeds gives exactly one `Done`, also when the line did not parse. It may
  come before `run_command` returns. Until then the next `run_command` answers `Limit`.
- `Done` waits for answers that commands hold ([`inv.later()`](#answer-later)) and for what goes on in
  other worlds, at most 5 seconds. Then it is `unfinished`, and messages after it are `late`.
  After a Java command that says nothing it waits up to 2 seconds for an answer from another thread.
- `not_run`: the line waited for its turn and did not get it. It changed nothing.
- `truncated`: the line had more than 1 MiB of messages.
- A message is a text component as players get it, mostly with translation keys.
  `translations::pattern(key, "en_us")` gives their words.

**Closing** never waits. A line that still waits does not run, one that runs goes on without output
and rights. `ProgramOutput::Closed` is the last call. The server closes all programs of a plugin
before its `disable`, also at a reload and when the server stops. A plugin that crashed gets no more
calls, so no `Closed` either.

**In your own commands** the sender is `Sender::Program(program)`. Allow it with `.programs()` on
commands that fit all of these:

- **It makes sense without a player.** A shop's prices or a list of regions, not a menu or `/fly`.
- **It takes the player or place as an argument:** `/balance <player>`, `/region info <name>`, never
  only "you" or "here". A program has no body: it runs at the world spawn.
- **It answers with text** (`inv.reply`), also when it failed. A menu, a title or a line in the log
  does not reach the program.
- **It asks for the program's rights** and does not treat it as the console:

```rust
Command::<Self>::literal("region").programs().executes(|this, _ctx, inv| {
    if let Sender::Program(program) = inv.sender()
        && !program.has_permission("myplugin.region")?
    {
        return Err(Error::msg("you may not do that"));
    }
    inv.reply(&Text::plain(this.summary()))?;
    Ok(1)
})
```

- `inv.reply` sends the program a message. `program.name()` is its name. These work while the line
  runs; for work that goes on longer, take [`inv.later()`](#answer-later).
- A server before commands 1.16 refuses a command with `.programs()` (`InvalidArgument`).
- `requires("node")` asks the program's `permission` as it asks for a player.

The log names the plugin, the program and the line. WebAssembly plugins cannot open a sender
(`Denied`), and no program reaches their commands: `.programs()` changes nothing there, so one source can
build both kinds.

## Commands while the plugin runs

`load.command` registers a command at the start. `ctx.command` adds one later, for example when a
setting turns an alias on, and `ctx.remove_command` takes one away:

```rust
if this.short_names {
    ctx.command(Command::<Self>::literal("w").executes(|this, ctx, inv| this.warp(ctx, inv)))?;
} else {
    ctx.remove_command("w")?; // whether there was one
}
```

- Both work in every callback that has a context, on every owner: `enable`, events, tasks, also
  inside the command itself. The server changes its commands at its next tick and sends every
  player the new command tree.
- The command always names the plugin's type: `Command::<Self>::literal(..)`, in a concurrent
  plugin `Command::<Self, Concurrent>::literal(..)`. Another type is refused
  (`InvalidArgument`).
- A name may be [taken already](#when-a-name-is-taken).
- `ctx.remove_command` removes only commands of this plugin. A server command it replaced comes
  back.
- All commands of a plugin go away when it is turned off or reloaded. A removed command leaves
  nothing in memory, so a plugin may add and remove commands as often as it likes.
- Functions of data packs are read before a later command exists: they know it after `/reload`.

## When a name is taken

The first word of a command belongs to one plugin, or to the server. `load.command` and
`ctx.command` give no error for a name that somebody else has:

| Who has it | What happens |
|---|---|
| This plugin (also from `load.command`) | `ctx.command` replaces the old command. In `load` the first one stays. |
| The server | The plugin's command gets the name, and the server's stays as `minecraft:<name>`: with a plugin's `/tp`, Vanilla's is `/minecraft:tp`. The server gets its name back when the plugin is removed. |
| The server, and the plugin is a WebAssembly plugin | The plugin's command becomes `<plugin id>:<name>`. |
| Another plugin | The other plugin keeps it, and this command has no name. It gets the name once the other one is removed. |

After a plugin took the name of a server command:

- Players, the console and command blocks run the plugin's command, as on Paper.
- This is so for every name, also `/stop`, `/op` and `/ban`. Hosting panels often send `stop` to the
  console, so take such a name only on purpose ([what panels send then](commands.md#names-plugins-take)).
- Functions of data packs still run the server's command, as on Paper. Nobody has to change a data
  pack because of a plugin.
- `commands.blocked` blocks both commands.
- Paper's `/version` stays as `/bukkit:version`, because `/minecraft:version` is Vanilla's.

The plugin that loads first gets a name. `depends` and `soft-depends` in `plugin.toml` change the
order.

The console shows one line per plugin with the names it did not get, each name once:

```text
[edit] Command names that were taken already: /br (builder has it), /tool (warps has it)
```

A plugin can ask for them too, with `taken_commands` (commands 1.11), for example to tell the admin
or to answer `event::TabComplete` only for its own commands:

```rust
for taken in soulshale_plugin::taken_commands()? {
    let owner = taken.owner.as_deref().unwrap_or("the server");
    // `taken.given`: the name the command has instead, such as `shop:tp`
    this.missing.push(format!("/{} belongs to {owner}", taken.name));
}
```

- It works everywhere, from any thread. In `load` it knows the server's commands and those of the
  plugins loaded before. Ask in `enable` to hear of all.
- `server_commands()` lists all commands of the server with the plugin each belongs to (`owner`,
  commands 1.11; `None` for the server's own ones). It works once the server runs, so not in `load`.
- The commands of Java plugins belong to `openbukkit`, the Open Bukkit Layer, because the layer adds
  them. The server does not know which Java plugin is behind one. When the server keeps a name that
  a Java plugin has too, the layer still runs the Java plugin's command, so there is no line.

## Permissions

`load.permission("myplugin.use", PermissionDefault::True)` registers a node with its default
(`False`, `True`, `Op`, `NotOp`). `Player::has_permission(node)` checks it; a permission plugin
answers checks as the server's permission provider ([Providers](plugins-providers.md)).

`Player::permission_state(node)` (commands 1.10) tells whether somebody decided the node on
purpose, for example so that a bundle of permissions does not override a denial:

| Answer | Meaning |
|---|---|
| `Permission::Allow` | Given to the player: by a grant or by the permission plugin, also through a wildcard, a group or a parent node |
| `Permission::Deny` | Taken from the player in the same ways |
| `Permission::Undefined` | Nobody set it: `has_permission` answers by the node's default |

Being an operator and the defaults of nodes never count as set. When the permission plugin fails,
`permission_state` returns an error and `has_permission` denies; do not take the error as
`Undefined`. Open Bukkit Layers older than this call report the default of a registered Bukkit
permission as `Allow` or `Deny`.

`Player::permission_states(nodes, flags)` (commands 1.15) asks for 1 to 4096 nodes at once. It
answers in the order of the nodes, or with an error for all of them when the permission plugin fails
for one. The flag `abi::commands::permission_flag::WITHOUT_OWN_GRANTS` leaves out the grants of the
calling plugin; those of other plugins still count. For a WebAssembly plugin these are its own
grants, not those of the layer or of other WebAssembly plugins.

A permission plugin does not always know, for example when it has not loaded the data of a player who
is offline. Its answer `Permission::Unknown` (commands 1.19) counts as `Undefined` everywhere. Only
`permission_states` with the flag `permission_flag::KNOWN` tells the two apart:

| Answer with `KNOWN` | Meaning |
|---|---|
| `Permission::Undefined` | Nobody set it, or the permission plugin does not make the difference |
| `Permission::Unknown` | The permission plugin cannot tell: ask again later, or do not decide on it |

Grants still answer first. Without a permission plugin, and on a server before commands 1.19, the
answer is `Undefined`.

After a player's permissions change, `soulshale_plugin::update(player)` sends the player its
command tree again.

`raw::commands::grant(player, node, value, ticks)` gives (or denies) an online player a node
for a while (0 ticks: until it is revoked, the player leaves or the plugin is disabled);
grants answer before the permission provider, the latest grant of a node wins.
`revoke(grant)` ends one early. Each change sends the player its command tree again and fires
`event::PermissionsChanged` (granted, revoked, expired).

`soulshale_plugin::grant_many(player, nodes, value, ticks)` (commands 1.14) does the same for 1 to
4096 nodes at once, for example a preset that brings a whole set of commands: one command tree and
one event for all of them, instead of one of each per node. It returns one handle, and the list ends
as a whole (`revoke`, time, the player leaves, the plugin is disabled), again with one tree and one
event. All nodes are checked first: when one is invalid, none is granted. A list of one node is an
ordinary grant. The event of several nodes has the change `ANNOUNCED` and an **empty node**, so that
listeners which know only one node per event ask again for all; `e.nodes()` (events 1.83) names the
nodes that changed.

A bundle that must not override a denial grants only the nodes that are `Undefined`. Its own grant
answers before the permission plugin, so ask with `WITHOUT_OWN_GRANTS` whether that is still so when
`event::PermissionsChanged` comes:

- **The same nodes as before:** do nothing.
- **Other nodes:** grant the new list first, then revoke the old one. The player has the permissions
  at every moment.

Remember the new list before you grant it: when you call `grant_many` and `revoke` on a thread of your
own, their events reach your handler too, and it must find nothing to change. For calls in a callback
it does not run (see nested events in [Events](plugins-events.md)).

A permission plugin (the server's permission provider) calls
`soulshale_plugin::permissions_changed(Some(player))` after it changed what it answers for a
player, or `permissions_changed(None)` when it may concern everybody, for example after a group
changed (commands 1.12, from any thread). Only the registered provider may do so; other plugins get
`DENIED`. All calls up to the next tick count as one:

- Each online player concerned gets one `event::PermissionsChanged` with the change `ANNOUNCED` and
  an **empty node**: any node may have changed.
- Each gets its command tree again once. When many players are concerned, the trees go out over
  several ticks.

The server announces a changed operator level itself, in the same way (events 1.72): after `/op` and
`/deop` from any source, `OfflinePlayer::set_op` and an `ops.json` that `/whitelist reload` read
again. A permission provider that keeps answers of its own per operator renews them in a handler of
the event with the priority `LOWEST`, so that the plugins after it already get the new ones.

A plugin that remembers answers of `has_permission` forgets those of the nodes the event names, and
all of the player when it names none (any may have changed):

```rust
load.on::<event::PermissionsChanged>().handle(|plugin, _, e| {
    let nodes = e.nodes();
    if nodes.is_empty() {
        plugin.answers.forget_player(e.player());
    }
    for node in nodes {
        plugin.answers.forget(e.player(), node);
    }
    Ok(())
})?;
```

A plugin another plugin hosts in a sandbox (a WebAssembly plugin) registers and grants only nodes
that do not belong to somebody else: the server's (`minecraft.…`, `bukkit.…`, `soulshale.…`),
those of another loaded plugin and wildcards answer `DENIED`. It has at most 4096 nodes with a
default, 1024 granted nodes at once for each player and 1024 commands at once.

What such a plugin leaves behind keeps its limits: a command block, an item, a structure, a sign or
an advancement it made runs its commands later with the limits of the plugin (no settings under
`[plugins]`, no commands that manage plugins, no scheduled tasks with a command), whoever uses it.
The same holds for your plugin while it runs a command for such a plugin, and for the tasks it
starts there. The server cannot tell what your own threads work on: once your plugin ran a command
for such a plugin, commands from its own threads have these limits until it is loaded again. The
Open Bukkit Layer is one plugin here, so this covers the threads of all Java plugins together. A
scheduler task that starts outside such a command has no limits.

The command storage (what `/data ... storage` reads and writes) is open to plugins too:
`raw::commands::storage(id)` returns the compound of an id as NBT, `set_storage(id, nbt)`
replaces it (an empty compound removes it) and `storage_keys()` lists the ids. The server
saves it with the world.

## Suggestions

`suggests` on an argument gives the values the client offers. The server leaves out those that do
not match what is typed. They replace the whole argument, unless the provider says where they
begin: `req.set_start(offset)` takes a byte offset into `req.remaining()`. An argument that holds a
whole line can so complete its last word:

```rust
Command::<Self>::literal("place").then(
    Command::<Self>::argument("line", ArgType::GreedyString).suggests(|this, _ctx, req| {
        let typed = req.remaining();
        req.set_start(typed.rfind(' ').map_or(0, |at| at + 1))?;
        Ok(this.words_after(typed))
    }),
)
```

- For `/place max n` this offers `north`, not `max north`.
- An offset behind the text or inside a character (`é` has two bytes) is refused with
  `InvalidArgument`, and the start stays as it was. `typed.len()` is allowed: the suggestions are
  added at the end.
- The start counts for all suggestions of one answer; the last call wins.
- A suggestion matches when the typed text is at its beginning or follows a `.`, `_` or `/` in it. An
  id also matches without its namespace: `stone` finds `minecraft:stone` and `sto` finds
  `minecraft:end_stone`.
- A provider that chooses its suggestions itself calls `req.show_all()?` (commands 1.13): the player
  sees all of them, for example `50%stone,dirt` for the typed `50%stone,di`. An older server answers
  `Unsupported`.
- When several arguments are possible at the same place, each provider has its own start. The
  client knows only one, so the server takes the earliest and puts the typed text before the
  suggestions that begin later.
- A provider that returns an error gives no suggestions.

Suggestions are found on the tick, so a provider should answer at once from the plugin's state. One
that takes longer runs off the tick:

- `suggests_async(|this, req| ..)` is `suggests` off the tick. It gets no context, so it cannot
  reach a world. Collect what it needs before, for example in a task, and keep it in the plugin.
- `async_suggestions()` on the first literal does the same for all `suggests` providers of a
  command. Their context owns no world, on the tick or off it: calls on blocks and entities fail
  with `WrongOwner`.
- While one plugin has such a command, the suggestions of all commands are answered on a background
  thread.
- A serialized plugin still runs one callback at a time: while its provider waits, its events and
  commands wait too, and the worlds with them. Wait for a file or a database only in a concurrent
  plugin ([Threading](plugins-concepts.md#threading)).

All this works for WebAssembly plugins too, without a capability. In one with
`threading = "per-owner"`, register commands in `load`: a command added later belongs to the world
whose instance added it.

`event::TabComplete` sees every command line a player asks suggestions for, with the suggestions the
server found, and may replace them (with tooltips). Its handlers run off the tick. A plugin does not
need it for its own commands; for a WebAssembly plugin it takes the capability `commands.watch`.
