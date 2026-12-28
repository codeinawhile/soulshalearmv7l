//! Upgrading chunks of older versions, which plugins read from files players gave them. A chunk is
//! upgraded or refused, without a panic, a stack overflow or an input that takes long or much
//! memory, and what comes out is a chunk of this version.
//!
//! The first byte is the dimension and the generator, the next two are the data version, the rest
//! is the chunk; its own version and position are set, so that the fuzzer need not find them.

#![no_main]

use libfuzzer_sys::fuzz_target;
use soulshale_data::version::DATA_VERSION;
use soulshale_datafix::{RecordError, pre120, upgrade_chunk_record};
use soulshale_nbt::read::{MAX_DEPTH, read_named};
use soulshale_nbt::write::write_named;
use soulshale_nbt::{Budget, Tag};

fuzz_target!(|data: &[u8]| {
    let [place, high, low, nbt @ ..] = data else {
        return;
    };
    let dimension = ["minecraft:overworld", "minecraft:the_nether"][usize::from(place & 1)];
    let generator =
        ["minecraft:noise", "minecraft:flat", "minecraft:debug"][usize::from(place >> 1) % 3];
    let versions = DATA_VERSION - pre120::OLDEST + 1;
    let version = pre120::OLDEST + i32::from(u16::from_be_bytes([*high, *low])) % versions;
    let Ok(mut root) = read_named(&mut { nbt }, &mut Budget::new(16 << 20, MAX_DEPTH)) else {
        return;
    };
    root.insert("DataVersion", version);
    let fields = match root.get_mut("Level") {
        Some(Tag::Compound(level)) if version < 2842 => level,
        _ => &mut root,
    };
    fields.insert("xPos", 0);
    fields.insert("zPos", 0);
    let mut chunk = Vec::new();
    if write_named("", &root, &mut chunk).is_err() {
        return;
    }
    if let Ok(chunk) = upgrade_chunk_record(dimension, generator, &chunk) {
        // It may have grown past the limits, but is no malformed chunk of this version.
        match upgrade_chunk_record(dimension, generator, &chunk) {
            Ok(again) => assert_eq!(again, chunk, "a current chunk comes back as it is"),
            Err(RecordError::Limit(_)) => {}
            Err(e) => panic!("the upgraded chunk is refused: {e}"),
        }
    }
});
