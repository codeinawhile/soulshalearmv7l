//! The Nether and the End closed by Paper's settings (`misc.enable-nether`, `settings.allow-end`):
//! nothing is lost on the way there or by those who were in it, and their files stay.

use super::super::*;
use super::{found, portal, step_until};
use soulshale_data::entity::ids;
use soulshale_nbt::{Compound, List, Tag};
use std::collections::BTreeMap;

/// Every file below `dir` with its bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if entry.is_dir() {
            all.extend(files(&entry));
        } else {
            all.insert(entry.clone(), fs::read(&entry).unwrap());
        }
    }
    all
}

#[test]
fn closed_dimensions_lose_nothing() {
    let (dir, mut server) = start("closed", "");
    let end = server.global.world.dimensions.world("minecraft:the_end");
    let end = end.expect("the End is open");
    portal(&mut server, end, 8);
    server.shutdown();
    let end_dir = dir.join("world/dimensions/minecraft/the_end");
    let saved_end = files(&end_dir);
    assert!(!saved_end.is_empty());

    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(dir.join("bukkit.yml"), "settings:\n  allow-end: false\n").unwrap();
    let paper = dir.join("config/paper-global.yml");
    fs::write(&paper, "misc:\n  enable-nether: false\n").unwrap();
    let mut server = start_in(&dir, "");
    let home = WorldId(0);
    let open: Vec<String> = (server.global.world.dimensions.names())
        .map(str::to_owned)
        .collect();
    assert_eq!(open, ["minecraft:overworld"]);

    // A player that was in the End, in a minecart with a chest.
    let cart = Compound::new()
        .with("id", "minecraft:chest_minecart")
        .with("UUID", Tag::uuid(0xca47))
        .with("Pos", Tag::List(List(vec![Tag::Double(1000.5); 3])));
    let vehicle = Compound::new()
        .with("Attach", Tag::uuid(0xca47))
        .with("Entity", cart);
    let saved = soulshale_storage::player_data::PlayerData {
        pos: [1000.5; 3],
        dimension: "minecraft:the_end".to_owned(),
        other: Compound::new().with("RootVehicle", vehicle),
        ..Default::default()
    };
    let uuid = 0xe4d;
    let _inbound = server.join_saved("Ender", uuid, None, 2, Some(saved), None);
    server.step_until_held(home, uuid);
    assert!(server.holds_player(home, uuid));
    let carts = found(&mut server, home, ids::CHEST_MINECART);
    assert_eq!(carts.len(), 1, "with its vehicle");
    let pos = format!("{:?}", carts[0].0.get("Pos"));
    assert!(!pos.contains("1000.5"), "at the spawn: {pos}");

    // Portals lead nowhere.
    portal(&mut server, home, 4008);
    for line in [
        "setblock 4014 200 8 end_portal strict",
        "summon oak_boat 4008 200 8.5 {NoGravity:1b}",
        "summon birch_boat 4014.5 200 8.5 {NoGravity:1b}",
    ] {
        server.run_console_command(line);
    }
    for kind in [ids::OAK_BOAT, ids::BIRCH_BOAT] {
        let tried = step_until(&mut server, |server| {
            found(server, home, kind).iter().any(|(_, tried)| *tried)
        });
        assert!(tried, "{} tried the portal", kind.name());
        for _ in 0..3 {
            server.step_once();
        }
        assert_eq!(found(&mut server, home, kind).len(), 1, "{}", kind.name());
    }
    server.shutdown();
    assert!(files(&end_dir) == saved_end, "the saved End is untouched");

    fs::remove_file(dir.join("bukkit.yml")).unwrap();
    fs::remove_file(paper).unwrap();
    let mut server = start_in(&dir, "");
    let end = server.global.world.dimensions.world("minecraft:the_end");
    super::travel::on(&mut server, end.expect("open again"), |w| {
        let at = soulshale_base::BlockPos::new(8, 200, 8);
        w.level_mut().load_chunk(at.chunk());
        let block = w.level().block(at).block();
        assert_eq!(block, soulshale_data::block::ids::NETHER_PORTAL);
    });
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
