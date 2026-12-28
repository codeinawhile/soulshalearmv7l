//! `Invocation::later`: a command's texts from a task reach the client that waits for its answer,
//! which goes out as soon as nobody holds it any more, and none of them fails afterwards.

use std::panic::{AssertUnwindSafe, catch_unwind};

use soulshale_abi::commands::{Sender, sender};
use soulshale_plugin::prelude::*;
use soulshale_plugin::{LaterReply, Owner, abi, scheduler};

use super::super::player_commands::{PLAYER, types, with_plugin};
use super::*;
use crate::commands::RconOutput;

/// What the command `takes` took, for the test to use and to drop.
static TAKEN: Mutex<Vec<LaterReply>> = Mutex::new(Vec::new());

struct Later;

impl Plugin for Later {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.command(Command::literal("takes").executes(|_, _, inv| {
            TAKEN.lock().unwrap().push(inv.later());
            Ok(1)
        }))?;
        load.command(Command::literal("panics").executes(|_, _, inv| {
            let later = inv.later();
            let panicked = catch_unwind(AssertUnwindSafe(move || {
                let _later = later;
                panic!("asked to");
            }));
            Ok(i32::from(panicked.is_err()))
        }))?;
        load.command(Command::literal("cancels").executes(|_, _, inv| {
            let later = inv.later();
            let task = scheduler::run_on(Owner::Global, 10_000, move |_| {
                later.reply(&Text::plain("never"))
            })?;
            task.cancel()?;
            Ok(1)
        }))?;
        load.command(Command::literal("works").executes(|_, _, inv| {
            inv.reply(&Text::plain("It begins"))?;
            let later = inv.later();
            scheduler::run_on(Owner::Global, 2, move |_| {
                later.reply(&Text::plain("It is done"))
            })?;
            Ok(1)
        }))?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Later>>()
}

fn taken() -> LaterReply {
    TAKEN.lock().unwrap().pop().expect("the command ran")
}

/// Runs `line` as the console whose answer has the id.
fn run(server: &mut Server, answer: u64, line: &str) {
    use soulshale_plugin_host::GlobalWorlds as _;
    use soulshale_plugin_host::api::CommandsWrite as _;

    let frame = server.frame.clone();
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut world = crate::plugins::PluginWorld(worlds.world(0).unwrap(), &*frame);
    let zero = abi::Vec3 {
        x: 0.,
        y: 0.,
        z: 0.,
    };
    let from = Sender {
        size: abi::size_of::<Sender>(),
        kind: sender::CONSOLE,
        entity: Uuid::from_u128(0),
        world: abi::WorldHandle::NONE,
        pos: zero,
        answer,
        typed: abi::commands::typed::UNKNOWN,
    };
    let ran = world.run(from.world, &from, line).unwrap();
    assert_eq!(ran.successes, 1, "{line}");
}

#[test]
fn a_command_answers_its_client_after_its_handler() {
    let name = "a_command_answers_its_client_after_its_handler";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server, inbound) = with_plugin("later-replies", "later", entry);
    let answers = Arc::clone(&server.global.systems.answers);
    let text = Text::plain("Done");
    let out = Arc::new(RconOutput::new(
        "127.0.0.1:25575".to_owned(),
        answers.new_id(),
    ));
    answers.start(&out);
    let holds = || Arc::strong_count(&out) - 1;

    // From another thread; the answer waits until the handle is dropped.
    run(&mut server, out.id(), "takes");
    let later = taken();
    assert_eq!(holds(), 1);
    std::thread::scope(|threads| {
        threads.spawn(move || {
            later.reply(&Text::plain("Half")).unwrap();
            later.reply(&Text::plain("Whole")).unwrap();
        });
    });
    assert_eq!((holds(), out.text().as_str()), (0, "Half\nWhole\n"));

    // Nothing is left of a task that panics or never runs.
    for line in ["panics", "cancels"] {
        run(&mut server, out.id(), line);
        let deadline = Instant::now() + WAIT;
        while holds() > 0 && Instant::now() < deadline {
            server.step_once();
        }
        assert_eq!(holds(), 0, "{line}");
    }

    // Beyond the server's limit the handle works without letting the client wait.
    for _ in 0..17 {
        run(&mut server, out.id(), "takes");
    }
    assert_eq!(holds(), 16);
    let beyond = taken();
    TAKEN.lock().unwrap().truncate(1);
    assert_eq!(holds(), 1);
    beyond.reply(&text).unwrap();
    drop(beyond);
    assert!(out.text().ends_with("Whole\nDone\n"), "{}", out.text());
    assert_eq!(holds(), 1, "it ended no hold of another handle");

    // The answer went out: no error, and the client gets nothing.
    answers.finish(&out);
    let late = taken();
    late.reply(&text).unwrap();
    drop(late);
    assert!(out.text().ends_with("Whole\nDone\n"), "{}", out.text());

    // No remote client, as on a server before commands 1.9.
    run(&mut server, 0, "takes");
    taken().reply(&text).unwrap();

    // A player, who then leaves.
    types(&mut server, &inbound, "takes");
    let player = taken();
    player.reply(&text).unwrap();
    drop(inbound);
    let deadline = Instant::now() + WAIT;
    while server.world_of(PLAYER).is_some() && Instant::now() < deadline {
        server.step_once();
    }
    assert_eq!(server.world_of(PLAYER), None);
    player.reply(&text).unwrap();

    // The whole way of a remote command.
    let (reply, answer) = std::sync::mpsc::channel();
    let out = RconOutput::new("127.0.0.1:25575".to_owned(), answers.new_id());
    let reply = Box::new(move |text| reply.send(text).unwrap());
    server.run_remote_command("works".to_owned(), out, reply);
    assert!(answer.try_recv().is_err(), "it waits for the task");
    let deadline = Instant::now() + WAIT;
    let mut got = None;
    while got.is_none() && Instant::now() < deadline {
        server.step_once();
        got = answer.try_recv().ok();
    }
    assert_eq!(got.as_deref(), Some("It begins\nIt is done\n"));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
