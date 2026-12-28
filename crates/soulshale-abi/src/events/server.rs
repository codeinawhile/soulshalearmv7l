//! Event records of the server's operator tools: restarts, backups and chunk pregeneration
//! (`/soulshale`).

use crate::prelude::*;

decl! {
    types {}
    consts {
        /// What reloaded the server's data packs ([`ReloadEvent::cause`]).
        pub mod reload_cause: u32 {
            /// `/reload` or `/datapack enable|disable`.
            COMMAND = 0,
            /// A plugin.
            PLUGIN = 1,
        }
        /// Since 1.96. What a console line is ([`LogLine::flags`]). A help to leave lines out, not
        /// a guarantee: plugins log what they like.
        pub mod log_flag: u32 {
            /// The server's own line about a command somebody issued.
            COMMAND = 1,
            /// The text holds an IP address, as `log-ips=false` would find it. Never with that
            /// setting, which leaves the addresses out of the text.
            ADDRESS = 2,
            /// The text was longer than 8 KiB and is cut.
            CUT = 4,
        }
    }
    structs {
        /// Since 1.9. `SERVER_MAINTENANCE`, which never fires (no maintenance mode any more).
        pub struct MaintenanceEvent {
            /// Header; cancellable: the mode stays as it is.
            pub header: EventHeader,
            /// Whether maintenance mode turns on (off: false).
            pub on: Bool,
            /// The reason (plain text; empty for none).
            pub reason: Str,
        }
        /// Since 1.9. `SERVER_RESTART_SCHEDULE` and `SERVER_RESTART_CANCEL`.
        pub struct RestartEvent {
            /// Header; cancellable for `SERVER_RESTART_SCHEDULE`: no restart is scheduled.
            pub header: EventHeader,
            /// Seconds until the restart (`SERVER_RESTART_CANCEL`: those that were left).
            pub seconds: u32,
            /// The reason (plain text; empty for none).
            pub reason: Str,
        }
        /// Since 1.9. `SERVER_BACKUP_START` and `SERVER_BACKUP_FINISH`.
        pub struct BackupEvent {
            /// Header; cancellable for `SERVER_BACKUP_START`: no backup is made.
            pub header: EventHeader,
            /// The archive (`SERVER_BACKUP_FINISH`); empty until then and when it failed.
            pub path: Str,
            /// Whether the archive was written (`SERVER_BACKUP_FINISH`).
            pub ok: Bool,
            /// Since 1.89. Why it failed, in English (`SERVER_BACKUP_FINISH`); empty when it
            /// worked. Paths are relative to the server folder; others and the access data of
            /// `backup.remote` are left out, the log has the whole error. A backup that was
            /// cancelled or skipped fires no such event. Read it only when the header's size
            /// covers it.
            pub reason: Str,
        }
        /// Since 1.9. `WORLD_PREGEN_START` and `WORLD_PREGEN_FINISH`.
        pub struct PregenEvent {
            /// Header; cancellable for `WORLD_PREGEN_START`: nothing is generated.
            pub header: EventHeader,
            /// The world.
            pub world: WorldHandle,
            /// Chunk X of the center.
            pub center_x: i32,
            /// Chunk Z of the center.
            pub center_z: i32,
            /// Radius in chunks: the square of `2 * radius + 1` chunks on each side.
            pub radius: i32,
            /// Chunks done (`WORLD_PREGEN_FINISH`; at the start those done before a restart).
            pub chunks: u64,
            /// Whether every chunk is done (`WORLD_PREGEN_FINISH`; false when cancelled).
            pub finished: Bool,
        }
        /// `SERVER_LIST_PING`. Since 1.30. Clients read at most 32,767 characters (UTF-16
        /// units) of the whole answer as JSON: when it gets longer, the longest replaced texts
        /// are dropped until it fits (the message of the day, icon and version go back to the
        /// server's own, the players shown to none), with one warning in the log.
        pub struct ServerListPingEvent {
            /// Header; cancellable: the client gets no answer (the server looks offline).
            pub header: EventHeader,
            /// The client's address.
            pub address: Str,
            /// The host name and port the client connected to (e.g. `mc.example.org:25565`).
            pub hostname: Str,
            /// The client's protocol version.
            pub client_protocol: i32,
            /// The message of the day as a JSON text component.
            /// Later handlers read what earlier ones set.
            pub motd: Str,
            /// Replaces the message of the day.
            pub motd_out: *const TextOut,
            /// The number of players shown online; changeable.
            pub online: i32,
            /// The player limit shown; changeable.
            pub max: i32,
            /// Whether the client sees no player numbers and names; changeable.
            pub hide_players: Bool,
            /// The players shown when hovering, as a JSON array of `{"name": ..., "id": ...}`.
            /// Later handlers read what earlier ones set.
            pub sample: Str,
            /// Replaces the players shown (the same form).
            pub sample_out: *const TextOut,
            /// The icon as a `data:image/png;base64,` URL; empty for none.
            /// Later handlers read what earlier ones set.
            pub favicon: Str,
            /// Replaces the icon (an empty text: none).
            pub favicon_out: *const TextOut,
            /// The version name shown.
            /// Later handlers read what earlier ones set.
            pub version: Str,
            /// Replaces the version name.
            pub version_out: *const TextOut,
            /// The protocol version the client compares with its own; changeable.
            pub protocol: i32,
            /// Since 1.46. `hostname` with the host exactly as the client sent it, up to a NUL
            /// ([`LoginEvent::handshake_host`](crate::events::LoginEvent::handshake_host)).
            pub handshake_host: Str,
        }
        /// `TICK_START` and `TICK_END`. Since 1.30.
        pub struct TickEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// The number of the tick (counting from the server's start).
            pub tick: u64,
            /// `TICK_END`: how long the tick took, in nanoseconds (0 at the start).
            pub duration: u64,
            /// `TICK_END`: the nanoseconds left until the next tick is due (negative when
            /// behind; 0 at the start).
            pub remaining: i64,
        }
        /// `PLUGIN_ENABLE` and `PLUGIN_DISABLE`. Since 1.30.
        pub struct PluginStateEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// The plugin's id.
            pub plugin: Str,
            /// Its version.
            pub version: Str,
        }
        /// `PLUGIN_API_ADDED` and `PLUGIN_API_REMOVED`. Since 1.65.
        pub struct PluginApiEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// The name of the API (`shop`, `shop:orders`).
            pub name: Str,
            /// The id of the plugin that offers it.
            pub plugin: Str,
            /// Its major version.
            pub major: u32,
            /// Its minor version.
            pub minor: u32,
        }
        /// `HANDLERS_CHANGED`. Since 1.66.
        pub struct HandlersEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// The kind of the plugin event.
            pub kind: u32,
            /// Non-zero when another plugin has an armed handler for it now.
            pub handled: Bool,
            /// The name of the plugin event.
            pub name: Str,
        }
        /// `WHITELIST_TOGGLE`. Since 1.74.
        pub struct WhitelistToggleEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// Whether the whitelist turns on.
            pub on: Bool,
        }
        /// `WHITELIST_CHANGE`. Since 1.78.
        pub struct WhitelistChangeEvent {
            /// Header; cancellable.
            pub header: EventHeader,
            /// The player.
            pub player: Uuid,
            /// Its name, empty when unknown.
            pub name: Str,
            /// Whether it is added (else removed).
            pub add: Bool,
        }
        /// A console line of [`ServerLogEvent::lines`]. Since 1.96.
        pub struct LogLine {
            /// Size of this record in bytes.
            pub size: u32,
            /// One of [`log_level`](crate::log_level).
            pub level: u32,
            /// Bits of [`log_flag`].
            pub flags: u32,
            /// When it was logged, in milliseconds since 1970 (UTC).
            pub time: i64,
            /// Counts the lines while a handler is armed. A gap means lines this plugin does not
            /// get: they did not fit, or are its own.
            pub seq: u64,
            /// The id of the plugin that logged it, empty for the server. The lines of Java
            /// plugins come from `openbukkit`, with `[Name]` in the text.
            pub plugin: Str,
            /// The text as the console shows it, without time, thread, level, `[id]` and colours;
            /// may hold line breaks.
            pub text: Str,
        }
        /// `SERVER_LOG`. Since 1.96.
        pub struct ServerLogEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// The lines since the last batch, the oldest first, `size` bytes apart. A line may
            /// arrive before it is in `logs/latest.log`.
            pub lines: Items<LogLine>,
            /// How many lines for this plugin did not fit since its last batch.
            pub dropped: u32,
        }
        /// `PLAYERS_SAVED`. Since 1.97.
        pub struct PlayersSavedEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// Every number `players.save_soon` returned up to this one is done: that state or a
            /// newer one is on disk. Numbers may be left out, so compare with `>=`.
            pub upto: u64,
        }
        /// `BAN_CHANGE`. Since 1.103.
        pub struct BanChangeEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// `access_list::BAN` or `access_list::IP_BAN` (`soulshale.server`).
            pub list: u32,
            /// Added or changed (else lifted).
            pub add: Bool,
            /// The player; nil for an address.
            pub player: Uuid,
            /// The player's name, or the address.
            pub name: Str,
            /// The reason; empty for none. For a lifted ban this, `source` and `expires` are
            /// those it had.
            pub reason: Str,
            /// Who banned, as `/banlist` shows it.
            pub source: Str,
            /// When it ends, in milliseconds since the Unix epoch; 0: never.
            pub expires: i64,
        }
        /// `REPORT_FINISH`. Since 1.103.
        pub struct ReportEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// `report_kind::LAG` or `report_kind::PROFILE` (`soulshale.server`).
            pub kind: u32,
            /// The number of the measurement: what `server.start_lag` wrote, and `number` in the
            /// JSON of `server.report`.
            pub number: u64,
        }
        /// `RESOURCES_RELOADED`. Since 1.30.
        pub struct ReloadEvent {
            /// Header (not cancellable).
            pub header: EventHeader,
            /// One of [`reload_cause`].
            pub cause: u32,
        }
    }
}
