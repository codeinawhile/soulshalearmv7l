//! Single records from before 1.20 in worlds a newer version has opened since: Vanilla upgrades
//! them when they load, and so does the codec, on the compute pool. They take the two stages of
//! the upgrade of whole worlds ([`crate::old_world`], `docs/architecture/world-upgrade.md`).
//!
//! What cannot be converted safely fails with [`TooOldRecord`]: the chunk stays unloaded and its
//! records stay on disk as they are.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use soulshale_base::ChunkPos;
use soulshale_chunk::bits::{self, Word};
use soulshale_chunk::container::Strategy;
use soulshale_chunk::store::TooOldRecord;
use soulshale_chunk::{Biomes, BlockBiomes, BlockStates, facts};
use soulshale_data::names;
use soulshale_data::registry::{BLOCK, BLOCK_ENTITY_TYPE, ENTITY_TYPE};
use soulshale_nbt::{Compound, Tag};

use crate::datafix::pre120::{self, ChunkContext, Fix, Refusal};
use crate::datafix::{self, data_version};

/// Whether chunks from before 1.20 are upgraded when they load (`storage.upgrade-old-worlds`),
/// and the generator types their fixes need. The default refuses them.
///
/// Entity and POI records follow their chunk and have no switch: a chunk of a newer version may
/// have older ones, which Vanilla only writes again when they change.
#[derive(Clone, Debug, Default)]
pub struct OldChunks {
    generators: Option<Arc<BTreeMap<String, String>>>,
}

impl OldChunks {
    /// Old chunks are upgraded. `generators`: the generator type of each dimension
    /// (`minecraft:noise`, ...); one that is missing counts as `minecraft:noise`.
    pub fn upgraded(generators: impl IntoIterator<Item = (String, String)>) -> OldChunks {
        OldChunks {
            generators: Some(Arc::new(generators.into_iter().collect())),
        }
    }

    /// Whether old chunks are upgraded.
    pub(crate) fn on(&self) -> bool {
        self.generators.is_some()
    }

    /// Upgrades the chunk record `root` from before 1.20 to this version, or refuses it.
    pub(crate) fn upgrade(
        &self,
        pos: ChunkPos,
        root: &mut Compound,
        dimension: &str,
    ) -> io::Result<()> {
        let version = data_version(root);
        self.fix(root, dimension)
            .map_err(|refusal| refused(pos, version, refusal))
    }

    fn fix(&self, root: &mut Compound, dimension: &str) -> Fix {
        let Some(generators) = &self.generators else {
            return Err(Refusal(
                "chunks from before 1.20 are not upgraded while `storage.upgrade-old-worlds` is off"
                    .to_owned(),
            ));
        };
        let generator = generators
            .get(dimension)
            .map_or(names::worldgen::chunk_generator::NOISE, String::as_str);
        let context = ChunkContext {
            dimension,
            generator,
            room: pre120::WORLD_ROOM,
        };
        datafix::upgrade_chunk_of_any_version(root, context)?;
        check_chunk(root)
    }
}

/// Upgrades an entity record from before 1.20 to this version, or refuses it.
pub(crate) fn upgrade_entities(pos: ChunkPos, root: &mut Compound) -> io::Result<()> {
    let version = data_version(root);
    pre120::upgrade_entity_chunk(root)
        .and_then(|()| {
            datafix::upgrade_entity_chunk(root);
            check_entities(list(root, "Entities"))
        })
        .map_err(|refusal| refused(pos, version, refusal))
}

/// Upgrades a POI record from before 1.20 to 1.20, after which no fix changes POI, or refuses
/// it.
pub(crate) fn upgrade_poi(pos: ChunkPos, root: &mut Compound) -> io::Result<()> {
    let version = poi_version(root);
    pre120::upgrade_poi_chunk(root).map_err(|refusal| refused(pos, version, refusal))
}

/// The data version of a POI record; one without counts as 1945, like in `SectionStorage`.
pub(crate) fn poi_version(root: &Compound) -> i64 {
    root.get("DataVersion")
        .and_then(Tag::as_i64)
        .unwrap_or(1945)
}

fn refused(pos: ChunkPos, data_version: i64, refusal: Refusal) -> io::Error {
    TooOldRecord {
        pos,
        data_version,
        reason: refusal.0,
    }
    .into_error()
}

pub(crate) fn list<'a>(c: &'a Compound, key: &str) -> &'a [Tag] {
    match c.get(key) {
        Some(Tag::List(list)) => &list.0,
        _ => &[],
    }
}

/// The name of a block state, entity or block entity id (`id`, before 26.2 `Name`).
fn name_of<'a>(c: &'a Compound, key: &str) -> &'a str {
    c.get(key).and_then(Tag::as_str).unwrap_or("")
}

/// Refuses a chunk of the current version with blocks, block entities or entities this server
/// does not know: they would be lost (a modded world, or data no fix covers).
pub(crate) fn check_chunk(root: &Compound) -> Result<(), Refusal> {
    for section in list(root, "sections").iter().filter_map(Tag::as_compound) {
        let palette = section
            .get("block_states")
            .and_then(Tag::as_compound)
            .map_or(&[][..], |states| list(states, "palette"));
        for state in palette.iter().filter_map(Tag::as_compound) {
            let name = match name_of(state, "id") {
                "" => name_of(state, "Name"),
                name => name,
            };
            if BLOCK.id(name).is_none() {
                return Err(Refusal(format!("unknown block {name:?}")));
            }
        }
    }
    for block_entity in list(root, "block_entities")
        .iter()
        .filter_map(Tag::as_compound)
    {
        let id = name_of(block_entity, "id");
        // `DUMMY` marks a block entity a proto chunk creates from its block later.
        if id != "DUMMY" && BLOCK_ENTITY_TYPE.id(id).is_none() {
            return Err(Refusal(format!("unknown block entity {id:?}")));
        }
    }
    check_entities(list(root, "entities"))
}

/// Refuses a chunk of the current version with a section whose blocks or biomes the chunk codec
/// could not read back: data that does not have the length its palette asks for, or that names
/// entries the palette does not have. The upgrade of whole worlds asks this instead of the
/// codec, which needs the data packs, and those load after it.
pub(crate) fn check_section_data(root: &Compound) -> Result<(), Refusal> {
    for section in list(root, "sections").iter().filter_map(Tag::as_compound) {
        let checked = check_container::<BlockStates>(section, "block_states", 4)
            .and_then(|()| check_container::<BlockBiomes>(section, "biomes", 0))
            .and_then(|()| check_container::<Biomes>(section, "noise_biomes", 0));
        if let Err(Refusal(reason)) = checked {
            let y = section.get("Y").and_then(Tag::as_i64).unwrap_or(0);
            return Err(Refusal(format!("section {y}: {reason}")));
        }
    }
    Ok(())
}

/// Checks the container `key` of `section`, if it has one, as the chunk codec reads it.
fn check_container<S: Strategy>(section: &Compound, key: &str, min_bits: u8) -> Fix {
    let Some(container) = section.get(key).and_then(Tag::as_compound) else {
        return Ok(());
    };
    let entries = u32::try_from(list(container, "palette").len()).unwrap_or(u32::MAX);
    let data = match container.get("data") {
        _ if entries == 1 => return Ok(()),
        Some(Tag::LongArray(data)) if entries > 1 => data,
        _ => return Err(Refusal(format!("{key} without a palette or data"))),
    };
    let bits = facts::ceil_log2(entries).max(min_bits);
    if data.len() != bits::words_for(S::ENTRIES, bits) {
        let longs = data.len();
        return Err(Refusal(format!(
            "{key}: {longs} longs of data do not fit a palette of {entries}"
        )));
    }
    let words: Vec<Word> = data.iter().map(|long| long.to_be_bytes()).collect();
    let mut highest = 0;
    bits::for_each(&words, bits, S::ENTRIES, |_, index| {
        highest = highest.max(index);
    });
    if highest >= entries {
        return Err(Refusal(format!(
            "{key}: the data names entry {highest} of a palette of {entries}"
        )));
    }
    Ok(())
}

/// Refuses entities (with their passengers) of types this server does not know.
pub(crate) fn check_entities(entities: &[Tag]) -> Result<(), Refusal> {
    for entity in entities.iter().filter_map(Tag::as_compound) {
        let id = name_of(entity, "id");
        if ENTITY_TYPE.id(id).is_none() {
            return Err(Refusal(format!("unknown entity {id:?}")));
        }
        check_entities(list(entity, "Passengers"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk_nbt::{read_entities, read_poi, tests::codec};
    use soulshale_data::block::{BlockState, STATE_COUNT};
    use soulshale_nbt::List;

    const POS: ChunkPos = ChunkPos { x: 3, z: -2 };

    fn chunk(version: i32, block: &str) -> Compound {
        let states = Compound::new().with(
            "palette",
            List(vec![Tag::Compound(Compound::new().with("Name", block))]),
        );
        let section = Compound::new()
            .with("Y", 4_i32)
            .with("block_states", states);
        Compound::new()
            .with("DataVersion", version)
            .with("xPos", POS.x)
            .with("zPos", POS.z)
            .with("Status", "full")
            .with("sections", List(vec![Tag::Compound(section)]))
    }

    fn reason<T>(result: io::Result<T>) -> String {
        let error = result.err().expect("refused");
        TooOldRecord::of(&error).expect("old").reason.clone()
    }

    /// A 1.19.4 chunk loads upgraded; with the switch off, from before 1.12 or with a block of
    /// a mod it is refused.
    #[test]
    fn old_chunks_are_upgraded_or_refused() {
        let refusing = codec(&[]);
        let codec = codec(&[]).with_old_chunks(OldChunks::upgraded([]));
        let grass = chunk(3337, "minecraft:grass_block");
        let mut nbt = Vec::new();
        soulshale_nbt::write::write_named("", &grass, &mut nbt).unwrap();
        let read = codec.read_bytes(POS, &nbt).unwrap();
        assert!(read.upgraded);
        assert_eq!(read.value.status, soulshale_chunk::ChunkStatus::Full);
        let written = codec.write(&read.value).unwrap();
        assert!(format!("{written:?}").contains("minecraft:grass_block"));
        assert!(reason(refusing.read(POS, &grass)).contains("upgrade-old-worlds"));
        assert!(reason(codec.read(POS, &chunk(922, "minecraft:stone"))).contains("922"));
        assert!(reason(codec.read(POS, &chunk(3337, "mod:ore"))).contains("mod:ore"));
    }

    /// A chunk a plugin upgrades itself is the one a world loads; one with content the server
    /// does not know a plugin keeps, while the world refuses it.
    #[test]
    fn plugins_get_the_chunk_a_world_loads() {
        let codec = codec(&[]).with_old_chunks(OldChunks::upgraded([]));
        let nbt = |root: &Compound| {
            let mut nbt = Vec::new();
            soulshale_nbt::write::write_named("", root, &mut nbt).unwrap();
            nbt
        };
        let upgrade = |root: &Compound| {
            let generator = names::worldgen::chunk_generator::NOISE;
            datafix::upgrade_chunk_record(&codec.info().dimension, generator, &nbt(root))
                .unwrap()
                .into_owned()
        };
        let named = |name: &str| Tag::Compound(Compound::new().with("Name", name));
        let numeric = Compound::new()
            .with("Y", 4_i8)
            .with("Blocks", Tag::ByteArray(vec![2; 4096]))
            .with("Data", Tag::ByteArray(vec![0; 2048]));
        let mut states = vec![0_i64; 256];
        states[7] = 1;
        let paletted = |names: [&str; 2]| {
            Compound::new()
                .with("Y", 4_i8)
                .with("Palette", List(names.map(named).to_vec()))
                .with("BlockStates", states.clone())
        };
        let in_level = |version: i32, section: Compound| {
            let cow = Compound::new().with("id", "minecraft:cow");
            let level = Compound::new()
                .with("xPos", POS.x)
                .with("zPos", POS.z)
                .with("Status", "full")
                .with("Entities", List(vec![Tag::Compound(cow)]))
                .with("Sections", List(vec![Tag::Compound(section)]));
            Compound::new()
                .with("DataVersion", version)
                .with("Level", level)
        };
        let path = ["minecraft:grass_path", "minecraft:grass_block"];
        for old in [
            in_level(1343, numeric),
            in_level(1631, paletted(path)),
            in_level(2586, paletted(path)),
            chunk(3337, "minecraft:grass_block"),
            chunk(3465, "minecraft:grass_block"),
        ] {
            let upgraded = upgrade(&old);
            let mut as_loaded = old.clone();
            let dimension = &codec.info().dimension;
            OldChunks::upgraded([])
                .upgrade(POS, &mut as_loaded, dimension)
                .unwrap();
            assert_eq!(upgraded, nbt(&as_loaded));
            let from_plugin = codec.read_bytes(POS, &upgraded).unwrap();
            let from_world = codec.read_bytes(POS, &nbt(&old)).unwrap();
            assert!(from_world.upgraded && !from_plugin.upgraded);
            assert_eq!(
                nbt(&codec.write(&from_plugin.value).unwrap()),
                nbt(&codec.write(&from_world.value).unwrap())
            );
        }

        let modded = in_level(2586, paletted(["minecraft:stone", "mod:ore"]));
        let kept = upgrade(&modded);
        assert!(kept.windows(7).any(|w| w == b"mod:ore"));
        assert!(reason(codec.read(POS, &modded)).contains("mod:ore"));
    }

    /// `n` different states, air among them at `air`.
    fn many_states(n: usize, air: Option<usize>) -> Vec<BlockState> {
        let mut states: Vec<BlockState> = (0..STATE_COUNT)
            .map(|id| BlockState(u16::try_from(id).unwrap()))
            .filter(|state| {
                ["minecraft:redstone_wire", "minecraft:note_block"].contains(&state.block().name())
            })
            .take(n)
            .collect();
        assert_eq!(states.len(), n);
        if let Some(air) = air {
            states[air] = BlockState::AIR;
        }
        states
    }

    /// The states as a palette of before 26.2.
    fn palette(states: &[BlockState]) -> List {
        let entry = |state: &BlockState| {
            let mut properties = Compound::new();
            for (name, value) in state.properties() {
                properties.insert(name, value);
            }
            let mut entry = Compound::new().with("Name", state.block().name());
            if !properties.is_empty() {
                entry.insert("Properties", properties);
            }
            Tag::Compound(entry)
        };
        List(states.iter().map(entry).collect())
    }

    /// The palette entry of each block; 2731 is prime, so all `n` are used.
    fn entry_at(at: usize, n: usize) -> usize {
        (at * 2731 + 7) % n
    }

    /// The data of a section with all `n` palette entries, at `bits` a block.
    fn section_data(n: usize, bits: usize) -> Vec<i64> {
        let per_long = 64 / bits;
        let mut data = vec![0_i64; 4096_usize.div_ceil(per_long)];
        for at in 0..4096 {
            data[at / per_long] |=
                i64::try_from(entry_at(at, n)).unwrap() << (at % per_long * bits);
        }
        data
    }

    fn assert_blocks(chunk: &soulshale_chunk::ProtoChunk, states: &[BlockState], what: &str) {
        // The world starts at Y -64, so section 4 is the ninth.
        let section = &chunk.chunk.sections()[8];
        for at in 0..4096_u32 {
            assert_eq!(
                section.block(at & 15, at >> 8, at >> 4 & 15),
                states[entry_at(at as usize, states.len())].0,
                "{what}, block {at}"
            );
        }
    }

    /// Sections of a world with more than 1,024 states load with every block in its place, also
    /// the 11-bit ones (1,025 to 2,048 states) that Vanilla's fixer scrambles.
    #[test]
    fn old_sections_of_very_many_states_load_unchanged() {
        let codec = codec(&[]).with_old_chunks(OldChunks::upgraded([]));
        for (n, bits) in [(1024_usize, 10), (1025, 11), (2048, 11), (2049, 12)] {
            let states = many_states(n, None);
            let section = Compound::new()
                .with("Y", 4_i8)
                .with("Palette", palette(&states))
                .with("BlockStates", section_data(n, bits));
            let level = Compound::new()
                .with("xPos", POS.x)
                .with("zPos", POS.z)
                .with("Status", "full")
                .with("Sections", List(vec![Tag::Compound(section)]));
            let old = Compound::new()
                .with("DataVersion", 2730_i32)
                .with("Level", level);
            let read = codec
                .read(POS, &old)
                .unwrap_or_else(|e| panic!("{n} states: {e}"));
            assert_blocks(&read, &states, &format!("{n} states"));
        }
    }

    /// A 1.20 chunk with one section, as the upgrade of whole worlds writes it.
    fn many_state_chunk(palette: List, data: Vec<i64>) -> Compound {
        let blocks = Compound::new().with("palette", palette).with("data", data);
        let section = Compound::new().with("Y", 4_i8).with("block_states", blocks);
        let mut root = chunk(3463, "minecraft:stone");
        root.insert("sections", List(vec![Tag::Compound(section)]));
        root
    }

    /// Sections of 1,025 to 2,048 states whose palettes beta.31 to beta.40 padded with air to
    /// 2,049 entries load, are saved and load again with every block in its place. Real sections
    /// of 2,049 states are still read by the format, wherever their air is, and one that fits
    /// neither way stays unreadable.
    #[test]
    fn sections_padded_by_an_earlier_upgrade_load() {
        let codec = codec(&[]);
        let load_twice = |root: &Compound, states: &[BlockState], what: &str| {
            let read = codec
                .read(POS, root)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_blocks(&read, states, what);
            let again = codec.read(POS, &codec.write(&read).unwrap()).unwrap();
            assert_blocks(&again, states, what);
        };
        for n in [1025_usize, 1500, 2048] {
            for air in [None, Some(0), Some(n - 1)] {
                let states = many_states(n, air);
                let mut padded = states.clone();
                padded.resize(2049, BlockState::AIR);
                let root = many_state_chunk(palette(&padded), section_data(n, 11));
                assert!(check_section_data(&root).is_err());
                load_twice(&root, &states, &format!("{n} states, air at {air:?}"));
            }
        }
        for air in [None, Some(0), Some(1500), Some(2048)] {
            let states = many_states(2049, air);
            let root = many_state_chunk(palette(&states), section_data(2049, 12));
            check_section_data(&root).unwrap();
            load_twice(&root, &states, &format!("2049 states, air at {air:?}"));
        }
        let mut padded = many_states(1500, Some(0));
        padded.resize(2049, BlockState::AIR);
        let damaged = many_state_chunk(palette(&padded), section_data(1501, 11));
        assert!(codec.read(POS, &damaged).is_err());
    }

    /// Entities of a mod refuse an old record; an old POI record gets the fixes, also without
    /// a `DataVersion`.
    #[test]
    fn old_entities_and_poi_are_upgraded_or_refused() {
        let entities = |id: &str| {
            Compound::new().with("DataVersion", 3337_i32).with(
                "Entities",
                List(vec![Tag::Compound(Compound::new().with("id", id))]),
            )
        };
        let read = read_entities(POS, &entities("minecraft:cow")).unwrap();
        assert!(read.upgraded && read.value.len() == 1);
        assert!(reason(read_entities(POS, &entities("mod:cow"))).contains("mod:cow"));

        let record = Compound::new()
            .with("type", "minecraft:bee_hive")
            .with("free_tickets", 0_i32)
            .with("pos", vec![1, 2, 3]);
        let root = Compound::new().with("4", List(vec![Tag::Compound(record)]));
        let poi = read_poi(POS, root).unwrap();
        assert!(poi.upgraded);
        assert!(poi.value.windows(7).any(|w| w == b"beehive"));
    }
}
