//! Guard of `load_block_entity_nbt` on a live block entity: what Vanilla's `loadAdditional`
//! does not load keeps running.

use soulshale_base::BlockPos;
use soulshale_data::block::ids;

use super::block_entity::BlockEntity as E;
use super::tests::flat_level;
use super::update;

/// A loaded chunk whose chest and sign were saved without block entities (a generator or world
/// editor that writes only states) gets new ones; those it has keep their data, and a moving
/// piston gets none.
#[test]
fn loading_a_chunk_creates_missing_block_entities() {
    let mut level = flat_level();
    let [chest, sign, filled, piston] = [0, 2, 4, 6].map(|x| BlockPos::new(x, -60, 8));
    for (pos, block) in [
        (chest, ids::CHEST),
        (sign, ids::OAK_SIGN),
        (filled, ids::CHEST),
        (piston, ids::MOVING_PISTON),
    ] {
        assert!(level.set_block(pos, block.default_state(), update::ALL));
        level.block_entities.remove(pos);
    }
    let mut nbt = soulshale_nbt::Compound::new();
    nbt.insert("CustomName", soulshale_nbt::Tag::String("Kept".into()));
    level.set_block_entity(
        filled,
        super::block_entity::new_block_entity(ids::CHEST.default_state()).expect("a chest"),
    );
    assert!(level.load_block_entity_nbt(filled, &nbt));
    let chunk = chest.chunk();
    let list = level.block_entity_list(chunk).expect("a list");
    assert_eq!(list.len(), 1);
    level.put_block_entities(chunk, list);
    level.block_entities.remove(filled);

    level.load_block_entities(chunk);
    assert!(matches!(level.block_entity(chest), Some(E::Container(_))));
    assert!(matches!(level.block_entity(sign), Some(E::Sign(_))));
    let kept = level.block_entity_nbt(filled).expect("the stored chest");
    assert_eq!(kept.get("CustomName"), nbt.get("CustomName"));
    assert!(level.block_entity(piston).is_none());
}

/// Loading data into a live block entity (`/data merge block`, Paper's `BlockState.update`)
/// keeps what Vanilla's `loadAdditional` does not load: the ringing bell, the active conduit,
/// the creaking heart's signal and the chest's viewers.
#[test]
fn loading_block_entity_data_keeps_runtime_state() {
    let mut level = flat_level();
    let [bell, conduit, heart, chest] = [0, 2, 4, 6].map(|x| BlockPos::new(x, -60, 8));
    for (pos, block) in [
        (bell, ids::BELL),
        (conduit, ids::CONDUIT),
        (heart, ids::CREAKING_HEART),
        (chest, ids::CHEST),
    ] {
        assert!(level.set_block(pos, block.default_state(), update::ALL));
    }
    match level.block_entity_mut(bell) {
        Some(E::Bell(b)) => {
            b.shaking = true;
            b.ticks = 7;
            b.resonating = true;
            b.resonation_ticks = 12;
        }
        other => panic!("bell: {other:?}"),
    }
    match level.block_entity_mut(conduit) {
        Some(E::Conduit(c)) => {
            c.active = true;
            c.hunting = true;
            c.frame = 42;
        }
        other => panic!("conduit: {other:?}"),
    }
    match level.block_entity_mut(heart) {
        Some(E::CreakingHeart(h)) => {
            h.output_signal = 9;
            h.emitter = 3;
            h.ticker = 17;
        }
        other => panic!("creaking heart: {other:?}"),
    }
    match level.block_entity_mut(chest) {
        Some(E::Container(c)) => c.openers = 2,
        other => panic!("chest: {other:?}"),
    }
    for pos in [bell, conduit, heart, chest] {
        let mut nbt = level.block_entity_nbt(pos).expect("saved");
        let mut bukkit = soulshale_nbt::Compound::new();
        bukkit.insert("plugin:key", soulshale_nbt::Tag::Int(1));
        nbt.insert("PublicBukkitValues", soulshale_nbt::Tag::Compound(bukkit));
        assert!(level.load_block_entity_nbt(pos, &nbt));
        assert!(
            level
                .block_entity_nbt(pos)
                .expect("saved")
                .get("PublicBukkitValues")
                .is_some()
        );
    }
    assert!(matches!(level.block_entities.get(bell),
        Some(E::Bell(b)) if b.shaking && b.ticks == 7 && b.resonating && b.resonation_ticks == 12));
    assert!(matches!(level.block_entities.get(conduit),
        Some(E::Conduit(c)) if c.active && c.hunting && c.frame == 42));
    assert!(matches!(level.block_entities.get(heart),
        Some(E::CreakingHeart(h)) if h.output_signal == 9 && h.emitter == 3 && h.ticker == 17));
    assert!(matches!(level.block_entities.get(chest), Some(E::Container(c)) if c.openers == 2));
}

/// A plugin's block update takes data as they were read, with `id` and position, at the same
/// place without adding items and at another one; a sign with only its lines gets the defaults.
/// Data the block would lose are named and change nothing.
#[test]
fn a_block_update_takes_data_as_they_were_read() {
    let mut level = flat_level();
    let [chest, copy, sign] = [0, 2, 4].map(|x| BlockPos::new(x, -60, 8));
    let data = |text: &str| match soulshale_nbt::snbt::parse(text) {
        Ok(soulshale_nbt::Tag::Compound(c)) => c,
        other => panic!("{other:?}"),
    };
    let mut set = |pos, block: soulshale_data::block::BlockId, data: &_| {
        level
            .update_block_state(pos, block.default_state(), update::ALL, data, &[])
            .map(|_| level.block_entity_nbt(pos).expect("its data"))
    };
    let items = data(r#"{Items:[{Slot:3b,id:"minecraft:diamond",count:5}]}"#);
    let read = set(chest, ids::CHEST, &items).expect("filled");
    assert!(read.get("id").is_some() && read.get("x").is_some());
    assert_eq!(set(chest, ids::CHEST, &read).as_ref(), Ok(&read));
    let copied = set(copy, ids::CHEST, &read).expect("copied");
    assert_eq!(copied.get("Items"), read.get("Items"));
    assert_ne!(copied.get("x"), read.get("x"));

    let lines = data(r#"{front_text:{messages:[{text:"a"},"b","",""],has_glowing_text:1}}"#);
    let written = set(sign, ids::OAK_SIGN, &lines).expect("a sign");
    let front = written.get("front_text").and_then(|t| t.as_compound());
    let front = front.expect("a side");
    let four = data(r#"{messages:["a","b","",""],color:"black",has_glowing_text:1b}"#);
    for (key, value) in four.iter() {
        assert_eq!(front.get(key), Some(value), "{key}");
    }
    let short = data(r#"{front_text:{messages:["a"]}}"#);
    let refused = "minecraft:oak_sign does not keep `front_text` as given";
    assert_eq!(set(sign, ids::OAK_SIGN, &short), Err(refused.into()));
    assert_eq!(set(sign, ids::OAK_SIGN, &data("{}")), Ok(written));
}
