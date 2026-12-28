//! Structures plugins lay out with a world's generator and place on its areas.

use std::any::Any;
use std::sync::Arc;

use soulshale_abi::status;
use soulshale_abi::worldgen::area_status;
use soulshale_chunk::slots::LayoutError;
use soulshale_plugin_host::api::{Error, Result};
use soulshale_plugin_host::areas::{LaidOut, Layout, StructurePlacing, StructureRequest};
use soulshale_worldgen::slot::{FeaturePlan, LaidStructure, PlanError};

use super::{AreaSource, ChunkPos, Held, Shared, WorldAreas, block_pos};

/// What the areas of the bridge place ([`LaidOut`]).
struct Laid {
    /// A [`LaidStructure`]; dropped before what it needs.
    start: Box<dyn Any + Send + Sync>,
    _keeps: Option<Arc<dyn Any + Send + Sync>>,
    layout: Layout,
    /// As those of an area.
    shares: Option<Shared>,
}

pub(super) fn lay_out(
    areas: &WorldAreas,
    request: &StructureRequest<'_>,
) -> Result<(Layout, LaidOut)> {
    let shares = (!areas.own_tables()).then(|| areas.shared());
    if let Some(shared) = &shares {
        shared.used();
    }
    let [x, z] = request.chunk;
    let laid = areas
        .generator
        .lay_out(request.structure, ChunkPos::new(x, z), request.plugin)
        .map_err(|why| match why {
            LayoutError::Unsupported(why) => Error::new(area_status::WORLD_UNSUPPORTED, why),
            LayoutError::Unknown => Error::new(
                area_status::UNKNOWN_KEY,
                "the data packs have no such structure",
            ),
            LayoutError::NoStart => Error::new(
                area_status::CANNOT_START,
                "the structure cannot start in this chunk",
            ),
            LayoutError::Failed => {
                Error::new(status::ERROR, "the world's generator failed in the layout")
            }
        })?;
    let (min, max) = laid.bounds;
    let layout = Layout {
        pieces: u32::try_from(laid.pieces).unwrap_or(u32::MAX),
        settles: laid.settles,
        min: block_pos(min),
        max: block_pos(max),
    };
    let start = Laid {
        start: laid.start,
        _keeps: laid.keeps,
        layout,
        shares,
    };
    Ok((layout, Box::new(start)))
}

/// Places it on `chunks`, which stay as they are.
pub(super) fn place(
    chunks: &Held,
    laid: LaidOut,
    placing: &StructurePlacing,
) -> Result<FeaturePlan> {
    let foreign = |_| Error::new(status::ERROR, "not a structure of this world's generator");
    let Laid {
        start,
        _keeps,
        layout: Layout {
            settles, min, max, ..
        },
        shares,
    } = *laid.downcast::<Laid>().map_err(foreign)?;
    let start = start.downcast::<LaidStructure>().map_err(foreign)?;
    let offset = placing.offset_y;
    if settles && offset != 0 {
        return Err(Error::invalid(
            "the structure looks for the ground itself: it takes no offset",
        ));
    }
    let corner = |x: i32, z: i32| chunks.chunk(ChunkPos::new(x >> 4, z >> 4));
    let (Some(low), Some(_)) = (corner(min.x, min.z), corner(max.x, max.z)) else {
        return Err(Error::invalid("the structure's box is not in the area"));
    };
    let bottom = i64::from(low.chunk.min_y());
    let top = bottom + i64::from(low.chunk.height());
    let moved = |y: i32| i64::from(y) + i64::from(offset);
    if offset != 0 && (moved(max.y) < bottom || moved(min.y) >= top) {
        return Err(Error::invalid(
            "the offset moves the structure out of the world's height",
        ));
    }
    if let Some(shared) = &shares {
        shared.used();
    }
    let plan = start.place(placing.seed, offset, &|pos| chunks.chunk(pos));
    plan.map_err(|why| match why {
        PlanError::OutOfReach => Error::new(
            status::NOT_LOADED,
            "the structure reads a chunk the area does not have",
        ),
        PlanError::Unknown | PlanError::Invalid(_) => {
            Error::new(status::ERROR, "the structure cannot be placed")
        }
    })
}
