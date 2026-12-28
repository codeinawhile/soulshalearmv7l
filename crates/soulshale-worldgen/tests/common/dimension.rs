//! A dimension of the Vanilla pack with an area of its chunks, and what plans on them did.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::json;
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::Section;
use soulshale_chunk::slots::{Apart, ChunkGenerator, ProtoChunk as Stored, WorldInfo};
use soulshale_data::block::{BlockId, BlockState};
use soulshale_data::names;
use soulshale_datapack::LoadedPacks;
use soulshale_nbt::Tag;
use soulshale_world::area::ChunkArea;
use soulshale_worldgen::feature::region::FarBlocks;
use soulshale_worldgen::parts::SharedParts;
use soulshale_worldgen::slot::{FeaturePlan, FeaturePlanner, FeatureRequest, PlanError};
use soulshale_worldgen::template::StructureTemplateManager;
use soulshale_worldgen::{
    DimensionSpec, FlatSettings, ProtoChunk, TerrainGenerator, VanillaChunkGenerator,
};

/// The seed of the dimensions.
pub const SEED: i64 = 372;

/// The generator of a dimension with an area of its chunks around chunk 0, 0.
pub struct Dimension {
    pub generator: VanillaChunkGenerator,
    pub area: ChunkArea,
    planner: FeaturePlanner,
}

impl Dimension {
    /// Of `side` chunks along each side, for `overworld`, `the_nether`, `the_end`, or `flat` and
    /// `void` as the server builds them.
    pub fn new(name: &str, packs: &Arc<LoadedPacks>, side: i32) -> Self {
        Self::around(name, packs, ChunkPos::new(0, 0), side)
    }

    /// [`Self::new`] with the area around `center`.
    pub fn around(name: &str, packs: &Arc<LoadedPacks>, center: ChunkPos, side: i32) -> Self {
        let preset = |p: &str| json!({"type": "minecraft:multi_noise", "preset": p});
        let (noise_settings, source, min_y, height) = match name {
            "overworld" | "flat" | "void" => (
                "minecraft:overworld",
                preset("minecraft:overworld"),
                -64,
                384,
            ),
            "the_nether" => ("minecraft:nether", preset("minecraft:nether"), 0, 256),
            _ => (
                "minecraft:end",
                json!({"type": "minecraft:the_end"}),
                0,
                256,
            ),
        };
        let spec = DimensionSpec {
            noise_settings,
            biome_source: &source,
            min_y,
            height,
            has_sky_light: min_y < 0,
        };
        let terrain = match name {
            "flat" => flat(packs, &FlatSettings::classic()),
            "void" => {
                let biome = names::worldgen::biome::THE_VOID;
                let json = json!({"layers": [], "biome": biome, "structure_overrides": []});
                flat(packs, &FlatSettings::from_json(&json).expect("settings"))
            }
            _ => TerrainGenerator::new(packs, spec, SEED).expect("generator"),
        };
        let biomes = terrain.biomes();
        let info = WorldInfo {
            dimension: format!("minecraft:{name}"),
            dir: std::env::temp_dir(),
            min_y,
            height: height.cast_unsigned(),
            seed: SEED,
            has_sky_light: min_y < 0,
            default_biome: biomes.id_of("minecraft:plains").expect("plains"),
            biomes: biomes.all().iter().map(|b| b.name.clone()).collect(),
            air: 0,
        };
        let generator = VanillaChunkGenerator::new(terrain, info);
        let apart = Apart {
            seed: None,
            structures: true,
            plugin: "test",
            own: None,
        };
        let corner = ChunkPos::new(center.x - side / 2, center.z - side / 2);
        let size = side.cast_unsigned();
        let mut area = ChunkArea::new(generator.detached(&apart).unwrap(), corner, (size, size));
        while !area.finished() {
            area.advance().expect("does not fail");
        }
        let planner = FeaturePlanner::for_generator(Arc::clone(packs), generator.shared());
        Dimension {
            generator,
            area,
            planner,
        }
    }

    pub fn chunk(&self, pos: ChunkPos) -> &Stored {
        self.area.chunk(pos).expect("a chunk of the area")
    }

    pub fn plan(&self, request: &FeatureRequest<'_>) -> Result<Option<FeaturePlan>, PlanError> {
        self.planner.plan(request, &|pos| self.area.chunk(pos))
    }

    /// The chunks of a square around chunk 0, 0 (`dz` outer), as `/place` copies them.
    pub fn protos(&self, radius: i32) -> Vec<ProtoChunk> {
        let square = square(radius);
        let copy = |pos: ChunkPos| {
            let chunk = &self.chunk(pos).chunk;
            ProtoChunk::from_sections(pos, chunk.min_y(), chunk.sections().to_vec(), true)
        };
        square.map(copy).collect()
    }

    pub fn set(&mut self, pos: BlockPos, block: BlockId) {
        let chunk = self.area.chunk_mut(pos.chunk()).expect("in the area");
        let [x, z] = [pos.x, pos.z].map(|c| (c & 15).cast_unsigned());
        chunk.chunk.set_block(x, pos.y, z, block.default_state().0);
    }

    pub fn take_over(&mut self, plan: FeaturePlan) {
        for chunk in plan.chunks {
            let pos = chunk.pos;
            *self.area.chunk_mut(pos).expect("in the area") = chunk;
        }
    }
}

fn flat(packs: &LoadedPacks, settings: &FlatSettings) -> TerrainGenerator {
    let templates = Arc::new(StructureTemplateManager::new(packs));
    let parts = SharedParts::new(templates);
    TerrainGenerator::flat_with_parts(packs, settings, -64, 384, true, SEED, &parts)
        .expect("generator")
}

impl FarBlocks for Dimension {
    fn far_block(&self, pos: BlockPos) -> Option<BlockState> {
        let [x, z] = [pos.x, pos.z].map(|c| (c & 15).cast_unsigned());
        let chunk = self.area.chunk(pos.chunk())?;
        Some(
            chunk
                .chunk
                .block(x, pos.y, z)
                .map_or(BlockState::AIR, BlockState),
        )
    }
}

pub fn square(radius: i32) -> impl Iterator<Item = ChunkPos> {
    (-radius..=radius).flat_map(move |z| (-radius..=radius).map(move |x| ChunkPos::new(x, z)))
}

pub type Blocks = BTreeSet<(i32, i32, i32, u16)>;

/// The blocks of `chunk` that are others than in `before`.
fn changes(before: &Stored, sections: &[Arc<Section>], out: &mut Blocks) {
    let min_y = before.chunk.min_y();
    let (mut old, mut new) = ([0; 4096], [0; 4096]);
    for ((was, is), section) in before.chunk.sections().iter().zip(sections).zip(0..) {
        if Arc::ptr_eq(was, is) {
            continue;
        }
        was.blocks().copy_to(&mut old);
        is.blocks().copy_to(&mut new);
        for ((was, is), at) in old.iter().zip(&new).zip(0..) {
            if was != is {
                let (x, z) = (
                    before.pos.x * 16 + (at & 15),
                    before.pos.z * 16 + (at >> 4 & 15),
                );
                out.insert((x, min_y + section * 16 + (at >> 8), z, *is));
            }
        }
    }
}

/// What the plan gives, checked against its own chunks.
pub fn given(dimension: &Dimension, plan: &FeaturePlan) -> Blocks {
    let list: Blocks = (plan.blocks.iter().map(|(p, s)| (p.x, p.y, p.z, s.0))).collect();
    assert_eq!(list.len(), plan.blocks.len(), "a block is given once");
    let mut made = Blocks::new();
    for chunk in &plan.chunks {
        changes(
            dimension.chunk(chunk.pos),
            chunk.chunk.sections(),
            &mut made,
        );
    }
    assert_eq!(list, made, "the plan's chunks have its blocks");
    list
}

/// What generation left in those of its chunks that are `within`: the blocks, where block entities are new, and how
/// many entities the chunks hold.
pub fn made(
    dimension: &Dimension,
    protos: &[ProtoChunk],
    within: impl Fn(ChunkPos) -> bool,
) -> (Blocks, BTreeSet<(i32, i32, i32)>, usize) {
    let (mut blocks, mut tiles, mut entities) = (Blocks::new(), BTreeSet::new(), 0);
    for proto in protos {
        let pos = proto.pos();
        if !within(pos) {
            continue;
        }
        let before = dimension.chunk(pos);
        changes(before, proto.sections(), &mut blocks);
        entities += proto.entities().len();
        for (at, data) in proto.block_entities() {
            let [x, z] = [at.x, at.z].map(|c| (c & 15).cast_unsigned());
            let was = BlockState(before.chunk.block(x, at.y, z).unwrap_or(0)).block();
            let dummy = data.get("id").and_then(Tag::as_str) == Some("DUMMY");
            if !dummy || was != proto.block(at.x, at.y, at.z).block() {
                tiles.insert((at.x, at.y, at.z));
            }
        }
    }
    (blocks, tiles, entities)
}

pub fn tiles(plan: &FeaturePlan) -> BTreeSet<(i32, i32, i32)> {
    for data in &plan.block_entities {
        assert!(data.kind.is_some(), "a type and no placeholder");
    }
    (plan
        .block_entities
        .iter()
        .map(|b| (b.pos.x, b.pos.y, b.pos.z)))
    .collect()
}
