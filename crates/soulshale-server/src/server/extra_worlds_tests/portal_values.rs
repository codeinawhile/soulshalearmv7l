//! What a native plugin makes of the search and creation of an exit portal in `ENTITY_PORTAL`.

use super::refused_portals::{portal, step_until};
use super::travel::on;
use super::*;
use soulshale_base::{BlockPos, Vec3};

/// Sends the item `n` of the test to its place in the lobby, 200 blocks up, with its own values.
const PLUGIN: &str = r#"
#include <stdio.h>
#include <string.h>
#include "soulshale.h"

static SoulPluginId self;
static const SoulWorlds *worlds;

static SoulStr str(const char *s) {
    SoulStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static SoulStatus on_event(void *user, SoulContext *ctx, SoulEventHeader *header) {
    SoulPortalEvent *e = (SoulPortalEvent *)header;
    static const struct { double x; int search, creation, create; } cases[] = {
        { 1000, 32, 16, 0 }, { 1000, 48, 16, 0 }, { 2000, 16, 30, 1 }, { 3000, 16, 8, 1 },
    };
    uint64_t n = e->entity.lo;
    if (n < 1 || n > 4) {
        return SOUL_STATUS_OK;
    }
    FILE *seen = fopen(FOLDER "/seen.txt", "a");
    fprintf(seen, "%d %d %u\n", e->search_radius, e->creation_radius, e->may_create);
    fclose(seen);
    SoulStatus status = worlds->find(self, str("minecraft:lobby"), &e->to.world);
    e->to.pos.x = cases[n - 1].x;
    e->to.pos.y = 200;
    e->to.pos.z = 8;
    e->search_radius = cases[n - 1].search;
    e->creation_radius = cases[n - 1].creation;
    e->may_create = cases[n - 1].create;
    return status;
}

static SoulStatus load(const SoulHostRoot *host, SoulPluginId plugin) {
    uint16_t minor = 0;
    self = plugin;
    worlds = host->interface(plugin, str(SOUL_WORLDS_NAME), SOUL_WORLDS_MAJOR, 0, &minor);
    const SoulEvents *events =
        host->interface(plugin, str(SOUL_EVENTS_NAME), SOUL_EVENTS_MAJOR, SOUL_EVENTS_MINOR, &minor);
    if (worlds == NULL || events == NULL) {
        return SOUL_STATUS_UNSUPPORTED;
    }
    SoulSubscribeSpec spec = {
        sizeof(SoulSubscribeSpec), SOUL_EVENT_ENTITY_PORTAL, 0, 0, on_event, NULL, NULL
    };
    uint64_t handler = 0;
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

/// The exit portal stands 40 blocks from the first two destinations, the only floor 20 to 30
/// blocks from the third and 9 to 19 from the fourth: every item ends where its values say.
#[test]
fn a_plugin_sets_the_search_the_creation_and_whether_a_portal_is_built() {
    let dir = new_dir("portal-values");
    if !respawn::install(&dir, PLUGIN) {
        return;
    }
    let lobby = "[extra-worlds.lobby]\ngenerator = \"void\"\n";
    let mut server = start_in(&dir, lobby);
    server.set_pause_when_empty(0);
    let home = WorldId(0);
    let lobby = server.global.world.dimensions.world("minecraft:lobby");
    let lobby = lobby.unwrap();
    portal(&mut server, home, 8);
    portal(&mut server, lobby, 1040);
    let floors = step_until(&mut server, |server| {
        for (x, z) in [(2000, 28), (3000, 17)] {
            let (x0, z1) = (x - 5, z + 10);
            for line in [
                format!("forceload add {x0} {z} {} {z1}", x + 5),
                format!("fill {x0} 199 {z} {} 199 {z1} stone", x + 5),
            ] {
                server.run_console_command(&format!("execute in minecraft:lobby run {line}"));
            }
        }
        on(server, lobby, |w| {
            [BlockPos::new(2005, 199, 38), BlockPos::new(3005, 199, 27)]
                .iter()
                .all(|&at| !w.level().block(at).is_air())
        })
    });
    assert!(floors, "the floors lie");
    // Without data packs the heightmap tags are empty: the floors' heights are set here.
    on(&mut server, lobby, |w| {
        let level = w.level_mut();
        for (x, z) in [(2000, 28), (3000, 17)] {
            for (x, z) in (x - 5..=x + 5).flat_map(|x| (z..=z + 10).map(move |z| (x, z))) {
                let at = BlockPos::new(x, 200, z);
                let set = level.chunks.modify_chunk(at.chunk(), |chunk| {
                    let relative = u32::try_from(at.y - chunk.chunk.min_y()).unwrap();
                    let kind = soulshale_chunk::HeightmapKind::MotionBlocking;
                    let map = chunk.chunk.heightmaps_mut().get_mut(kind).unwrap();
                    map.set((x & 15).cast_unsigned(), (z & 15).cast_unsigned(), relative);
                });
                assert!(set.is_some(), "the floor's chunk is loaded");
            }
        }
    });
    for (n, item) in ["stone", "dirt", "stick", "apple"].iter().enumerate() {
        server.run_console_command(&format!(
            "summon item 8 200 8.5 {{UUID:[I;0,0,0,{}],NoGravity:1b,Item:{{id:\"{item}\"}}}}",
            n + 1
        ));
    }
    let at = |server: &mut Server, world: WorldId, uuid: u128| -> Option<Vec3> {
        on(server, world, |w| {
            let store = &w.entities().store;
            Some(store.get(store.by_uuid(uuid)?)?.pos())
        })
    };
    let arrived = step_until(&mut server, |server| {
        (2..=4).all(|uuid| at(server, lobby, uuid).is_some())
            && at(server, home, 1).is_some()
            && fs::read_to_string(dir.join("seen.txt")).is_ok_and(|s| s.lines().count() == 4)
    });
    let ends: Vec<_> = (1..=4).map(|uuid| at(&mut server, lobby, uuid)).collect();
    assert!(arrived, "{ends:?}");
    assert_eq!(
        ends[0], None,
        "none within 32 blocks, and none may be built"
    );
    let near = |n: usize, x: f64, z: std::ops::Range<f64>| {
        let pos = ends[n].unwrap();
        assert!(
            (pos.x - x).abs() < 3.0 && z.contains(&pos.z),
            "{n}: {pos:?}"
        );
    };
    near(1, 1040.0, 8.0..9.0);
    near(2, 2000.0, 28.0..31.0);
    // No free place within 8 blocks: on a platform of its own at the destination.
    near(3, 3000.0, 7.0..10.0);
    let seen = fs::read_to_string(dir.join("seen.txt")).unwrap();
    assert_eq!(
        seen,
        "16 16 1\n".repeat(4),
        "Vanilla's values into the Nether"
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
