//! The light a client shows: it lights the block changes it gets itself and keeps light data the
//! way `LayerLightSectionStorage` does. Data for a section it keeps no light for waits
//! (`queuedSections`) and becomes the section's light once a block is built near it.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::Section;
use soulshale_chunk::chunk::Chunk;
use soulshale_chunk::light::{ChunkLight, LightNibbles, kept_layers};
use soulshale_chunk::packet::SectionMask;
use soulshale_chunk::slots::{ChunkStatus, LightEngine, Neighbours, ProtoChunk, WorldInfo};
use soulshale_light::BfsLightEngine;

use super::{Layer, SECTIONS};

const LAYERS: usize = SECTIONS + 2;

/// The layers of a chunk the client keeps light for, and the data that waits for the others.
#[derive(Default)]
struct Keep {
    stored: SectionMask,
    waiting: [HashMap<usize, LightNibbles>; 2],
}

pub struct ClientLight {
    engine: BfsLightEngine,
    chunks: HashMap<ChunkPos, Arc<ProtoChunk>>,
    keep: HashMap<ChunkPos, Keep>,
    /// The blocks changed since the last frame.
    changes: Vec<BlockPos>,
    /// Chunks that came whole since the last frame.
    whole: BTreeSet<ChunkPos>,
}

fn info() -> WorldInfo {
    WorldInfo {
        dimension: "minecraft:overworld".into(),
        dir: PathBuf::new(),
        min_y: -64,
        height: 384,
        seed: 0,
        has_sky_light: true,
        default_biome: 0,
        biomes: Arc::from(Vec::<String>::new()),
        air: 0,
    }
}

fn around(pos: ChunkPos) -> impl Iterator<Item = ChunkPos> {
    (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| ChunkPos::new(pos.x + dx, pos.z + dz)))
}

impl ClientLight {
    pub fn new() -> Self {
        ClientLight {
            engine: BfsLightEngine::new(&info()),
            chunks: HashMap::new(),
            keep: HashMap::new(),
            changes: Vec::new(),
            whole: BTreeSet::new(),
        }
    }

    pub fn chunk(&mut self, pos: ChunkPos, sections: Vec<Arc<Section>>) {
        let light = self.chunks.get(&pos).map_or_else(
            || ChunkLight::new(SECTIONS),
            |old| old.chunk.light().clone(),
        );
        let mut proto = ProtoChunk::empty(pos, &info());
        proto.status = ChunkStatus::Full;
        proto.light_on = true;
        proto.chunk = Chunk::from_sections(-4, sections, light);
        self.chunks.insert(pos, Arc::new(proto));
        self.whole.insert(pos);
    }

    pub fn block(&mut self, pos: BlockPos, state: u16) {
        let Some(chunk) = self.chunks.get_mut(&pos.chunk()) else {
            return;
        };
        let part = |v: i32| u32::try_from(v & 15).unwrap();
        let (x, z) = (part(pos.x), part(pos.z));
        if Arc::make_mut(chunk)
            .chunk
            .set_block(x, pos.y, z, state)
            .is_some()
        {
            self.changes.push(pos);
        }
    }

    /// The light data of a packet; it waits until the frame.
    pub fn data(&mut self, pos: ChunkPos, data: [Vec<Layer>; 2]) {
        let keep = self.keep.entry(pos).or_default();
        for (waiting, layers) in keep.waiting.iter_mut().zip(data) {
            for (i, layer) in layers.into_iter().enumerate() {
                if let Some(bytes) = layer {
                    waiting.insert(i, LightNibbles::Data(Arc::new(bytes.try_into().unwrap())));
                }
            }
        }
    }

    /// `putSectionState`: creates the layers kept from now on, from the data that waits or else
    /// from the light above; with `remove` those no longer kept go, and their waiting data.
    fn fit(&mut self, touched: &BTreeSet<ChunkPos>, remove: bool) {
        for at in touched
            .iter()
            .copied()
            .flat_map(around)
            .collect::<BTreeSet<_>>()
        {
            let kept = kept_layers(
                around(at)
                    .filter_map(|p| self.chunks.get(&p))
                    .map(|c| &c.chunk),
            );
            let Some(chunk) = self.chunks.get_mut(&at) else {
                continue;
            };
            let keep = self.keep.entry(at).or_default();
            if keep.stored == kept {
                continue;
            }
            let light = Arc::make_mut(chunk).chunk.light_mut();
            let mut stored = SectionMask::default();
            for i in (0..LAYERS).rev() {
                let (was, is) = (keep.stored.contains(i), kept.contains(i));
                if is && !was {
                    let above = LightNibbles::sky_below(&light.sky()[i + 1..]);
                    let [sky, block] = &keep.waiting;
                    light.sky_mut()[i] = sky.get(&i).cloned().unwrap_or(above);
                    light.block_mut()[i] =
                        block.get(&i).cloned().unwrap_or(LightNibbles::Uniform(0));
                } else if was && !is && remove {
                    light.sky_mut()[i] = LightNibbles::Absent;
                    light.block_mut()[i] = LightNibbles::Absent;
                    for waiting in &mut keep.waiting {
                        waiting.remove(&i);
                    }
                }
                if is || (was && !remove) {
                    stored.set(i);
                }
            }
            keep.stored = stored;
        }
    }

    /// `runLightUpdates` after the packets that came: the changed blocks' sections, their light,
    /// then the data of the layers the client keeps (`markNewInconsistencies`).
    pub fn frame(&mut self) {
        let changes = std::mem::take(&mut self.changes);
        let mut touched = std::mem::take(&mut self.whole);
        touched.extend(changes.iter().map(|pos| pos.chunk()));
        self.fit(&touched, false);
        if !changes.is_empty() {
            let mut all: Vec<_> = self.chunks.values().cloned().collect();
            all.sort_by_key(|chunk| chunk.pos);
            let lit = self.engine.relight(&changes, &Neighbours::new(&mut all));
            drop(all);
            for (pos, light) in lit {
                if let Some(chunk) = self.chunks.get_mut(&pos) {
                    *Arc::make_mut(chunk).chunk.light_mut() = light;
                }
            }
        }
        self.fit(&touched, true);
        for (pos, keep) in &mut self.keep {
            let Some(chunk) = self.chunks.get_mut(pos) else {
                continue;
            };
            let stored = keep.stored;
            if !keep
                .waiting
                .iter()
                .flat_map(|w| w.keys())
                .any(|&i| stored.contains(i))
            {
                continue;
            }
            let light = Arc::make_mut(chunk).chunk.light_mut();
            let [sky, block] = &mut keep.waiting;
            for (waiting, layers) in [(sky, 0), (block, 1)] {
                waiting.retain(|&i, layer| {
                    if !stored.contains(i) {
                        return true;
                    }
                    let layers = if layers == 0 {
                        light.sky_mut()
                    } else {
                        light.block_mut()
                    };
                    layers[i] = layer.clone();
                    false
                });
            }
        }
    }

    /// The cells of `pos` whose light differs from what `other` shows, as text.
    pub fn differs(&self, other: &ClientLight, pos: ChunkPos) -> Option<String> {
        let (mine, theirs) = (self.chunks.get(&pos)?, other.chunks.get(&pos)?);
        let (mine, theirs) = (mine.chunk.light(), theirs.chunk.light());
        for (kind, a, b) in [
            ("sky", mine.sky(), theirs.sky()),
            ("block", mine.block(), theirs.block()),
        ] {
            for i in 0..LAYERS {
                let (a, b) = (shown(a, i, kind == "sky"), shown(b, i, kind == "sky"));
                let wrong = (0..4096u32).filter(|&c| {
                    let (x, y, z) = (c & 15, c >> 8, c >> 4 & 15);
                    a.get(x, y, z) != b.get(x, y, z)
                });
                let wrong = wrong.count();
                if wrong > 0 {
                    let at = a.get(8, 8, 8);
                    return Some(format!(
                        "{kind} light of layer {i} in {pos:?}: {wrong} cells, {at} in the middle"
                    ));
                }
            }
        }
        None
    }
}

/// What a client shows of layer `i`: an absent sky layer as the light above.
fn shown(layers: &[LightNibbles], i: usize, sky: bool) -> LightNibbles {
    match &layers[i] {
        LightNibbles::Absent if sky => LightNibbles::sky_below(&layers[i + 1..]),
        LightNibbles::Absent => LightNibbles::Uniform(0),
        layer => layer.clone(),
    }
}
