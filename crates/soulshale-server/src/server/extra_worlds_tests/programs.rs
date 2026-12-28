//! A program a plugin runs commands for (`commands.open_sender`): it never has more rights than
//! its plugin gives it, every line it had accepted ends once, and after the last output nothing
//! calls the plugin any more.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use soulshale_plugin::slots::Permission;
use soulshale_plugin::{
    Command, Concurrent, ConcurrentPlugin, Ctx, ErrorCode, LaterReply, Load, NewProgram,
    OpenProgram, Program, ProgramOutput, Sender, Text, event, raw,
};
use soulshale_plugin_host::{PluginHost, Switched};

use super::*;

/// The program the lines of [`run`] are run for, and the line and the answer.
static PROGRAM: Mutex<Option<OpenProgram>> = Mutex::new(None);
static LINE: Mutex<String> = Mutex::new(String::new());
static ANSWER: Mutex<Option<soulshale_plugin::Result<Ran>>> = Mutex::new(None);
/// The nodes the program has, and those that are answered at all.
static ALLOWED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static OUTPUTS: Mutex<Vec<ProgramOutput>> = Mutex::new(Vec::new());
/// Who ran `open`, and how often `closed` ran.
static OPENED: Mutex<Vec<Sender>> = Mutex::new(Vec::new());
static CLOSED: AtomicU32 = AtomicU32::new(0);
/// How many unknown commands were reported.
static UNKNOWN: AtomicU32 = AtomicU32::new(0);
/// The hold of the command `hold`.
static HOLD: AtomicU64 = AtomicU64::new(0);
/// The names of the programs that changed a game rule or the difficulty, `None` for others.
static CHANGED: Mutex<Vec<Option<String>>> = Mutex::new(Vec::new());
/// What the command `later` took.
static LATER: Mutex<Option<LaterReply>> = Mutex::new(None);
/// The next spawn runs [`LINE`] and then closes the program.
static ON_SPAWN: Mutex<Option<bool>> = Mutex::new(None);
/// Whether the plugin's `disable` ran, and how many calls came after it.
static DISABLED: AtomicBool = AtomicBool::new(false);
static AFTER: AtomicU32 = AtomicU32::new(0);
/// How often a permission was asked, and how often with one of the server's locks held.
static ASKED: AtomicU32 = AtomicU32::new(0);
static LOCKED: AtomicU32 = AtomicU32::new(0);
static GLOBAL: OnceLock<Arc<crate::server::Global>> = OnceLock::new();

type Ran = soulshale_abi::commands::CommandResult;

struct Panel;

fn run_line(ctx: &Ctx<'_>) {
    let sender = PROGRAM.lock().unwrap().as_ref().map(OpenProgram::sender);
    let Some(sender) = sender else { return };
    let line = LINE.lock().unwrap().clone();
    let mut world = None;
    let listed = raw::worlds::list(&mut |w: &WorldHandle| {
        if w.index == 0 {
            world = Some(*w);
        }
    });
    listed.expect("the worlds");
    let ran = ctx.world(world.unwrap()).run_command(sender, &line);
    *ANSWER.lock().unwrap() = Some(ran);
}

impl ConcurrentPlugin for Panel {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.command(Command::literal("drive").executes(|_, ctx, _| {
            run_line(ctx);
            Ok(1)
        }))?;
        load.command(Command::literal("open").programs().executes(|_, _, call| {
            let sender = call.sender();
            if let Sender::Program(program) = sender {
                assert_eq!(program.name()?, "Agent");
                assert!(program.has_permission("soulshale.program.open")?);
                assert!(!program.has_permission("nobody.has.this")?);
            }
            call.reply(&Text::plain("opened"))?;
            OPENED.lock().unwrap().push(sender);
            Ok(3)
        }))?;
        load.command(Command::literal("closed").executes(|_, _, _| {
            CLOSED.fetch_add(1, Ordering::SeqCst);
            Ok(1)
        }))?;
        load.command(Command::literal("hold").programs().executes(|_, _, call| {
            if let Sender::Program(program) = call.sender() {
                let hold = raw::commands::hold_answer(program.id())?;
                HOLD.store(hold, Ordering::SeqCst);
            }
            Ok(1)
        }))?;
        load.command(Command::literal("later").programs().executes(|_, _, call| {
            *LATER.lock().unwrap() = Some(call.later());
            Ok(1)
        }))?;
        // As the Open Bukkit Layer marks the commands of Java plugins.
        let layer = Command::literal("layer").requires("openbukkit.command:layer");
        load.command(layer.programs().executes(|_, _, _| Ok(1)))?;
        load.on::<event::UnknownCommand>().handle(|_, _, _| {
            UNKNOWN.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })?;
        load.on::<event::GameRuleChange>()
            .nested()
            .handle(|_, _, e| {
                let name = e.by_program().map(Program::name).transpose()?;
                CHANGED.lock().unwrap().push(name);
                Ok(())
            })?;
        load.on::<event::DifficultyChange>()
            .nested()
            .handle(|_, _, e| {
                let name = e.by_program().map(Program::name).transpose()?;
                CHANGED.lock().unwrap().push(name);
                Ok(())
            })?;
        load.on::<event::EntitySpawn>().handle(|_, ctx, _| {
            let Some(close) = ON_SPAWN.lock().unwrap().take() else {
                return Ok(());
            };
            run_line(ctx);
            if close {
                drop(PROGRAM.lock().unwrap().take());
            }
            Ok(())
        })?;
        Ok(Self)
    }

    fn enable(&self, _ctx: &Ctx<'_>) -> soulshale_plugin::Result<()> {
        DISABLED.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn disable(&self, _ctx: &Ctx<'_>) -> soulshale_plugin::Result<()> {
        DISABLED.store(true, Ordering::SeqCst);
        let refused = program(4).open().map(drop).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::WrongPhase);
        Ok(())
    }
}

fn called() {
    if DISABLED.load(Ordering::SeqCst) {
        AFTER.fetch_add(1, Ordering::SeqCst);
    }
}

/// Whether the caller holds none of the server's locks that a plugin's answer could meet: other
/// threads hold them for moments only.
fn no_lock_is_held() -> bool {
    let Some(global) = GLOBAL.get() else {
        return true;
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if global.systems.commands.try_write().is_ok() {
            return soulshale_plugin_host::lockcheck::held().is_empty();
        }
        soulshale_platform::thread::sleep(Duration::from_millis(1));
    }
    false
}

fn program(level: u8) -> NewProgram {
    NewProgram::new("Agent")
        .level(level)
        .permission(|node| {
            called();
            ASKED.fetch_add(1, Ordering::SeqCst);
            if !no_lock_is_held() {
                LOCKED.fetch_add(1, Ordering::SeqCst);
            }
            let allowed = ALLOWED.lock().unwrap();
            let denied = |a: &String| a.strip_prefix('-') == Some(node);
            if node == "nobody.has.this" || allowed.iter().any(denied) {
                Permission::Deny
            } else if allowed.iter().any(|a| a == node || a == "*") {
                Permission::Allow
            } else {
                Permission::Undefined
            }
        })
        .output(|output| {
            called();
            OUTPUTS.lock().unwrap().push(output);
        })
}

/// Opens the program of [`run`] at `level` with the nodes `allowed` (`*` for all, `-` before a
/// denied one).
fn open(level: u8, allowed: &[&str]) -> Program {
    allow(allowed);
    let opened = program(level).open().expect("it opens");
    let program = opened.program();
    *PROGRAM.lock().unwrap() = Some(opened);
    OUTPUTS.lock().unwrap().clear();
    program
}

fn allow(allowed: &[&str]) {
    *ALLOWED.lock().unwrap() = allowed.iter().map(|&a| a.to_owned()).collect();
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Panel>>()
}

/// A server with the plugin and the function `trial:go`, which runs both commands.
fn started(name: &str, toml: &str) -> (PathBuf, Server, PluginHost) {
    let dir = new_dir(name);
    let functions = dir.join("world/datapacks/trial/data/trial/function");
    fs::create_dir_all(&functions).unwrap();
    let meta = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
    fs::write(dir.join("world/datapacks/trial/pack.mcmeta"), meta).unwrap();
    fs::write(functions.join("go.mcfunction"), "closed\nopen\n").unwrap();
    let mut server = start_in(&dir, toml);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"panel\"\nname = \"panel\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"panel\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("panel", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, Switched::On { pack: false });
    drop(std::panic::take_hook());
    assert!(GLOBAL.set(server.global.clone()).is_ok());
    server.step_once();
    (dir, server, host)
}

/// Ticks until `done`.
fn step_until(server: &mut Server, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(
            !DISABLED.load(Ordering::SeqCst),
            "{what}: the plugin stopped"
        );
        assert!(Instant::now() < deadline, "{what}: {:?}", outputs());
        server.step_once();
    }
}

fn outputs() -> Vec<ProgramOutput> {
    OUTPUTS.lock().unwrap().clone()
}

fn dones() -> usize {
    let outputs = OUTPUTS.lock().unwrap();
    let done = |o: &&ProgramOutput| matches!(o, ProgramOutput::Done { .. });
    outputs.iter().filter(done).count()
}

fn is_closed() -> bool {
    matches!(OUTPUTS.lock().unwrap().last(), Some(ProgramOutput::Closed))
}

/// Runs `line` for the program, on the command of a console.
fn drive(server: &mut Server, line: &str) -> soulshale_plugin::Result<Ran> {
    line.clone_into(&mut LINE.lock().unwrap());
    server.run_console_command("drive");
    let answer = ANSWER.lock().unwrap().take();
    answer.unwrap_or_else(|| panic!("`{line}` was not run"))
}

/// [`drive`] and its only `DONE`: what it answered then.
fn run(server: &mut Server, line: &str) -> Ran {
    OUTPUTS.lock().unwrap().clear();
    let answer = drive(server, line).unwrap_or_else(|e| panic!("`{line}`: {e}"));
    step_until(server, line, || dones() > 0);
    for _ in 0..2 {
        server.step_once();
    }
    assert_eq!(dones(), 1, "`{line}`");
    let outputs = outputs();
    let Some(ProgramOutput::Done {
        result,
        truncated: false,
        unfinished: false,
        not_run: false,
        ..
    }) = outputs.last()
    else {
        panic!("`{line}`: {outputs:?}");
    };
    assert_eq!(result.parsed, answer.parsed, "`{line}`");
    *result
}

fn parses(server: &mut Server, line: &str) -> bool {
    let ran = run(server, line);
    assert!(ran.parsed != 0 || ran.successes == 0, "`{line}`");
    ran.parsed != 0
}

fn opened() -> Vec<Sender> {
    std::mem::take(&mut *OPENED.lock().unwrap())
}

fn end(dir: &Path, server: Server) {
    server.shutdown();
    assert_eq!(AFTER.load(Ordering::SeqCst), 0, "calls after `disable`");
    assert!(ASKED.load(Ordering::SeqCst) > 0);
    assert_eq!(LOCKED.load(Ordering::SeqCst), 0, "asked under a lock");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_program_has_never_more_rights_than_its_plugin_gives() {
    if !own_process::is_own(
        module_path!(),
        "a_program_has_never_more_rights_than_its_plugin_gives",
    ) {
        return;
    }
    let toml = "[commands]\nblocked = [\"weather\"]\n";
    let (dir, mut started, _) = started("program-rights", toml);
    let server = &mut started;
    let _inbound = server.join_unread("Alice", 1, None, 2);
    server.step_until_held(WorldId(0), 1);
    server.run_console_command("soulshale schedule add own command \"daily 04:00\" say own");
    server.step_once();

    // Its level and its nodes.
    open(0, &[]);
    let time = "time query gametime";
    assert!(!parses(server, time), "level 0");
    allow(&["minecraft.command.time"]);
    assert_eq!(run(server, time).successes, 1, "the node");
    open(4, &["-minecraft.command.time"]);
    assert!(!parses(server, time), "denied for an operator");
    allow(&[]);
    assert!(parses(server, time), "an operator");

    // Selectors need level 2.
    let selector = "execute as @e run list";
    for level in [0, 1, 2] {
        open(
            level,
            &["minecraft.command.execute", "minecraft.command.list"],
        );
        assert_eq!(parses(server, selector), level == 2, "level {level}");
    }

    // Commands of plugins: only trees with the flag, and only with the node itself.
    let agent = open(4, &[]);
    let as_entity = "execute as @e[type=player] run open";
    for line in ["open", as_entity, "closed"] {
        assert!(!parses(server, line), "`{line}` at level 4");
    }
    allow(&["*"]);
    for line in ["closed", "execute as @e run closed"] {
        assert!(!parses(server, line), "`{line}` with every node");
    }
    let is_agent = |senders: Vec<Sender>| {
        assert_eq!(senders.len(), 1);
        matches!(senders[0], Sender::Program(p) if p == agent)
    };
    for line in ["open", as_entity] {
        let ran = run(server, line);
        let got = (ran.successes, ran.result);
        assert_eq!(got, (1, 3), "`{line}`: {:?}", outputs());
        assert!(is_agent(opened()), "`{line}`");
        let text = |o: &ProgramOutput| matches!(o, ProgramOutput::Message { text, .. } if text.as_str() == "opened");
        assert!(outputs().iter().any(text), "its answer");
    }
    // The layer's own nodes hide its commands from players only; nobody gives them.
    open(0, &["-openbukkit.command:layer"]);
    assert!(!parses(server, "layer"), "not granted");
    allow(&["soulshale.program.layer", "-openbukkit.command:layer"]);
    assert_eq!(run(server, "layer").successes, 1, "granted");
    // Its changes of the world's rules carry its name, those of the console none.
    allow(&["*"]);
    for line in ["gamerule minecraft:keep_inventory true", "difficulty hard"] {
        let ran = run(server, line);
        assert_eq!(ran.successes, 1, "`{line}`: {:?}", outputs());
    }
    server.run_console_command("difficulty easy");
    server.step_once();
    let agent_name = Some("Agent".to_owned());
    let changed = std::mem::take(&mut *CHANGED.lock().unwrap());
    assert_eq!(changed, [agent_name.clone(), agent_name, None]);
    let locale = |id| soulshale_plugin::Player::new(Uuid::from_u128(id)).locale();
    assert_eq!(locale(1).unwrap().as_deref(), Some("en_us"));
    assert_eq!(locale(2).unwrap_err().code(), ErrorCode::NotFound);
    // An unknown command of a program is not reported as one of the console.
    UNKNOWN.store(0, Ordering::SeqCst);
    assert!(!parses(server, "nosuchcommand"));
    assert_eq!(UNKNOWN.load(Ordering::SeqCst), 0, "a program's");
    server.run_console_command("nosuchcommand");
    assert_eq!(UNKNOWN.load(Ordering::SeqCst), 1, "the console's");
    let agent = open(4, &["*"]);
    let is_agent = |senders: Vec<Sender>| {
        assert_eq!(senders.len(), 1);
        matches!(senders[0], Sender::Program(p) if p == agent)
    };

    // A function's lines are not checked again, but `closed` would take it for the console. It
    // knows the commands since the reload: the plugin came after it.
    server.run_console_command("reload");
    let deadline = Instant::now() + WAIT;
    while opened().is_empty() {
        assert!(Instant::now() < deadline, "the function loads");
        server.step_once();
        server.run_console_command("function trial:go");
    }
    assert_ne!(CLOSED.swap(0, Ordering::SeqCst), 0, "for the console");
    assert_eq!(run(server, "function trial:go").parsed, 1);
    assert!(is_agent(opened()), "in a function");
    assert_eq!(CLOSED.load(Ordering::SeqCst), 0);

    // What no program may, whatever its plugin says.
    for line in [
        "weather rain",
        "minecraft:weather rain",
        "execute run weather rain",
    ] {
        assert!(!parses(server, line), "`{line}` is blocked");
    }
    let endpoint = "backup.remote.endpoint https://backup.example";
    for line in [
        &*format!("soulshale config set {endpoint}"),
        "soulshale schedule add t command \"daily 04:00\" say hi",
        "soulshale schedule run own",
        "soulshale schedule remove own",
    ] {
        run(server, line);
    }
    let config = server.config();
    assert_eq!(config.server.backup_remote.endpoint, "");
    assert!(config.schedule.task("t").is_none());
    assert!(config.schedule.task("own").is_some());
    run(
        server,
        "soulshale schedule add a announce \"daily 04:00\" Hello",
    );
    assert!(server.config().schedule.task("a").is_some(), "no command");

    drop(PROGRAM.lock().unwrap().take());
    end(&dir, started);
}

/// Held answers and other worlds: `DONE` comes once they are through, or after five seconds.
fn done_waits_for_all_of_a_line(name: &str, toml: &str) {
    let (dir, mut started, _) = started(name, toml);
    let server = &mut started;
    open(4, &["*"]);

    let ran = run(server, "execute in minecraft:the_nether run open");
    assert_eq!((ran.successes, ran.result), (1, 3), "with the other world");
    assert_eq!(opened().len(), 1);

    let release = || raw::commands::release_answer(HOLD.load(Ordering::SeqCst));
    OUTPUTS.lock().unwrap().clear();
    assert_eq!(drive(server, "hold").unwrap().successes, 1);
    let busy = drive(server, "open").unwrap_err();
    assert_eq!(busy.code(), ErrorCode::Limit);
    for _ in 0..5 {
        server.step_once();
    }
    assert_eq!((dones(), opened().len()), (0, 0));
    release().unwrap();
    step_until(server, "released", || dones() == 1);
    let last = outputs().pop();
    assert!(
        matches!(last, Some(ProgramOutput::Done { result, unfinished: false, .. })
            if result.successes == 1),
        "{last:?}"
    );

    OUTPUTS.lock().unwrap().clear();
    let begun = Instant::now();
    drive(server, "hold").unwrap();
    step_until(server, "five seconds", || dones() == 1);
    assert!(begun.elapsed() >= Duration::from_secs(5));
    let last = outputs().pop();
    assert!(
        matches!(
            last,
            Some(ProgramOutput::Done {
                unfinished: true,
                ..
            })
        ),
        "{last:?}"
    );
    assert_eq!(drive(server, "open").unwrap().successes, 1, "the next");
    assert_eq!(release().unwrap_err().code(), ErrorCode::NotFound);
    step_until(server, "the next one's end", || dones() == 2);

    // The SDK's handle holds it too; its text comes before the `DONE` it lets go.
    OUTPUTS.lock().unwrap().clear();
    drive(server, "later").unwrap();
    for _ in 0..5 {
        server.step_once();
    }
    assert_eq!(outputs().len(), 0, "{:?}", outputs());
    let later = LATER.lock().unwrap().take().expect("it ran");
    later.reply(&Text::plain("worked")).unwrap();
    drop(later);
    step_until(server, "the handle's end", || dones() == 1);
    let got = outputs();
    assert!(
        matches!(&got[..], [
            ProgramOutput::Message { text, late: false, .. },
            ProgramOutput::Done { unfinished: false, .. },
        ] if text.as_str() == "worked"),
        "{got:?}"
    );

    // What an event runs waits for its turn, and is accepted before.
    opened();
    OUTPUTS.lock().unwrap().clear();
    spawn(server, "open", false);
    step_until(server, "its turn", || dones() == 1);
    let last = outputs().pop();
    assert!(
        matches!(last, Some(ProgramOutput::Done { result, not_run: false, .. })
            if result.successes == 1),
        "{last:?}"
    );
    assert_eq!(opened().len(), 1);
    drop(PROGRAM.lock().unwrap().take());
    step_until(server, "closed", is_closed);
    end(&dir, started);
}

/// Runs `line` for the program in the event of a spawn, where it has to wait, and closes the
/// program there.
fn spawn(server: &mut Server, line: &str, close: bool) {
    line.clone_into(&mut LINE.lock().unwrap());
    *ON_SPAWN.lock().unwrap() = Some(close);
    server.run_console_command("summon minecraft:armor_stand 0 100 0");
    step_until(server, "the spawn", || ON_SPAWN.lock().unwrap().is_none());
    let answer = ANSWER.lock().unwrap().take().expect("it ran");
    assert_eq!(answer.expect("accepted").parsed, 1);
}

#[test]
fn done_waits_for_all_of_a_line_in_one_thread() {
    if !own_process::is_own(module_path!(), "done_waits_for_all_of_a_line_in_one_thread") {
        return;
    }
    done_waits_for_all_of_a_line("program-done", "");
}

#[test]
fn done_waits_for_all_of_a_line_in_parallel_worlds() {
    if !own_process::is_own(
        module_path!(),
        "done_waits_for_all_of_a_line_in_parallel_worlds",
    ) {
        return;
    }
    let toml = "[performance.tick]\nparallel-dimensions = true\n";
    done_waits_for_all_of_a_line("program-done-parallel", toml);
}

/// The flags `unfinished` and `not_run` of the only `DONE`, right before `CLOSED`.
fn ended() -> (bool, bool) {
    let outputs = outputs();
    let [
        ..,
        ProgramOutput::Done {
            unfinished,
            not_run,
            ..
        },
        ProgramOutput::Closed,
    ] = &outputs[..]
    else {
        panic!("{outputs:?}");
    };
    assert_eq!(dones(), 1);
    (*unfinished, *not_run)
}

#[test]
fn a_closed_program_gets_its_last_calls_before_disable() {
    if !own_process::is_own(
        module_path!(),
        "a_closed_program_gets_its_last_calls_before_disable",
    ) {
        return;
    }
    let (dir, mut started, host) = started("program-close", "");
    let server = &mut started;

    // While a line waits: it does not run.
    open(4, &["*"]);
    spawn(server, "open", true);
    step_until(server, "closed", is_closed);
    assert_eq!(ended(), (false, true));
    for _ in 0..4 {
        server.step_once();
    }
    assert_eq!(opened().len(), 0);
    assert_eq!(outputs().len(), 2, "nothing after `CLOSED`");

    // While one runs: a hold on it ended with it.
    open(4, &["*"]);
    drive(server, "hold").unwrap();
    let hold = HOLD.load(Ordering::SeqCst);
    drop(PROGRAM.lock().unwrap().take());
    step_until(server, "closed", is_closed);
    assert_eq!(ended(), (true, false));
    assert!(raw::commands::release_answer(hold).is_err());

    // The server closes what is open before `disable`: at a reload, when the plugin is turned
    // off, and when the server stops.
    open(4, &["*"]);
    drive(server, "hold").unwrap();
    host.reload_linked("panel", entry, &mut lent::LentWorlds::new(server))
        .expect("it reloads");
    drop(std::panic::take_hook());
    assert_eq!(ended(), (true, false));
    drop(PROGRAM.lock().unwrap().take());
    server.step_once();

    open(4, &["*"]);
    drive(server, "hold").unwrap();
    let mut worlds = lent::LentWorlds::new(server);
    let off = host.turn_off("panel", &mut worlds, Box::new(|_| ()));
    off.expect("it is turned off");
    drop(worlds);
    assert!(DISABLED.load(Ordering::SeqCst));
    assert_eq!(ended(), (true, false));
    assert!(program(0).open().is_err());
    end(&dir, started);
}

#[test]
fn the_stop_of_the_server_closes_a_program() {
    if !own_process::is_own(module_path!(), "the_stop_of_the_server_closes_a_program") {
        return;
    }
    let (dir, mut server, _) = started("program-stop", "");
    open(4, &["*"]);
    drive(&mut server, "hold").unwrap();
    end(&dir, server);
    assert!(DISABLED.load(Ordering::SeqCst));
    assert_eq!(ended(), (true, false));
}
