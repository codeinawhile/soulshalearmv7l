//! What a plugin generator's populate step adds besides blocks: the entities and block
//! entities it returns, checked against the areas of its call, and the block entities its areas
//! already hold.

use soulshale_abi as abi;
use soulshale_abi::slots::{GenBlockEntity, GenChunk};
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::chunk::Chunk;
use soulshale_chunk::slots::{ChunkStatus, Neighbours, ProtoChunk};
use soulshale_data::block::BlockState;
use soulshale_nbt::{Compound, List, Tag};

use super::{Area, valid_state};

/// The server's form of a position the host checked.
pub(super) fn block_pos(pos: abi::BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y, pos.z)
}

/// Only positions in the batch's writable area can receive generation entities.
pub(super) fn population_entity(
    entity: Compound,
    records: &[GenChunk],
) -> Option<(ChunkPos, Compound)> {
    entity.get("id")?.as_str()?;
    let at = soulshale_game::mob::nbt_vec3(entity.get("Pos"))?;
    if !at.x.is_finite() || !at.y.is_finite() || !at.z.is_finite() {
        return None;
    }
    let pos = soulshale_base::BlockPos::containing(at.x, at.y, at.z).chunk();
    records
        .iter()
        .any(|r| {
            pos.x.abs_diff(r.x) <= r.radius
                && pos.z.abs_diff(r.z) <= r.radius
                && (f64::from(r.min_y)..f64::from(r.min_y) + f64::from(r.height)).contains(&at.y)
        })
        .then_some((pos, entity))
}

pub(super) fn population_block(
    record: &mut Compound,
    records: &[GenChunk],
) -> Option<(BlockPos, u16, Compound)> {
    let int = |c: &Compound, k: &str| match c.get(k) {
        Some(Tag::Int(n)) => Some(*n),
        _ => None,
    };
    let (cx, cz) = (int(record, "cx")?, int(record, "cz")?);
    let r = records.iter().find(|r| r.x == cx && r.z == cz)?;
    let Tag::Compound(data) = record.remove("block_entity")? else {
        return None;
    };
    let pos = BlockPos::new(int(&data, "x")?, int(&data, "y")?, int(&data, "z")?);
    let chunk = pos.chunk();
    if chunk.x.abs_diff(cx) > r.radius
        || chunk.z.abs_diff(cz) > r.radius
        || pos.y < r.min_y
        || pos.y.abs_diff(r.min_y) >= r.height
    {
        return None;
    }
    let kind = soulshale_data::registry::BLOCK_ENTITY_TYPE.id(data.get("id")?.as_str()?)?;
    Some((pos, kind, data))
}

pub(super) fn block_kind(chunk: &Chunk, at: BlockPos) -> Option<u16> {
    chunk
        .block(
            (at.x & 15).cast_unsigned(),
            at.y,
            (at.z & 15).cast_unsigned(),
        )
        .map(|state| BlockState(state).block().info().block_entity)
        .filter(|&kind| kind != u16::MAX)
}

/// Borrow only from the same proto chunks that supplied the block array. No chunk
/// is mutated or cloned until the synchronous callback has consumed the records.
pub(super) fn existing_tiles(chunk: &ProtoChunk, area: u32, out: &mut Vec<GenBlockEntity>) {
    for tile in &chunk.block_entities {
        let pos = tile.pos;
        if pos.chunk() != chunk.pos || block_kind(&chunk.chunk, pos) != tile.kind {
            continue;
        }
        let Some(kind) = tile
            .kind
            .and_then(|k| soulshale_data::registry::BLOCK_ENTITY_TYPE.name(k))
        else {
            continue;
        };
        out.push(GenBlockEntity {
            size: abi::size_of::<GenBlockEntity>(),
            area,
            pos: abi::BlockPos {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            },
            kind: abi::Str::new(kind),
            nbt: abi::Bytes::new(&tile.nbt),
        });
    }
}

pub(super) fn prune_tiles(chunk: &mut ProtoChunk) {
    chunk
        .block_entities
        .retain(|tile| tile.kind.is_none() || block_kind(&chunk.chunk, tile.pos) == tile.kind);
}

/// Gives the blocks of `sections` that have a block entity but no data of it in the chunk a new
/// one of its type, as Vanilla's generation (`WorldGenRegion.setBlock`) and Bukkit's chunk data
/// do. Whether any was missing. A finished chunk keeps its list: it may be live, and its blocks
/// alone are taken over.
pub(crate) fn add_missing_tiles(
    chunk: &mut ProtoChunk,
    sections: impl IntoIterator<Item = usize>,
) -> bool {
    // A moving piston gets its block entity only from the piston that moves it.
    let kind = |state: u16| {
        let block = BlockState(state).block();
        let kind = block.info().block_entity;
        (kind != u16::MAX && block != soulshale_data::block::ids::MOVING_PISTON).then_some(kind)
    };
    if chunk.status >= ChunkStatus::Full {
        return false;
    }
    let min = BlockPos::new(chunk.pos.x << 4, chunk.chunk.min_y(), chunk.pos.z << 4);
    let mut needed = std::collections::BTreeMap::new();
    for index in sections {
        let blocks = chunk.chunk.section_blocks(index);
        if !blocks.may_contain(|state| kind(state).is_some()) {
            continue;
        }
        let mut states = [0; 4096];
        blocks.copy_to(&mut states);
        let mut plain = None;
        for (i, &state) in (0_i32..).zip(&states) {
            if plain == Some(state) {
                continue;
            }
            match kind(state) {
                Some(kind) => {
                    let y = soulshale_base::jcast::len(index) * 16 + (i >> 8);
                    needed.insert(min.offset(i & 15, y, (i >> 4) & 15), kind);
                }
                None => plain = Some(state),
            }
        }
    }
    if needed.is_empty() {
        return false;
    }
    chunk
        .block_entities
        .retain(|tile| match (needed.get(&tile.pos), tile.kind) {
            (Some(&kind), Some(old)) if kind == old => {
                needed.remove(&tile.pos);
                true
            }
            (needs, _) => needs.is_none(),
        });
    for (&pos, &kind) in &needed {
        let Some(id) = soulshale_data::registry::BLOCK_ENTITY_TYPE.name(kind) else {
            continue;
        };
        let data = Compound::new()
            .with("id", id)
            .with("x", pos.x)
            .with("y", pos.y)
            .with("z", pos.z);
        let mut nbt = Vec::new();
        if soulshale_nbt::write::write_network_compound(&data, &mut nbt).is_ok() {
            chunk
                .block_entities
                .push(soulshale_chunk::slots::BlockEntityData {
                    pos,
                    kind: Some(kind),
                    nbt: nbt.into(),
                });
        }
    }
    !needed.is_empty()
}

pub(super) type TileChanges = std::collections::BTreeMap<BlockPos, (u16, Compound)>;
pub(super) type StoredTiles =
    std::collections::BTreeMap<BlockPos, soulshale_chunk::slots::BlockEntityData>;

/// A populator sees the block array, not the contents of containers made by features.
/// Keep unmentioned fields on the current block entity. Loot and explicit items are exclusive.
pub(super) fn prepare_tiles(
    group: &[ProtoChunk],
    neighbours: &Neighbours<'_>,
    tiles: std::collections::BTreeMap<ChunkPos, TileChanges>,
    area: &Area,
    blocks: &[Vec<u32>],
) -> Option<Vec<(ChunkPos, StoredTiles)>> {
    let mut changes = Vec::new();
    for (pos, mut added) in tiles {
        let chunk = group
            .iter()
            .find(|c| c.pos == pos)
            .or_else(|| neighbours.get(pos))?;
        // Check the returned array before altering any chunk, including its stored entities.
        let (ox, oz, states) = group.iter().zip(blocks).find_map(|(center, states)| {
            area.chunks(center.pos)
                .find(|&(_, _, p)| p == pos)
                .map(|(x, z, _)| (x, z, states))
        })?;
        for (at, (kind, data)) in &added {
            let y = at.y.abs_diff(area.min_y) as usize;
            let index = area.block_index(
                ox,
                oz,
                y / 16,
                (at.x & 15).cast_unsigned() as usize,
                y % 16,
                (at.z & 15).cast_unsigned() as usize,
            );
            let block = BlockState(valid_state(*states.get(index)?)?).block();
            if block.info().block_entity != *kind
                || (data.get("Items").is_some()
                    && data.get("LootTable").and_then(Tag::as_str).is_some())
            {
                return None;
            }
        }
        for old in &chunk.block_entities {
            let Some((kind, patch)) = added.get_mut(&old.pos) else {
                continue;
            };
            if *kind != old.kind? || old.kind != block_kind(&chunk.chunk, old.pos) {
                continue;
            }
            let mut input = &*old.nbt;
            let mut budget = soulshale_nbt::Budget::record(old.nbt.len());
            let Tag::Compound(mut data) =
                soulshale_nbt::read::read_network(&mut input, &mut budget).ok()??
            else {
                return None;
            };
            if patch.get("Items").is_some() {
                data.remove("LootTable");
                data.remove("LootTableSeed");
            } else if patch.get("LootTable").and_then(Tag::as_str).is_some() {
                data.remove("Items");
            }
            data.merge(patch);
            *patch = data;
        }
        let mut stored = StoredTiles::new();
        for (at, (kind, data)) in added {
            let mut bytes = Vec::new();
            soulshale_nbt::write::write_network_compound(&data, &mut bytes).ok()?;
            stored.insert(
                at,
                soulshale_chunk::slots::BlockEntityData {
                    pos: at,
                    kind: Some(kind),
                    nbt: bytes.into(),
                },
            );
        }
        changes.push((pos, stored));
    }
    Some(changes)
}

/// Use the same stored list as terrain features. The world consumes it once on
/// promotion to a full chunk, including when a partial chunk was saved and reloaded.
pub(super) fn append_entities(chunk: &mut ProtoChunk, added: Vec<Tag>) -> Option<()> {
    let mut tags = match &chunk.extra {
        Some(bytes) => {
            let Tag::Compound(tags) = soulshale_nbt::read::read_network(
                &mut &bytes[..],
                &mut soulshale_nbt::read::Budget::record(bytes.len()),
            )
            .ok()??
            else {
                return None;
            };
            tags
        }
        None => Compound::new(),
    };
    match tags.get_mut("entities") {
        Some(Tag::List(list)) => list.0.extend(added),
        None => tags.insert("entities", List(added)),
        Some(_) => return None,
    }
    let mut bytes = Vec::new();
    soulshale_nbt::write::write_network_compound(&tags, &mut bytes).ok()?;
    chunk.extra = Some(bytes.into());
    chunk.plugin_writes.entities = true;
    Some(())
}
