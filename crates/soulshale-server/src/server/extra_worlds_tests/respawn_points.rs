//! `PLAYER_SPAWN_CHANGE` of `/spawnpoint` and of a respawn without the bed: plugins hear why the
//! point changes, and refuse or move it.

use super::respawn::{UUID as DIES, die, install};
use super::travel::on;
use super::*;
use soulshale_abi::players::RespawnPoint;
use soulshale_base::BlockPos;
use soulshale_data::names::dimension::{OVERWORLD, THE_NETHER};
use soulshale_game::survival::RespawnConfig;
use soulshale_plugin_host::GlobalWorlds;
use soulshale_plugin_host::api::{PlayersRead, PlayersWrite, World};
use soulshale_protocol::Inbound;
use soulshale_protocol::packets::play::serverbound::SetCarriedItem;
use soulshale_protocol::sets::ServerboundPlay;

const UUID: u128 = 0x2533;

/// What a call answered: on refusal its code and whether a plugin refused it.
type Answer = Result<(), (i32, bool)>;

/// Notes every change in `asked.txt` and answers with `to.txt`: cancelled, forced, world index,
/// generation, x, y, z (no file keeps it). With `again.txt` it sets another point from the event.
/// When the player selects a hotbar slot, `held.txt` gets its point; slot 1 then sets one, slot 2
/// clears it.
const PLUGIN: &str = r#"
#include <stdio.h>
#include <string.h>
#include "soulshale.h"

static SoulStr str(const char *s) {
    SoulStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static const SoulPlayers *players;

static SoulStatus on_change(void *user, SoulContext *ctx, SoulEventHeader *header) {
    SoulPlayerBlockEvent *e = (SoulPlayerBlockEvent *)header;
    FILE *asked = fopen(FOLDER "/asked.txt", "a");
    fprintf(asked, "%u %u%u %u:%d,%d,%d %u:%g,%g,%g %g %g%s\n", e->spawn_cause, e->spawn_forced,
        e->spawn_notify, e->world.index, e->pos.x, e->pos.y, e->pos.z, e->spawn.world.index,
        e->spawn.pos.x, e->spawn.pos.y, e->spawn.pos.z, e->spawn.yaw, e->spawn.pitch,
        e->spawn_cleared ? " cleared" : "");
    fclose(asked);
    FILE *to = fopen(FOLDER "/to.txt", "r");
    if (to != NULL) {
        if (fscanf(to, "%u %u %u %u %lf %lf %lf", &header->cancelled, &e->spawn_forced,
                &e->spawn.world.index, &e->spawn.world.generation, &e->spawn.pos.x,
                &e->spawn.pos.y, &e->spawn.pos.z) != 7) {
            return SOUL_STATUS_INVALID_ARGUMENT;
        }
        fclose(to);
        e->spawn_cleared = 0;
    }
    if (remove(FOLDER "/again.txt") == 0) {
        char world[] = "minecraft:overworld";
        SoulRespawnPoint point = { sizeof(point), str(world), { 7, 71, 7 }, 30, 20, 1 };
        SoulStatus queued = players->set_respawn_point(ctx, e->player, &point);
        memset(world, 'x', sizeof(world) - 1);
        return queued;
    }
    return SOUL_STATUS_OK;
}

static void note(void *held, const SoulRespawnPoint *at) {
    fprintf(held, "%.*s %d,%d,%d %g %g %u", (int)at->dimension.len, (const char *)at->dimension.ptr,
        at->pos.x, at->pos.y, at->pos.z, at->yaw, at->pitch, at->forced);
}

static SoulStatus on_held(void *user, SoulContext *ctx, SoulEventHeader *header) {
    SoulItemHeldEvent *e = (SoulItemHeldEvent *)header;
    FILE *held = fopen(FOLDER "/held.txt", "a");
    SoulListSink_RespawnPoint sink = { sizeof(sink), held, note };
    fprintf(held, "slot %u: ", e->slot);
    SoulStatus read = players->respawn_point(ctx, e->player, &sink);
    SoulRespawnPoint point = { sizeof(point), str("minecraft:the_nether"), { 9, 72, 9 }, 30, 20, 1 };
    SoulStatus written = e->slot == 1 ? players->set_respawn_point(ctx, e->player, &point)
                                      : players->clear_respawn_point(ctx, e->player);
    fprintf(held, " (%d %d)\n", read, written);
    fclose(held);
    return SOUL_STATUS_OK;
}

static SoulStatus load(const SoulHostRoot *host, SoulPluginId plugin) {
    uint16_t minor = 0;
    const SoulEvents *events =
        host->interface(plugin, str(SOUL_EVENTS_NAME), SOUL_EVENTS_MAJOR, SOUL_EVENTS_MINOR, &minor);
    players = host->interface(plugin, str(SOUL_PLAYERS_NAME), SOUL_PLAYERS_MAJOR,
        SOUL_PLAYERS_MINOR, &minor);
    if (events == NULL || players == NULL) {
        return SOUL_STATUS_UNSUPPORTED;
    }
    SoulSubscribeSpec spec = {
        sizeof(SoulSubscribeSpec), SOUL_EVENT_PLAYER_SPAWN_CHANGE, 0, 0, on_change, NULL, NULL,
    };
    uint64_t handler = 0;
    SoulStatus subscribed = events->subscribe(plugin, &spec, &handler);
    if (subscribed != SOUL_STATUS_OK) {
        return subscribed;
    }
    spec.kind = SOUL_EVENT_PLAYER_ITEM_HELD;
    spec.run = on_held;
    return events->subscribe(plugin, &spec, &handler);
}

static SoulStatus lifecycle(SoulContext *ctx) {
    return SOUL_STATUS_OK;
}

const SoulPluginInfo *soulshale_plugin_abi(void) {
    static SoulPluginInfo info;
    info.size = sizeof(SoulPluginInfo);
    info.abi_major = 1;
    info.panic_strategy = SOUL_PANIC_STRATEGY_UNWIND;
    info.sdk_version = str("c");
    info.target = str(SOUL_TARGET);
    info.load = load;
    info.enable = lifecycle;
    info.disable = lifecycle;
    return &info;
}
"#;

#[test]
fn a_plugin_refuses_or_moves_the_point_of_the_spawnpoint_command() {
    ask("spawnpoint", "");
    ask(
        "spawnpoint-parallel",
        "[performance.tick]\nparallel-dimensions = true\n",
    );
}

fn ask(name: &str, toml: &str) {
    let dir = new_dir(name);
    if !install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, toml);
    let _inbound = server.join_unread("Pointed", UUID, None, 2);
    let deadline = Instant::now() + WAIT;
    while !on(&mut server, WorldId(0), |w| w.holds_player(UUID)) && Instant::now() < deadline {
        server.step_once();
    }
    let nether = handle(&server.services(), WorldId(1));
    let mut run = |command: &str, answer: Option<String>| {
        let (asked, to) = (dir.join("asked.txt"), dir.join("to.txt"));
        let _ = (fs::remove_file(&asked), fs::remove_file(&to));
        if let Some(answer) = answer {
            fs::write(&to, answer).unwrap();
        }
        server.run_console_command(command);
        server.step_once();
        server.step_once();
        let point = on(&mut server, WorldId(0), |w| {
            let entities = w.entities();
            let id = entities.player_by_uuid(UUID).unwrap();
            entities.player(id).unwrap().survival.respawn.clone()
        });
        (point, fs::read_to_string(asked).unwrap())
    };
    let point = |dimension: &str, pos: [i32; 3], [yaw, pitch]: [f32; 2], forced| {
        Some(RespawnConfig {
            dimension: dimension.to_owned(),
            pos: BlockPos::new(pos[0], pos[1], pos[2]),
            yaw,
            pitch,
            forced,
        })
    };
    let first = point(OVERWORLD, [1, 100, -2], [45.0, 10.0], true);
    assert_eq!(
        run("spawnpoint Pointed 1 100 -2 45 10", None),
        (
            first.clone(),
            "3 10 0:1,100,-2 0:1,100,-2 45 10\n".to_owned()
        )
    );
    let to = |cancelled: u32, generation: u32| {
        let index = nether.index;
        Some(format!("{cancelled} 0 {index} {generation} -8.5 70 8.5"))
    };
    let (kept, _) = run("spawnpoint Pointed 5 100 5", to(1, nether.generation));
    assert_eq!(kept, first, "cancelled");
    let (moved, _) = run("spawnpoint Pointed 5 100 5", to(0, nether.generation));
    assert_eq!(moved, point(THE_NETHER, [-9, 70, 8], [0.0, 0.0], false));
    // A world that is gone is ignored; the command's world is the point's, not the player's.
    assert_eq!(
        run(
            "execute in minecraft:the_nether run spawnpoint Pointed 5 100 5",
            to(0, nether.generation + 7)
        ),
        (
            point(THE_NETHER, [5, 100, 5], [0.0, 0.0], false),
            "3 10 1:5,100,5 1:5,100,5 0 0\n".to_owned()
        )
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The bed of the point is gone at the respawn: the point is cleared, which a plugin hears of and
/// refuses, or it sets another one.
#[test]
fn a_plugin_keeps_or_moves_the_point_whose_bed_is_gone() {
    let dir = new_dir("spawnpoint-gone");
    if !install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, "");
    let _inbound = server.join_unread("Pointed", DIES, None, 2);
    server.step_until_held(WorldId(0), DIES);
    let generation = handle(&server.services(), WorldId(0)).generation;
    let point = |x: i32, forced: bool| RespawnConfig {
        dimension: OVERWORLD.to_owned(),
        pos: BlockPos::new(x, 100, -2),
        yaw: 45.0,
        pitch: 10.0,
        forced,
    };
    let mut respawn = |answer: Option<(u32, i32)>| {
        let to = dir.join("to.txt");
        let _ = fs::remove_file(&to);
        if let Some((cancelled, x)) = answer {
            fs::write(&to, format!("{cancelled} 1 0 {generation} {x} 100 -2")).unwrap();
        }
        let survival = |server: &mut Server, set: Option<RespawnConfig>| {
            on(server, WorldId(0), |w| {
                let entities = w.entities_mut();
                let id = entities.player_by_uuid(DIES).unwrap();
                let point = &mut entities.player_mut(id).unwrap().survival.respawn;
                if set.is_some() {
                    *point = set;
                }
                point.clone()
            })
        };
        survival(&mut server, Some(point(1, false)));
        let (_, _, asked) = die(&mut server, &dir, WorldId(0));
        assert_eq!(asked, "4 00 0:1,100,-2 0:1,100,-2 45 10 cleared\n");
        survival(&mut server, None)
    };
    assert_eq!(respawn(None), None);
    assert_eq!(respawn(Some((1, 7))), Some(point(1, false)), "cancelled");
    assert_eq!(respawn(Some((0, 7))), Some(point(7, true)), "moved");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// What `f` answers in the overworld, the player's point afterwards and what the plugin was asked.
fn call(
    server: &mut Server,
    dir: &Path,
    f: &mut dyn FnMut(&mut dyn World) -> Answer,
) -> (Answer, Option<RespawnConfig>, String) {
    let asked = dir.join("asked.txt");
    let _ = fs::remove_file(&asked);
    let mut done = None;
    let mut point = None;
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.with_world(0, &mut |w| {
        done = Some(f(w));
        let read = PlayersRead::respawn_point(w, Uuid::from_u128(UUID), &mut |at| {
            let dimension = soulshale_plugin_bridge::field_str(at, at.dimension).unwrap();
            point = Some(RespawnConfig {
                dimension: dimension.to_owned(),
                pos: BlockPos::new(at.pos.x, at.pos.y, at.pos.z),
                yaw: at.yaw,
                pitch: at.pitch,
                forced: at.forced != 0,
            });
        });
        read.unwrap();
        status::OK
    });
    let asked = fs::read_to_string(&asked).unwrap_or_default();
    (done.unwrap(), point, asked)
}

fn at(dimension: &'static str, x: i32, yaw: f32) -> RespawnPoint {
    RespawnPoint {
        size: soulshale_abi::size_of::<RespawnPoint>(),
        dimension: Str::new(dimension),
        pos: soulshale_abi::BlockPos { x, y: 70, z: -2 },
        yaw,
        pitch: 95.0,
        forced: 1,
    }
}

fn set(point: RespawnPoint) -> impl FnMut(&mut dyn World) -> Answer {
    move |w| {
        PlayersWrite::set_respawn_point(w, Uuid::from_u128(UUID), &point)
            .map_err(|e| (e.code, e.is_cancelled()))
    }
}

fn clear(w: &mut dyn World) -> Answer {
    PlayersWrite::clear_respawn_point(w, Uuid::from_u128(UUID))
        .map_err(|e| (e.code, e.is_cancelled()))
}

/// `respawn_point`, `set_respawn_point` and `clear_respawn_point`: the plugins are asked as for the
/// command, and no chunk is loaded.
#[test]
fn a_plugin_reads_sets_and_clears_a_respawn_point() {
    let dir = new_dir("spawnpoint-calls");
    if !install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, "");
    let _inbound = server.join_unread("Pointed", UUID, None, 2);
    server.step_until_held(WorldId(0), UUID);
    let nether = handle(&server.services(), WorldId(1)).generation;
    let to = dir.join("to.txt");
    let mut call = |f: &mut dyn FnMut(&mut dyn World) -> Answer| call(&mut server, &dir, f);
    assert_eq!(call(&mut clear), (Ok(()), None, String::new()));

    let nether_point = |pos: [i32; 3], yaw, forced| RespawnConfig {
        dimension: THE_NETHER.to_owned(),
        pos: BlockPos::new(pos[0], pos[1], pos[2]),
        yaw,
        pitch: 90.0,
        forced,
    };
    let far = Some(nether_point([4000, 70, -2], -170.0, true));
    let told = "0 10 1:4000,70,-2 1:4000,70,-2 -170 90";
    assert_eq!(
        call(&mut set(at(THE_NETHER, 4000, 190.0))),
        (Ok(()), far.clone(), format!("{told}\n"))
    );
    for (wrong, code) in [
        (at("minecraft:nowhere", 0, 0.0), status::NOT_FOUND),
        (at(OVERWORLD, 30_000_000, 0.0), status::INVALID_ARGUMENT),
        (at(OVERWORLD, 0, f32::NAN), status::INVALID_ARGUMENT),
    ] {
        let refused = (Err((code, false)), far.clone(), String::new());
        assert_eq!(call(&mut set(wrong)), refused);
    }

    // A plugin refuses it, and the clearing.
    fs::write(&to, format!("1 0 1 {nether} 0 0 0")).unwrap();
    let (done, kept, _) = call(&mut set(at(OVERWORLD, 5, 0.0)));
    assert_eq!(
        (done, kept),
        (Err((status::INVALID_ARGUMENT, true)), far.clone())
    );
    let (done, kept, asked) = call(&mut clear);
    assert_eq!((done, kept), (Err((status::INVALID_ARGUMENT, true)), far));
    assert_eq!(asked, format!("{told} cleared\n"));
    // It moves the point.
    fs::write(&to, format!("0 0 1 {nether} -8.5 70 8.5")).unwrap();
    let (done, moved, _) = call(&mut set(at(OVERWORLD, 5, 0.0)));
    let expected = nether_point([-9, 70, 8], 0.0, false);
    assert_eq!((done, moved), (Ok(()), Some(expected)));
    fs::remove_file(&to).unwrap();

    let (done, gone, asked) = call(&mut clear);
    assert_eq!((done, gone), (Ok(()), None));
    assert!(asked.ends_with(" cleared\n"), "{asked}");
    let loaded = on(&mut server, WorldId(1), |w| {
        w.level().loaded_block(BlockPos::new(4000, 70, -2))
    });
    assert_eq!(loaded, None, "no chunk was loaded");

    // From inside the event the call waits for the world, with its own copy of the record.
    fs::write(dir.join("again.txt"), "").unwrap();
    let _ = fs::remove_file(dir.join("asked.txt"));
    server.run_console_command("spawnpoint Pointed 1 100 -2 45 10");
    server.step_once();
    server.step_once();
    let last = on(&mut server, WorldId(0), |w| {
        let entities = w.entities();
        let id = entities.player_by_uuid(UUID).unwrap();
        entities.player(id).unwrap().survival.respawn.clone()
    });
    let expected = RespawnConfig {
        dimension: OVERWORLD.to_owned(),
        pos: BlockPos::new(7, 71, 7),
        yaw: 30.0,
        pitch: 20.0,
        forced: true,
    };
    assert_eq!(last, Some(expected));
    assert_eq!(
        fs::read_to_string(dir.join("asked.txt")).unwrap(),
        "3 10 0:1,100,-2 0:1,100,-2 45 10\n0 10 0:7,71,7 0:7,71,7 30 20\n"
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The world of the point is unloaded: the point is still read and cleared, and a plugin can keep
/// it, but nothing sets one there.
#[test]
fn a_point_in_an_unloaded_world_is_read_and_cleared() {
    const GONE: &str = "minecraft:gone";
    let dir = new_dir("spawnpoint-unloaded");
    if !install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, "");
    let _inbound = server.join_unread("Pointed", UUID, None, 2);
    server.step_until_held(WorldId(0), UUID);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let index = worlds
        .open_world(&super::unload_writes::creator("Gone"), true)
        .unwrap();
    drop(worlds);
    let point = Some(RespawnConfig {
        dimension: GONE.to_owned(),
        pos: BlockPos::new(3, 70, -2),
        yaw: 15.0,
        pitch: 90.0,
        forced: true,
    });
    let asked = format!("0 10 {index}:3,70,-2 {index}:3,70,-2 15 90\n");
    let done = call(&mut server, &dir, &mut set(at(GONE, 3, 15.0)));
    assert_eq!(done, (Ok(()), point.clone(), asked));
    let id = WorldId(u16::try_from(index).unwrap());
    server.unload_later(id, false);
    server.step_until_unloaded(id);

    let done = call(&mut server, &dir, &mut |_| Ok(()));
    assert_eq!(done, (Ok(()), point.clone(), String::new()), "read");
    let done = call(&mut server, &dir, &mut set(at(GONE, 4, 0.0)));
    let refused = Err((status::NOT_FOUND, false));
    assert_eq!(done, (refused, point.clone(), String::new()), "set");
    // The event has no index for that world and names the player's.
    let asked = "0 10 0:3,70,-2 0:3,70,-2 15 90 cleared\n".to_owned();
    fs::write(dir.join("to.txt"), "1 0 0 0 0 0 0").unwrap();
    let done = call(&mut server, &dir, &mut clear);
    let refused = Err((status::INVALID_ARGUMENT, true));
    assert_eq!(done, (refused, point, asked.clone()), "a plugin keeps it");
    fs::remove_file(dir.join("to.txt")).unwrap();
    let done = call(&mut server, &dir, &mut clear);
    assert_eq!(done, (Ok(()), None, asked), "cleared");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// While the player's own packet is handled its data is out of the world: the calls read the point
/// it has, and set and clear it afterwards.
#[test]
fn a_point_is_read_set_and_cleared_while_the_players_packet_is_handled() {
    for (name, toml) in [
        ("spawnpoint-packet", ""),
        (
            "spawnpoint-packet-parallel",
            "[performance.tick]\nparallel-dimensions = true\n",
        ),
    ] {
        let dir = new_dir(name);
        if !install(&dir, PLUGIN) {
            return;
        }
        let mut server = start_in(&dir, toml);
        let inbound = server.join_unread("Pointed", UUID, None, 2);
        let deadline = Instant::now() + WAIT;
        while !on(&mut server, WorldId(0), |w| w.holds_player(UUID)) && Instant::now() < deadline {
            server.step_once();
        }
        let mut select = |slot: i16| {
            let packet = ServerboundPlay::SetCarriedItem(SetCarriedItem { slot });
            assert!(inbound.try_send(Inbound { seq: 0, packet }));
            server.step_once();
            server.step_once();
            let (_, point, _) = call(&mut server, &dir, &mut |_| Ok(()));
            let held = dir.join("held.txt");
            let noted = fs::read_to_string(&held).unwrap_or_default();
            let _ = fs::remove_file(held);
            (point, noted)
        };
        let point = RespawnConfig {
            dimension: THE_NETHER.to_owned(),
            pos: BlockPos::new(9, 72, 9),
            yaw: 30.0,
            pitch: 20.0,
            forced: true,
        };
        let first = (Some(point), "slot 1:  (0 0)\n".to_owned());
        assert_eq!(select(1), first, "{name}");
        let noted = format!("slot 2: {THE_NETHER} 9,72,9 30 20 1 (0 0)\n");
        assert_eq!(select(2), (None, noted), "{name}");
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
