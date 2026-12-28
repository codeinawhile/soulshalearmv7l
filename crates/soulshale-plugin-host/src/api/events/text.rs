//! The text forms the generic event records use for lists (block positions, JSON arrays) as values.

use std::fmt::Write as _;

use soulshale_abi::BlockPos;

/// Block positions from `x,y,z;x,y,z`; malformed entries are skipped.
pub(crate) fn positions(text: &str) -> Vec<BlockPos> {
    text.split(';')
        .filter_map(|p| {
            let mut c = p.split(',').map(|n| n.trim().parse::<i32>());
            match (c.next(), c.next(), c.next(), c.next()) {
                (Some(Ok(x)), Some(Ok(y)), Some(Ok(z)), None) => Some(BlockPos { x, y, z }),
                _ => None,
            }
        })
        .collect()
}

/// Blocks and their states of `x,y,z,state;x,y,z,state` (state ids); others are skipped.
pub(crate) fn blocks_with_states(text: &str) -> (Vec<BlockPos>, Vec<u32>) {
    text.split(';')
        .filter_map(|p| {
            let mut c = p.split(',').map(|n| n.trim().parse::<i64>().ok());
            match (c.next(), c.next(), c.next(), c.next(), c.next()) {
                (Some(Some(x)), Some(Some(y)), Some(Some(z)), Some(Some(state)), None) => Some((
                    BlockPos {
                        x: i32::try_from(x).ok()?,
                        y: i32::try_from(y).ok()?,
                        z: i32::try_from(z).ok()?,
                    },
                    u32::try_from(state).ok()?,
                )),
                _ => None,
            }
        })
        .unzip()
}

/// Block positions as `x,y,z;x,y,z`.
pub(crate) fn positions_text(positions: impl Iterator<Item = BlockPos>) -> String {
    let mut out = String::new();
    for p in positions {
        if !out.is_empty() {
            out.push(';');
        }
        let _ = write!(out, "{},{},{}", p.x, p.y, p.z);
    }
    out
}

/// The numbers of a JSON array of integers; others are skipped.
pub(crate) fn json_numbers(text: &str) -> Vec<i32> {
    let inner = text.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .collect()
}
