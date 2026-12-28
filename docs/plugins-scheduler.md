# Scheduler

[Plugin development](plugins.md) › Scheduler

Tasks run on owners ([Concepts](plugins-concepts.md#owners-and-contexts)):

```rust
// Once, on a player's owner, a second later.
scheduler::run_on(Owner::of_entity(player), 20, move |ctx| {
    ctx.entity(player).set_glowing(false)
})?;

// Every five seconds on the global owner.
scheduler::every(Owner::Global, 0, 100, |_ctx| soulshale_plugin::server::broadcast("Tip: ..."))?;

// Slow work off the game.
scheduler::run_concurrent(move || save_to_database(&stats))?;
```

- Delays and periods are in ticks.
- A task on an entity's owner works for every entity: players, mobs, displays, items. It runs in
  the world the entity is in when the task is due, also after a portal or a teleport to another
  world.
- When the entity was removed or unloaded with its chunk by then (or the player is offline), the
  task ends: the closure is dropped without running. It does not wait for the entity to come
  back. Scheduling itself succeeds, also for an unknown UUID. Plugins that use the C ABI or
  WebAssembly can set `retired`, which then runs instead.
- `run_on` and `every` return a `TaskId`; `cancel()` stops the task (a running call finishes).
- A background task may not touch the game; it schedules a task on an owner for that. It counts as
  a callback, not as one of the plugin's own threads: `World::read_chunk_queued`,
  `write_chunk_queued` and `capture_chunks` answer `WRONG_OWNER` in it
  ([Large edits](plugins-worlds.md#large-edits)).
- A background task has to return ([Background tasks](#background-tasks)).
- Tasks get no plugin state; they capture what they need (an `Arc`, a UUID).

## Background tasks

**A background task has to return.** Give everything it waits for a time limit: connections,
database queries, answers of other plugins. For work that goes on for the whole run, use
`every_concurrent` instead of a loop that never ends.

| Function | In a `serialized` plugin | Use it for |
|---|---|---|
| `run_concurrent`, `every_concurrent` | The task runs beside the plugin's events and commands. | Everything that waits: files, databases, the network |
| `run_async`, `every` with `Owner::Background` | The task is the one callback that runs at a time. Events and commands of the plugin wait for it, and the world with them. | Short work that must not run at the same time as the rest of the plugin |

In a `concurrent` plugin both do the same ([Threading](plugins-concepts.md#threading)).
`run_concurrent` and `every_concurrent` came with SDK 2.1 (`CONCURRENT` in `soulshale.scheduler` 1.3).

**Several `run_concurrent` tasks run at the same time.** If two of them write the same file, the
order is open and they can overwrite each other. Put a `Mutex` around the writing, or write from one
`every_concurrent` task: it never runs twice at once.

- **All plugins share the threads.** There are as many as the server has compute threads, so only a
  few on a small server. Tasks that hang keep their threads, and once all are taken, no background
  task of any plugin runs any more.

The console names the plugin when a task takes too long:

- The server has waited 5 seconds for a `serialized` plugin that is busy with a `run_async` task. The
  author can change the task to `run_concurrent`:

  ```text
  Plugin my-plugin holds up the server: Server thread has waited 5 s for a background task of the plugin to return (on Plugin compute #1). The plugin is `serialized`, so its events and commands wait until then. Its author can let such tasks run beside them: docs/plugins-scheduler.md#background-tasks
  ```

- A task has waited 10 seconds for a thread while others keep theirs for just as long. The message
  comes again every minute while it lasts:

  ```text
  A background task of plugin other-plugin has waited 10 s for a thread. All plugins share these threads, and background tasks that do not return keep them: my-plugin (2, the longest for 34 s)
  ```

What happens when the server stops:

1. Each plugin's `disable` runs. Background tasks that have not started by then no longer run, so
   save in `disable` itself, not in a task it starts. If a task keeps a `serialized` plugin busy, the
   server waits up to 10 seconds for it, then goes on without calling `disable`.
   For a `disable` that does not return, see
   [When the server stops](plugins-concepts.md#when-the-server-stops).
2. The server saves the players and worlds.
3. It waits up to 10 seconds for the background tasks that still run. Then the process ends, also in
   the middle of a task. The console names the plugin:

```text
Plugin my-plugin: a background task still runs after 10 s, the server ends without waiting for it
```
