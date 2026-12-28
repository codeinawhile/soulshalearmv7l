//! The reports of `/soulshale lag`, `/soulshale profile` and `/soulshale memory` as JSON for
//! plugins (`soulshale.server`'s `report`), described in `docs/plugins-items.md`: a new field
//! keeps the schema, a changed or removed one raises it.

use serde_json::{Map, Value, json};
use soulshale_base::ChunkPos;
use soulshale_platform::limits::ProcessStats;
use soulshale_platform::time::Duration;

use super::lag::{LagReport, LagRow, View};
use super::{Report, Row};
use crate::commands::{ServerFacts, rest, tick_history_bytes};
use crate::diagnostics::{WorldMemory, WorldSnapshot};

/// The version of the fields.
const SCHEMA: u32 = 1;
/// The most rows of a ranking of the lag report: the one of the chunks has every chunk with an
/// entity or a block entity.
const LAG_ROWS: usize = 100;

/// A row of either report; `chunk` only where it is one of a chunk.
fn row_json(
    (name, millis_per_tick, percent, count): (&str, f64, f64, u64),
    chunk: Option<&(String, ChunkPos)>,
) -> Value {
    let mut row = json!({
        "name": name,
        "millis_per_tick": millis_per_tick,
        "percent": percent,
        "count": count,
    });
    if let Some((dimension, pos)) = chunk {
        row["chunk"] = json!({ "dimension": dimension, "x": pos.x, "z": pos.z });
    }
    row
}

fn profile_rows(rows: &[Row]) -> Value {
    rows.iter()
        .map(|r| {
            let figures = (r.name.as_str(), r.millis_per_tick, r.percent, r.count);
            row_json(figures, r.chunk.as_ref())
        })
        .collect()
}

fn lag_rows(rows: &[LagRow]) -> Value {
    rows.iter()
        .take(LAG_ROWS)
        .map(|r| {
            let figures = (r.name.as_str(), r.millis_per_tick, r.percent, r.count);
            let mut row = row_json(figures, r.chunk.as_ref());
            row["details"] = json!(r.details);
            row
        })
        .collect()
}

/// A [`LagReport`] that finished at this uptime.
pub(crate) fn lag_json(uptime_millis: u64, report: &LagReport) -> String {
    let rankings: Map<String, Value> = View::ALL
        .into_iter()
        .map(|view| (view.word().to_owned(), lag_rows(report.rows(view))))
        .collect();
    json!({
        "schema": SCHEMA,
        "kind": "lag",
        "number": report.number,
        "uptime_millis": uptime_millis,
        "seconds": report.seconds,
        "ticks": report.ticks,
        "mspt": report.mspt,
        "tps": report.tps(),
        "rankings": rankings,
    })
    .to_string()
}

/// A profile [`Report`] that finished at this uptime.
pub(crate) fn profile_json(uptime_millis: u64, report: &Report) -> String {
    let (loads, load_time) = report.sync_loads;
    let (relights, waste) = (&report.relights, &report.waste);
    json!({
        "schema": SCHEMA,
        "kind": "profile",
        "number": report.number,
        "uptime_millis": uptime_millis,
        "seconds": report.seconds,
        "ticks": report.ticks,
        "mspt": report.mspt,
        "tps": report.tps(),
        "sync_loads": { "count": loads, "millis": millis(load_time) },
        "relights": {
            "computed": relights.computed,
            "discarded": relights.discarded,
            "millis": millis(relights.time),
        },
        "waste": {
            "made_full": waste.made_full,
            "steps_skipped": waste.steps_skipped,
            "loads_cancelled": waste.loads_cancelled,
            "done_unneeded": waste.done_unneeded,
            "unloaded_unfinished": waste.unloaded_unfinished,
            "unloaded_unsent": waste.unloaded_unsent,
            "reloaded": waste.reloaded,
        },
        "phases": profile_rows(&report.phases),
        "unattributed": profile_rows(&report.unattributed),
        "entity_types": profile_rows(&report.entity_types),
        "chunks": profile_rows(&report.chunks),
        "plugins": profile_rows(&report.plugins),
        "block_work": profile_rows(&report.block_work),
        "spawning": profile_rows(&report.spawning),
    })
    .to_string()
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// The parts of a world's memory, or of all worlds together.
fn world_memory_json(m: &WorldMemory) -> Value {
    json!({
        "chunks_bytes": m.chunks,
        "chunk_stored_bytes": m.chunk_stored,
        "entities_bytes": m.entities,
        "block_entities_bytes": m.block_entities,
        "chunk_packets_bytes": m.packets,
        "generation_state_bytes": m.generation_state,
        "generation_jobs_bytes": m.generation,
        "generation_jobs": m.generation_jobs,
        "generator_loaded": m.generator,
    })
}

/// The parts of the memory, gathered at this uptime.
pub(crate) fn memory_json(
    uptime_millis: u64,
    facts: &ServerFacts,
    worlds: &[WorldSnapshot],
    process: ProcessStats,
    huge_pages: Option<u64>,
) -> String {
    let rest = rest(facts, worlds, process);
    let network = facts.net.map(|n| {
        json!({
            "connections": n.connections,
            "buffers_bytes": n.buffers,
            "queued_bytes": n.queued,
        })
    });
    let rows: Value = worlds
        .iter()
        .map(|w| {
            let mut row = world_memory_json(&w.memory.unwrap_or_default());
            row["dimension"] = json!(w.dimension);
            row
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "kind": "memory",
        "uptime_millis": uptime_millis,
        "process_rss_bytes": process.rss,
        "process_peak_bytes": process.peak,
        "process_owned_bytes": process.owned,
        "memory_limit_bytes": facts.memory_limit,
        "huge_pages_bytes": huge_pages,
        "allocator_active_bytes": facts.allocator.active,
        "allocator_reserve_bytes": facts.allocator.reserve,
        "program_bytes": rest.program,
        "outside_heap_bytes": rest.outside_heap,
        "other_bytes": rest.other,
        "plugins": facts.plugins,
        "jvm": facts.jvm,
        "tick_history_bytes": tick_history_bytes(),
        "network": network,
        "totals": world_memory_json(&WorldMemory::total(worlds)),
        "worlds": rows,
    })
    .to_string()
}
