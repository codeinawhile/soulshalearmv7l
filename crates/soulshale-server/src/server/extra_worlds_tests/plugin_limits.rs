//! What a sandboxed plugin may not do holds for what it leaves behind to run later too, and
//! `commands.blocked` for the plugin calls that do the same as a command.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use soulshale_abi::hosting::ChildPlugin;
use soulshale_abi::{Str, size_of, status};
use soulshale_base::BlockPos;
use soulshale_plugin::{Command, Load, Owner, Plugin, World, raw, run_console, scheduler};
use soulshale_plugin_host::api::AdvancementsGlobal as _;
use soulshale_plugin_host::api::{NetworkGlobal, ServerGlobal, run_sandboxed};
use soulshale_plugin_host::{
    GlobalWorlds as _, MANAGER_SERVICE, ManagerRequest, ManagerTable, Switched,
};
use soulshale_protocol::packets::play::serverbound::{
    AcceptTeleportation, ChatCommand, Hand, PlayerLoaded, SetCommandBlock, SetCreativeModeSlot,
    SetStructureBlock, TestInstanceBlockAction, TestInstanceData, UseItemOn,
};
use soulshale_protocol::sets::ServerboundPlay;
use soulshale_protocol::{Inbound, InboundSender};

use super::*;

#[path = "plugin_switching.rs"]
mod plugin_switching;

/// How often the command of the plugin that runs others ran.
static MANAGED: AtomicU32 = AtomicU32::new(0);

/// How often the thread of `/apart` ended.
static APART: AtomicU32 = AtomicU32::new(0);

/// Whether [`Layer`] runs another plugin: its commands are refused to that one then.
static HOSTS: AtomicBool = AtomicBool::new(true);

/// What a sandboxed plugin may not do.
const MANAGE: &str = "soulshale config set plugins.required [\"guest\"]";

/// A plugin that runs another one in a sandbox and has a command to manage it, and two whose
/// work goes on after they returned.
struct Layer;

impl Plugin for Layer {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.command(Command::literal("sandboxes").executes(|_, _, _| {
            MANAGED.fetch_add(1, Ordering::Relaxed);
            Ok(1)
        }))?;
        load.command(Command::literal("manager").executes(|_, _, _| {
            soulshale_plugin::provide_service(MANAGER_SERVICE, 1, &MANAGER)?;
            Ok(1)
        }))?;
        load.command(Command::literal("later").executes(|_, _, _| {
            let world = World::find("world")?;
            scheduler::run_on(Owner::World(world.0), 1, |_| run_console(MANAGE))?;
            Ok(1)
        }))?;
        load.command(Command::literal("apart").executes(|_, _, _| {
            soulshale_platform::thread::named("apart".to_owned())
                .spawn(|| {
                    run_console(MANAGE).expect("the server takes the line");
                    APART.fetch_add(1, Ordering::Relaxed);
                })
                .expect("the thread starts");
            Ok(1)
        }))?;
        if !HOSTS.load(Ordering::Relaxed) {
            return Ok(Self);
        }
        let guest = ChildPlugin {
            size: size_of::<ChildPlugin>(),
            id: Str::new("guest"),
            name: Str::new("guest"),
            version: Str::new("1"),
            description: Str::EMPTY,
            authors: Str::EMPTY,
            website: Str::EMPTY,
            group: Str::EMPTY,
            flags: 0,
            sha256: Str::EMPTY,
        };
        // SAFETY: the record and its strings live during the call.
        unsafe { raw::hosting::add_child(&guest) }?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Layer>>()
}

/// Runs `line` as a plugin's console command, and what it left behind for the next ticks.
fn run(server: &mut Server, sandboxed: bool, line: &str) {
    server.handle().plugin_console(line.to_owned(), sandboxed);
    for _ in 0..4 {
        server.step_once();
    }
}

/// A server in `dir` with the plugin [`Layer`].
fn start_with_layer(dir: &Path, packs: VanillaPack) -> Server {
    let mut server = start_with(dir, true, |builder| {
        builder.vanilla_pack(packs);
    })
    .expect("server starts");
    let host = server.global.plugin.plugins.clone();
    let manifest =
        "id = \"layer\"\nname = \"layer\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"l\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("layer", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, Switched::On { pack: false });
    drop(std::panic::take_hook());
    server.step_once();
    server
}

#[test]
fn a_sandboxed_plugin_leaves_nothing_behind_that_may_do_more() {
    if !own_process::is_own(
        module_path!(),
        "a_sandboxed_plugin_leaves_nothing_behind_that_may_do_more",
    ) {
        return;
    }
    let dir = new_dir("plugin-limits");
    let functions = dir.join("world/datapacks/trial/data/trial/function");
    fs::create_dir_all(&functions).unwrap();
    let meta = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
    fs::write(dir.join("world/datapacks/trial/pack.mcmeta"), meta).unwrap();
    fs::write(functions.join("go.mcfunction"), "soulshale schedule run t").unwrap();
    write_config(&dir, "");
    let properties = dir.join("server.properties");
    let text = fs::read_to_string(&properties).unwrap() + "function-permission-level=4\n";
    fs::write(&properties, text).unwrap();
    let mut server = start_with_layer(&dir, VanillaPack::None);

    let has_task = |server: &Server, name| server.config().schedule.task(name).is_some();
    let required = |server: &Server| server.config().server.plugins.required.len();
    let ran = |server: &Server| {
        let storage = server.global.systems.game.storage();
        storage.get("trial:task").is_some()
    };
    let add = |name: &str| {
        format!(
            "soulshale schedule add {name} command \"daily 04:00\" \
             data merge storage trial:task {{ran:1b}}"
        )
    };
    run(&mut server, false, &add("t"));
    assert!(has_task(&server, "t"), "a trusted plugin adds one");
    for line in [
        &*add("s"),
        "soulshale schedule run t",
        "soulshale schedule remove t",
        "schedule function trial:go 1t",
        "soulshale config set plugins.required [\"guest\"]",
        "sandboxes",
        "execute run sandboxes",
        "soulshale schedule add a announce \"daily 04:00\" Hello",
    ] {
        run(&mut server, true, line);
    }
    assert!(!has_task(&server, "s"), "no task with a command");
    assert!(has_task(&server, "t"), "the operator's task stays");
    assert!(has_task(&server, "a"), "other tasks are allowed");
    assert!(!ran(&server), "neither at once nor over the function");
    assert_eq!(required(&server), 0);
    assert_eq!(MANAGED.load(Ordering::Relaxed), 0);

    run(&mut server, false, "schedule function trial:go 1t");
    assert!(ran(&server), "the same function and task of the operator");
    let required_guest = "soulshale config set plugins.required [\"guest\"]";
    run(&mut server, false, required_guest);
    assert_eq!(required(&server), 1);
    run(&mut server, false, "sandboxes");
    assert_eq!(MANAGED.load(Ordering::Relaxed), 1);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Takes every request to manage the plugins of another one.
static MANAGER: ManagerTable = ManagerTable {
    size: size_of::<ManagerTable>(),
    run: take_request,
    plugins: no_plugins,
};

extern "C" fn no_plugins(_: *mut std::ffi::c_void, _: soulshale_plugin_host::PushManaged) {}

extern "C" fn take_request(_: *const ManagerRequest) -> soulshale_abi::Status {
    status::OK
}

#[test]
fn a_sandboxed_plugin_switches_no_plugins_and_installs_no_update() {
    if !own_process::is_own(
        module_path!(),
        "a_sandboxed_plugin_switches_no_plugins_and_installs_no_update",
    ) {
        return;
    }
    let dir = new_dir("plugin-switching");
    write_config(&dir, "");
    let mut server = start_with_layer(&dir, VanillaPack::None);
    run(&mut server, false, "manager");
    assert!(server.global.plugin.plugins.plugin_manager().is_some());
    // The last one starts the managing plugin anew.
    for line in [
        "plugins load Other.jar",
        "plugins enable Other",
        "plugins disable Other",
        "plugins reload Other",
        "restart update",
        "update",
        "update 5 Now",
        "update download",
        "config set updates.auto-update true",
        "config reset updates.channel",
        "plugins reload",
    ] {
        // The plugin first: what an operator may do is the same afterwards.
        for sandboxed in [true, false] {
            for label in ["soulshale", "soul", "soulshale:soul"] {
                if !sandboxed && label != "soul" {
                    continue;
                }
                let stored = "execute store success storage trial:done ok byte 1 run";
                run(&mut server, sandboxed, &format!("{stored} {label} {line}"));
                let storage = server.global.systems.game.storage();
                let done = storage
                    .get("trial:done")
                    .and_then(|data| data.get("ok"))
                    .and_then(soulshale_nbt::Tag::as_i64);
                drop(storage);
                let expected = Some(i64::from(!sandboxed));
                assert_eq!(done, expected, "{label} {line}, sandboxed: {sandboxed}");
            }
        }
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The player's connection: what plugins send in its name arrives like its own packets.
struct Client(Arc<OnceLock<InboundSender>>);

impl soulshale_game::player::PacketSink for Client {
    fn send_body(&self, _: Vec<u8>) -> bool {
        true
    }
    fn send_shared(&self, _: &Arc<soulshale_protocol::SharedPacket>) -> bool {
        true
    }
    fn inject(&self, body: Vec<u8>, _: bool) -> bool {
        let packet = ServerboundPlay::decode(&body).expect("it decodes");
        let inbound = self.0.get().expect("the player joined");
        inbound.try_send(Inbound { seq: 0, packet })
    }
    fn close(&self) {}
    fn is_closed(&self) -> bool {
        false
    }
    fn latency_ms(&self) -> u32 {
        0
    }
}

const PLAYER: u128 = 0x2623;

/// Whether [`MANAGE`] ran since the last call.
fn managed(server: &mut Server) -> bool {
    let done = !server.config().server.plugins.required.is_empty();
    if done {
        run(server, false, "soulshale config set plugins.required []");
        assert_eq!(server.config().server.plugins.required.len(), 0);
    }
    done
}

/// A plugin sends `packet` as the player.
fn send(server: &mut Server, sandboxed: bool, packet: &ServerboundPlay) {
    let body = packet.encode_body();
    let player = soulshale_abi::Uuid::from_u128(PLAYER);
    let services = server.services();
    run_sandboxed(sandboxed, || {
        services.receive(&Caller::server(), player, &body, 0)
    })
    .expect("the packet is taken");
    for _ in 0..4 {
        server.step_once();
    }
}

/// An advancement whose reward runs [`MANAGE`].
const REWARD: &str = r#"{"criteria": {"x": {"trigger": "minecraft:impossible"}},
    "rewards": {"function": "trial:manage"}}"#;

/// A server with functions that run [`MANAGE`], and an operator who is connected over the
/// returned channel.
fn start_with_operator(name: &str) -> (PathBuf, Server, Arc<OnceLock<InboundSender>>) {
    HOSTS.store(false, Ordering::Relaxed);
    let dir = new_dir(name);
    let pack = dir.join("world/datapacks/trial");
    let files = [
        (
            "pack.mcmeta",
            r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#,
        ),
        ("data/trial/function/manage.mcfunction", MANAGE),
        (
            "data/trial/test_environment/e.json",
            r#"{"type": "minecraft:function", "setup": "trial:manage"}"#,
        ),
        (
            "data/trial/test_instance/t.json",
            r#"{"type": "minecraft:block_based", "environment": "trial:e",
                "structure": "minecraft:empty", "max_ticks": 1}"#,
        ),
        ("data/trial/advancement/a.json", REWARD),
    ];
    for (name, text) in files {
        let file = pack.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    write_config(&dir, "");
    let properties = dir.join("server.properties");
    let text = fs::read_to_string(&properties).unwrap()
        + "function-permission-level=4\nlevel-type=flat\ninitial-enabled-packs=vanilla,file/trial\n";
    fs::write(&properties, text).unwrap();
    plugin_data_packs_tests::link_vanilla_pack(&dir);
    let mut server = start_with_layer(&dir, VanillaPack::Download);
    let inbound = Arc::new(OnceLock::new());
    let client = Arc::new(Client(Arc::clone(&inbound)));
    let _ = inbound.set(server.join_unread("Operator", PLAYER, Some(client), 2));
    server.step_until_held(WorldId(0), PLAYER);
    run(&mut server, false, "op Operator");
    run(&mut server, false, "gamemode creative Operator");
    run(&mut server, false, "forceload add 0 0");
    let at = BlockPos::new(0, 100, 0);
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        server.step_once();
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        if worlds
            .world(0)
            .unwrap()
            .level_mut()
            .loaded_block(at)
            .is_some()
        {
            break;
        }
    }
    (dir, server, inbound)
}

#[test]
fn limits_hold_for_packets_later_calls_and_command_blocks() {
    if !own_process::is_own(
        module_path!(),
        "limits_hold_for_packets_later_calls_and_command_blocks",
    ) {
        return;
    }
    let (dir, mut server, inbound) = start_with_operator("limits-hold");
    let at = BlockPos::new(0, 100, 0);

    // What a plugin's command leaves for later: a task and a thread of the plugin.
    for sandboxed in [false, true] {
        for line in [MANAGE, "later", "apart"] {
            run(&mut server, sandboxed, line);
            let deadline = Instant::now() + Duration::from_secs(20);
            while line == "apart" && APART.load(Ordering::Relaxed) == 0 {
                assert!(Instant::now() < deadline, "the thread ends");
                server.step_once();
            }
            APART.store(0, Ordering::Relaxed);
            for _ in 0..4 {
                server.step_once();
            }
            // The line of an operator's command takes effect some ticks after its thread ended.
            while !sandboxed
                && server.config().server.plugins.required.is_empty()
                && Instant::now() < deadline
            {
                server.step_once();
            }
            assert_eq!(
                managed(&mut server),
                !sandboxed,
                "{line}, sandboxed: {sandboxed}"
            );
        }
    }
    run(&mut server, false, "later");
    assert!(
        managed(&mut server),
        "a task of the operator's command afterwards"
    );

    // The messages a plugin needs `commands.watch` for.
    let types = server.global.roster.chat_types;
    for (chat_type, private) in [
        (types.chat, false),
        (types.say_command, false),
        (types.emote_command, false),
        (types.msg_incoming, true),
        (types.msg_outgoing, true),
        (types.team_msg_incoming, true),
        (types.team_msg_outgoing, true),
        (999, true),
    ] {
        let message = soulshale_protocol::packets::play::clientbound::DisguisedChat {
            message: "hi".into(),
            chat_type: soulshale_protocol::chat::ChatTypeBound {
                chat_type,
                name: "Alex".into(),
                target_name: None,
            },
        };
        let message = soulshale_protocol::SharedPacket::of(&message);
        let found = soulshale_plugin_bridge::is_private_message(message.body());
        assert_eq!(found, private, "chat type {chat_type}");
    }

    // Packets with a command, and the player's own afterwards.
    let command = |line: &str| {
        let command = line.to_owned();
        ServerboundPlay::ChatCommand(ChatCommand { command })
    };
    for sandboxed in [false, true] {
        send(&mut server, sandboxed, &command(MANAGE));
        assert_eq!(
            managed(&mut server),
            !sandboxed,
            "a packet, sandboxed: {sandboxed}"
        );
    }
    let packet = command(&format!("execute run {MANAGE}"));
    assert!(inbound.get().unwrap().try_send(Inbound { seq: 0, packet }));
    for _ in 0..4 {
        server.step_once();
    }
    assert!(managed(&mut server), "the player's own command");

    // Command blocks: written by a command, by a packet; with a function; and `/test`.
    let block = "setblock 0 100 0 command_block";
    let clear = "fill 0 100 0 1 100 0 air";
    let power = "setblock 1 100 0 redstone_block";
    for sandboxed in [false, true] {
        run(&mut server, false, clear);
        let data = format!("{block}{{Command:\"function trial:manage\"}}");
        run(&mut server, sandboxed, &data);
        run(&mut server, false, power);
        assert_eq!(
            managed(&mut server),
            !sandboxed,
            "a block, sandboxed: {sandboxed}"
        );
        run(&mut server, false, clear);
        run(&mut server, false, block);
        let packet = SetCommandBlock {
            pos: at,
            command: "function trial:manage".to_owned(),
            mode: 2,
            track_output: true,
            conditional: false,
            automatic: false,
        };
        send(
            &mut server,
            sandboxed,
            &ServerboundPlay::SetCommandBlock(packet),
        );
        run(&mut server, false, power);
        assert_eq!(
            managed(&mut server),
            !sandboxed,
            "an edited block, sandboxed: {sandboxed}"
        );
        run(&mut server, sandboxed, "test run trial:t");
        assert_eq!(
            managed(&mut server),
            !sandboxed,
            "a test, sandboxed: {sandboxed}"
        );
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Powers the block at `x` 100 0, and whether [`MANAGE`] ran.
fn powered(server: &mut Server, x: i32) -> bool {
    run(
        server,
        false,
        &format!("setblock {} 100 0 redstone_block", x + 1),
    );
    let done = managed(server);
    run(server, false, "fill 0 99 0 6 100 0 air");
    done
}

/// A command block's data with the function that runs [`MANAGE`].
const DATA: &str = "{id:\"minecraft:command_block\",Command:\"function trial:manage\"}";

/// The operator edits the structure block at 0 99 0 or a plugin does it in its name.
fn structure_packet(update_type: u8, mode: u8) -> ServerboundPlay {
    ServerboundPlay::SetStructureBlock(Box::new(SetStructureBlock {
        pos: BlockPos::new(0, 99, 0),
        update_type,
        mode,
        name: "trial:s".to_owned(),
        offset: [0, 1, 0],
        size: [1, 1, 1],
        mirror: 0,
        rotation: 0,
        data: String::new(),
        ignore_entities: true,
        strict: false,
        show_air: false,
        show_bounding_box: false,
        integrity: 1.0,
        seed: 0,
    }))
}

#[test]
fn limits_hold_for_placed_structures_copies_and_tests() {
    if !own_process::is_own(
        module_path!(),
        "limits_hold_for_placed_structures_copies_and_tests",
    ) {
        return;
    }
    let (dir, mut server, _inbound) = start_with_operator("limits-structures");
    let block = format!("setblock 0 100 0 command_block{DATA}");
    run(&mut server, false, &block);
    run(&mut server, false, "setblock 0 99 0 structure_block");
    send(&mut server, false, &structure_packet(1, 0));
    assert!(powered(&mut server, 0), "the operator's block");

    for sandboxed in [false, true] {
        let server = &mut server;
        run(server, false, "setblock 0 99 0 structure_block");
        send(server, sandboxed, &structure_packet(2, 1));
        let done = powered(server, 0);
        assert_eq!(done, !sandboxed, "a packet, sandboxed: {sandboxed}");

        run(server, sandboxed, "place template trial:s 0 100 0");
        let done = powered(server, 0);
        assert_eq!(done, !sandboxed, "/place, sandboxed: {sandboxed}");

        let pulsed = "setblock 0 99 0 structure_block[mode=load]{mode:\"LOAD\",name:\"trial:s\",\
                      posX:0,posY:1,posZ:0,sizeX:1,sizeY:1,sizeZ:1}";
        run(server, sandboxed, pulsed);
        run(server, false, "setblock 1 99 0 redstone_block");
        let done = powered(server, 0);
        assert_eq!(done, !sandboxed, "a pulse, sandboxed: {sandboxed}");

        run(server, false, &block);
        run(server, sandboxed, "clone 0 100 0 0 100 0 3 100 0");
        let done = powered(server, 3);
        assert_eq!(done, !sandboxed, "/clone, sandboxed: {sandboxed}");
    }
    run(&mut server, false, "place template trial:s 0 100 0");
    assert!(powered(&mut server, 0), "the operator's one afterwards");

    for sandboxed in [false, true] {
        run(&mut server, false, "setblock 0 100 0 test_instance_block");
        let packet = ServerboundPlay::TestInstanceBlockAction(Box::new(TestInstanceBlockAction {
            pos: BlockPos::new(0, 100, 0),
            action: 6,
            data: TestInstanceData {
                test: Some(soulshale_protocol::types::Identifier::new("trial:t").unwrap()),
                size: [1, 1, 1],
                rotation: 0,
                ignore_entities: false,
                status: 0,
                error_message: None,
            },
        }));
        send(&mut server, sandboxed, &packet);
        assert_eq!(
            managed(&mut server),
            !sandboxed,
            "a test block, sandboxed: {sandboxed}"
        );
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The operator puts the item in the hand on the stone at 0 99 0 and powers it.
fn placed(server: &mut Server, inbound: &InboundSender) -> bool {
    run(server, false, "setblock 0 99 0 stone");
    let click = ServerboundPlay::UseItemOn(UseItemOn {
        hand: Hand::MainHand,
        pos: BlockPos::new(0, 99, 0),
        face: 1,
        cursor_x: 0.5,
        cursor_y: 1.0,
        cursor_z: 0.5,
        inside: false,
        world_border_hit: false,
        sequence: 1,
    });
    let sent = inbound.try_send(Inbound {
        seq: 0,
        packet: click,
    });
    assert!(sent);
    for _ in 0..4 {
        server.step_once();
    }
    let at = BlockPos::new(0, 100, 0);
    let there = travel::on(server, WorldId(0), |w| {
        w.level_mut().block_entity(at).is_some()
    });
    assert!(there, "the block is placed");
    let done = powered(server, 0);
    run(server, false, "clear Operator");
    done
}

#[test]
fn limits_hold_for_items_and_rewards() {
    if !own_process::is_own(module_path!(), "limits_hold_for_items_and_rewards") {
        return;
    }
    let (dir, mut server, inbound) = start_with_operator("limits-items");
    let inbound = inbound.get().unwrap();
    run(&mut server, false, "tp Operator 0.5 100 2.5");
    let waits = travel::on(&mut server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(PLAYER).unwrap();
        let player = w.entities().player(id).unwrap();
        player.connection.movement.pending_teleport()
    });
    let (id, to) = waits.expect("a teleport");
    let packet = ServerboundPlay::AcceptTeleportation(AcceptTeleportation {
        id,
        x: to.x,
        y: to.y,
        z: to.z,
        y_rot: 0.0,
        x_rot: 0.0,
    });
    for packet in [packet, ServerboundPlay::PlayerLoaded(PlayerLoaded {})] {
        assert!(inbound.try_send(Inbound { seq: 0, packet }));
    }
    server.step_once();

    let give = format!("give Operator command_block[block_entity_data={DATA}]");
    run(&mut server, false, &give);
    let item = travel::on(&mut server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(PLAYER).unwrap();
        let player = w.entities().player(id).unwrap();
        player.inventory.selected_item().clone()
    });
    assert!(placed(&mut server, inbound), "the operator's item");
    let modify = format!(
        "item modify entity Operator weapon.mainhand {{type:\"minecraft:set_components\",\
         components:{{\"minecraft:block_entity_data\":{DATA}}}}}"
    );
    for sandboxed in [false, true] {
        let server = &mut server;
        run(server, sandboxed, &give);
        let done = placed(server, inbound);
        assert_eq!(done, !sandboxed, "/give, sandboxed: {sandboxed}");

        run(server, false, "give Operator command_block");
        run(server, sandboxed, &modify);
        let done = placed(server, inbound);
        assert_eq!(done, !sandboxed, "/item modify, sandboxed: {sandboxed}");

        let packet = ServerboundPlay::SetCreativeModeSlot(SetCreativeModeSlot {
            slot: 36,
            item: item.clone(),
        });
        send(server, sandboxed, &packet);
        let done = placed(server, inbound);
        assert_eq!(done, !sandboxed, "a creative item, sandboxed: {sandboxed}");
        // The same item of the operator afterwards.
        assert!(inbound.try_send(Inbound { seq: 0, packet }));
        assert!(placed(server, inbound), "the operator's creative item");
    }

    for sandboxed in [false, true] {
        let server = &mut server;
        run(server, sandboxed, "advancement grant Operator only trial:a");
        let done = managed(server);
        assert_eq!(done, !sandboxed, "/advancement, sandboxed: {sandboxed}");
        run(server, false, "advancement revoke Operator only trial:a");

        let name = format!("trial:loaded_{sandboxed}");
        let services = server.services();
        let loaded = run_sandboxed(sandboxed, || {
            services.load(&Caller::server(), &name, REWARD)
        });
        assert!(loaded.expect("the advancement is taken"));
        server.step_once();
        let grant = format!("advancement grant Operator only {name}");
        run(server, false, &grant);
        let done = managed(server);
        assert_eq!(done, !sandboxed, "a loaded one, sandboxed: {sandboxed}");
    }
    run(
        &mut server,
        false,
        "advancement grant Operator only trial:a",
    );
    assert!(managed(&mut server), "the operator's own afterwards");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blocked_commands_are_blocked_for_plugin_calls() {
    let calls = |server: &mut Server| {
        let services = server.services();
        let caller = Caller::server();
        let world = handle(&services, WorldId(0));
        let answers = [
            services.schedule_restart(&caller, 3600, ""),
            services.start_backup(&caller),
            services.start_pregen(&caller, world, 0, 0, 1),
        ];
        server.step_once();
        answers.map(|answer| answer.map_err(|e| e.code))
    };
    let blocked = "[commands]\nblocked = [\"soul restart\", \"soulshale backup\", \
                   \"soulshale pregen\"]\n";
    let (dir, mut server) = start("blocked-calls", blocked);
    assert_eq!(calls(&mut server), [Err(status::DENIED); 3]);
    assert!(server.frame().operator.restart.plan().is_none());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
    let (dir, mut server) = start("allowed-calls", "");
    let restart = server
        .services()
        .schedule_restart(&Caller::server(), 3600, "");
    assert!(restart.is_ok());
    server.step_once();
    assert!(server.frame().operator.restart.plan().is_some());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
