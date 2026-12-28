//! The teleport events of a vehicle and of all on it at a portal and an End gateway: what a
//! handler cancels stays, what it sends elsewhere goes there, everything is in one world once.

use super::*;
use soulshale_game::hooks::codes::gameplay_action;

/// What a handler does with the teleport of one entity.
#[derive(Clone, Copy)]
enum Does {
    Nothing,
    Cancels,
    Sends(WorldId),
    /// By a write that waits for the world.
    Removes,
}

/// Notes who teleports with which cause (0 for an entity) and does `does` to `whom`.
struct Portals {
    seen: Mutex<Vec<(u128, u32)>>,
    whom: u128,
    does: Does,
    slot: Arc<soulshale_plugin_bridge::world_slots::WorldSlot>,
}

impl GameHooks for Portals {
    fn wants(&self, kind: EventKind) -> bool {
        matches!(kind, EventKind::PlayerTeleport | EventKind::GameplayAction)
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        use soulshale_plugin_host::api::{Subject, World};
        let entity = event.kind == EventKind::GameplayAction;
        if entity && event.flags >> 24 != gameplay_action::ENTITY_TELEPORT
            || !entity && event.cause == teleport_cause::DISMOUNT
        {
            return;
        }
        let cause = if entity { 0 } else { event.cause };
        self.seen.lock().unwrap().push((event.entity, cause));
        if event.entity != self.whom {
            return;
        }
        match self.does {
            Does::Nothing => {}
            Does::Cancels => event.cancelled = true,
            Does::Sends(world) => {
                event.to.world = Some(u32::from(world.0));
                event.to.pos = [4000.5, 100.0, 8.5];
            }
            Does::Removes => {
                let whom = soulshale_abi::Uuid::from_u128(self.whom);
                let remove = move |w: &mut dyn World| w.remove(whom);
                let subject = Subject::Entity(whom);
                self.slot
                    .writes
                    .push(subject, None, Vec::new(), Box::new(remove));
            }
        }
    }
}

fn heard(name: &str, whom: u128, does: Does) -> (Scene, Arc<Portals>) {
    let mut scene = scene(name, Answer::Go);
    let global = scene.server.global.clone();
    std::mem::forget(crate::plugins::world_hooks(&global, HOME));
    let portals = Arc::new(Portals {
        seen: Mutex::default(),
        whom,
        does,
        slot: crate::plugins::world_slot(&global, HOME).unwrap(),
    });
    on(&mut scene.server, HOME, |w| {
        w.level_mut().set_hooks(portals.clone());
    });
    (scene, portals)
}

/// Where the boat, the pig and the player are, each in one world only.
fn places(scene: &mut Scene) -> [Option<WorldId>; 3] {
    let counts = [HOME, NETHER, END].map(|world| (world, scene.count(world)));
    [0, 1, 2].map(|i| {
        let there: Vec<_> = counts.iter().filter(|(_, n)| n[i] > 0).collect();
        assert!(there.len() <= 1 && there.iter().all(|(_, n)| n[i] == 1));
        there.first().map(|(world, _)| *world)
    })
}

#[test]
fn a_portal_asks_for_the_vehicle_and_each_rider() {
    let end = teleport_cause::END_PORTAL;
    let all = [(BOAT, 0), (PIG, 0), (RIDER, end)];
    let (home, away) = (Some(HOME), Some(END));
    let cases = [
        ("go", PIG, Does::Nothing, &all[..], [away; 3]),
        ("boat-stays", BOAT, Does::Cancels, &all[..1], [home; 3]),
        ("pig-stays", PIG, Does::Cancels, &all, [away, home, away]),
        (
            "boat-sent",
            BOAT,
            Does::Sends(NETHER),
            &all,
            [Some(NETHER); 3],
        ),
        (
            "pig-sent",
            PIG,
            Does::Sends(NETHER),
            &all,
            [away, Some(NETHER), away],
        ),
        (
            "boat-gone",
            BOAT,
            Does::Removes,
            &all[..1],
            [None, home, home],
        ),
    ];
    for (name, whom, does, asked, expected) in cases {
        let (mut scene, portals) = heard(&format!("events-{name}"), whom, does);
        let line = "execute in minecraft:the_nether run forceload add 4000 8";
        scene.server.run_console_command(line);
        enter_end(&mut scene);
        let over = step_until(&mut scene.server, |s| {
            !portals.seen.lock().unwrap().is_empty() && s.global.departures.count() == 0
        });
        assert!(over, "{name}");
        let mut seen = portals.seen.lock().unwrap().clone();
        seen.truncate(asked.len());
        seen[1..].sort_unstable();
        assert_eq!(seen, asked, "{name}");
        assert_eq!(places(&mut scene), expected, "{name}");
        if expected[0].is_some() && expected == [expected[0]; 3] {
            assert!(scene.whole(expected[0].unwrap()), "{name}");
        }
        let lying: i32 = [HOME, NETHER, END]
            .map(|world| diamonds(&mut scene.server, world))
            .iter()
            .sum();
        assert_eq!(lying, if expected[0].is_none() { 9 } else { 0 }, "{name}");
        scene.end();
    }
}

/// `teleportSameDimension`: the riders are asked, but keep their seats.
#[test]
fn a_gateway_asks_for_the_vehicle_and_each_rider() {
    let gateway = teleport_cause::END_GATEWAY;
    let all = [(BOAT, 0), (PIG, 0), (RIDER, gateway)];
    for (name, whom, asked, moves) in [
        ("rider", RIDER, &all[..], true),
        ("boat", BOAT, &all[..1], false),
    ] {
        let (mut scene, portals) = heard(&format!("gateway-{name}"), whom, Does::Cancels);
        let boat = |scene: &mut Scene| {
            on(&mut scene.server, HOME, |w| {
                let store = &w.entities().store;
                store.get(store.by_uuid(BOAT).unwrap()).unwrap().pos()
            })
        };
        let from = boat(&mut scene);
        let at = soulshale_base::BlockPos::containing(from.x, from.y, from.z);
        let (x, y, z) = (at.x, at.y, at.z);
        scene.server.run_console_command(&format!(
            "setblock {x} {y} {z} minecraft:end_gateway{{exit_portal:[I;{x},{},{z}],\
             ExactTeleport:1b,Age:1000L}}",
            y + 40
        ));
        let heard = step_until(&mut scene.server, |_| {
            portals.seen.lock().unwrap().len() >= asked.len()
        });
        assert!(heard, "{name}");
        let mut seen = portals.seen.lock().unwrap().clone();
        seen.truncate(asked.len());
        seen[1..].sort_unstable();
        assert_eq!(seen, asked, "{name}");
        assert_eq!(boat(&mut scene).y > from.y + 20.0, moves, "{name}");
        scene.assert_home();
        scene.end();
    }
}
