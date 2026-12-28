//! The records and trampolines of the slot registrations.

#![allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]

use abi::slots::{GeneratorPopulateDataFn, gen_step};
use abi::{Bytes, Items, ItemsMut, Str};

use super::*;

/// Biome 1 below Y 0, 0 above; populates one block, a cow and a chest.
struct Lands;

impl ChunkGenerator for Lands {
    fn steps(&self) -> GenStepMask {
        GenStepMask {
            size: soulshale_abi::size_of::<GenStepMask>(),
            built_in: gen_step::STRUCTURES,
            plugin: gen_step::BIOMES,
        }
    }

    fn step(&self, _step: u32, _chunks: &mut [GenChunkView<'_>]) -> Result<()> {
        Ok(())
    }

    fn biomes_at(&self, cells: &[BlockPos], out: &mut [u32]) -> Result<()> {
        for (cell, biome) in cells.iter().zip(out) {
            *biome = u32::from(cell.y < 0);
        }
        Ok(())
    }

    fn populate(
        &self,
        chunks: &mut [GenChunkView<'_>],
        population: &mut Population<'_>,
    ) -> Result<()> {
        let kinds: Vec<&str> = population.existing().map(|b| b.kind()).collect();
        assert_eq!(kinds, ["minecraft:furnace"]);
        let (blocks, biomes) = chunks[0].parts();
        blocks[0] = biomes[0] + 7;
        population.entity("{id:\"minecraft:cow\"}")?;
        population.block_entity(chunks[0].x(), chunks[0].z(), "{id:\"minecraft:chest\"}")
    }

    fn populates(&self, chunk_x: i32, _chunk_z: i32) -> Result<bool> {
        Ok(chunk_x == 3)
    }

    fn spawn(&self) -> Option<BlockPos> {
        Some(BlockPos {
            x: 900,
            y: 70,
            z: -40,
        })
    }
}

/// The optional calls are offered only when chosen, and reach the trait's methods.
#[test]
fn options_offer_the_biome_lookup_and_population() {
    let plain = Generator::named("lands").spec(std::ptr::null_mut());
    assert!(plain.biomes.is_none() && plain.populate.is_none());
    assert!(plain.populates.is_none());
    assert!(plain.populate_with_data.is_none() && plain.spawn.is_none() && plain.flags == 0);
    let entities = Generator::named("lands")
        .population()
        .spec(std::ptr::null_mut());
    assert!(entities.populate.is_some() && entities.populate_with_data.is_none());

    let factory = Box::into_raw(Box::new(Factory {
        create: Box::new(|world| {
            assert_eq!((world.name(), world.generator_id()), ("world", "calm"));
            Ok(Box::new(Lands) as Box<dyn ChunkGenerator>)
        }),
        block_entities: true,
    }));
    let spec = Generator::named("lands")
        .replace()
        .biomes_at()
        .block_entities()
        .existing_block_entities()
        .spawn()
        .populates()
        .spec(factory.cast());
    assert_eq!(
        spec.flags,
        generator_flag::REPLACE | generator_flag::BLOCK_ENTITIES
    );
    assert!(spec.populate.is_none());
    let world = GenWorld {
        size: soulshale_abi::size_of::<GenWorld>(),
        dimension: Str::new("minecraft:overworld"),
        min_y: -64,
        height: 384,
        seed: 1,
        name: Str::new("world"),
        generator_id: Str::new("calm"),
        biomes: Items::EMPTY,
        uid: Uuid::NIL,
    };
    let mut instance = std::ptr::null_mut();
    // SAFETY: the records live for the calls; `instance` is destroyed at the end.
    unsafe {
        assert_eq!(
            (spec.create)(spec.user, &raw const world, &raw mut instance),
            status::OK
        );
        let cells = [
            BlockPos { x: 0, y: -8, z: 0 },
            BlockPos { x: 4, y: 8, z: 0 },
        ];
        let mut out = [9_u32; 2];
        let out_view = ItemsMut {
            ptr: out.as_mut_ptr(),
            len: out.len(),
        };
        let s = spec.biomes.unwrap()(instance, Items::new(&cells), out_view);
        assert_eq!((s, out), (status::OK, [1, 0]));

        let mut origin = BlockPos { x: 0, y: 0, z: 0 };
        let s = spec.spawn.unwrap()(instance, &raw mut origin);
        assert_eq!((s, origin.x, origin.z), (status::OK, 900, -40));

        for (x, expected) in [(3, 1), (4, 0)] {
            let mut populates = 1;
            let s = spec.populates.unwrap()(instance, x, -2, &raw mut populates);
            assert_eq!((s, populates), (status::OK, expected));
        }

        let (mut blocks, mut biomes) = (vec![0_u32; 16 * 16], vec![2_u32; 16]);
        let chunk = GenChunk {
            size: soulshale_abi::size_of::<GenChunk>(),
            x: 3,
            z: -2,
            radius: 0,
            min_y: 0,
            height: 1,
            blocks: ItemsMut {
                ptr: blocks.as_mut_ptr(),
                len: blocks.len(),
            },
            biomes: ItemsMut {
                ptr: biomes.as_mut_ptr(),
                len: biomes.len(),
            },
            structures: Items::EMPTY,
        };
        let furnace = GenBlockEntity {
            size: soulshale_abi::size_of::<GenBlockEntity>(),
            area: 0,
            pos: BlockPos {
                x: 48,
                y: 0,
                z: -32,
            },
            kind: Str::new("minecraft:furnace"),
            nbt: Bytes::new(&[]),
        };
        let populate: GeneratorPopulateDataFn = spec.populate_with_data.unwrap();
        let chunks = Items::new(std::slice::from_ref(&chunk));
        let added =
            raw::read_bytes(|sink| populate(instance, chunks, Items::new(&[furnace]), sink))
                .unwrap();
        assert_eq!(blocks[0], 9);
        assert_eq!(
            String::from_utf8(added).unwrap(),
            "{id:\"minecraft:cow\"}{cx:3,cz:-2,block_entity:{id:\"minecraft:chest\"}}"
        );
        (spec.destroy)(instance);
        drop(Box::from_raw(factory));
    }
}
