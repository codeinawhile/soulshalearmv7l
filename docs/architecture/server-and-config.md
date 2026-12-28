# Server, configuration and tick loop

Crates: `soulshale-server`, `soulshale-config`, binary `soulshale`.

## Configuration (`soulshale-config`)

- `server.properties` holds Vanilla's keys with Vanilla's meaning and defaults
  (a value in the file is kept). Like Vanilla,
  the file is written back on start with every known key; unknown keys are kept.
- `soulshale.toml` holds everything Soulshale-specific: `profile`, rule overrides and
  per-world sections `[worlds."minecraft:the_nether"]`. It is created on first start with every
  rule commented out, documented, with its range.
- Every deviation from Vanilla and every setting is one declaration in the `rules!` catalogue
  (`catalogue.rs`): field, TOML key, `Kind`, optional `range = [min, max]`, optional
  `restart = true`, and per-profile values (`vanilla`, `balanced`, `spigot`,
  `performance`, `crowd`; missing profiles take the `vanilla` value, `performance` builds on
  `balanced`, `crowd` on `performance`). The macro generates the typed structs, TOML access by
  dotted key and the `RuleInfo` table used for docs and validation.
- Two rule sets: `ServerRules` (server scope) and `WorldRules` (overridable per world). Both
  read from the top level of `soulshale.toml`; group keys must be unique across both.
- Performance knobs live under `performance.*` (`performance.threads`, `performance.tick`,
  `performance.autosave`, `performance.distances`, …). New systems add their knobs there.
- Layers, lowest first: profile → global keys → world section → environment variables
  `SOULSHALE_<KEY>` (dots become `__`, dashes `_`; `SOULSHALE_PROFILE` selects the profile).
- Retired profile names (`RETIRED_PROFILES` in `rule.rs`: `paper` → `balanced`, `technical` →
  `vanilla`) are rewritten in `soulshale.toml` once on start with an info line;
  `SOULSHALE_PROFILE` still accepts them with a warning.
- Rules without `restart = true` are hot-reloadable: `soulshale reload config` builds a new
  `Config` and swaps the world rules between ticks. Changed `restart` rules log a warning.
- `Kind::Setting` marks operational settings that do not change game behaviour (thread
  counts, watchdog).
- Exploit rules (`exploits.*`) keep Vanilla behaviour in the `vanilla` profile; `balanced` fixes
  them. `performance.tick.parallel-dimensions` is off in the `vanilla` profile (Vanilla's exact
  tick order) and on in `balanced`, `spigot` and `performance`.
- `anticheat.digging.fast-break-check` (`Kind::Fix`): Vanilla's delayed destroy after a
  premature "stop digging" counts the start tick as the ticks spent, so start-and-stop breaks
  any block once the player has been online for a while. Off in every profile (tick-exact
  Vanilla, the `fuzz_dig_stop_destroy` scenario records it); anti-Xray
  (`anticheat.anti-xray.engine-mode`) is "disabled" in every profile as well. On, the delayed
  destroy counts the real ticks since the start and is dropped (block sent again) when it does
  not complete within the dig time seen so far plus 20 ticks.
- `anticheat.digging.delayed-break-check` (`Kind::Fix`): Vanilla checks reach, world border and
  spawn protection only when a dig starts. On (every profile but `vanilla`), a delayed destroy
  checks them once more before it breaks the block, and a dig does not carry into another world.
- Anti-Xray also covers the answers to a single player: `Level::hides_block` decides from the six
  neighbours whether a block is covered, and then no block update, support block or picked item is
  sent, whatever the block is (an answer only for some blocks would tell which ones are hidden).
  The client keeps what it was last sent, which after a change nearby is the real block.

## Slots (`slot.rs`)

`Slot<P>` holds one implementation of a slot trait and its `Origin` (built-in, embedded,
plugin). It is filled at most once; a second fill is a startup error naming both. At the end
of startup the server takes the filled implementation or installs the built-in one. Slot
contracts live in the crate that owns them (`Scheduler` here; world-scoped slots in
`soulshale_chunk::slots`; the `player-data` slot in `soulshale_storage::player_data`);
`ServerBuilder` gets one field and one method per slot.

The `player-data` slot opens one store per server. Its writes run on the storage writer thread
in the order the server made them; reads run where Vanilla reads (a join on the server thread).
A join whose read fails is refused with a message, and nothing is written for that player
until a join reads it: a player never plays without its saved data and then saves over it.
Changes of a player whose record cannot be read wait in their order (`player_data/waiting.rs`) and
are merged into it together once it can; joins are refused until then. Meanwhile the whole state
they make of `<uuid>.dat_old` is in `<uuid>.dat.waiting`, a record of the same journal group as the
worlds; the group with the player's next record deletes it, so while the file is there, it is the
newest state. At the end of a stop, or at the start after a kill (`journal::recover`), it replaces the
unreadable record, which is kept aside. The journal does not cover a plugin's store: what such a
store fails to take goes to `soulshale/unconfirmed-players-<time>/` at once and is never read back.
Damaged data of which the store kept a copy starts the player anew, like Vanilla. At shutdown
the plugins are disabled, the players saved, the writes flushed, and only then the store is
closed.

## Embedders (`ServerBuilder::events`, `ServerBuilder::configure`)

A program around the server with a user interface of its own (the web shell) registers one
`EventSink` for `ServerEvent`s (`events.rs`: start progress from the startup steps, ready, the
tunnel's states through `Tunnel::start_observed`, players checked once a second in G2, every
finished save round, stopping). Without a sink nothing is built. `configure(fn(&mut Config))`
changes every configuration the server loads (start and reload, after the hardware adaptation):
the embedder's defaults through `Config::adapt_default`, values it fixes by assignment.

## Threads and the tick loop

- **Compute pool** (`compute.rs`, the `scheduler` slot): one pool, workers = cores (at least 1)
  unless `performance.threads.compute` is set, at nice `performance.threads.compute-nice` (10)
  and, with two cores or more, in the idle scheduling class (`compute-idle`, Linux
  `SCHED_IDLE`; not when the CPU budget is below the CPUs the process may run on, a shared
  machine, where idle workers would lose those cores to other processes) so the tick threads
  win a shared core at once, and tick helpers (`performance.threads.tick-phases`,
  default cores minus one) at the tick threads' priority. An urgent FIFO for fork-join jobs of
  a running tick phase (`Compute::scope`; only the helpers and the waiting thread take them, so
  a phase never waits for a part starved at the workers' priority) and a background priority
  heap for the workers (lower number first, FIFO within a priority). `InlineScheduler`
  runs everything inline for deterministic tests. While a world thread waits for chunk jobs
  (a synchronous load, a flush; `world_setup/executor.rs`) it runs queued jobs itself, the
  tick helpers are lent to it (one queued job per urgent turn), and the workers leave the jobs
  they would start to them until the wait ends: on a host whose other processes keep every core
  busy, idle-class workers get next to no CPU and would hold the wait up. A job a worker had
  begun before is taken over after 50 ms (`chunks/system/job.rs`): its step is checked and started
  again like a skipped one, and the worker's late result is dropped. So a step must change nothing
  but the chunks it was given, or commit itself first (`slots::commit_step`: a structure piece
  that notes what it placed, plugin code); a committed step is waited for. Chunk jobs a player
  waits for without a blocked thread (the urgent areas of joins and of travellers arriving from
  another world or through a portal, `Executor::spawn_awaited`) go to turns on the plugin
  threads at the normal priority instead of the workers, at most one thread less than the
  workers.
- **No lock shared with the lowered workers** (priority inversion): a worker at the lowered
  priority that is preempted while it holds a lock gets next to no CPU on a busy host, and a
  tick thread waiting for that lock stalls for seconds. So tick threads never take a lock a
  worker may hold: background and plugin jobs are queued into a lock-free inbox
  (`soulshale_platform::thread::Inbox`) and only the threads that run them lock the sorted queue
  (`compute/pool.rs`); workers sleep on a futex event (`soulshale_platform::thread::Event`)
  that a queuing thread signals without a lock; the urgent queue's lock is taken at the tick
  threads' priority only (a debug assertion catches a lowered worker taking it); chunk job
  slots and the jobs left to a waiting world thread are atomics and an inbox
  (`world_setup/executor.rs`). The server and world threads, the chunk jobs' results (a world
  thread waits in them during synchronous loads) and the storage writer receive through a
  mailbox (`soulshale_platform::thread::mailbox`): a std channel polled with `try_recv` plus an
  `Event`, so a send (the chunk wake-up from a worker, a plugin task) never takes the channel's
  waker lock that a sleeping receiver would hold. `compute/pool_tests.rs` checks that every tick-side pool call returns
  while the workers' locks are held. Encode jobs stage their records without a lock: the
  staging index takes new versions through an inbox, and the writer thread alone decides which
  records join a pending cut (`journal/stage.rs` tests this). The pools and caches of world
  generation and light, which world threads use too (dropping a finished chunk's dense blocks,
  running chunk jobs while they wait), are locked with `soulshale_platform::thread::lock_briefly`:
  a tick thread that does not get the lock within some microseconds allocates or computes the
  value itself. Jobs must agree on structure starts, so nobody can go without them: they are
  made outside any lock and published lock-free, the first result counts, and what placing a
  piece changes about it is a few atomics (`structure/placed.rs`). Building a released
  generator and reading template outlines are too dear to repeat at once: a world thread waits
  up to a second for the thread doing it (`lock_within`), then does it itself.
- **Server thread** runs a port of Vanilla's `runServer`: 50 ms deadline per tick from the tick
  rate manager (rate, freeze, step, sprint), catch-up and "Can't keep up!" after 1 s + 20 ticks,
  pause when empty (`pause-when-empty-seconds`), and between ticks it handles messages until
  the next deadline (Vanilla's `waitUntilNextTick`). Plugin tasks scheduled with
  `task_flag::BETWEEN_TICKS` (Vanilla's `server.execute`, e.g. the layer's chunk futures) run
  there: the scheduler sets one pending flag and sends one `ServerMsg::PluginTasks`, the server
  drains them in its wait (worlds lent only when exclusive ones wait), and at the latest at the
  start of the wait and before G1 when the server has no time to wait.
- **Server tick**: G1 (global tasks, `&mut Server`) → joint input (when
  the tick has it) → the plugins' global tasks → clocks → joins → world phase → cross-world
  hand-offs in world order → G2 (console commands, as Vanilla's after the levels; player list,
  autosave). The plugins' tasks keep this place
  whether or not the tick has joint input, as Paper's scheduler runs after the packets and
  before the time advances.
- **Parallel chunk ticks** (`performance.parallel-chunk-ticks`, on in the `balanced`, `performance` and
  `crowd` profiles): natural spawning and random ticks of one world run per tile on the
  compute pool; see `parallel-chunk-ticks.md`.
- **Sequential mode**: the server thread ticks the worlds in Vanilla order (overworld, nether,
  end). `TickContext::in_world` runs on the other world immediately.
- **Parallel mode** (`performance.tick.parallel-dimensions`, on in the `balanced`, `spigot` and
  `performance` profiles): every world has a thread that owns it, ticks on command and runs
  the world's tasks between ticks. `in_world` is queued and runs after the world phase,
  before the target's next tick. The data pack functions of the tick run before, on the server
  thread with every world lent (`server/functions_ahead.rs`). A panicking world thread stops the
  server once the other worlds have ended their tick (`world_thread::Ticking`).
- `ServerHandle` (any thread): `stop`, `console`, `run_global`, `run_in_world`.

## Autosave, shutdown, watchdog

- Autosave every `max(100, tick rate × 300)` ticks like Vanilla, or
  `performance.autosave.interval`; worlds save between their ticks.
- With the built-in stores, the file writer stages the latest compressed records and
  deletions in a shared redo log. Reads see staged versions. After world save callbacks,
  the global owner captures remaining changes between ticks, including transfers since
  the first snapshot. Only the capture runs on the tick: the chunks are encoded on the
  pool, and the writer's marker (`FileWriter::publish_when`) takes the records of every
  encode job started before the cut ahead of later jobs. Until then the shared
  `SaveFence` keeps the worlds' new encode jobs back, so no later record joins the group;
  synchronous saves wait for it. Save rounds encode behind chunk generation; the cut brings
  their jobs still waiting in the pool forward to its own priority, so exploring players
  never hold up its publication. The cut serializes the block entities and entities whose
  items, chunk membership or riding changed on the compute pool and writes them back in order;
  record rounds before it write the rest ([journal cut](journal-cut.md)). Chunks still being
  generated hold nothing
  players left; the cut leaves them to a budgeted save round after it. In the half interval
  before a cut, budgeted save rounds capture the changed full chunks first, so the cut only
  captures what changed since; their records join the group like any earlier record. The writer syncs and
  publishes the checksummed log before applying targets and retires it after all commits.
  Startup repeats interrupted installs before opening storage. Backups exclude staging
  files and share the publication lock.
- Plugins ask for a joint save with `players.save_soon`. `SavePoints` (`soulshale-storage`, with the
  `FileWriter`) hands out the number of the next one, without a lock. The global owner starts it after
  a tick, at most once a second, or answers with a cut that comes anyway. The number is taken before the
  cut captures anything, and counts as done only once the writer installed the group and nothing is left
  out or unwritten; else the next cut answers for it. The global owner then fires `PLAYERS_SAVED`.
- One record that fails holds nothing else back. A target that cannot be written keeps its records
  in the redo log, which is rewritten to hold only those; the next group takes them over and tries
  again, later each time. A chunk that cannot be encoded is left out of the group and stays in
  memory (`SaveFence::take_left_out`), and its world is not unloaded. `StorageHealth` tells the
  owner per source, and shutdown ends with a failure code while something is not on disk.
- A value set aside from a record that is too large (`set_aside`) leaves a mark with the hash of
  its content in the record. Reading the record puts back the content of exactly that hash, so it
  is part of the record's version and never appears twice.
- A redo log with records outside the level folder is replayed only for the server that wrote it:
  the server folder and the world hold the same id then (`journal::owner`), so a copied world
  never writes into the other worlds of the server it was copied to.
- No plugin call commits one world alone: an item can have come from another one on ways the
  journal knows nothing of (a command, block entity data). `save_player_data` and
  `restore_saved` write a player's file at once only while its record on disk has the items it
  has now and no transfer links its world. Otherwise `save_player_data` puts the live state into a
  joint save right after the tick, and `restore_saved` returns `DENIED` and requests one. Keep the
  source and receipt then and retry the call with the same receipt after it. The server never
  executes a rejected request later. A dead player has no room for a returned stack.
- An unload without a save drops what no save took. Records its world already has in the open group
  are written with those of the other worlds; while something is between two worlds the unload is
  refused.
- An unload with a save takes one joint cut like any other save point. The world changes no more after
  it, so what the cut left out may be published for this dimension alone
  (`Journal::publish_dimension`), once the cut itself is on the disk. A kill in between loses only
  what is made again: light and chunks being generated.
- `unload_now` returns while the writer still brings the other worlds and the players up to date from
  the published journal. Its caller may delete or replace the folder at once, so
  `soulshale/transfer.done` first names the folders that journal no longer counts for
  (`journal/let_go.rs`): a start after a kill replays the rest and leaves those alone. The file
  holds the journal's checksum and means nothing beside any other one. If it cannot be written, the
  unload waits for the whole group.
- A command for another world that is not at hand (`execute in` of a plugin's command line) runs
  between the ticks of that world. `HeldCommands` keeps it until then, and a save point waits for it
  for up to 5 ticks, so that it never parts what the caller changed from what the command changes.
  A save that must be on disk at once, and one that waited 5 ticks, runs the waiting commands
  itself, in their order.
- Shutdown (Ctrl-C, SIGTERM, `stop`): stops ticking, waits for worlds that are being unloaded, saves
  every world with flush on its
  owner thread, joins the world threads, drains the compute pool (code of a plugin that does not
  return is left behind after 10 s and ends with the process), releases `session.lock`
  (held with an OS file lock so a second server cannot open the same world).
- The plugins' `disable` comes before that save, on the server thread. `PluginHost::disable_all_watched`
  watches it (`stop.rs`): while one lasts, a thread of `server/shutdown/held.rs` takes every world
  through its slot, one inside the other, and saves them as one point in time, every 30 s. The worlds
  the server thread has are open while the plugin runs its own code. After 2 min in one plugin
  (the plugins of a hosting plugin count each) that thread makes the last save, keeps the worlds and
  ends the process (`Server::end_with`), as the server thread never returns. If the plugin is in a
  host call that does not return, the worlds stay with it and keep the last save.
- A plugin's player data store is called by the storage writer on a thread of its own
  (`player_data/bounded.rs`). At a stop a call that takes more than 20 s counts as failed, and no
  other goes to the store until it returned. What it never confirmed is unsaved, and written to files
  aside (`PlayerDataStore::keep_aside`).
- After a panic the crashed world is not saved, after one of the server thread none is: the unwind
  may have dropped what a phase had taken out of a world. With the journal all worlds and players
  keep the last common save; without it (a plugin's store) the other worlds are saved.
- A scheduled restore reads and checks the whole backup before it empties a folder, and marks the
  folders until they are filled (`restore-unfinished.txt`): a start on a half restored world is
  refused.
- Watchdog: compares the clock with the current tick deadline. After
  `watchdog.early-warning-after` seconds it warns every `watchdog.warning-interval` seconds
  and names the busy threads with their tick phase (server thread: start, commands, joins,
  world phase, post phase; each world: the last phase of its tick it finished, the laps of
  the tick profiler) and their stacks; after `max-tick-time` (server.properties, ≤ 0
  disables) it logs the same, writes the crash report with every thread's stack and exits
  the process. Stacks are sampled in the process (`soulshale_platform::stack`; Linux: a
  real-time signal to the thread, named from the symbol tables), no debugger needed.
- Mass block changes (`fill`, `clone`, `place`, the blocks of one explosion) run as one
  `Level::block_batch`: nothing moves between them, so the navigating mobs' path checks of
  `sendBlockUpdated` read every mob once per batch instead of once per block.
