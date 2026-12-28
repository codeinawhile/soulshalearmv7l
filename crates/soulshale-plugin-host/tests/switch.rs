//! Turning native plugins off and on while the server runs, with real libraries: nothing calls
//! a plugin that is off, also not while its event handler still runs on another thread, and it
//! starts anew afterwards.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use soulshale_plugin_host::{
    Arg, ArgValue, CommandTree, EventWorlds, NoWorlds, PluginHost, Sender, Settings, Suggested,
    Switched, loader,
};

const TEST_PLUGIN: &str = "crates/soulshale-plugin-host/tests/plugins/switch";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Builds the plugins in the target directory of the other plugin tests.
fn build(packages: &[&str]) -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root().join("target"), PathBuf::from)
        .join("plugin-tests");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.current_dir(root()).args(["build", "-q"]);
    command.arg("--target-dir").arg(&target);
    for package in packages {
        command.args(["-p", package]);
    }
    assert!(command.status().expect("run cargo").success());
    match std::env::var_os("CARGO_BUILD_TARGET") {
        Some(triple) => target.join(triple).join("debug"),
        None => target.join("debug"),
    }
}

fn install(plugins: &Path, built: &Path, id: &str, library: &str, manifest: &str) {
    let package = plugins.join(id);
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("plugin.toml"), manifest).unwrap();
    let file = loader::library_file(library);
    std::fs::copy(built.join(&file), package.join(&file)).unwrap();
}

struct Test {
    dir: PathBuf,
    host: PluginHost,
    tick: u64,
}

impl Test {
    fn calls(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("calls.txt")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn forget_calls(&self) {
        let _ = std::fs::remove_file(self.dir.join("calls.txt"));
    }

    fn chat(&self, message: &str) {
        self.host.player_chat(
            EventWorlds::Own(None),
            1,
            "Alex",
            message,
            soulshale_plugin_host::ChatSignature::default(),
            &[1],
        );
    }

    fn tick(&mut self) {
        self.tick += 1;
        self.host.run_global_tasks(self.tick, &mut NoWorlds);
        self.host.finish_switches(&mut NoWorlds);
    }

    fn off(&self, id: &str) -> Result<Receiver<Switched>, String> {
        let (tx, rx) = channel();
        let reply = Box::new(move |end| tx.send(end).unwrap());
        self.host.turn_off(id, &mut NoWorlds, reply).map(|unsaved| {
            assert_eq!(unsaved, None);
            rx
        })
    }

    fn on(&self, id: &str) -> Result<Receiver<Switched>, String> {
        let (tx, rx) = channel();
        let reply = Box::new(move |end| tx.send(end).unwrap());
        self.host.turn_on(id, reply).map(|unsaved| {
            assert_eq!(unsaved, None);
            rx
        })
    }

    fn has_command(&self) -> bool {
        self.commands().iter().any(|t| t == "switchy")
    }

    /// The top-level commands of a command tree the server builds anew.
    fn commands(&self) -> Vec<String> {
        let trees = self.host.command_trees();
        trees.into_iter().map(|t| t.root.name).collect()
    }

    /// The calls a chat message makes, without its own line.
    fn chat_calls(&self, message: &str) -> Vec<String> {
        self.forget_calls();
        self.chat(message);
        self.calls().split_off(1)
    }

    /// Runs the command a tree starts with.
    fn run(&self, tree: &CommandTree) -> Option<i32> {
        let key = tree.root.executes.unwrap();
        self.host
            .execute_command(key, &Sender::default(), &tree.root.name, &[], None)
    }

    fn runs(&self, id: &str) -> bool {
        self.host.plugins().iter().any(|p| p == id)
    }

    fn list(&self) -> String {
        std::fs::read_to_string(self.dir.join("plugins/disabled-plugins.txt")).unwrap()
    }
}

/// Commands the plugin adds and removes while the server runs, and their suggestions.
fn commands_come_and_go(test: &Test) {
    let host = &test.host;
    assert!(host.take_commands_rebuild(), "hello went off");
    assert_eq!(test.commands(), ["switchy"]);
    assert!(!host.async_suggestions());

    // Added: the server appends it to its tree.
    assert_eq!(test.chat_calls("add extra"), [] as [&str; 0]);
    let late = host.late_command_trees().unwrap();
    let [extra] = late.as_slice() else {
        panic!("one late tree: {late:?}");
    };
    assert_eq!(extra.root.name, "extra");
    test.forget_calls();
    assert_eq!(test.run(extra), Some(1));
    assert_eq!(test.calls(), ["ran extra, 1 held"]);

    // Its suggestions replace the last word; offsets that are none change nothing.
    assert!(host.async_suggestions());
    let provider = extra.root.children[0].suggests.clone().unwrap();
    let suggest =
        |typed: &str| host.suggest_with_rotation(&provider, &Sender::default(), &[], typed, None);
    test.forget_calls();
    let two = Suggested {
        start: 4,
        show_all: false,
        list: vec!["two".to_owned()],
    };
    assert_eq!(suggest("one t"), two);
    assert_eq!(test.calls(), ["start InvalidArgument"; 3]);
    assert_eq!(suggest("é t").start, 3);
    assert_eq!(suggest("").start, 0);

    // Added again: it replaces the one before, which nothing reaches any more.
    test.chat("add extra");
    assert!(host.take_commands_rebuild());
    assert_eq!(test.commands(), ["switchy", "extra"]);
    test.forget_calls();
    assert_eq!(test.run(extra), None);
    assert_eq!(suggest("one t"), Suggested::default());
    assert_eq!(test.calls(), [] as [&str; 0]);

    assert_eq!(test.chat_calls("remove extra"), ["removed true"]);
    assert_eq!(test.chat_calls("remove extra"), ["removed false"]);
    assert!(host.take_commands_rebuild());
    assert_eq!(test.commands(), ["switchy"]);
    assert!(!host.async_suggestions());

    // Many times: nothing stays, in the plugin and in the server.
    assert_eq!(test.chat_calls("toggle often"), ["0 held"]);
    assert_eq!(test.commands(), ["switchy"]);

    // A command removes itself while it runs.
    test.chat("add once");
    let trees = host.command_trees();
    test.forget_calls();
    assert_eq!(test.run(&trees[1]), Some(1));
    assert_eq!(test.calls(), ["ran once, 1 held", "removed true"]);
    assert_eq!(test.commands(), ["switchy"]);

    // A name it does not get: the plugin can tell who has it.
    assert_eq!(test.chat_calls("taken"), ["[]"]);
    test.chat("add help");
    assert_eq!(
        test.chat_calls("taken"),
        ["[]"],
        "the server's one gave way"
    );
    assert_eq!(test.commands(), ["switchy", "help"]);
    test.chat("remove help");
    test.chat("add minecraft:help");
    test.chat("add help");
    let taken = r#"[TakenCommand { name: "help", owner: None, given: None }]"#;
    assert_eq!(test.chat_calls("taken"), [taken]);
    assert_eq!(test.commands(), ["switchy", "minecraft:help"]);
    test.chat("remove help");
    test.chat("remove minecraft:help");
    assert_eq!(test.chat_calls("listened switchy:own"), ["false"]);

    assert_eq!(test.chat_calls("wrong"), ["wrong Err(InvalidArgument)"; 3]);
    assert_eq!(test.commands(), ["switchy"]);

    // A development reload: the new build registers its own ones only.
    test.chat("add extra");
    assert_eq!(test.commands(), ["switchy", "extra"]);
    host.reload("switchy", &mut NoWorlds).unwrap();
    assert!(host.take_commands_rebuild());
    let trees = host.command_trees();
    assert_eq!(trees.len(), 1);
    assert_eq!(test.run(&trees[0]), Some(1));

    // It goes away with the plugin, too, and so does what its handler holds.
    test.chat("add last");
    assert_eq!(test.commands(), ["switchy", "last"]);
}

/// A plugin subscribes to another plugin's event while the server runs, and ends that again.
fn events_of_a_found_plugin(test: &mut Test) {
    const NOTHING: [&str; 0] = [];
    // The lines the plugin writes while the shop sets a price.
    let sells = |test: &Test, item: &str, price: f64| {
        let trees = test.host.command_trees();
        let shop = trees.iter().find(|t| t.root.name == "setprice").unwrap();
        let key = shop.root.children[0].children[0].executes.unwrap();
        let arg = |name: &str, value| Arg {
            name: name.to_owned(),
            value,
        };
        let args = [
            arg("item", ArgValue::Text(item.to_owned())),
            arg("price", ArgValue::Double(price)),
        ];
        test.forget_calls();
        let sender = Sender::default();
        let ran = test
            .host
            .execute_command(key, &sender, "setprice", &args, None);
        assert_eq!(ran, Some(1));
        test.calls()
    };
    let hear = "hear shop-api:changed";
    assert_eq!(sells(test, "dirt", 1.0), NOTHING);
    test.chat(hear);
    assert_eq!(sells(test, "dirt", 2.0), ["heard dirt 2", "1 held"]);

    // Only what the shop really published.
    test.forget_calls();
    let forged = test
        .host
        .fire_event("shop-api:changed", "thief", b"", false);
    assert_eq!(forged, Some(false));
    assert_eq!(test.calls(), NOTHING);

    // The other plugin is reloaded, and turned off and on: its event is still heard once.
    test.host.reload("shop-api", &mut NoWorlds).unwrap();
    assert_eq!(sells(test, "dirt", 3.0), ["heard dirt 3", "1 held"]);
    let off = test.off("shop-api").unwrap();
    test.tick();
    assert_eq!(off.try_recv().unwrap(), Switched::Off { pack: false });
    let on = test.on("shop-api").unwrap();
    test.tick();
    assert_eq!(on.try_recv().unwrap(), Switched::On { pack: false });
    assert_eq!(sells(test, "dirt", 4.0), ["heard dirt 4", "1 held"]);

    // Ended: nothing is left of it. Then again, as often as it likes.
    for _ in 0..3 {
        assert_eq!(test.chat_calls("unhear"), ["ended Some(Ok(()))", "0 held"]);
        assert_eq!(sells(test, "dirt", 5.0), NOTHING);
        test.chat(hear);
        assert_eq!(sells(test, "dirt", 6.0), ["heard dirt 6", "1 held"]);
    }

    // From inside itself: this call ends as usual, and what it holds goes after it.
    let calls = ["heard dirt 0", "ended Some(Ok(()))", "1 held"];
    assert_eq!(sells(test, "dirt", 0.0), calls);
    assert_eq!(sells(test, "dirt", 7.0), NOTHING);
    assert_eq!(test.chat_calls("unhear"), ["ended None", "0 held"]);

    // Nothing comes after `disable`, in which it cannot subscribe any more.
    test.chat(hear);
    test.forget_calls();
    let off = test.off("switchy").unwrap();
    assert_eq!(test.calls(), ["disable", "too late Err(WrongPhase)"]);
    assert_eq!(sells(test, "dirt", 8.0), NOTHING);
    test.tick();
    assert_eq!(off.try_recv().unwrap(), Switched::Off { pack: false });
    let on = test.on("switchy").unwrap();
    test.tick();
    assert_eq!(on.try_recv().unwrap(), Switched::On { pack: false });
    assert_eq!(sells(test, "dirt", 9.0), NOTHING);
    let off = test.off("shop-api").unwrap();
    test.tick();
    assert_eq!(off.try_recv().unwrap(), Switched::Off { pack: false });
}

/// Runs `f` while four threads fire the event of the shop; its result once they ended.
fn while_fired<R>(test: &mut Test, f: impl FnOnce(&mut Test) -> R) -> R {
    // No fields, in CBOR.
    const DATA: &[u8] = &[0xa0];
    let stop = AtomicBool::new(false);
    #[allow(clippy::disallowed_methods, reason = "test threads")]
    std::thread::scope(|threads| {
        for _ in 0..4 {
            let (host, stop) = (test.host.clone(), &stop);
            threads.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    host.fire_event("shop-api:changed", "shop-api", DATA, false);
                }
            });
        }
        let result = f(test);
        stop.store(true, Ordering::Relaxed);
        result
    })
}

/// Handlers end, and their plugin is turned off, while several threads fire the event.
fn events_on_several_threads(test: &mut Test) {
    while_fired(test, |test| test.chat("race shop-api:changed"));
    let all = "300 ended, 300 freed, 0 bad";
    assert_eq!(test.chat_calls("raced"), [all]);

    let (heard, end, after) = while_fired(test, |test| {
        let soon = |done: &mut dyn FnMut() -> bool| {
            (0..2_000).any(|_| {
                std::thread::sleep(Duration::from_millis(1));
                done()
            })
        };
        test.chat("keep shop-api:changed");
        let heard = soon(&mut || test.calls().iter().any(|c| c == "kept"));
        let off = test.off("switchy");
        let mut end = None;
        soon(&mut || {
            test.tick();
            end = off.as_ref().ok().and_then(|off| off.try_recv().ok());
            end.is_some()
        });
        test.forget_calls();
        std::thread::sleep(Duration::from_millis(50));
        (heard, end, test.calls())
    });
    assert!(heard);
    assert_eq!(end, Some(Switched::Off { pack: false }));
    assert_eq!(after, [] as [&str; 0], "nothing after it is off");
    let on = test.on("switchy").unwrap();
    test.tick();
    assert_eq!(on.try_recv().unwrap(), Switched::On { pack: false });
}

#[test]
fn a_native_plugin_is_turned_off_and_on() {
    let built = build(&[
        "soulshale-switch-plugin",
        "soulshale-example-hello",
        "soulshale-example-generator",
        "soulshale-example-shop-api",
    ]);
    let dir = std::env::temp_dir().join(format!("soulshale-switch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plugins = dir.join("plugins");
    let manifest =
        |folder: &str| std::fs::read_to_string(root().join(folder).join("plugin.toml")).unwrap();
    let switchy = manifest(TEST_PLUGIN);
    install(
        &plugins,
        &built,
        "switchy",
        "soulshale_switch_plugin",
        &switchy,
    );
    let hello = format!("{}\ndepends = [\"switchy\"]\n", manifest("examples/hello"));
    install(&plugins, &built, "hello", "soulshale_example_hello", &hello);
    let generator = manifest("examples/generator");
    install(
        &plugins,
        &built,
        "generator",
        "soulshale_example_generator",
        &generator,
    );
    let shop = manifest("examples/shop-api");
    let library = "soulshale_example_shop_api";
    install(&plugins, &built, "shop-api", library, &shop);
    std::fs::write(
        plugins.join("disabled-plugins.txt"),
        "native:generator\nnative:shop-api\nwasm:gone\n",
    )
    .unwrap();
    // SAFETY: this binary has one test, and no other thread runs yet.
    unsafe { std::env::set_var("SOULSHALE_SWITCH_OUT", &dir) };
    let settings = || Settings {
        enabled: true,
        data_version: 1,
        development: true,
        required: vec!["Switchy".to_owned()],
        server_commands: ["help", "minecraft:help"].map(str::to_owned).to_vec(),
        ..Settings::default()
    };
    let mut test = Test {
        host: PluginHost::load(&plugins, settings()),
        dir,
        tick: 0,
    };
    test.host.enable_all(&mut NoWorlds);
    assert!(test.runs("switchy") && test.runs("hello") && !test.runs("generator"));
    test.tick();
    assert_eq!(test.calls(), ["load 1", "enable", "task"]);

    // Another plugin needs it.
    let needed = test.off("switchy").unwrap_err();
    assert!(needed.contains("Hello"), "{needed}");
    let hello = test.off("hello").unwrap();
    test.tick();
    assert_eq!(hello.try_recv().unwrap(), Switched::Off { pack: false });

    let shop = test.on("shop-api").unwrap();
    test.tick();
    assert_eq!(shop.try_recv().unwrap(), Switched::On { pack: false });
    events_of_a_found_plugin(&mut test);
    events_on_several_threads(&mut test);

    commands_come_and_go(&test);

    // Turned off while its handler runs on another thread.
    test.forget_calls();
    let slow = {
        let host = test.host.clone();
        #[allow(clippy::disallowed_methods, reason = "a test thread")]
        std::thread::spawn(move || {
            host.player_chat(
                EventWorlds::Own(None),
                1,
                "Alex",
                "slow",
                soulshale_plugin_host::ChatSignature::default(),
                &[1],
            );
        })
    };
    while test.calls().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let off = test.off("switchy").unwrap();
    test.chat("hi");
    test.tick();
    assert_eq!(test.calls(), ["chat slow", "disable", "dropped last"]);
    assert!(off.try_recv().is_err(), "the handler still runs");
    assert!(test.on("switchy").is_err(), "it has not ended yet");
    assert_eq!(test.commands(), [] as [&str; 0]);
    std::fs::write(test.dir.join("go"), "").unwrap();
    slow.join().unwrap();
    test.tick();
    assert_eq!(off.try_recv().unwrap(), Switched::Off { pack: false });
    test.chat("hi");
    test.tick();
    let calls = ["chat slow", "disable", "dropped last", "slow ended"];
    assert_eq!(test.calls(), calls);
    assert_eq!(test.off("switchy").unwrap_err(), "it is off already");
    let entry = test.host.list().into_iter().find(|e| e.name == "Switchy");
    assert!(entry.is_some_and(|e| !e.enabled && e.reason.contains("turned off")));
    test.host.review_required();
    assert_eq!(test.host.missing_required().len(), 1);
    assert!(test.list().contains("native:switchy\n"));
    assert!(test.list().contains("wasm:gone\n"));

    // It stays off at the next start, and what needs it does not start.
    let next = PluginHost::load(&test.dir.join("plugins"), settings());
    assert_eq!(next.plugins(), [] as [String; 0]);
    drop(next);
    let hello = test.on("hello").unwrap_err();
    assert!(hello.contains("switchy"), "{hello}");

    // On again: a fresh copy, whose statics start anew.
    test.forget_calls();
    let on = test.on("switchy").unwrap();
    assert_eq!(test.calls(), ["load 1"]);
    test.tick();
    assert_eq!(on.try_recv().unwrap(), Switched::On { pack: false });
    test.chat("hi");
    test.tick();
    assert_eq!(test.calls(), ["load 1", "enable", "chat hi", "task"]);
    assert!(test.has_command());
    assert!(!test.list().contains("native:switchy"));
    test.host.review_required();
    assert_eq!(test.host.missing_required(), []);
    let hello = test.on("hello").unwrap();
    test.tick();
    assert_eq!(hello.try_recv().unwrap(), Switched::On { pack: false });

    // A crashed one starts again.
    test.chat("crash");
    test.tick();
    assert!(!test.runs("switchy"));
    test.forget_calls();
    let on = test.on("switchy").unwrap();
    test.tick();
    test.tick();
    assert_eq!(on.try_recv().unwrap(), Switched::On { pack: false });
    assert_eq!(test.calls()[..2], ["load 1", "enable"]);

    // World generation is read at the start only.
    let generator = test.on("generator").unwrap();
    test.tick();
    let end = generator.try_recv().unwrap();
    assert!(matches!(end, Switched::NextStart(_)), "{end:?}");
    assert!(!test.runs("generator") && !test.list().contains("native:generator"));

    test.host.disable_all(&mut NoWorlds);
    let _ = std::fs::remove_dir_all(&test.dir);
}
