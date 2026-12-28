//! Whether a line was typed at the server console, as plugins read it from a command and from
//! `ServerCommandEvent`: only what somebody typed there, never what runs as the console for
//! someone else.

use std::sync::Mutex;

use soulshale_plugin::prelude::*;
use soulshale_plugin::slots::Permission;
use soulshale_plugin::{Concurrent, ConcurrentPlugin, NewProgram, Sender, abi, event, raw};
use soulshale_plugin_host::Switched;

use super::player_commands::types;
use super::*;

/// What each run of the command `who` read.
static RAN: Mutex<Vec<Option<bool>>> = Mutex::new(Vec::new());
/// What the handlers of [`SET`] read, one after the other: before a line was set, then after.
static HEARD: Mutex<Vec<Option<bool>>> = Mutex::new(Vec::new());
/// The line the first handler sets.
static SET: Mutex<Option<String>> = Mutex::new(None);

struct Watch;

/// `who` for a sender record that says it was typed; `size`: how much of the record there is.
fn claims(ctx: &Ctx<'_>, world: WorldHandle, kind: u32, answer: u64, size: usize) -> Result<()> {
    let sender = abi::commands::Sender {
        size: size.try_into().expect("a small record"),
        kind,
        entity: Uuid::from_u128(0),
        world,
        pos: abi::Vec3 {
            x: 0.,
            y: 0.,
            z: 0.,
        },
        answer,
        typed: abi::commands::typed::YES,
    };
    raw::commands::run(ctx, world, &sender, "who").map(drop)
}

impl ConcurrentPlugin for Watch {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.command(Command::literal("who").programs().executes(|_, _, inv| {
            RAN.lock().unwrap().push(inv.attended());
            Ok(1)
        }))?;
        load.command(Command::literal("runs").executes(|_, ctx, inv| {
            let world = inv.world().expect("the console's world");
            ctx.world(world).run_command(Sender::Console, "who")?;
            let whole = size_of::<abi::commands::Sender>();
            claims(ctx, world, abi::commands::sender::CONSOLE, 0, whole)?;
            Ok(1)
        }))?;
        load.command(Command::literal("queues").executes(|_, _, _| {
            soulshale_plugin::run_console("who")?;
            Ok(1)
        }))?;
        load.command(Command::literal("program").executes(|_, ctx, inv| {
            let world = inv.world().expect("the console's world");
            let open = || {
                let program = NewProgram::new("Agent").level(4);
                program.permission(|_| Permission::Allow).open()
            };
            let program = open()?;
            ctx.world(world).run_command(program.sender(), "who")?;
            // As a plugin built before the record told it.
            let program = open()?;
            let before = std::mem::offset_of!(abi::commands::Sender, typed);
            let (kind, id) = (abi::commands::sender::PROGRAM, program.program().id());
            claims(ctx, world, kind, id, before)?;
            Ok(1)
        }))?;
        load.on::<event::ServerCommand>()
            .priority(Priority::LOW)
            .handle(|_, _, e| {
                HEARD.lock().unwrap().push(e.attended());
                if let Some(line) = &*SET.lock().unwrap() {
                    e.set_command(&Text::plain(line));
                }
                Ok(())
            })?;
        load.on::<event::ServerCommand>().handle(|_, _, e| {
            HEARD.lock().unwrap().push(e.attended());
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Watch>>()
}

const TYPED: Option<bool> = Some(true);
const NOT: Option<bool> = Some(false);

/// What `run` made `who` and the handlers read.
fn told(
    server: &mut Server,
    run: impl FnOnce(&mut Server),
) -> (Vec<Option<bool>>, Vec<Option<bool>>) {
    RAN.lock().unwrap().clear();
    HEARD.lock().unwrap().clear();
    run(server);
    for _ in 0..4 {
        server.step_once();
    }
    let ran = std::mem::take(&mut *RAN.lock().unwrap());
    (ran, std::mem::take(&mut *HEARD.lock().unwrap()))
}

/// [`told`] of a line typed at the console.
fn typed(server: &mut Server, line: &str) -> (Vec<Option<bool>>, Vec<Option<bool>>) {
    told(server, |server| server.handle().console(line.to_owned()))
}

fn remote(server: &mut Server, out: crate::commands::RconOutput, line: &str) {
    server.run_remote_command(line.to_owned(), out, Box::new(|_| {}));
}

#[test]
fn plugins_hear_whether_a_console_line_was_typed() {
    if !own_process::is_own(
        module_path!(),
        "plugins_hear_whether_a_console_line_was_typed",
    ) {
        return;
    }
    let dir = new_dir("typed-lines");
    let functions = dir.join("world/datapacks/trial/data/trial/function");
    fs::create_dir_all(&functions).unwrap();
    let meta = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
    fs::write(dir.join("world/datapacks/trial/pack.mcmeta"), meta).unwrap();
    let endpoint = "soulshale config set backup.remote.endpoint https://backup.example";
    fs::write(functions.join("go.mcfunction"), "who\nreturn 1\n").unwrap();
    fs::write(
        functions.join("set.mcfunction"),
        format!("who\n{endpoint}\n"),
    )
    .unwrap();
    write_config(&dir, "");
    let properties = dir.join("server.properties");
    let text = fs::read_to_string(&properties).unwrap() + "function-permission-level=4\n";
    fs::write(&properties, text).unwrap();
    let mut started = start_with(&dir, true, |_| {}).expect("server starts");
    let server = &mut started;
    let inbound = server.join_unread("Alice", 1, None, 2);
    server.step_until_held(WorldId(0), 1);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"watch\"\nname = \"watch\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"watch\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("watch", &mut lent::LentWorlds::new(server));
    assert_eq!(on, Switched::On { pack: false });
    drop(std::panic::take_hook());
    server.step_once();

    // The functions know the commands since the reload: the plugin came after them.
    server.run_console_command("reload");
    let deadline = Instant::now() + WAIT;
    while typed(server, "function trial:go").0.is_empty() {
        assert!(Instant::now() < deadline, "the functions load");
    }

    // Typed, also through `execute`, as an entity too.
    let heard = vec![TYPED, TYPED];
    assert_eq!(typed(server, "who"), (vec![TYPED], heard.clone()));
    for line in ["execute run who", "execute as Alice at @s run who"] {
        assert_eq!(typed(server, line), (vec![TYPED], heard.clone()), "{line}");
    }

    // Everything in a function, although the line that calls it was typed.
    for line in [
        "function trial:go",
        "execute as Alice run function trial:go",
        "execute if function trial:go run say hi",
        "debug function trial:go",
    ] {
        assert_eq!(typed(server, line), (vec![NOT], heard.clone()), "{line}");
    }
    let mixed = typed(server, "execute if function trial:go run who");
    assert_eq!(mixed, (vec![NOT, TYPED], heard.clone()));

    // RCON, the control socket, a scheduled task, a player.
    let heard_none = vec![NOT, NOT];
    let address = || "127.0.0.1:25575".to_owned();
    let rcon = told(server, |server| {
        remote(
            server,
            crate::commands::RconOutput::new(address(), 0),
            "who",
        );
    });
    assert_eq!(rcon, (vec![NOT], heard_none.clone()), "RCON");
    let control = told(server, |server| {
        let out = crate::commands::RconOutput::control(4, false, 1);
        remote(server, out, "who");
    });
    assert_eq!(control, (vec![NOT], heard_none.clone()), "control socket");
    typed(
        server,
        "soulshale schedule add t command \"daily 04:00\" who",
    );
    let task = typed(server, "soulshale schedule run t");
    let of_task = [heard.clone(), heard_none.clone()].concat();
    assert_eq!(task, (vec![NOT], of_task.clone()), "scheduled task");
    let player = told(server, |server| types(server, &inbound, "who"));
    assert_eq!(player, (vec![NOT], Vec::new()), "player");

    // Plugins: now and queued (as the layer of Java plugins does), of a sandbox, for a program.
    // What the record they hand over claims does not count.
    assert_eq!(typed(server, "runs"), (vec![NOT, NOT], heard.clone()));
    assert_eq!(typed(server, "queues"), (vec![NOT], of_task));
    let sandboxed = told(server, |server| {
        server.handle().plugin_console("who".to_owned(), true);
    });
    assert_eq!(sandboxed, (vec![NOT], heard_none), "WebAssembly plugin");
    assert_eq!(typed(server, "program"), (vec![NOT, NOT], heard.clone()));

    // A line a handler set, also the same one: for the later handler, the command and the
    // settings only the console changes. The next line is typed again.
    let changed = vec![TYPED, NOT];
    for line in ["say hi", "who"] {
        *SET.lock().unwrap() = Some("who".to_owned());
        assert_eq!(typed(server, line), (vec![NOT], changed.clone()), "{line}");
    }
    let remote_endpoint = |server: &Server| server.config().server.backup_remote.endpoint.clone();
    *SET.lock().unwrap() = Some(endpoint.to_owned());
    assert_eq!(typed(server, "say hi"), (Vec::new(), changed));
    assert_eq!(remote_endpoint(server), "", "set by a handler's line");
    *SET.lock().unwrap() = None;
    let in_function = typed(server, "function trial:set");
    assert_eq!(in_function, (vec![NOT], heard.clone()));
    assert_eq!(remote_endpoint(server), "", "set by a function");
    assert_eq!(typed(server, "who"), (vec![TYPED], heard));
    typed(server, endpoint);
    assert_eq!(remote_endpoint(server), "https://backup.example");

    started.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
