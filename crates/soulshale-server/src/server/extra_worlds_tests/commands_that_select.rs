//! `commands.select`: a plugin's command that reads its line as text finds whom a declared
//! argument in its place would, as the same source and with the same worlds at hand.

use std::sync::atomic::{AtomicUsize, Ordering};

use soulshale_plugin::prelude::*;
use soulshale_plugin::{Concurrent, ConcurrentPlugin, ErrorCode, abi, event, raw, target_list};
use soulshale_plugin_bridge::world_slots::WorldSlot;
use soulshale_plugin_host::Switched;
use soulshale_plugin_host::api::Subject;

use super::super::player_commands::types;
use super::*;

type Found = std::result::Result<Vec<u128>, ErrorCode>;

/// The commands that ran, by their lines, and what each found.
static FOUND: Mutex<Vec<(String, Found)>> = Mutex::new(Vec::new());
/// What the handler of an event and a function without a command got.
static ELSEWHERE: Mutex<Vec<Found>> = Mutex::new(Vec::new());

/// The slot of the Nether.
static NETHER: Mutex<Option<Arc<WorldSlot>>> = Mutex::new(None);

const ALICE: u128 = 1;

struct Picker;

/// What the command selects while another thread keeps asking for the Nether, and with a write that
/// waits there. The write's events could wait for a thread that waits for a world the selection
/// took, so it must not apply inside.
fn beside_a_thread(ctx: &Ctx<'_>) -> Result<Vec<Uuid>> {
    let slot = NETHER.lock().unwrap().clone().expect("the Nether's slot");
    let nothing = Box::new(|_: &mut dyn soulshale_plugin_host::api::World| Ok(()));
    slot.writes.push(Subject::Any, None, Vec::new(), nothing);
    let first = ctx.select_entities("@e[tag=mob]")?;
    assert!(slot.writes.is_pending(), "no write applies in a selection");
    let lent = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..200 {
                let got = slot.handover.call(true, |_, _| ());
                lent.fetch_add(usize::from(got.is_ok()), Ordering::Relaxed);
            }
        });
        for _ in 0..200 {
            assert_eq!(ctx.select_entities("@e[tag=mob]")?, first);
        }
        Ok::<_, Error>(())
    })?;
    assert_eq!(lent.into_inner(), 200, "the other thread gets the Nether");
    Ok(first)
}

fn found(selected: Result<Vec<Uuid>>) -> Found {
    let mut found: Vec<u128> = selected
        .map_err(|e| e.code())?
        .into_iter()
        .map(Uuid::to_u128)
        .collect();
    found.sort_unstable();
    Ok(found)
}

fn keep(inv: &soulshale_plugin::Invocation<'_>, selected: Found) -> i32 {
    FOUND
        .lock()
        .unwrap()
        .push((inv.line().to_owned(), selected));
    1
}

impl ConcurrentPlugin for Picker {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        let text = || Command::argument("text", ArgType::GreedyString);
        load.command(
            Command::literal("pick")
                .then(
                    Command::literal("players").then(text().executes(|_, ctx, inv| {
                        Ok(keep(
                            inv,
                            found(ctx.select_players(inv.string("text").unwrap())),
                        ))
                    })),
                )
                .then(
                    Command::literal("entities").then(text().executes(|_, ctx, inv| {
                        Ok(keep(
                            inv,
                            found(ctx.select_entities(inv.string("text").unwrap())),
                        ))
                    })),
                )
                .then(
                    Command::literal("each").then(text().executes(|_, ctx, inv| {
                        let list = inv.string("text").unwrap();
                        let each = target_list(list).map(|t| ctx.select_players(t));
                        let f = found(each.collect::<Result<Vec<_>>>().map(|f| f.concat()));
                        Ok(keep(inv, f))
                    })),
                )
                .then(Command::literal("tagged").executes(|_, ctx, inv| {
                    // What the command did just before counts.
                    let world = inv.world().unwrap();
                    ctx.world(world)
                        .run_command(inv.sender(), "tag Alice add fresh")?;
                    Ok(keep(inv, found(ctx.select_players("@a[tag=fresh]"))))
                }))
                .then(
                    Command::literal("beside")
                        .executes(|_, ctx, inv| Ok(keep(inv, found(beside_a_thread(ctx))))),
                )
                .then(Command::literal("long").executes(|_, ctx, inv| {
                    let text = format!("@a[tag={}]", "a".repeat(40_000));
                    Ok(keep(inv, found(ctx.select_players(&text))))
                }))
                .then(Command::literal("kind").executes(|_, ctx, inv| {
                    let one =
                        raw::commands::select(ctx, abi::commands::arg::PLAYER, "@a", &mut |_| {});
                    Ok(keep(inv, found(one.map(|()| Vec::new()))))
                })),
        )?;
        load.command(
            Command::literal("declared")
                .then(
                    Command::literal("players").then(
                        Command::argument("who", ArgType::Players)
                            .executes(|_, _, inv| Ok(keep(inv, found(Ok(inv.players("who")))))),
                    ),
                )
                .then(
                    Command::literal("entities").then(
                        Command::argument("who", ArgType::Entities)
                            .executes(|_, _, inv| Ok(keep(inv, found(Ok(inv.entities("who")))))),
                    ),
                ),
        )?;
        load.on::<event::EntitySpawn>()
            .nested()
            .handle(|_, ctx, _| {
                let found = found(ctx.select_players("@a"));
                ELSEWHERE.lock().unwrap().push(found);
                Ok(())
            })?;
        Ok(Self)
    }

    fn enable(&self, ctx: &Ctx<'_>) -> Result<()> {
        let found = found(ctx.select_players("@a"));
        ELSEWHERE.lock().unwrap().push(found);
        Ok(())
    }
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Picker>>()
}

/// What each of `lines` found, typed at the console; `None` for a command that did not run.
fn typed_all(server: &mut Server, lines: &[String]) -> Vec<Option<Found>> {
    FOUND.lock().unwrap().clear();
    for line in lines {
        server.handle().console(line.clone());
    }
    settle(server);
    let found = std::mem::take(&mut *FOUND.lock().unwrap());
    let of = |line: &String| found.iter().find(|(ran, _)| line.ends_with(ran.as_str()));
    let all = lines.iter().map(|line| of(line).map(|(_, f)| f.clone()));
    all.collect()
}

fn typed(server: &mut Server, line: &str) -> Option<Found> {
    typed_all(server, &[line.to_owned()]).pop().flatten()
}

fn select(name: &str, parallel: bool) {
    let (dir, mut started, _visitor) = start_across(name, parallel, &[]);
    let server = &mut started;
    let alice = server.join_unread("Alice", ALICE, None, 2);
    // Not `step_until_held`: a world that ticks on its own thread is not this one's to look at.
    let deadline = Instant::now() + WAIT;
    while on(server, HOME, |w| {
        w.entities().player_by_uuid(ALICE).is_none()
    }) {
        assert!(Instant::now() < deadline, "Alice joins");
        server.step_once();
    }
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"picker\"\nname = \"picker\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"picker\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("picker", &mut lent::LentWorlds::new(server));
    assert_eq!(on, Switched::On { pack: false });
    drop(std::panic::take_hook());
    server.step_once();
    let nether = "execute in minecraft:the_nether";
    console(server, &format!("{nether} run tp Visitor 0 120 0"));
    step_until_there(server, FAR);
    let pig = "{Tags:[\"mob\"],NoAI:1b,NoGravity:1b,UUID:[I;0,0,0,9862]}";
    console(server, &format!("{nether} run summon pig 0 120 0 {pig}"));
    let pig = pig.replace("9862", "9863");
    console(server, &format!("summon pig 0 120 0 {pig}"));
    settle(server);

    let both = Some(Ok(vec![ALICE.min(VISITOR), ALICE.max(VISITOR)]));
    assert_eq!(typed(server, "pick players @a"), both);
    assert_eq!(typed(server, "pick each Visitor, @a[name=Alice]"), both);
    assert_eq!(typed(server, "pick tagged"), Some(Ok(vec![ALICE])));

    // As a declared argument, which refuses a command that finds nobody.
    for by in [
        "",
        "execute as Alice at @s run ",
        "execute as Visitor at @s run ",
        "execute in minecraft:the_nether positioned 0 120 0 run ",
        "execute as @e[type=pig,limit=1] at @s run ",
    ] {
        let targets = [
            ("players", "@s"),
            ("players", "@p"),
            ("players", "alice"),
            ("players", "@a[distance=..5]"),
            ("players", "@a[gamemode=!survival,sort=nearest,limit=1]"),
            ("entities", "@e[tag=mob]"),
            ("entities", "@e[tag=mob,distance=..5]"),
            ("entities", "@n[type=pig]"),
            ("entities", "00000000-0000-0000-0000-000000002686"),
            ("entities", "Visitor"),
        ];
        let lines = |command: &str| -> Vec<String> {
            let line = |(kind, text)| format!("{by}{command} {kind} {text}");
            targets.map(line).into()
        };
        let declared = typed_all(server, &lines("declared"));
        let picked = typed_all(server, &lines("pick"));
        for ((declared, picked), (_, text)) in declared.into_iter().zip(picked).zip(targets) {
            assert_eq!(
                picked,
                Some(declared.unwrap_or(Ok(Vec::new()))),
                "{by}{text}"
            );
        }
    }
    let far = "execute in minecraft:the_nether positioned 0 120 0 run pick entities ";
    let near = typed(server, &format!("{far}@e[type=pig,distance=..5]"));
    assert_eq!(near, Some(Ok(vec![9862])));

    if !parallel {
        *NETHER.lock().unwrap() = crate::plugins::world_slot(&server.global, FAR);
        assert_eq!(typed(server, "pick beside"), Some(Ok(vec![9862, 9863])));
        NETHER.lock().unwrap().take();
    }

    for (text, code) in [
        ("players Nobody", None),
        ("players @a[tag=none]", None),
        ("players @e", Some(ErrorCode::InvalidArgument)),
        ("players @a[", Some(ErrorCode::InvalidArgument)),
        ("players Alice,Visitor", Some(ErrorCode::InvalidArgument)),
        ("players Alice Visitor", Some(ErrorCode::InvalidArgument)),
        ("long", Some(ErrorCode::InvalidArgument)),
        ("kind", Some(ErrorCode::InvalidArgument)),
    ] {
        let answer = Some(code.map_or(Ok(Vec::new()), Err));
        assert_eq!(typed(server, &format!("pick {text}")), answer, "{text}");
    }

    // A player who may not use selectors still names others.
    for (text, answer) in [
        ("@a", Err(ErrorCode::Denied)),
        ("Visitor", Ok(vec![VISITOR])),
    ] {
        FOUND.lock().unwrap().clear();
        types(server, &alice, &format!("pick players {text}"));
        settle(server);
        let found = FOUND.lock().unwrap().pop().map(|(_, f)| f);
        assert_eq!(found, Some(answer), "{text}");
    }

    // Outside a command: `enable` and each pig's spawn.
    let elsewhere = std::mem::take(&mut *ELSEWHERE.lock().unwrap());
    assert!(elsewhere.len() >= 3, "{elsewhere:?}");
    assert!(elsewhere.iter().all(|f| *f == Err(ErrorCode::WrongPhase)));
    started.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_command_selects_as_its_arguments_do() {
    if own_process::is_own(module_path!(), "a_command_selects_as_its_arguments_do") {
        select("select-in-turn", false);
    }
}

#[test]
fn a_command_selects_side_by_side_as_its_arguments_do() {
    let name = "a_command_selects_side_by_side_as_its_arguments_do";
    if own_process::is_own(module_path!(), name) {
        select("select-side-by-side", true);
    }
}
