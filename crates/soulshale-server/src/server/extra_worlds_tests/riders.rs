//! `PLAYERS_CARRIED` and `VEHICLE_STEER` as a native plugin gets them.

use super::travel::on;
use super::*;

const RIDER: u128 = 0xb02;
const CART: &str = "minecraft:minecart";
const BOAT: &str = "minecraft:oak_boat";

/// Notes who moved and who was carried, and each step of a steered vehicle, with the seat after getting on; it refuses steps to X above 6, and
/// for one to X below 3 it takes the rider off and puts the vehicle to X 9.5.
const PLUGIN: &str = r#"
#include <stdio.h>
#include <string.h>
#include "soulshale.h"

static const SoulEntities *entities;

static SoulStr str(const char *s) {
    SoulStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static int nil(SoulUuid id) {
    SoulUuid none;
    memset(&none, 0, sizeof none);
    return memcmp(&id, &none, sizeof id) == 0;
}

static SoulStatus on_event(void *user, SoulContext *ctx, SoulEventHeader *header) {
    FILE *seen = fopen(FOLDER "/seen.txt", "a");
    if (header->kind == SOUL_EVENT_VEHICLE_STEER) {
        SoulVehicleSteerEvent *e = (SoulVehicleSteerEvent *)header;
        static int32_t teleport;
        fprintf(seen, "steer %.2f %.2f %u%s", e->from.pos.x, e->to.pos.x, e->flags,
            nil(e->player) || nil(e->vehicle) ? " nobody" : "");
        if (e->teleport != teleport) {
            fprintf(seen, " from %.0f %.0f", e->placed.pos.x, e->placed.yaw);
        }
        fprintf(seen, "\n");
        teleport = e->teleport;
        if (e->to.pos.x > 6.0) {
            header->cancelled = 1;
        }
        if (e->to.pos.x < 3.0) {
            SoulLocation away = e->to;
            away.pos.x = 9.5;
            SoulStatus off = entities->dismount(ctx, e->player);
            SoulStatus put = entities->teleport(ctx, e->vehicle, &away);
            fprintf(seen, "sent away %d %d\n", (int)off, (int)put);
        }
    } else if (header->kind == SOUL_EVENT_PLAYERS_MOVED) {
        SoulPlayersMovedEvent *e = (SoulPlayersMovedEvent *)header;
        for (size_t i = 0; i < e->moves.len; i++) {
            fprintf(seen, "moved %.2f %.2f\n", e->moves.ptr[i].from.x, e->moves.ptr[i].to.x);
        }
    } else {
        SoulPlayersCarriedEvent *e = (SoulPlayersCarriedEvent *)header;
        for (size_t i = 0; i < e->moves.len; i++) {
            const SoulCarriedMove *m = &e->moves.ptr[i];
            const char *on = nil(m->vehicle) ? "off" :
                memcmp(&m->vehicle, &m->root, sizeof m->root) == 0 ? "on" : "stacked";
            fprintf(seen, "carried %.2f %.2f %s\n", m->from.x, m->to.x, on);
        }
    }
    fclose(seen);
    return SOUL_STATUS_OK;
}

static SoulStatus load(const SoulHostRoot *host, SoulPluginId plugin) {
    uint16_t minor = 0;
    const SoulEvents *events =
        host->interface(plugin, str(SOUL_EVENTS_NAME), SOUL_EVENTS_MAJOR, SOUL_EVENTS_MINOR, &minor);
    entities = host->interface(plugin, str(SOUL_ENTITIES_NAME), SOUL_ENTITIES_MAJOR,
        SOUL_ENTITIES_MINOR, &minor);
    if (events == NULL || entities == NULL) {
        return SOUL_STATUS_UNSUPPORTED;
    }
    const uint32_t kinds[] = { SOUL_EVENT_VEHICLE_STEER, SOUL_EVENT_PLAYERS_CARRIED,
        SOUL_EVENT_PLAYERS_MOVED };
    for (int i = 0; i < 3; i++) {
        SoulSubscribeSpec spec = { sizeof(SoulSubscribeSpec), kinds[i], 0, 0, on_event, NULL, NULL };
        uint64_t handler = 0;
        SoulStatus status = events->subscribe(plugin, &spec, &handler);
        if (status != SOUL_STATUS_OK) {
            return status;
        }
    }
    return SOUL_STATUS_OK;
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

/// Puts the entity of the type `kind` to `x`, as a move in the tick would.
fn put(server: &mut Server, kind: &str, x: f64) {
    on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = first(entities, kind);
        let to = soulshale_base::Vec3::new(x, 100.0, 2.5);
        entities.store.get_mut(id).unwrap().set_pos(to);
    });
}

fn first(
    entities: &soulshale_game::entities::Entities,
    kind: &str,
) -> soulshale_world::entity::EntityId {
    let is = |&id: &_| {
        entities
            .store
            .get(id)
            .is_some_and(|e| e.kind().name() == kind)
    };
    entities.store.ids().find(is).unwrap()
}

/// The rider's client moves its vehicle to `x`.
fn steer(server: &mut Server, x: f64) {
    on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(RIDER).unwrap();
        let to = soulshale_base::Vec3::new(x, 100.0, 2.5);
        let connection = &mut entities.player_mut(id).unwrap().connection;
        connection.vehicle.moved = Some((to, 0.0, 0.0, true));
    });
}

/// A player on foot is not in the list; one who is carried or gets off is, once per tick. A step
/// of a steered boat is asked first and carries the rider only when it is allowed.
#[test]
fn a_native_plugin_follows_a_rider_and_stops_its_boat() {
    let dir = std::env::temp_dir().join(format!("soulshale-riders-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    if !respawn::install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, "");
    let _inbound = server.join_unread("Rider", RIDER, None, 2);
    server.step_until_held(WorldId(0), RIDER);
    let seen = |server: &mut Server| {
        server.step_once();
        let seen = fs::read_to_string(dir.join("seen.txt")).unwrap_or_default();
        let _ = fs::remove_file(dir.join("seen.txt"));
        seen
    };
    server.run_console_command("tp Rider 2.5 100 2.5");
    assert_eq!(seen(&mut server), "", "on foot");
    for (kind, x) in [("minecart", 3.5), ("oak_boat", 4.5)] {
        server.run_console_command(&format!(
            "summon minecraft:{kind} {x} 100 2.5 {{NoGravity:1b,Rotation:[0f,0f]}}"
        ));
    }
    server.run_console_command("ride Rider mount @e[type=minecraft:minecart,limit=1]");
    seen(&mut server);
    assert_eq!(seen(&mut server), "", "a cart at rest");
    put(&mut server, CART, 3.75);
    assert_eq!(seen(&mut server), "carried 3.50 3.75 on\n");

    // The cart rides the boat: the boat is the root.
    server.run_console_command(
        "ride @e[type=minecraft:minecart,limit=1] mount @e[type=minecraft:oak_boat,limit=1]",
    );
    seen(&mut server);
    put(&mut server, BOAT, 5.0);
    assert!(seen(&mut server).ends_with(" stacked\n"));

    server.run_console_command("ride Rider dismount");
    server.run_console_command("kill @e[type=minecraft:minecart]");
    server.run_console_command("ride Rider mount @e[type=minecraft:oak_boat,limit=1]");
    put(&mut server, BOAT, 4.5);
    seen(&mut server);
    assert_eq!(seen(&mut server), "", "a boat at rest");
    steer(&mut server, 5.5);
    assert_eq!(
        seen(&mut server),
        "steer 4.50 5.50 1 from 5 0\ncarried 4.50 5.50 on\n"
    );
    steer(&mut server, 6.5);
    assert_eq!(seen(&mut server), "steer 5.50 6.50 1\n");
    steer(&mut server, 5.5);
    assert_eq!(seen(&mut server), "", "a step to where it is");

    // What a handler does to the rider and the boat happens at once, and the step is void.
    steer(&mut server, 2.5);
    assert_eq!(
        seen(&mut server),
        "steer 5.50 2.50 1\nsent away 0 0\ncarried 5.50 5.50 off\n"
    );
    on(&mut server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let boat = entities.store.get(first(entities, BOAT)).unwrap();
        assert_eq!(boat.pos().x, 9.5);
    });
    put(&mut server, BOAT, 5.5);
    server.run_console_command("ride Rider mount @e[type=minecraft:oak_boat,limit=1]");
    seen(&mut server);

    // The sneak key takes it off in the boat's tick.
    on(&mut server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(RIDER).unwrap();
        let mut rider = entities.store.get_mut(id).unwrap();
        rider.set_flags(soulshale_world::entity::EntityFlags::CROUCHING, true);
    });
    assert!(seen(&mut server).ends_with(" off\n"));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Whoever teleports a ridden vehicle, its rider is in the list once, from where it was, and its
/// own teleports and what happens in the next tick are not.
#[test]
fn a_teleported_vehicle_names_its_rider_once() {
    let dir = std::env::temp_dir().join(format!("soulshale-carried-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    if !respawn::install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, "");
    let inbound = server.join_unread("Rider", RIDER, None, 2);
    server.step_until_held(WorldId(0), RIDER);
    let read = || {
        let seen = fs::read_to_string(dir.join("seen.txt")).unwrap_or_default();
        let _ = fs::remove_file(dir.join("seen.txt"));
        seen
    };
    let seen = |server: &mut Server| {
        server.step_once();
        read()
    };
    let cart = "@e[type=minecraft:minecart,limit=1]";
    for line in [
        "op Rider",
        "tp Rider 2.5 100 2.5",
        "summon minecraft:minecart 3.5 100 2.5 {NoGravity:1b}",
        &format!("ride Rider mount {cart}"),
    ] {
        server.run_console_command(line);
    }
    seen(&mut server);
    assert_eq!(seen(&mut server), "", "at rest");

    // From the console, before the tick.
    server.run_console_command(&format!("tp {cart} 5.5 100 2.5"));
    assert_eq!(seen(&mut server), "carried 3.50 5.50 on\n");
    assert_eq!(seen(&mut server), "", "only once");
    server.run_console_command(&format!("tp {cart} 6.5 100 2.5"));
    server.run_console_command(&format!("tp {cart} 7.5 100 2.5"));
    assert_eq!(seen(&mut server), "carried 5.50 7.50 on\n");

    // By a plugin.
    on(&mut server, WorldId(0), |w| {
        let level = w.level_mut();
        let id = first(&level.entities, CART);
        let to = soulshale_base::Vec3::new(4.5, 100.0, 2.5);
        assert!(soulshale_command_exec::exec::teleport_entity(
            level, id, to, 0.0, 0.0, 0, false
        ));
    });
    assert_eq!(seen(&mut server), "carried 7.50 4.50 on\n");

    // Typed by the rider: among the tick's packets, but no step of its own.
    player_commands::types(&mut server, &inbound, &format!("tp {cart} 3.5 100 2.5"));
    assert_eq!(read(), "carried 4.50 3.50 on\n");
    assert_eq!(seen(&mut server), "", "only once");

    // Who is teleported itself after that has the event of that.
    server.run_console_command(&format!("tp {cart} 5.5 100 2.5"));
    server.run_console_command("tp Rider 8.5 100 2.5");
    assert_eq!(seen(&mut server), "");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
