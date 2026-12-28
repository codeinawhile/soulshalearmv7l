//! The dense arrays a plugin generator works on: their geometry, filling them from chunks and
//! writing them back.

use soulshale_abi::slots::GenChunk;
use soulshale_abi::{self as abi, ItemsMut};
use soulshale_base::ChunkPos;
use soulshale_chunk::chunk::Chunk;
use soulshale_chunk::slots::{ProtoChunk, WorldInfo};
use soulshale_chunk::{Biomes, PalettedContainer, SectionBlocks};

use super::{valid_biome, valid_state};

/// The geometry of a [`GenChunk`]'s arrays: `w` block columns per side (`2 * radius + 1`
/// chunks), the world's height.
#[derive(Clone, Copy, Debug)]
pub(super) struct Area {
    pub(super) radius: u32,
    pub(super) w: usize,
    pub(super) min_y: i32,
    pub(super) height: usize,
    pub(super) default_biome: u16,
}

impl Area {
    pub(super) fn new(radius: u32, world: &WorldInfo) -> Self {
        Area {
            radius,
            w: 16 * (2 * radius as usize + 1),
            min_y: world.min_y,
            height: world.height as usize,
            default_biome: world.default_biome,
        }
    }

    pub(super) fn blocks_len(&self) -> usize {
        self.w * self.w * self.height
    }

    pub(super) fn biomes_len(&self) -> usize {
        (self.w / 4) * (self.w / 4) * (self.height / 4)
    }

    /// The chunks of the area around `center`: offset in chunks from its lowest corner, and
    /// position.
    #[allow(
        clippy::cast_possible_wrap,
        reason = "the area is a few chunks wide (the radius of a generation step)"
    )]
    pub(super) fn chunks(
        &self,
        center: ChunkPos,
    ) -> impl Iterator<Item = (usize, usize, ChunkPos)> {
        let side = 2 * self.radius as usize + 1;
        let r = self.radius as i32;
        (0..side * side).map(move |i| {
            let (ox, oz) = (i % side, i / side);
            (
                ox,
                oz,
                ChunkPos::new(center.x - r + ox as i32, center.z - r + oz as i32),
            )
        })
    }

    /// The record of the chunk at `pos` over the arrays.
    pub(super) fn record(
        &self,
        pos: ChunkPos,
        blocks: Option<&mut Vec<u32>>,
        biomes: &mut [u32],
    ) -> GenChunk {
        let (ptr, len) = blocks.map_or((std::ptr::null_mut(), 0), |b| (b.as_mut_ptr(), b.len()));
        GenChunk {
            size: abi::size_of::<GenChunk>(),
            x: pos.x,
            z: pos.z,
            radius: self.radius,
            min_y: self.min_y,
            height: self.height as u32,
            blocks: ItemsMut { ptr, len },
            biomes: ItemsMut {
                ptr: biomes.as_mut_ptr(),
                len: biomes.len(),
            },
            structures: abi::Items::EMPTY,
        }
    }

    /// Index of a block of the chunk at offset `ox`, `oz` (local `x`, `z`, section-relative `y`
    /// of section `s`).
    pub(super) fn block_index(
        &self,
        ox: usize,
        oz: usize,
        s: usize,
        x: usize,
        y: usize,
        z: usize,
    ) -> usize {
        ((s * 16 + y) * self.w + oz * 16 + z) * self.w + ox * 16 + x
    }

    pub(super) fn biome_index(
        &self,
        ox: usize,
        oz: usize,
        s: usize,
        x: usize,
        y: usize,
        z: usize,
    ) -> usize {
        let side = self.w / 4;
        ((s * 4 + y) * side + oz * 4 + z) * side + ox * 4 + x
    }

    /// The noise biomes of a chunk at its biomes step (Vanilla's 4³ cells; the default biome
    /// without them).
    pub(super) fn read_noise(&self, chunk: &ProtoChunk, biomes: &mut [u32]) {
        let Some(noise) = chunk.noise_biomes.as_deref() else {
            biomes.fill(u32::from(self.default_biome));
            return;
        };
        for (s, cells) in noise.iter().enumerate().take(self.height / 16) {
            for i in 0u32..64 {
                let (x, z, y) = (i & 3, (i >> 2) & 3, i >> 4);
                let index = self.biome_index(0, 0, s, x as usize, y as usize, z as usize);
                biomes[index] = u32::from(cells.get_at(x, y, z));
            }
        }
    }

    /// Writes the valid entries back into the chunk's noise biomes.
    pub(super) fn write_noise(&self, chunk: &mut ProtoChunk, biomes: &[u32], biome_count: usize) {
        let sections = chunk.chunk.section_count().min(self.height / 16);
        let mut cells = [self.default_biome; 64];
        let noise: Vec<PalettedContainer<Biomes>> = (0..sections)
            .map(|s| {
                match chunk.noise_biomes.as_deref().and_then(|n| n.get(s)) {
                    Some(old) => old.copy_to(&mut cells),
                    None => cells.fill(self.default_biome),
                }
                for (i, cell) in cells.iter_mut().enumerate() {
                    let index = self.biome_index(0, 0, s, i & 3, i >> 4, (i >> 2) & 3);
                    if let Some(id) = valid_biome(biomes[index], biome_count) {
                        *cell = id;
                    }
                }
                PalettedContainer::from_values(&cells)
            })
            .collect();
        chunk.noise_biomes = Some(noise.into());
    }

    /// Visits the contiguous X rows of a section in the wider population buffer.
    /// Unpack a mixed palette once, and reuse one row for a uniform section.
    pub(super) fn block_rows(
        &self,
        ox: usize,
        oz: usize,
        s: usize,
        section: SectionBlocks<'_>,
        mut visit: impl FnMut(usize, [u32; 16]) -> bool,
    ) -> bool {
        let start = self.block_index(ox, oz, s, 0, 0, 0);
        let offset = |row: usize| start + ((row >> 4) * self.w + (row & 15)) * self.w;
        if let Some(state) = section.single() {
            let row = [u32::from(state); 16];
            return (0..256).all(|i| visit(offset(i), row));
        }
        let mut states = [0; 4096];
        section.copy_to(&mut states);
        states
            .as_chunks::<16>()
            .0
            .iter()
            .enumerate()
            .all(|(i, row)| visit(offset(i), row.map(u32::from)))
    }

    /// Copies the chunk at offset `ox`, `oz` into the arrays; returns the number of sections
    /// it has there.
    pub(super) fn read(
        &self,
        chunk: &Chunk,
        ox: usize,
        oz: usize,
        blocks: Option<&mut [u32]>,
        biomes: &mut [u32],
    ) -> usize {
        // While the chunk is generated its blocks are dense: the sections hold only the biomes.
        let sections = &chunk.biome_sections()[..chunk.section_count().min(self.height / 16)];
        if let Some(blocks) = blocks {
            for s in 0..sections.len() {
                self.block_rows(ox, oz, s, chunk.section_blocks(s), |start, row| {
                    blocks[start..start + 16].copy_from_slice(&row);
                    true
                });
            }
        }
        for (s, section) in sections.iter().enumerate() {
            for y in 0..4 {
                for z in 0..4 {
                    for x in 0..4 {
                        // A cell's biome: its first block's (biomes are kept per block).
                        biomes[self.biome_index(ox, oz, s, x, y, z)] = u32::from(section.biome(
                            (x as u32) << 2,
                            (y as u32) << 2,
                            (z as u32) << 2,
                        ));
                    }
                }
            }
        }
        sections.len()
    }

    /// Fills the blocks of the chunk at offset `ox`, `oz` from section `from` up with `state`.
    pub(super) fn fill_blocks(
        &self,
        ox: usize,
        oz: usize,
        from: usize,
        state: u32,
        blocks: &mut [u32],
    ) {
        for s in from..self.height / 16 {
            for row in 0..256 {
                let start = self.block_index(ox, oz, s, 0, row >> 4, row & 15);
                blocks[start..start + 16].fill(state);
            }
        }
    }

    /// Whether the blocks of section `s` of the chunk at offset `ox`, `oz` differ from the
    /// chunk's (in valid entries).
    pub(super) fn section_differs(
        &self,
        chunk: &Chunk,
        ox: usize,
        oz: usize,
        s: usize,
        blocks: &[u32],
    ) -> bool {
        !self.block_rows(ox, oz, s, chunk.section_blocks(s), |start, row| {
            let new = &blocks[start..start + 16];
            new == row
                || new
                    .iter()
                    .zip(row)
                    .all(|(&state, old)| state == old || valid_state(state).is_none())
        })
    }

    /// Whether the arrays differ from the chunk at offset `ox`, `oz` (in valid entries).
    pub(super) fn differs(
        &self,
        chunk: &Chunk,
        ox: usize,
        oz: usize,
        blocks: &[u32],
        biomes: &[u32],
        biome_count: usize,
    ) -> bool {
        let sections = &chunk.biome_sections()[..chunk.section_count().min(self.height / 16)];
        for (s, section) in sections.iter().enumerate() {
            if self.section_differs(chunk, ox, oz, s, blocks) {
                return true;
            }
            for y in 0..4 {
                for z in 0..4 {
                    for x in 0..4 {
                        let biome = biomes[self.biome_index(ox, oz, s, x, y, z)];
                        let cell = section.biome((x as u32) << 2, (y as u32) << 2, (z as u32) << 2);
                        if valid_biome(biome, biome_count).is_some_and(|id| id != cell) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// Writes the biome cells that differ from what the plugin was given into the chunk at
    /// offset `at`, each into its 4³ blocks: the cells of `noise`, or without it the biomes of
    /// the cells' first blocks.
    pub(super) fn write_biomes(
        &self,
        chunk: &mut Chunk,
        at: (usize, usize),
        biomes: &[u32],
        noise: Option<&[PalettedContainer<Biomes>]>,
        biome_count: usize,
    ) {
        for s in 0..chunk.section_count().min(self.height / 16) {
            let section = &chunk.biome_sections()[s];
            let given = noise.and_then(|noise| noise.get(s));
            let cells: [Option<u16>; 64] = std::array::from_fn(|i| {
                let (x, y, z) = (i & 3, i >> 4, (i >> 2) & 3);
                let id = valid_biome(
                    biomes[self.biome_index(at.0, at.1, s, x, y, z)],
                    biome_count,
                )?;
                let (x, y, z) = (x as u32, y as u32, z as u32);
                let old = match given {
                    Some(noise) => noise.get_at(x, y, z),
                    None => section.biome(x << 2, y << 2, z << 2),
                };
                (id != old).then_some(id)
            });
            if cells.iter().any(Option::is_some) {
                chunk.biomes_mut(s).set_cells(&cells);
            }
        }
    }

    /// Writes the changed valid blocks into the chunk at offset `at`, those equal to `skip` left
    /// alone; returns the sections that changed.
    pub(super) fn write_blocks(
        &self,
        chunk: &mut Chunk,
        at: (usize, usize),
        blocks: &[u32],
        skip: Option<u32>,
    ) -> Vec<usize> {
        // A section at a time, the heightmaps once: as `set_block` on each block in this order.
        let mut changed = Vec::new();
        for s in 0..chunk.section_count().min(self.height / 16) {
            if let Some(skip) = skip
                && self.radius == 0
                && blocks[s * 4096..(s + 1) * 4096]
                    .iter()
                    .all(|&state| state == skip)
            {
                continue;
            }
            // A populate area changes few sections: comparing rows is much cheaper than
            // writing each entry.
            if skip.is_none() && !self.section_differs(chunk, at.0, at.1, s, blocks) {
                continue;
            }
            if chunk.write_section_blocks(s, |entry| {
                let (x, z, y) = (entry & 15, (entry >> 4) & 15, entry >> 8);
                let state = blocks[self.block_index(at.0, at.1, s, x, y, z)];
                if Some(state) == skip {
                    return None;
                }
                valid_state(state)
            }) {
                changed.push(s);
            }
        }
        if !changed.is_empty() {
            chunk.prime_live_heightmaps();
        }
        changed
    }
}
