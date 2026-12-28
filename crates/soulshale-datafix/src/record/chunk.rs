//! A chunk record a plugin keeps in a file of its own (a backup, a schematic).

use std::borrow::Cow;

use soulshale_nbt::{Compound, Tag};

use super::{
    RecordError, check_copies, check_version, qualified_name, read, with_stack_for, write,
};
use crate::pre120::ChunkContext;
use crate::{Ctx, is_old, upgrade_chunk_of_any_version};

/// The largest chunk record in bytes.
pub const MAX_CHUNK_NBT: usize = 1 << 22;
/// What a chunk record may take in memory (estimated like Vanilla's `NbtAccounter`).
const MAX_MEMORY: u64 = 64 << 20;
/// What the chunk fixes may add to it: 50,000 ticks of an unfinished chunk, far above what a game
/// has.
const ROOM: usize = 32 << 20;

/// Upgrades a chunk record (an uncompressed NBT compound with a root name, as in `region/`) of
/// the version its `DataVersion` names to this server's version; one of that version comes back
/// as it is. `generator` is the generator type of its dimension ([`ChunkContext::generator`]).
///
/// It holds what [`super::upgrade_record`] does: the same limits but for the sizes, a small stack,
/// and what this server does not know stays unchanged.
pub fn upgrade_chunk_record<'a>(
    dimension: &str,
    generator: &str,
    nbt: &'a [u8],
) -> Result<Cow<'a, [u8]>, RecordError> {
    let dimension = qualified_name(dimension).ok_or(RecordError::Invalid(
        "the dimension is no valid name".into(),
    ))?;
    if nbt.len() > MAX_CHUNK_NBT {
        return Err(RecordError::Limit("the chunk is larger than 4 MiB"));
    }
    let context = ChunkContext {
        dimension: &dimension,
        generator,
        room: ROOM,
    };
    with_stack_for(nbt, || upgrade(context, nbt))
}

fn upgrade<'a>(context: ChunkContext<'_>, nbt: &'a [u8]) -> Result<Cow<'a, [u8]>, RecordError> {
    let mut root = read(nbt, MAX_MEMORY)?;
    let version = root
        .get("DataVersion")
        .and_then(Tag::as_i64)
        .and_then(|version| i32::try_from(version).ok())
        .ok_or(RecordError::NoVersion)?;
    check_version(version)?;
    let version = i64::from(version);
    let (x, z) = position(&root, version)?;
    check_copies(&root)?;
    if !is_old(version) {
        return Ok(Cow::Borrowed(nbt));
    }
    upgrade_chunk_of_any_version(&mut root, context).map_err(|refusal| {
        if refusal.is_limit() {
            RecordError::Limit("the upgraded chunk takes too much memory")
        } else {
            RecordError::Invalid(format!("chunk {x}, {z}: {refusal}").into())
        }
    })?;
    write(&Tag::Compound(root)).map(Cow::Owned)
}

/// The position the chunk says it has: in `Level` until `ChunkRenamesFix` (2842).
fn position(root: &Compound, version: i64) -> Result<(i32, i32), RecordError> {
    let fields = if Ctx::new(version).runs(2842_0) {
        let level = root.get("Level").and_then(Tag::as_compound);
        level.ok_or(RecordError::Invalid(
            "the chunk has no Level compound".into(),
        ))?
    } else {
        root
    };
    let coordinate = |name| {
        let value = fields.get(name).and_then(Tag::as_i64);
        value.and_then(|value| i32::try_from(value).ok())
    };
    coordinate("xPos")
        .zip(coordinate("zPos"))
        .ok_or(RecordError::Invalid("the chunk has no position".into()))
}
