//! The buffers a terrain job reuses from the one before.

use std::sync::Arc;

use soulshale_data::block::BlockState;

use crate::density::SamplerContext;

/// The reused buffers of one terrain job.
#[derive(Debug)]
pub(super) struct TerrainScratch {
    /// The caching sampler context, reset per chunk (Vanilla's fresh `NoiseChunk`).
    pub(super) ctx: SamplerContext,
    /// The context the density bounds are computed in.
    pub(super) bounds: SamplerContext,
    /// The dense block buffer of the chunk being built ([`ProtoChunk::begin_dense`]).
    pub(super) dense: Vec<u16>,
    /// The final density of the chunk volume.
    pub(super) density: Vec<f32>,
    /// The states of one column.
    pub(super) states: Vec<BlockState>,
    /// The blender bound to `ctx`.
    pub(super) blender: Option<Arc<crate::blending::Blender>>,
    /// The biome zoom of the chunk being built.
    pub(super) zoom: soulshale_chunk::biome_zoom::ChunkBiomeZoom,
}

impl TerrainScratch {
    /// Binds the chunk's blender (`None`: Vanilla's empty one).
    pub(super) fn bind_blender(&mut self, blender: Option<Arc<crate::blending::Blender>>) {
        self.ctx.set_blender(
            blender
                .clone()
                .map(|b| b as Arc<dyn crate::density::BlendSampler>),
        );
        self.blender = blender;
    }
}

impl Default for TerrainScratch {
    fn default() -> Self {
        Self {
            ctx: SamplerContext::new(true),
            bounds: SamplerContext::new(true),
            dense: Vec::new(),
            density: Vec::new(),
            states: Vec::new(),
            blender: None,
            zoom: soulshale_chunk::biome_zoom::ChunkBiomeZoom::default(),
        }
    }
}
