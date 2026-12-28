<p align="center">
  <img src="docs/assets/logo.svg" width="112" alt="Soulshale logo">
</p>

<h1 align="center">Soulshale</h1>

<p align="center">
  <b>Plays like Vanilla. Written in Rust.</b><br>
  A Minecraft server that aims to play exactly like Vanilla, with a stable, clean core.
</p>

<p align="center">
  <a href="https://github.com/hthoene/soulshale/actions/workflows/ci.yml?query=branch%3Adev"><img src="https://img.shields.io/github/actions/workflow/status/hthoene/soulshale/ci.yml?branch=dev&label=CI&logo=github" alt="CI status on dev"></a>
  <a href="https://github.com/hthoene/soulshale/releases"><img src="https://img.shields.io/github/v/release/hthoene/soulshale?include_prereleases&sort=semver&label=release" alt="Latest release"></a>
  <a href="https://hub.docker.com/r/thoenehannes/soulshale"><img src="https://img.shields.io/docker/v/thoenehannes/soulshale/beta?label=docker&logo=docker&logoColor=white" alt="Docker image"></a>
  <img src="https://img.shields.io/badge/Minecraft-26.4.1-62b47a" alt="Minecraft 26.4.1">
  <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fhthoene%2Fsoulshale%2Fdev%2FCargo.toml&query=%24.workspace.package%5B%22rust-version%22%5D&label=rust&logo=rust&color=dea584" alt="Rust version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/hthoene/soulshale?color=blue" alt="License: Apache 2.0"></a>
  <a href="https://github.com/hthoene/soulshale/stargazers"><img src="https://img.shields.io/github/stars/hthoene/soulshale?style=flat&logo=github" alt="GitHub stars"></a>
</p>

<p align="center">
  <a href="https://soulshale.org"><img src="https://img.shields.io/badge/website-soulshale.org-e2ac3f" alt="Website"></a>
  <a href="https://docs.soulshale.org"><img src="https://img.shields.io/badge/docs-docs.soulshale.org-e2ac3f" alt="Documentation"></a>
  <a href="https://discord.soulshale.org"><img src="https://img.shields.io/badge/Discord-join-5865f2?logo=discord&logoColor=white" alt="Discord"></a>
</p>

<p align="center">
  <a href="#what-soulshale-is">What it is</a> ·
  <a href="#join-a-server">Join a server</a> ·
  <a href="#run-a-server">Run a server</a> ·
  <a href="#plugins">Plugins</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="https://soulshale.org/downloads">Downloads</a>
</p>

> **Beta.** Soulshale `0.1.0-beta.41` is a beta. Back up your worlds and report problems in the
> [issues](https://github.com/hthoene/soulshale/issues) or on [Discord](https://discord.soulshale.org).

> **Built with AI.** Soulshale is developed with AI. How we use it and how we keep the quality up:
> [Transparency regarding the use of AI](https://docs.soulshale.org/use-of-ai).

## What Soulshale is

Soulshale is a Minecraft server that aims to play exactly like Vanilla. We care more about a stable,
clean core than about a long list of features. Everything extra belongs in plugins.

It is a server for Minecraft: Java Edition, written from scratch in Rust, and it is in beta.

### 1. Aims to play exactly like Vanilla

World generation, mobs, redstone, commands and survival follow Minecraft 26.4.1. Tests run the same
scenes on the original server and on Soulshale and compare every step of the game. Some differences
remain, and the ones we know are listed area by area.
The `vanilla` profile stays closest to Vanilla. New servers start with `balanced`, which is faster and
changes things players hardly notice.

→ [Known differences](https://docs.soulshale.org/vanilla-parity/parity-status) ·
[Profiles](https://docs.soulshale.org/configuration/profiles)

### 2. A stable, clean core

- **Compared every night.** New random test scenes run on Vanilla and on Soulshale
  [every night](.github/workflows/nightly.yml). A difference makes the run fail, until it is fixed
  or listed.
- **Fixes are always welcome, features are discussed first.** A bug fix can be sent directly. A new
  feature needs [agreement](CONTRIBUTING.md#choose-your-way) before anyone builds it.
- **Extras are plugins.** [Voice chat](docs/voice.md), [server numbers in the tab list](docs/tablist.md)
  and [chunk trimming](docs/worlds.md#trimming-barely-visited-chunks) are plugins of their own. The
  server does not load them unless you install them.
- **Built plugins keep running.** The interface for native and WebAssembly plugins only grows.
  Within version 1, nothing is removed or changes its meaning:
  [API versions](docs/plugins.md#api-versions).
- **The design is written down.** The [architecture guide](docs/architecture/README.md) says what each
  part does and which part owns which data.

### 3. Fast, also with many players

Soulshale uses all CPU cores. With 500 players in one place, 95 of 100 steps of the game take less than
25.6 ms; above 50 ms the game slows down. It makes 528 new chunks per second, Vanilla 91.9 and Paper 117,
all on the same computer with 4 cores.

→ [Hardware, dates and versions](#benchmarks)

### 4. Light on memory, quick to start

An empty server needs 61 MiB of memory, measured without Java plugins. From the start until the first
player is in a new world it takes 1.0 second. When nobody is online, the server gives back memory it does
not need.

→ [Benchmarks](#benchmarks) · [Memory and startup](https://docs.soulshale.org/how-soulshale-works/memory-and-startup)

### 5. Native, WebAssembly and Java plugins

Native plugins are the fastest kind. WebAssembly plugins run in a sandbox, and one file works on every
system. Java plugins made for Bukkit, Spigot or Paper run too, in beta: not every plugin works yet, and
they need Java, which takes more memory (about 170 MiB more on an empty server,
[measured on 12 Dec 2026](https://openbukkit.org/run-paper-plugins#cost)). The server sets up Java by itself.

→ [Plugins](#plugins)

### 6. Players from 1.20 on, and Bedrock

Java players can join with 1.20 to 26.4.1. The game itself stays 26.4.1. Bedrock
players can join if you turn it on. It is off by default, and so far it is tested mostly with a test client
and only a little with real Bedrock apps.

→ [Bedrock players](https://docs.soulshale.org/guides/bedrock-players) ·
[Versions that can join](https://docs.soulshale.org/getting-started/requirements)

### Not there yet

Soulshale does not run Forge or Fabric mods on the server. It is a beta, so expect bugs and keep backups.

## Why I'm building this

My goal with Soulshale has been, from the very beginning of development, to create a clean, high-performance, and customizable structure that can be easily expanded upon with AI models. I don’t want the project to end up as AI slop, which is why I place a great deal of importance on its architecture. I want to keep Soulshale up to date, fix bugs, and maintain a strong foundation. Major changes can be made easily in plugins or forks—the code is built for that.

— Hannes (Translated with DeepL)

## Join a server

Want to look first? Join our test server with Minecraft: Java Edition 26.4.1, or any version from 1.20:

```
soulshale.org
```

It runs the newest development build. The world is new every Monday, and sessions are recorded.

## Run a server

1. Get the file for your system from **[soulshale.org/downloads](https://soulshale.org/downloads)**.
2. Put it into a folder of its own. If it is an archive, unpack it there.
3. Start `soulshale` and accept the [Minecraft EULA](https://aka.ms/MinecraftEULA).

You do not need Java. The server is ready when the console says `Done (…)! For help, type "help"`.
Then join `localhost` with Minecraft: Java Edition 26.4.1.

The guide [Run your first server](https://docs.soulshale.org/guides/quick-start) shows every step.

### Other ways to run it

| You have | Use this |
|---|---|
| Docker | The command below, or the [Docker guide](https://docs.soulshale.org/guides/quick-start-docker) |
| Linux or a 64-bit Raspberry Pi | The install script below: Soulshale runs as a service and starts with the system |
| A host that only starts a jar | The [server jar](docs/server-jar.md) |
| Pterodactyl or Pelican | The [panel guide](https://docs.soulshale.org/guides/pterodactyl-pelican) |
| No computer for it | [megapanel.cloud](https://megapanel.cloud) offers free Soulshale servers for testing. Someone else runs this service, not us |

**Docker.** `SOULSHALE_EULA=true` accepts the Minecraft EULA. Your world is kept in the volume `soulshale-data`.

```sh
docker run -d --name soulshale -p 25565:25565 -v soulshale-data:/data -e SOULSHALE_EULA=true --stop-timeout 60 thoenehannes/soulshale
```

**Linux with systemd.** The [script](scripts/install.sh) installs the newest release into
`/opt/soulshale`. Run it again to update.

```sh
curl -fsSL https://raw.githubusercontent.com/hthoene/soulshale/main/scripts/install.sh | sudo sh
```

**Test the newest work.** The [Soulshale Builder](https://github.com/hthoene/soulshale-builder), a
small window app, builds any branch or commit. Ready-made
[dev builds](https://soulshale.org/dev-builds) appear twice a day. Both are unstable and only for testing.

## Bring your world

Worlds last saved by Minecraft 1.12 or later work. Back them up first. See [Worlds](docs/worlds.md).
From a Paper or Spigot server, the first start takes over settings, worlds and plugins:
[Moving from Paper or Spigot](docs/migration.md).

## Plugins

Put the file into its folder and restart the server. The server sets up what WebAssembly and Java
plugins need by itself.

| Plugin | Folder | Good to know |
|---|---|---|
| Native, `.soul` | `plugins/` | Written in Rust or C. The fastest kind. |
| WebAssembly (WASM), `.wasm` | `plugins/wasm/` | Written in Rust, C, Go, C# or Java. Each one runs in its own sandbox, in the [WASM layer](https://github.com/hthoene/soulshale-wasm). |
| Java plugins, `.jar` (beta) | `plugins/` | Bukkit plugins, through the [Open Bukkit Layer](https://github.com/hthoene/open-bukkit-layer). Not every plugin works yet. |

`/plugins` lists what is running.

- **Find plugins:** [soulshale.org/plugins](https://soulshale.org/plugins)
- **Write one:** [Your first plugin](docs/plugins.md#a-first-plugin)
- **Write one with an AI agent:** [Building plugins with an AI agent](docs/plugins-agents.md)
- **Publish one:** add the topic `soulshale-plugin` to its public GitHub repository. After a review it
  appears in the list. See [Publishing your plugin](docs/plugins.md#publishing-your-plugin).

## Benchmarks

| | Soulshale | Vanilla | Paper |
|---|---:|---:|---:|
| Memory of an empty server | **61 MiB** | 1,009 MiB | 1,328 MiB |
| From start until the first player is in a new world | **1.0 s** | 17.5 s | 22.6 s |
| New chunks per second | **528** | 91.9 | 117 |
| 500 players in one place | **all in**, 95 of 100 steps under 25.6 ms | crashed at 151 players | 161 players got in |

<sub>AMD Ryzen 5 5560U, 4 cores, 8 GiB. Memory and chunks: 18 Dec 2026, development build after beta.34.
Start: 22 Dec 2026, beta.36. Vanilla 26.4.1, Paper 26.4.1 build 73 (alpha).
Players: bots, 12 Dec 2026, development build after beta.29, Vanilla 26.4, Paper 26.4 build 64 (alpha).</sub>

Newer numbers, and how we measure: [soulshale.org/benchmarks](https://soulshale.org/benchmarks).

### Even on a Raspberry Pi Zero 2 W

[![Video: Soulshale on a Raspberry Pi Zero 2 W](https://img.youtube.com/vi/9KON9IM9CcQ/maxresdefault.jpg)](https://youtu.be/9KON9IM9CcQ)

Friends played on this small computer over the internet. It has four 1 GHz cores and 512 MB of memory.
One step of the game took 8 to 11 ms, and 50 ms is the limit.

<sub>5 Dec 2026, beta.13 on 3 of the 4 cores.</sub>

## Help

- [Documentation](https://docs.soulshale.org): installation, settings, commands and plugins
- [Discord](https://discord.soulshale.org): questions and news
- [Report a problem](https://github.com/hthoene/soulshale/issues/new/choose)
- [Technical reference](docs/README.md): the pages that are kept with the code

## Contributing

Bug fixes are always welcome. For features and other changes, open an issue first, so that we can
agree on them. Base pull requests on `dev`. [CONTRIBUTING.md](CONTRIBUTING.md) explains how, and the
[architecture guide](docs/architecture/README.md) explains the code.

Please report security problems privately: [SECURITY.md](SECURITY.md).

## A server in your browser

[play.soulshale.org](https://play.soulshale.org) runs a Soulshale server in a browser tab, to try it without
installing anything. It needs a desktop computer and has no plugins.

## Star History

<a href="https://www.star-history.com/?repos=hthoene%2Fsoulshale&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=hthoene/soulshale&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=hthoene/soulshale&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=hthoene/soulshale&type=date&legend=top-left" width="520" />
 </picture>
</a>

## License

Licensed under the [Apache License, Version 2.0](LICENSE); see
[NOTICE](NOTICE).

Soulshale is not an official Minecraft product and is not approved by or associated with Mojang
or Microsoft. It contains no Minecraft code or assets.
