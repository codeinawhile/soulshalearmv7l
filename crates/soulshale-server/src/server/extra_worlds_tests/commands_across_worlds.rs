//! Every command that moves or copies items or blocks between two worlds, with the other world at
//! hand (the console) and without (a function or command block of a world that ticks beside the
//! others): afterwards everything is where Vanilla has it, and there as often. Then the same with
//! the player, the source entity or the waiting command gone before its turn.

use soulshale_command_exec::NoOtherLevels;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_storage::player_data::PlayerDataStore;

use super::*;

mod attackers_across_worlds;
mod chains_across_worlds;
mod commands_that_select;
mod payments_across_worlds;
mod selectors_across_worlds;
mod targets_across_worlds;
mod turns_across_worlds;

const TABLE: &str = r#"{"type":"minecraft:generic","pools":[{"rolls":1,"entries":[
    {"type":"minecraft:item","name":"minecraft:apple"}]}]}"#;
/// An apple only for a diamond in the hand.
const MINED: &str = r#"{"type":"minecraft:block","pools":[{"rolls":1,"entries":[
    {"type":"minecraft:item","name":"minecraft:apple"}],"condition":
    {"type":"minecraft:match_tool","predicate":{"items":"minecraft:diamond"}}}]}"#;
const KILLED: &str = r#"{"type":"minecraft:entity","pools":[{"rolls":1,"entries":[
    {"type":"minecraft:item","name":"minecraft:apple"}]}]}"#;
/// An apple only from a player.
const BY_PLAYER: &str = r#"{"type":"minecraft:entity","pools":[{"rolls":1,"entries":[
    {"type":"minecraft:item","name":"minecraft:apple"}],"condition":
    {"type":"minecraft:entity_properties","entity":"attacker",
     "predicate":{"minecraft:entity_type":"minecraft:player"}}}]}"#;
const TWO: &str = r#"{"type":"minecraft:set_count","count":2}"#;

/// Beside the chests: a chest with [`iron`] and a gold block in the overworld, stone in the Nether.
const SITE: [BlockPos; 3] = [
    BlockPos::new(3, 101, 0),
    BlockPos::new(4, 101, 0),
    BlockPos::new(5, 101, 0),
];

/// What there is after [`reset`], as [`state`] tells it.
const START: [&str; 7] = [
    "far 3 stone",
    "home 4 gold_block",
    "home 5 chest: 9 iron_ingot",
    "home chest: 3 emerald",
    "home player: 1 diamond",
    "home player: 5 oak_log",
    "home player: 7 dirt",
];

/// Lines run in the overworld; what is gone and what there is more then.
struct Case {
    name: &'static str,
    lines: &'static str,
    gone: &'static [&'static str],
    more: &'static [&'static str],
}

const CASES: [Case; 17] = [
    Case {
        name: "loot-give",
        lines: "execute in minecraft:the_nether run loot give Visitor loot t:one",
        gone: &[],
        more: &["home player: 1 apple"],
    },
    Case {
        name: "loot-insert",
        lines: "execute in minecraft:the_nether run loot insert 0 101 0 loot t:one",
        gone: &[],
        more: &["far chest: 1 apple"],
    },
    Case {
        name: "loot-replace",
        lines: "execute in minecraft:the_nether run loot replace entity Visitor hotbar.0 loot t:one",
        gone: &["home player: 1 diamond"],
        more: &["home player: 1 apple"],
    },
    Case {
        name: "loot-spawn",
        lines: "execute in minecraft:the_nether run loot spawn 4 102 0 loot t:one",
        gone: &[],
        more: &["far item: 1 apple"],
    },
    Case {
        name: "loot-tool",
        lines: "execute as Visitor in minecraft:the_nether run loot insert 0 101 0 mine 3 101 0 mainhand
item replace entity Visitor hotbar.0 with minecraft:air",
        gone: &["home player: 1 diamond"],
        more: &["far chest: 1 apple"],
    },
    Case {
        name: "loot-kill",
        lines: "execute in minecraft:the_nether run loot insert 0 101 0 kill Visitor",
        gone: &[],
        more: &["far chest: 1 apple"],
    },
    Case {
        name: "item-modify",
        lines: "execute in minecraft:the_nether run item modify entity Visitor hotbar.1 t:two",
        gone: &["home player: 5 oak_log"],
        more: &["home player: 2 oak_log"],
    },
    Case {
        name: "item-from-entity",
        lines: "execute in minecraft:the_nether run item replace block 0 101 0 container.0 from entity Visitor hotbar.1 t:two
item replace entity Visitor hotbar.1 with minecraft:air",
        gone: &["home player: 5 oak_log"],
        more: &["far chest: 2 oak_log"],
    },
    Case {
        name: "item-from-block",
        lines: "item replace entity Visitor hotbar.5 from block 0 101 0 container.0
execute in minecraft:the_nether run item replace block 0 101 0 container.0 from entity Visitor hotbar.5
item replace block 0 101 0 container.0 with minecraft:air
item replace entity Visitor hotbar.5 with minecraft:air",
        gone: &["home chest: 3 emerald"],
        more: &["far chest: 3 emerald"],
    },
    Case {
        name: "data-storage",
        lines: "data modify storage t:s v set from block 0 101 0 Items[0]
execute in minecraft:the_nether run data modify block 0 101 0 Items append from storage t:s v
data remove storage t:s v
item replace block 0 101 0 container.0 with minecraft:air",
        gone: &["home chest: 3 emerald"],
        more: &["far chest: 3 emerald"],
    },
    Case {
        name: "clone",
        lines: "execute in minecraft:the_nether run clone from minecraft:overworld 4 101 0 5 101 0 to minecraft:the_nether 4 101 0",
        gone: &[],
        more: &["far 4 gold_block", "far 5 chest: 9 iron_ingot"],
    },
    Case {
        name: "clone-move",
        lines: "clone from minecraft:overworld 4 101 0 5 101 0 to minecraft:the_nether 4 101 0 replace move
setblock 4 101 0 minecraft:stone",
        gone: &["home 4 gold_block", "home 5 chest: 9 iron_ingot"],
        more: &["far 4 gold_block", "far 5 chest: 9 iron_ingot", "home 4 stone"],
    },
    Case {
        name: "clone-move-here",
        lines: "clone from minecraft:the_nether 3 101 0 3 101 0 to minecraft:overworld 3 101 0 replace move",
        gone: &["far 3 stone"],
        more: &["home 3 stone"],
    },
    Case {
        name: "clone-move-there",
        lines: "clone from minecraft:the_nether 3 101 0 3 101 0 to minecraft:the_nether 5 101 0 replace move",
        gone: &["far 3 stone"],
        more: &["far 5 stone"],
    },
    // Refused: the destination's chunks are not loaded.
    Case {
        name: "clone-refused",
        lines: "clone from minecraft:overworld 4 101 0 5 101 0 to minecraft:the_nether 4000 101 0 replace move",
        gone: &[],
        more: &[],
    },
    Case {
        name: "clone-refused-here",
        lines: "clone from minecraft:the_nether 3 101 0 3 101 0 to minecraft:overworld 4000 101 0 replace move",
        gone: &[],
        more: &[],
    },
    Case {
        name: "store",
        lines: "execute store result block 0 101 0 Items[0].count int 1 in minecraft:the_nether run data get block 3 101 0
execute store success block 0 101 0 Items[0].count int 7 in minecraft:the_nether run data get block 0 101 0 id",
        gone: &["home chest: 3 emerald"],
        more: &["home chest: 7 emerald"],
    },
];

/// Lines whose worlds are held while something else happens first.
const LATE: [(&str, &str); 3] = [
    (
        "take",
        "item replace block 0 101 0 container.1 from entity Visitor hotbar.0
item replace entity Visitor hotbar.0 with minecraft:air",
    ),
    (
        "put",
        "item replace entity Visitor hotbar.5 from block 0 101 0 container.0
item replace block 0 101 0 container.0 with minecraft:air",
    ),
    (
        "carry",
        "execute in minecraft:the_nether as @e[tag=carrier] in minecraft:overworld run item replace block 0 101 0 container.1 from entity @s weapon.mainhand",
    ),
];

fn name_of(item: u16) -> &'static str {
    let name = soulshale_data::item::ItemId(item).name();
    name.trim_start_matches("minecraft:")
}

fn stack(s: &ItemStack) -> String {
    format!("{} {}", s.count, name_of(s.item))
}

/// All stacks, blocks of the site and pigs of both worlds.
fn state(server: &mut Server) -> Vec<String> {
    let mut all = Vec::new();
    for (world, at) in [(HOME, "home"), (FAR, "far")] {
        on(server, world, |w| {
            let level = w.level_mut();
            for pos in [CHEST].into_iter().chain(SITE) {
                let block = level.block(pos);
                let label = if pos == CHEST {
                    assert_eq!(block.block(), blocks::CHEST);
                    format!("{at} chest")
                } else if block.is_air() {
                    continue;
                } else {
                    let name = block.block().info().name.trim_start_matches("minecraft:");
                    format!("{at} {} {name}", pos.x)
                };
                match level.block_entity(pos) {
                    Some(BlockEntity::Container(c)) => all.extend(
                        c.items
                            .iter()
                            .filter(|s| !s.is_empty())
                            .map(|s| format!("{label}: {}", stack(s))),
                    ),
                    _ => all.push(label),
                }
            }
            for (_, item) in level.entities.all_items() {
                all.push(format!("{at} item: {}", stack(&item.stack)));
            }
            if let Some(id) = level.entities.player_by_uuid(VISITOR) {
                let inventory = &level.entities.player(id).unwrap().inventory;
                let held = inventory.items.iter().filter(|s| !s.is_empty());
                all.extend(held.map(|s| format!("{at} player: {}", stack(s))));
            }
        });
    }
    all.sort();
    all
}

fn reset(server: &mut Server) {
    for world in [HOME, FAR] {
        on(server, world, |w| {
            let level = w.level_mut();
            let items: Vec<_> = level.entities.all_items().map(|(id, _)| id).collect();
            for id in items {
                level.despawn(id);
            }
            let site = if world == HOME {
                [blocks::AIR, blocks::GOLD_BLOCK, blocks::CHEST]
            } else {
                [blocks::STONE, blocks::AIR, blocks::AIR]
            };
            for (pos, block) in [CHEST]
                .into_iter()
                .chain(SITE)
                .zip([blocks::CHEST].into_iter().chain(site))
            {
                // Without what the old one held.
                if let Some(BlockEntity::Container(c)) = level.block_entity_mut(pos) {
                    c.items.fill(ItemStack::EMPTY);
                }
                level.set_block(pos, block.default_state(), 2);
                level.set_block(pos.below(), blocks::STONE.default_state(), 2);
            }
            if world == HOME {
                for (pos, item, count) in
                    [(CHEST, items::EMERALD, 3), (SITE[2], items::IRON_INGOT, 9)]
                {
                    let Some(BlockEntity::Container(c)) = level.block_entity_mut(pos) else {
                        panic!("a chest");
                    };
                    c.items[0] = ItemStack::new(item.0, count);
                }
            }
        });
    }
    let world = server.world_of(VISITOR).unwrap();
    fill_hotbar(server, world);
}

/// Runs `line` in the overworld with no other world at hand, as a function of a world that ticks
/// beside the others does; what the console got.
fn run_alone(worlds: &mut lent::LentWorlds<'_>, global: &Arc<Global>, line: &str) -> Feedback {
    let feedback = Feedback::default();
    crate::commands::run_console_command_at(
        worlds.world(0).unwrap(),
        &NoOtherLevels,
        &global.parts(),
        line,
        soulshale_base::Vec3::new(0.0, 101.0, 0.0),
        Arc::clone(&feedback),
    );
    feedback
}

type Feedback = Arc<Mutex<Vec<String>>>;

/// Ticks until no command waits for its turn in another world.
fn settle(server: &mut Server) {
    for _ in 0..200 {
        server.step_once();
        if !server.global.held_commands.waiting() {
            // Each world has handled its last one.
            return state(server).clear();
        }
    }
    panic!("a command still waits");
}

fn expected(gone: &[&str], more: &[&str]) -> Vec<String> {
    let kept = START.iter().filter(|s| !gone.contains(s));
    let mut all: Vec<String> = kept.chain(more).map(|s| (*s).to_owned()).collect();
    all.sort();
    all
}

fn start_cases(name: &str, parallel: bool) -> (PathBuf, Server, soulshale_protocol::InboundSender) {
    let functions = CASES.iter().map(|c| (c.name, c.lines)).chain(LATE);
    let functions: Vec<_> = functions
        .map(|(f, lines)| (format!("data/t/function/{f}.mcfunction"), lines))
        .collect();
    let mut files: Vec<_> = functions.iter().map(|(f, l)| (f.as_str(), *l)).collect();
    files.extend([
        ("data/t/loot_table/one.json", TABLE),
        ("data/t/item_modifier/two.json", TWO),
        ("data/minecraft/loot_table/blocks/stone.json", MINED),
        ("data/minecraft/loot_table/entities/player.json", KILLED),
        ("data/minecraft/loot_table/entities/pig.json", BY_PLAYER),
    ]);
    let (dir, mut server, inbound) = start_across(name, parallel, &files);
    load_loot(&dir, &mut server, "t:loot-give");
    // Away from the chests: it picks up nothing.
    console(&mut server, "gamemode creative Visitor");
    console(&mut server, "tp Visitor 12 120 12");
    (dir, server, inbound)
}

/// A server without Vanilla's data pack loads no loot data: the test's, then the functions
/// that name it, among them `function`.
fn load_loot(dir: &Path, server: &mut Server, function: &str) {
    let loot = soulshale_gamedata::loot::LootTables::load(&[dir.join("world/datapacks/t")]);
    server
        .global
        .world
        .set_game(Arc::new(soulshale_gamedata::GameData {
            loot: Arc::new(loot),
            ..Default::default()
        }));
    console(server, "reload");
    let deadline = Instant::now() + WAIT;
    while server
        .global
        .systems
        .game
        .functions()
        .get(function)
        .is_none()
    {
        assert!(Instant::now() < deadline, "the functions load");
        server.step_once();
    }
}

fn count(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_cases(name, parallel);
    let global = Arc::clone(&server.global);
    let mut wrong = Vec::new();
    for case in &CASES {
        for by in ["console", "alone", "schedule"] {
            reset(&mut server);
            assert_eq!(state(&mut server), expected(&[], &[]), "{name}: the start");
            let line = format!("function t:{}", case.name);
            let mut feedback = Feedback::default();
            if by == "schedule" {
                let function = format!("t:{}", case.name);
                targets_across_worlds::scheduled(&mut server, &function);
            } else if by == "alone" {
                let mut worlds = lent::LentWorlds::new(&mut server);
                worlds.lend();
                feedback = run_alone(&mut worlds, &global, &line);
            } else {
                console(&mut server, &line);
            }
            settle(&mut server);
            let (now, right) = (state(&mut server), expected(case.gone, case.more));
            if now != right {
                let told = feedback.lock().unwrap().join("\n");
                wrong.push(format!(
                    "{} ({by}):\n{now:#?}\nnot {right:#?}\n{told}",
                    case.name
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{name}: {}", wrong.join("\n"));

    // The refusal is Vanilla's, from the command itself (a function's lines are silent).
    let refused = CASES.iter().filter(|c| c.name.starts_with("clone-refused"));
    for case in refused {
        reset(&mut server);
        let feedback = {
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            run_alone(&mut worlds, &global, case.lines)
        };
        settle(&mut server);
        let told = feedback.lock().unwrap().join("\n");
        assert_eq!(
            told.matches("argument.pos.unloaded").count(),
            1,
            "{name}: {told}"
        );
        assert_eq!(state(&mut server), expected(&[], &[]), "{name}: refused");
    }
    ride(&mut server, &global);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Nobody rides into another world or is there twice; two of one other world mount there.
fn ride(server: &mut Server, global: &Arc<Global>) {
    reset(server);
    for tag in ["a", "b"] {
        console(
            server,
            &format!(
                "execute in minecraft:the_nether run summon minecraft:pig 4 102 0 {{Tags:[\"{tag}\"],NoAI:1b,NoGravity:1b}}"
            ),
        );
    }
    let across = "execute in minecraft:the_nether run ride Visitor mount @e[tag=a,limit=1]";
    let there =
        "execute in minecraft:the_nether run ride @e[tag=b,limit=1] mount @e[tag=a,limit=1]";
    let seen = |server: &mut Server| {
        [HOME, FAR].map(|world| {
            on(server, world, |w| {
                let entities = w.entities();
                let pigs = entities
                    .store
                    .ids()
                    .filter(|&id| entities.player(id).is_none());
                let pigs: Vec<_> = pigs.collect();
                let riding = pigs.iter().filter(|&&id| entities.vehicle_of(id).is_some());
                let player = entities.player_by_uuid(VISITOR);
                assert!(player.is_none_or(|id| entities.vehicle_of(id).is_none()));
                (pigs.len(), riding.count(), usize::from(player.is_some()))
            })
        })
    };
    assert_eq!(seen(server), [(0, 0, 1), (2, 0, 0)]);
    console(server, across);
    {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        run_alone(&mut worlds, global, across);
    }
    settle(server);
    assert_eq!(seen(server), [(0, 0, 1), (2, 0, 0)]);
    {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        run_alone(&mut worlds, global, there);
    }
    settle(server);
    assert_eq!(seen(server), [(0, 0, 1), (2, 1, 0)]);
}

#[test]
fn commands_between_worlds_in_turn_leave_everything_there_once() {
    count("count-sequential", false);
}

#[test]
fn commands_between_worlds_side_by_side_leave_everything_there_once() {
    count("count-parallel", true);
}

/// Runs `line` alone and `between` before any other world has its turn.
fn late(
    server: &mut Server,
    line: &str,
    between: impl FnOnce(&mut lent::LentWorlds<'_>, &Arc<Global>),
) {
    let global = Arc::clone(&server.global);
    {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        run_alone(&mut worlds, &global, line);
        assert!(global.held_commands.waiting(), "{line} waits");
        between(&mut worlds, &global);
    }
    settle(server);
}

fn go(worlds: &mut lent::LentWorlds<'_>, to: WorldHandle) {
    let to = Location {
        world: to,
        pos: soulshale_abi::Vec3 {
            x: 12.0,
            y: 120.0,
            z: 12.0,
        },
        yaw: 0.0,
        pitch: 0.0,
    };
    worlds.move_player_now(VISITOR, &to).unwrap();
}

fn gone_before(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_cases(name, parallel);
    let services = server.services();
    let [home, far] = [HOME, FAR].map(|w| handle(&services, w));

    // The player changes worlds first: the lines follow it.
    for (line, gone, more) in [
        (
            "function t:take",
            "home player: 1 diamond",
            "home chest: 1 diamond",
        ),
        (
            "function t:put",
            "home chest: 3 emerald",
            "home player: 3 emerald",
        ),
    ] {
        reset(&mut server);
        go_now(&mut server, far);
        late(&mut server, line, |worlds, _| go(worlds, home));
        assert_eq!(
            state(&mut server),
            expected(&[gone], &[more]),
            "{name}: {line}, moved"
        );
    }

    // The waiting line goes with its world: what it took out comes back.
    reset(&mut server);
    let clone = "clone from minecraft:overworld 4 101 0 5 101 0 to minecraft:the_nether 4 101 0 replace move";
    late(&mut server, clone, |_, global| {
        drop(global.held_commands.take_first());
    });
    assert_eq!(
        state(&mut server),
        expected(&[], &[]),
        "{name}: the clone never came"
    );

    // The source is unloaded with what it holds: nothing is copied.
    console(
        &mut server,
        "execute in minecraft:the_nether run summon minecraft:zombie 4 102 0 {Tags:[\"carrier\"],NoAI:1b,NoGravity:1b,PersistenceRequired:1b,equipment:{mainhand:{id:\"minecraft:diamond\",count:1}}}",
    );
    let unload = |worlds: &mut lent::LentWorlds<'_>, _: &Arc<Global>| {
        let level = worlds.world(FAR.index()).unwrap().level_mut();
        let ids: Vec<_> = level.entities.store.ids().collect();
        assert_eq!(ids.len(), 1);
        level.despawn(ids[0]);
    };
    late(&mut server, "function t:carry", |_, _| {});
    assert_eq!(
        state(&mut server),
        expected(&[], &["home chest: 1 diamond"]),
        "{name}: copied"
    );
    reset(&mut server);
    late(&mut server, "function t:carry", unload);
    assert_eq!(state(&mut server), expected(&[], &[]), "{name}: unloaded");

    // It dies: its items lie there, none is in the chest.
    go_now(&mut server, far);
    console(&mut server, "gamemode survival Visitor");
    reset(&mut server);
    late(&mut server, "function t:take", |worlds, global| {
        let w = worlds.world(FAR.index()).unwrap();
        let id = w.entities().player_by_uuid(VISITOR).unwrap();
        let frame = Arc::clone(w.frame());
        let player = w.entities_mut().player_mut(id).unwrap();
        player.connection.movement.mark_client_loaded();
        crate::survival::WorldSurvival::die(
            w.level_mut(),
            global,
            &frame,
            "minecraft:the_nether",
            id,
        );
    });
    let own = [
        "home player: 1 diamond",
        "home player: 5 oak_log",
        "home player: 7 dirt",
    ];
    let dropped = [
        "far item: 1 diamond",
        "far item: 5 oak_log",
        "far item: 7 dirt",
    ];
    assert_eq!(state(&mut server), expected(&own, &dropped), "{name}: died");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

fn go_now(server: &mut Server, to: WorldHandle) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    go(&mut worlds, to);
}

/// The player leaves while the line that takes its item waits: the item is in its saved data only.
fn left_before(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_cases(name, parallel);
    let far = handle(&server.services(), FAR);
    reset(&mut server);
    go_now(&mut server, far);
    late(&mut server, "function t:take", |worlds, global| {
        let w = worlds.world(FAR.index()).unwrap();
        let how = crate::players::Leave::Disconnected;
        let leaving = w.leave_start(global, VISITOR, how).unwrap();
        w.leave_end(global, leaving, None);
    });
    let own = [
        "home player: 1 diamond",
        "home player: 5 oak_log",
        "home player: 7 dirt",
    ];
    assert_eq!(state(&mut server), expected(&own, &[]), "{name}: left");
    let world = server.global.world.level.data.dir().to_owned();
    server.shutdown();
    let saved = PlayerDataStore::files(&world)
        .load(VISITOR)
        .unwrap()
        .unwrap();
    let saved = format!("{saved:?}");
    assert_eq!(saved.matches("minecraft:diamond").count(), 1, "{saved}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn what_goes_before_a_waiting_command_in_turn_is_there_once() {
    gone_before("late-sequential", false);
    left_before("left-sequential", false);
}

#[test]
fn what_goes_before_a_waiting_command_side_by_side_is_there_once() {
    gone_before("late-parallel", true);
    left_before("left-parallel", true);
}
