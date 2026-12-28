//! The operator tools' plugin events (events 1.9), fired on the global owner. Without
//! subscribers each costs one mask test.

use soulshale_abi::events::event as slot;
use soulshale_plugin_host::GameEvent;

use crate::server::Server;
use crate::world::WorldId;

/// Fires `ev`, whose handlers may read and write every world; whether one cancelled it.
fn fire(server: &mut Server, mut ev: GameEvent<'_>) -> bool {
    server.fire_global(|plugins| {
        plugins.game_event(None, &mut ev);
    });
    ev.cancelled
}

fn wants(server: &Server, kind: u32) -> bool {
    server.global().plugin.plugins.wants(kind)
}

/// `SERVER_RESTART_SCHEDULE` (may be cancelled; whether it may happen) or
/// `SERVER_RESTART_CANCEL`.
pub(crate) fn restart(server: &mut Server, schedule: bool, seconds: u64, reason: &str) -> bool {
    let kind = if schedule {
        slot::SERVER_RESTART_SCHEDULE
    } else {
        slot::SERVER_RESTART_CANCEL
    };
    !wants(server, kind)
        || !fire(
            server,
            GameEvent {
                kind,
                value: i64::try_from(seconds).unwrap_or(i64::MAX),
                text: reason,
                ..GameEvent::default()
            },
        )
        || !schedule
}

/// `SERVER_BACKUP_START`; whether the backup may start.
pub(crate) fn backup_start(server: &mut Server) -> bool {
    !wants(server, slot::SERVER_BACKUP_START)
        || !fire(
            server,
            GameEvent {
                kind: slot::SERVER_BACKUP_START,
                ..GameEvent::default()
            },
        )
}

/// `SERVER_BACKUP_FINISH` with the archive, or why it failed.
pub(crate) fn backup_finish(server: &mut Server, archive: Result<&str, &str>) {
    if !wants(server, slot::SERVER_BACKUP_FINISH) {
        return;
    }
    let reason = archive.err().map_or_else(String::new, |why| {
        let remote = crate::server::backup::remote(server.config());
        super::failure::for_plugins(why, server.frame().operator.dir(), remote.as_ref())
    });
    fire(
        server,
        GameEvent {
            kind: slot::SERVER_BACKUP_FINISH,
            value: i64::from(archive.is_ok()),
            text: archive.unwrap_or(""),
            key: &reason,
            ..GameEvent::default()
        },
    );
}

/// `REPORT_FINISH`: the measurement `number` ended.
pub(crate) fn report_finish(server: &mut Server, kind: crate::profiler::Kind, number: u64) {
    use soulshale_abi::server::report_kind;
    if wants(server, slot::REPORT_FINISH) {
        let kind = match kind {
            crate::profiler::Kind::Lag => report_kind::LAG,
            crate::profiler::Kind::Profile => report_kind::PROFILE,
        };
        fire(
            server,
            GameEvent {
                kind: slot::REPORT_FINISH,
                cause: kind,
                value: i64::try_from(number).unwrap_or(i64::MAX),
                ..GameEvent::default()
            },
        );
    }
}

/// `error`, why a world was not loaded or unloaded, as plugins may read it
/// ([`super::failure`]).
pub(crate) fn world_error(server: &Server, error: &str) -> String {
    super::failure::for_plugins(error, server.frame().operator.dir(), None)
}

/// `WORLD_LOAD_FAILED` or `WORLD_UNLOAD_FAILED` (`kind`) of the world `key`.
pub(crate) fn world_failed(server: &mut Server, kind: u32, key: &str, reason: &str) {
    if wants(server, kind) {
        let reason = world_error(server, reason);
        fire(
            server,
            GameEvent {
                kind,
                key,
                text: &reason,
                ..GameEvent::default()
            },
        );
    }
}

/// `WORLD_SNAPSHOT_FINISH` of the copy `name` of the world `key`, or why there is none.
pub(crate) fn snapshot_finish(
    server: &mut Server,
    key: &str,
    name: &str,
    copied: Result<(), &str>,
) {
    if wants(server, slot::WORLD_SNAPSHOT_FINISH) {
        let reason = copied
            .err()
            .map_or_else(String::new, |why| world_error(server, why));
        fire(
            server,
            GameEvent {
                kind: slot::WORLD_SNAPSHOT_FINISH,
                key,
                state: name,
                value: i64::from(copied.is_ok()),
                text: &reason,
                ..GameEvent::default()
            },
        );
    }
}

/// What a pregeneration event tells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pregen {
    pub(crate) world: WorldId,
    pub(crate) center: (i32, i32),
    pub(crate) radius: i32,
    pub(crate) chunks: u64,
}

/// `WORLD_PREGEN_START` (whether it may start) and `WORLD_PREGEN_FINISH` (`finished`: every
/// chunk done).
pub(crate) fn pregen(server: &mut Server, p: Pregen, finish: Option<bool>) -> bool {
    let kind = match finish {
        None => slot::WORLD_PREGEN_START,
        Some(_) => slot::WORLD_PREGEN_FINISH,
    };
    !wants(server, kind)
        || !fire(
            server,
            GameEvent {
                kind,
                world: u32::from(p.world.0),
                pos: [p.center.0, p.radius, p.center.1],
                value: i64::try_from(p.chunks).unwrap_or(i64::MAX),
                extra: i64::from(finish == Some(true)),
                ..GameEvent::default()
            },
        )
        || finish.is_some()
}
