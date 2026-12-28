//! The console's lines reach a plugin (`SERVER_LOG`): the server's lines about issued commands are
//! marked, whoever issued them, and the plugin's own lines stay away.

use soulshale_plugin::{
    Command, Concurrent, ConcurrentPlugin, Ctx, Load, NewProgram, OpenProgram, event, raw,
};
use soulshale_plugin_host::server_log;

use super::*;

/// The lines the plugin got: its id, whether it is about a command, the text.
static LINES: Mutex<Vec<(String, bool, String)>> = Mutex::new(Vec::new());
static PROGRAM: Mutex<Option<OpenProgram>> = Mutex::new(None);

struct Panel;

impl ConcurrentPlugin for Panel {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.command(Command::literal("speak").executes(|_, ctx, _| {
            soulshale_plugin::info!("mine");
            let mut world = None;
            raw::worlds::list(&mut |w: &WorldHandle| world = world.or(Some(*w)))?;
            let program = PROGRAM.lock().unwrap();
            let sender = program.as_ref().expect("the program").sender();
            ctx.world(world.expect("a world"))
                .run_command(sender, "time query daytime")?;
            Ok(1)
        }))?;
        load.on::<event::ServerLog>().handle(|_, _, e| {
            for line in e.lines() {
                let line = (
                    line.plugin().to_owned(),
                    line.is_command(),
                    line.text().to_owned(),
                );
                LINES.lock().unwrap().push(line);
            }
            Ok(())
        })?;
        Ok(Self)
    }

    fn enable(&self, _ctx: &Ctx<'_>) -> soulshale_plugin::Result<()> {
        *PROGRAM.lock().unwrap() = Some(NewProgram::new("Agent").open()?);
        Ok(())
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Panel>>()
}

/// Gives every line to the plugins, as the server's logger does.
struct Tap;

impl log::Log for Tap {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        if server_log::wanted() {
            server_log::push(server_log::Line {
                level: record.level(),
                command: record.target() == server_log::COMMAND_TARGET,
                address: false,
                text: record.args().to_string(),
            });
        }
    }

    fn flush(&self) {}
}

#[test]
fn a_plugin_gets_the_console_with_its_commands_marked() {
    if !own_process::is_own(
        module_path!(),
        "a_plugin_gets_the_console_with_its_commands_marked",
    ) {
        return;
    }
    log::set_logger(&Tap).expect("the only logger");
    log::set_max_level(log::LevelFilter::Info);
    let (dir, mut server, inbound) = player_commands::with_plugin("log-lines", "panel", entry);
    player_commands::types(&mut server, &inbound, "speak");
    log::info!("Customer issued server command: /only-said");
    log::warn!("the last line");
    let last = |lines: &[(String, bool, String)]| lines.iter().any(|l| l.2 == "the last line");
    let start = soulshale_platform::time::now();
    while !last(&LINES.lock().unwrap()) {
        assert!(start.elapsed().as_secs() < 60, "no lines");
        soulshale_platform::thread::sleep(std::time::Duration::from_millis(5));
    }
    let lines = LINES.lock().unwrap().clone();
    let commands: Vec<&str> = lines.iter().filter(|l| l.1).map(|l| &*l.2).collect();
    assert_eq!(
        commands,
        [
            "Customer issued server command: /speak",
            "[panel] Agent issued server command: /time query daytime",
        ]
    );
    assert!(
        lines
            .iter()
            .all(|l| l.0 != "panel" && !l.2.contains("mine")),
        "{lines:?}"
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
