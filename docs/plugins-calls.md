# Functions other plugins call

[Plugin development](plugins.md) › Functions other plugins call

A plugin can offer functions to other plugins: a shop tells its prices, an economy moves money. It
does not matter how the other plugin is built. Native, WebAssembly and Paper plugins use the same
functions, and each of them can be turned off or reloaded at any time.

- **You write plugins:** [Offer a function](#offer-a-function), [Open or restricted?](#open-or-restricted),
  [Call a function](#call-a-function), [Functions for AI agents](#functions-for-ai-agents)
- **You run a server:** [For server owners](#for-server-owners)

```mermaid
flowchart LR
    menu["Plugin my-menu"] -- "price: diamond?" --> server["Server"]
    server -- "asks" --> shop["Plugin shop"]
    shop -- "12.5" --> server
    server -- "12.5" --> menu
```

## Offer a function

The same source works as a native and as a WebAssembly plugin:

```rust
use soulshale_plugin::{data, prelude::*};

load.offer("shop", (1, 0))
    .open("price", |shop, _ctx, call| {
        let item: String = call.get("item")?;
        Ok(data!({ "price": shop.prices.get(&item).copied() }))
    })
    .restricted("give_money", |shop, _ctx, call| {
        // Read and check everything first, then change something.
        let (to, amount): (String, i64) = (call.get("to")?, call.get("amount")?);
        if !(1..=1_000_000).contains(&amount) {
            return Ok(data!({ "given": false }));
        }
        shop.give(&to, amount);
        Ok(data!({ "given": true }))
    })
    .register()?;
```

- The name is your plugin's id (`shop`), or your id, `:` and a name of yours (`shop:orders`).
- `(1, 0)` is the version. Raise the second number when you add a function or a field. Raise the first
  one when a plugin that uses the old version would break.
- `call.caller()` is the id of the plugin that calls. The server says it, so nobody can lie about it.
- A "no" is not an error. Put it in the answer: `{ "given": false }`.
- Need time, for example for a database? `open_later` and `restricted_later` get an `Answer`, which
  you send when you are done, from any thread.

## Open or restricted?

You decide it for every function: `.open(..)` or `.restricted(..)`. There is no third way, so a
function without this decision does not compile.

| | Open | Restricted |
|---|---|---|
| Who may call it | Every plugin | Native and Paper plugins, and the WebAssembly plugins the server owner allows |
| Use it for | What gives the caller no power | Everything else |
| Examples | **Ask for a price**, a player's level that everyone can see, the name of a region | **Give money**, change a price, run a command, tell where a player lives |

Three questions help. One "yes" is enough for **restricted**:

1. Does it change something that belongs to players or to the server?
2. Does it tell something that not every player may know?
3. Does your plugin do something for the caller that the caller may not do itself?

Not sure? Take restricted. You can open a function later without breaking anybody.

**Some of your functions are more dangerous than others?** Put them into APIs of their own, such as
`shop:read` and `shop:delete`. Then the server owner can allow each API by itself:

| Right | Allows |
|---|---|
| `plugins.call.shop:read` | The functions of `shop:read` |
| `plugins.call.shop` | Every function of the plugin `shop`, in all its APIs |

An API with the same name as your plugin (`shop`) has no right of its own: only the second one opens it.

Why does it matter? WebAssembly plugins run in a sandbox: they can do only what the server owner
allows. Your plugin has more power. An open function that gives money would hand that power to every
plugin in the sandbox. Native and Paper plugins have no sandbox, so nothing holds them back: also
check in a restricted function what you are asked to do.

## Call a function

```rust
use soulshale_plugin::calls::PluginApi;

static SHOP: PluginApi = PluginApi::new("shop", (1, 0));

let answer = SHOP.call(ctx, "price", data!({ "item": "diamond" }))?;
let price: Option<f64> = answer.get("price")?;
```

- Add the other plugin to `plugin.toml`: `depends = ["shop"]`, or `soft-depends = ["shop"]` when your
  plugin also works without it.
- `call` waits for the answer and may use the world you are in. `call_later` does not wait: the answer
  comes to a function of yours, exactly once, after 30 seconds at the latest.
- `SHOP.has("price")` says whether the function is there. After a reload of the other plugin the SDK
  finds the function again by itself.
- `calls::apis()` lists everything the plugins of the server offer. `PluginApi::named` takes a name
  from there; `PluginApi::new` takes one that is fixed in the code.

### When a call fails

| Error | Did the function run? | What to do |
|---|---|---|
| `Busy` | No | Use `call_later`, or try again in a later tick |
| `Denied` | No | The server owner has to allow it; the console names the command |
| `NotFound`, `Disabled` | No | The other plugin is not there |
| `Limit`, `InvalidArgument`, `WrongPhase` | No | Change your call |
| `Unclear` | **Maybe** | **Do not call again.** Ask the other plugin what happened |
| `Other` | Yes | The function answered an error; the text says why |

You can call others from `enable` on, but not in `load`.

### Calling back: `Busy`

`Busy` also comes when two plugins call each other in a circle: the first one is still in the middle
of its own work. **For WebAssembly plugins this is always so.** Such a plugin does one thing at a time
and cannot take a second call while it waits for the answer to its first. Nothing is broken, and
trying again in the same call does not help:

```mermaid
sequenceDiagram
    participant menu as my-menu (WebAssembly)
    participant shop
    menu->>shop: price
    shop->>menu: discount?
    menu-->>shop: Busy
    shop-->>menu: 12.5
```

There are two ways around it:

- **Send the data along.** `my-menu` puts the discount into its request, so the shop need not ask.
  This is the simplest and fastest way.
- **Ask with `call_later`.** The shop gets the discount after `my-menu` is done with its call.

### Threads of your own

On a thread of your own, use `call_later`, or `call_from_thread` when you want to wait for the answer.

**Does one of your handlers wait for that thread** (`join`, a channel)? Then use
`try_call_from_thread`. The server cannot see that your handler waits, and the function may need
exactly the plugin that is waiting. Both would wait forever, and the server hangs.
`try_call_from_thread` never waits for another plugin: it answers `Busy`, and the function did not run.

```mermaid
flowchart LR
    main["Main thread, in plugin A"] -- "waits for" --> thread["Thread of plugin A"]
    thread -- "calls" --> b["Plugin B"]
    b -- "calls" --> a["Plugin A: Busy"]
```

This also holds for the calls the function makes itself, and for events it publishes. If your function
waits for something else, such as the main thread, look at `call.must_not_wait()` first and return an
error when it is `true`. Paper plugins always call this way outside the main thread.

For everything else that asks another plugin, such as the economy or a permission, use `calls::no_wait`
(`soulshale.interop` 1.2). What runs in it answers `Busy` instead of waiting:

```rust
match calls::no_wait(|| Economy::withdraw(player, "", 5.0))? {
    Err(e) if e.code() == ErrorCode::Busy => { /* nothing was paid: try again in a later tick */ }
    paid => { /* the answer, as always */ }
}
```

Commands you run in it and handlers of the game's events (a block you break) still wait.

**Money and items must never arrive twice.** The server never repeats a call, and after `Unclear` you
must not repeat it either. Send a number of your own with each order (`"order": "my-menu-1734"`). The
other plugin remembers it and ignores a number it already knows. Then you can ask what became of an
order.

**An item in a request is a copy.** Take the item away on your side first, then send it.

## Functions for AI agents

A server owner may let an AI agent help on the server: "What does a diamond cost in the shop? Make it
cheaper." For this the owner installs a plugin that connects AI agents. It finds the functions of your
plugin by itself when you offer them in the way described here. The two plugins do not have to know
each other, and your plugin works the same when nobody reads its functions.

```mermaid
flowchart LR
    agent["AI agent"] --> reader["Plugin that connects AI agents"]
    reader -- "describe" --> shop["Your plugin: shop:tools"]
    reader -- "set_price: diamond, 10" --> shop
```

In Rust, `load.offer_tools()` does it all (Soulshale 0.1.0-beta.41 and newer, Rust SDK 2.2.0). It is the
same for native and WebAssembly plugins:

```rust
use soulshale_plugin::calls::tools::{Reply, Tool};
use soulshale_plugin::{data, prelude::*};

// In `load`:
let item = data!({ "type": "string", "description": "The item, for example minecraft:diamond." });
let price = data!({
    "type": "number", "minimum": 0, "maximum": 1_000_000,
    "description": "Coins for one piece, for example 12.5.",
});
load.offer_tools()
    .tool(
        Tool::read("get_price", "Tells what an item costs in the shop, in coins for one piece.")
            .input(data!({
                "type": "object",
                "properties": data!({ "item": item.clone() }),
                "required": data!(["item"]),
            })),
        |shop, _ctx, call| {
            let item: String = call.get("item")?;
            Ok(match shop.prices.get(&item) {
                Some(price) => Reply::done(data!({ "price": *price })),
                None => Reply::refused("not-found", format!("The shop does not sell {item}.")),
            })
        },
    )
    .tool(
        Tool::change("set_price", "Sets what an item costs. Answers the old and the new price.")
            .undo()
            .input(data!({
                "type": "object",
                "properties": data!({ "item": item, "price": price }),
                "required": data!(["item", "price"]),
            })),
        |shop, _ctx, call| {
            // Any plugin can call this, so check everything here, too.
            let (item, price): (String, f64) = (call.get("item")?, call.get("price")?);
            if !(0.0..=1_000_000.0).contains(&price) {
                return Ok(Reply::refused("limit", "The price must be from 0 to 1000000."));
            }
            let old = shop.prices.insert(item, price);
            Ok(Reply::done(data!({ "old": old, "new": price })))
        },
    )
    .register()?;
```

- `input` is a [JSON Schema](https://json-schema.org) of the request. `output` can describe the answer.
- **Open or restricted** follows from `Tool::read`, `Tool::change` or `Tool::danger`: you cannot get it
  wrong.
- **A mistake in a description** ends `load` with an error that names the tool, the field and the reason:
  `the tool "get_price", input.properties.item.type: there is no such type`.
- `.guide(..)` says how your tools work together.
- **A limit your tool does not keep to is refused** before your tool runs: [Limits](#limits).
- A WebAssembly plugin with a `permissions` list of its own must name `interop` in it.

A **Paper plugin** uses `offerTools()` of the
[library for Java plugins](https://github.com/hthoene/open-bukkit-layer/blob/main/docs/plugin-apis.md#functions-for-ai-agents)
(the one published with 0.1.0-beta.41 or newer). It does the same as the Rust SDK:

```java
// In onEnable. `item` is a Data with a type and a description, as in the Rust example:
PluginApis.of(this).offerTools()
        .tool(
                Tool.read("get_price", "Tells what an item costs in the shop, in coins for one piece.")
                        .input(new Data()
                                .with("type", "object")
                                .with("properties", new Data().with("item", item))
                                .with("required", List.of("item"))),
                call -> {
                    Double price = prices.get(call.request().text("item"));
                    return price != null
                            ? Reply.done(new Data().with("price", price))
                            : Reply.refused("not-found", "The shop does not sell this item.");
                })
        .register();
```

**In every other language,** and with an older SDK, you offer the same yourself:

1. Offer an API with the name `<your plugin id>:tools`, version `1.4`.
2. Its open function `describe` lists the other functions: the name, what it is for, and the fields of
   the request as a JSON Schema.
3. Each listed function is a function of the same API, with the same name.
4. A function refuses a call with a [limit](#limits) it does not keep to. Nothing does that for you here.

[The agreement](https://github.com/hthoene/SoulKit/blob/main/docs/tools.md#describe) shows an answer of
`describe`.

### Which class?

The class tells the owner how careful to be, and it decides whether the function is
[open or restricted](#open-or-restricted):

| `class` | In Rust and Java | Use it for | Offer it as |
|---|---|---|---|
| `read` | `Tool::read`, `Tool.read` | Changes nothing: ask for a price | Open. **Restricted** with `"private": true` (`.private()`) when not everybody may know the answer |
| `change` | `Tool::change`, `Tool.change` | Can be undone or does little harm: set a price | **Restricted** |
| `danger` | `Tool::danger`, `Tool.danger` | Destroys, stops or gives power: delete the shop | **Restricted** |

A function without a class counts as `danger`. A function that changes something and is open is left out.

### What to answer

| Answer | In Rust and Java | Means |
|---|---|---|
| Your fields | `Reply::done`, `Reply.done` | It is done |
| `{ "refused": "not-found", "text": "…" }` | `Reply::refused`, `Reply.refused` | No, and nothing has changed. The text tells the agent why |
| `{ "ask": "confirm", "text": "…" }` | `Reply::ask`, `Reply.ask` | Nothing has happened yet: a person has to agree first |
| `{ "order": "<id>" }` | `Reply::order`, `Reply.order` | It has begun and goes on. Only with `"long": true` |

- **Who asks:** each request has a field `_by` with the name of the agent (`agent`). Ignore it if you do
  not need it, except for [limits](#limits). Every plugin can write this field. Only `call.caller()` is certain.
  In Rust and Java: `call.agent()`.
- **Ask a person first,** for example before you delete something: answer `ask`. When the person agrees,
  the same request comes again with `confirmed: true` in `_by`. Rely on it only in a restricted function,
  and look at `call.caller()`. In Rust and Java
  `call.confirmed()` is `false` where nobody vouches for it.
- **Work that takes time:** set `"long": true`. Up to 30 seconds, answer with `open_later` or
  `restricted_later`. For longer work answer an `order` with an id of your own, and offer one more
  restricted function `order` that tells how far it is and can stop it. `describe` does not list it. In
  Rust: `.tool_later(..)` up to 30 seconds; else `Tool::gives_orders` and `.orders(..)`, which answers an
  `OrderState`.
- **A field that names a world** has `"format": "world"` and stands at the top of `input`. Then an agent can
  be kept to some worlds. The field may hold the name or the id of the world.
- **Text written by players,** such as chat, signs or names of homes: set `"foreign": true` (in Rust
  `.foreign()`) and put the text into fields of its own. The agent then takes it as data and not as an
  instruction.

### Limits

An agent may be allowed less than everything. Then the call says in `_by` what it is bound to:

| Limit | In Rust and Java | Your tool |
|---|---|---|
| `player` | `call.player()` | Does what this player could do themself and never more: their limits, their land, their rights. A right of an operator does not count |
| `area` | `call.area()` | Changes nothing outside of this box of blocks, and says so in the answer |
| `blocks` | `call.blocks()` | Changes no more blocks than this. It refuses, or stops there |

**Say which limits your tool keeps to,** and look at each of them in the tool:

```rust
use soulshale_plugin::calls::tools::{Bound, Tool};

let fill = Tool::change("fill", "Fills a box with one block.").heeds([Bound::Area, Bound::Blocks]);
```

In Java: `.heeds(Bound.AREA, Bound.BLOCKS)`. Without the SDK: `"heeds": ["area", "blocks"]` in `describe`.

- **In Rust and Java you cannot forget a limit.** A call with a limit your tool does not name, or with one of
  a later version, is answered with `{ "refused": "not-heeded" }`. Your tool does not run.
- **Limits of later versions** stand in `_by.bounds`, such as `"bounds": { "height": 5 }`. Without the SDK,
  refuse with `not-heeded` when a name in it is unknown to you, also in a function that only reads. Ignore
  every other field of `_by` you do not know: it is information.
- **`Tool::read` keeps to `area` and `blocks` by itself,** because it changes nothing.
- **A tool that changes no blocks,** such as `set_price`, can name `blocks`. It must not name `area` when its
  change counts outside of the area, too.
- **The world of an area** is its id, such as `minecraft:overworld`: `World::dimension()` in Rust,
  `world.getKey()` in Java. `Area::contains` checks a world and a block.
- **A tool that names `player` is restricted,** also when it only reads. No field of its request may be
  called `for`.
- **Orders:** say with `OrderState::blocks` how many blocks have changed. An order for a player stops when the
  player leaves.

### What the SDK leaves out

The agreement also knows `resources` (things to read by an address), `prompts` (ready-made tasks) and
`events`. No plugin has to offer them, and `offer_tools()` and `offerTools()` do not have them.

All fields, sizes and the rules for orders are in the full agreement:
[Functions for AI agents](https://github.com/hthoene/SoulKit/blob/main/docs/tools.md). How to choose good
functions: [Tools for AI agents](plugins-agents.md#tools-for-ai-agents).

## What a call costs

A call is cheap: one tick (50 ms) has room for thousands. These are microseconds (millionths of a
second) for one `call` with a small request, from asking to reading the answer:

| Caller | Native function | Paper function | WebAssembly function |
|---|---|---|---|
| **Native plugin** | 0.35 | 0.9 | 1.9 |
| **Paper plugin** | 0.7 | 1.2 | 2.2 |
| **WebAssembly plugin** | 1.1 | 1.5 | not measured |

- The function only sends the request back. What your function does comes on top.
- 1,000 bytes more in the request and the answer add 0.1 to 0.6 microseconds.
- `call_later` is not faster: its answer comes in a later task. Use it when you must not wait.
- A server whose plugins call no functions of each other pays nothing for this.

Measured on an AMD EPYC 9655P (3 cores for the server) with Java 25 and plugins that had been running
for a while. The native function was a C plugin; right after the start, Paper plugins are slower.

## Tell other plugins that something happened

```rust
// In the shop. The name begins with your plugin's id.
ctx.publish("shop:sold", data!({ "item": "diamond", "count": 3 }))?;

// In another plugin:
load.on_plugin_event("shop:sold", |me, _ctx, e| me.count(&e.get::<String>("item")?))?;
```

Only events that `shop` really published arrive. Your own call does not come back to you as an event:
its answer already says what happened. `publish` answers `true` when a plugin cancelled the event.

A plugin that finds others while the server runs, with `calls::apis()` or `event::PluginApiAdded`,
subscribes then, in any callback (SDK 2.2):

```rust
let heard = ctx.on_plugin_event::<Self, Serialized, _>("shop:sold", |me, _ctx, e| {
    me.count(&e.get::<String>("item")?)
})?;
// later:
heard.cancel()?;
```

- The types are the plugin's own; a plugin with `threading = "concurrent"` takes `Concurrent`.
- Every call adds a handler, so subscribe once per event. The handler hears the event again when the
  other plugin was turned off or reloaded in between.
- `cancel` ends it, also inside the handler. `set_armed(false)` does not: it only tells the other
  plugin that nobody listens, and what that plugin still publishes arrives.
- Dropping the `Subscription` ends nothing: the handler stays until your plugin is turned off or
  reloaded.
- It works the same in a WebAssembly plugin. With `threading = "per-owner"` the handler belongs to the
  instance that added it and hears nothing in the other worlds.
- The name is a whole one. There are no patterns such as `*:sold`.

Publish named fields, as `data!` does, if Java plugins should read your event easily. Plain text or bytes
(`ctx.publish_raw`) reach them only as raw bytes.

## What you can send

`data!` builds a request or an answer: `null`, `true` and `false`, whole numbers (64 bits), numbers
with a fraction, text, bytes, lists and named fields. A field inside a field needs its own `data!`.
A request and an answer hold at most 1 MiB each. Send names and UUIDs, never handles of worlds, items
or entities: they mean nothing in another plugin.

A field that is new in your answer breaks nobody: the others do not read it. A new field in a request
must be optional: `call.get::<Option<i64>>("count")?`.

<details><summary>The format, for plugins without an SDK</summary>

The bytes of a request, an answer and an event are [CBOR](https://www.rfc-editor.org/rfc/rfc8949):

- Allowed: `null`, `false`, `true`, integers from -2^63 to 2^63 - 1, floats, text, bytes, arrays and
  maps whose keys are text. A request or an answer without fields is an empty map.
- Numbers and lengths take the shortest form. Floats are written with 64 bits; readers also accept
  shorter ones. A reader that wants a float accepts an integer.
- Not allowed: tags, `undefined`, indefinite lengths, the same key twice, more than 32 levels.
- Map keys are written in the order of their UTF-8 bytes (`amount` before `to`). Readers accept every
  order.
- A UUID is text with hyphens.

C plugins use `soulshale.interop` of [`soulshale.h`](../crates/soulshale-abi/include/soulshale.h)
directly. Its rules are in [Providers and services](plugins-providers.md#functions-other-plugins-call).

</details>

## Examples

[`examples/shop-api`](../examples/shop-api) offers an open function, a restricted one and one that
answers later. [`examples/shop-client`](../examples/shop-client) calls all three and handles every
error. The [WASM plugin layer](https://github.com/hthoene/soulshale-wasm) has the same for Go, C#, Java
and C.

## For server owners

You only have to do something when a **WebAssembly** plugin wants to use a **restricted** function of
another plugin. Then the console says so, with the command that allows it:

```
/wasm grant my-menu plugins.call.shop
```

It means: `my-menu` may call the restricted functions of `shop`. When `shop` has divided its functions
into several APIs, the console names only the one that is needed, such as `plugins.call.shop:read`. It
works at once, and it stays after a restart. Ask yourself before you allow it:

- **Do you know why it needs this?** A shop menu that wants to use your shop makes sense. A plugin for
  colourful chat that wants to use your economy does not.
- **Do you trust it with that?** With the right for an economy plugin it can give and take money.

The right counts only for this one plugin (`shop`), not for others. `/wasm info my-menu` shows what a
plugin may do. To take a right back, see
[Permissions](https://github.com/hthoene/soulshale-wasm/blob/main/docs/wasm-plugins.md#permissions).

Open functions need no approval: their author decided that everyone may use them. Native and Paper
plugins need none either. They have no sandbox and can do everything anyway, so install only those you
trust.
