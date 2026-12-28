//! Server-wide calls: broadcasts, statistics, the server list text, access lists.

use std::net::IpAddr;
use std::time::Duration;

pub use soulshale_abi::server::report_kind;
use soulshale_abi::server::{AccessEntry, ServerResources, ServerStats, access_list};
use soulshale_abi::{Str, Uuid};

use crate::error::{ErrorCode, Result};
use crate::nbt::{Compound, Nbt};
use crate::offline::OfflinePlayer;
use crate::raw;
use crate::text::{Text, string};

/// Sends a chat message to every player.
pub fn broadcast(message: impl Into<Text>) -> Result<()> {
    raw::server::broadcast(&message.into())
}

/// The server's tick count, ticks per second (`tps`), average milliseconds per tick (`mspt`, both
/// over the last 100 ticks) and players. [`raw::server::tick_window`] has the median, minimum,
/// maximum and percentiles over up to 6000 ticks, [`resources`] the memory and CPU use.
pub fn stats() -> Result<ServerStats> {
    raw::server::stats()
}

/// The memory and CPU use of the server process ([`resources`]). `None`: the platform does not
/// tell, or there is no reading yet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Resources {
    /// Resident memory in bytes (the working set on Windows), with the Java virtual machine of
    /// Java plugins.
    pub memory_used: Option<u64>,
    /// The memory limit of the container, service or job the server runs in, in bytes; also
    /// `None` without a limit.
    pub memory_limit: Option<u64>,
    /// Cores in use, on average over the last 5 seconds (1.5: one and a half cores busy).
    pub cpu_used: Option<f64>,
    /// The cores the server may use: its CPU quota (may be a fraction), else the CPUs it may
    /// run on.
    pub cpu_cores: Option<f64>,
}

impl From<ServerResources> for Resources {
    fn from(r: ServerResources) -> Resources {
        let cores = |v: f64| (v >= 0.0).then_some(v);
        Resources {
            memory_used: u64::try_from(r.memory_used).ok(),
            memory_limit: u64::try_from(r.memory_limit).ok(),
            cpu_used: cores(r.cpu_used),
            cpu_cores: cores(r.cpu_cores),
        }
    }
}

/// The latest reading of the server's memory and CPU use. From any thread and without waiting:
/// the first call of any plugin starts the readings (one per second for all plugins, also while
/// the server is paused), so call it once in `load` when you show the values later. The memory
/// is there a moment after the first call, the CPU use a second later.
pub fn resources() -> Result<Resources> {
    raw::server::resources().map(Resources::from)
}

/// The latest performance report of a [`report_kind`] as JSON: the figures of `/soulshale lag`,
/// `/soulshale profile` or `/soulshale memory`, with `schema`, `kind` and `uptime_millis`, the
/// uptime of the server when it was made.
///
/// Never waits. [`report_kind::LAG`] and [`report_kind::PROFILE`] are the last finished
/// measurement. [`report_kind::MEMORY`] is what was gathered last; when that is over ten seconds
/// old, the call has it gathered anew for the next one. [`ErrorCode::NotFound`] while there is no
/// report, as for the first call for the memory: ask again a moment later.
pub fn report(kind: u32) -> Result<String> {
    raw::server::report(kind)
}

/// Starts a lag measurement, as `/soulshale lag`, and returns its number. It takes `length` rounded
/// up to seconds, 1 to 300. Nobody sees a message. [`event::ReportFinish`](crate::event::ReportFinish)
/// tells its end; [`report`] with [`report_kind::LAG`] then gives it, with that `number`.
///
/// Not for permanent use: while it runs every entity, block entity and scheduled tick is timed.
/// [`stats`] and [`raw::server::tick_window`] cost nothing.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] for another length, [`ErrorCode::Limit`] while a lag or profile
/// measurement runs or is being evaluated, whoever started it, [`ErrorCode::Denied`] while
/// `commands.blocked` has that command.
pub fn start_lag(length: Duration) -> Result<u64> {
    let seconds = length
        .as_secs()
        .saturating_add(u64::from(length.subsec_nanos() > 0));
    raw::server::start_lag(u32::try_from(seconds).unwrap_or(u32::MAX))
}

/// The Minecraft version and the software a server runs ([`version`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerVersion {
    /// The name of the Minecraft version, e.g. `26.4.1` (Paper's `getMinecraftVersion`).
    pub game: String,
    /// The Java protocol version of `game`.
    pub protocol: i32,
    /// The name of the server software, e.g. `Soulshale`.
    pub software: String,
    /// The version of the server software, e.g. `0.1.0-beta.36`.
    pub software_version: String,
}

/// The Minecraft version and the software the server runs. From any thread, also in `load`; it
/// stays the same while the server runs. Servers up to 0.1.0-beta.38 answer
/// [`ErrorCode::WrongPhase`] in `load`: read it in `enable` there.
pub fn version() -> Result<ServerVersion> {
    let mut found = None;
    raw::server::version(&mut |v| {
        found = Some(ServerVersion {
            game: string(v.game),
            protocol: v.protocol,
            software: string(v.software),
            software_version: string(v.software_version),
        });
    })?;
    found.ok_or_else(|| ErrorCode::NotFound.into())
}

/// How long the server has been running, since its start began: the same for every plugin, also
/// one that was reloaded or added later, and not touched by a change of the system time. From any
/// thread, also in `load`. For the time of the start subtract it from the current time.
pub fn uptime() -> Result<Duration> {
    raw::server::uptime().map(Duration::from_millis)
}

/// A restart the server has planned ([`planned_restart`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedRestart {
    /// The time left in whole seconds, rounded up; zero when it is due with the next tick or
    /// `running`.
    pub left: Duration,
    /// The countdown is over and the server stops for the restart: nothing cancels it any more.
    pub running: bool,
    /// The reason; empty for none.
    pub reason: String,
}

/// The restart that is planned, by whomever: a plugin, a command, `restart.schedule` or a
/// scheduled task. `None` when there is none, also after it was cancelled. From any thread, once
/// the server runs (not in `load`).
pub fn planned_restart() -> Result<Option<PlannedRestart>> {
    let mut found = None;
    raw::server::planned_restart(&mut |r| {
        found = Some(PlannedRestart {
            left: Duration::from_secs(r.seconds.into()),
            running: r.running != 0,
            reason: string(r.reason),
        });
    })?;
    Ok(found)
}

/// Shows `text` to whoever sits at the server's console, and writes `log` everywhere else the
/// console's lines go: `logs/latest.log`, [`event::ServerLog`](crate::event::ServerLog) of other
/// plugins and the control socket. For what should not stay in a file that people pass on, such as
/// a player's balance. Both lines start with the plugin's id. From any thread, once the server runs
/// (not in `load`).
///
/// Under Docker, systemd and many panels something else records what the console shows, `text`
/// too. A program that runs the server inside itself only gets `log`.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when `log` has nothing to read in it,
/// [`ErrorCode::Unsupported`] when the console leaves out lines at `INFO` (`SOULSHALE_LOG`).
/// Nothing is shown or written then.
pub fn show_on_console(text: &str, log: &str) -> Result<()> {
    raw::server::show_on_console(text, log)
}

/// The text of the server list as it is now: what a plugin last set with [`set_motd`], else the
/// configured one. From any thread.
pub fn motd() -> Result<Text> {
    raw::server::motd().map(Text::json)
}

/// The offset from UTC in seconds (east is positive) at `unix_ms` milliseconds since the Unix
/// epoch, in the server's time zone (`schedule.timezone` of `soulshale.toml`, else the
/// system's): add it to a UTC time for the local one. Ask again for another moment, as daylight
/// saving time changes it. From any thread, once the server runs (not in `load`).
pub fn utc_offset(unix_ms: i64) -> Result<i32> {
    raw::server::utc_offset(unix_ms)
}

/// Sets the text of the server list until the server stops; [`motd`] returns it at once.
/// An error (`INVALID_ARGUMENT`), and the old one stays, when it is too long: clients read at most
/// 32,767 characters of the whole answer as JSON, of which the server icon as Base64 and 2,048 for
/// the version and the players are taken off.
pub fn set_motd(motd: &Text) -> Result<()> {
    raw::server::set_motd(motd)
}

/// Why, until when and by whom somebody is banned ([`ban`], [`ban_ip`]):
/// `Ban::new("griefing").until(end).by("Alex")`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ban {
    /// The reason; empty for none.
    pub reason: String,
    /// When it ends, in milliseconds since the Unix epoch; `None`: never.
    pub expires: Option<i64>,
    /// Who banned; empty: `Server`.
    pub source: String,
    /// When it was made, in milliseconds since the Unix epoch; `None`: now. For a changed ban that
    /// keeps its date. Servers before `soulshale.server` 1.18 always take now.
    pub created: Option<i64>,
}

impl Ban {
    /// A ban for good by the server, with a reason (empty: none).
    pub fn new(reason: impl Into<String>) -> Ban {
        Ban {
            reason: reason.into(),
            ..Ban::default()
        }
    }

    /// Until `expires`, in milliseconds since the Unix epoch.
    #[must_use]
    pub fn until(mut self, expires: i64) -> Ban {
        self.expires = Some(expires);
        self
    }

    /// By `source`, as `/banlist` shows it.
    #[must_use]
    pub fn by(mut self, source: impl Into<String>) -> Ban {
        self.source = source.into();
        self
    }

    /// Made at `created`, in milliseconds since the Unix epoch.
    #[must_use]
    pub fn made(mut self, created: i64) -> Ban {
        self.created = Some(created);
        self
    }
}

/// Adds a player to an access list or removes it (`access_set`). An empty name: the one the
/// server knows.
pub(crate) fn set_access(
    list: u32,
    (player, name): (Uuid, &str),
    on: bool,
    ban: &Ban,
) -> Result<()> {
    let known = if name.is_empty() && player != Uuid::NIL {
        OfflinePlayer::of(player).name()?
    } else {
        None
    };
    // The record's 0 is a ban for good, or one made now.
    if ban.expires == Some(0) || ban.created == Some(0) {
        return Err(ErrorCode::InvalidArgument.into());
    }
    let entry = AccessEntry {
        size: soulshale_abi::size_of::<AccessEntry>(),
        list,
        player,
        name: Str::new(known.as_deref().unwrap_or(name)),
        reason: Str::new(&ban.reason),
        expires: ban.expires.unwrap_or(0),
        source: Str::new(&ban.source),
        created: ban.created.unwrap_or(0),
    };
    // SAFETY: every pointer in the record is borrowed for the call.
    unsafe { raw::server::access_set(&entry, on) }
}

/// Bans a player, who is kicked when online, and replaces an earlier ban. `name` is what
/// `/banlist` shows, for a player who was never here; empty: the name the server knows.
/// [`OfflinePlayer::pardon`] lifts the ban, a ban with an end also ends by itself.
pub fn ban(player: Uuid, name: &str, ban: &Ban) -> Result<()> {
    set_access(access_list::BAN, (player, name), true, ban)
}

/// The ban of a player that holds now, with its date, to change a part of it and [`ban`] again;
/// `None` for a player who is not banned. The server keeps whole seconds.
pub fn ban_of(player: Uuid) -> Result<Option<Ban>> {
    if !raw::server::access_get(access_list::BAN, player, "")? {
        return Ok(None);
    }
    find_ban(access_list::BAN, |entry| {
        let id = text_of(entry, "uuid").replace('-', "");
        u128::from_str_radix(&id, 16).ok() == Some(player.to_u128())
    })
}

/// The ban of an IP address that holds now, as [`ban_of`].
pub fn ip_ban_of(ip: &str) -> Result<Option<Ban>> {
    if !is_ip_banned(ip)? {
        return Ok(None);
    }
    let address = |text: &str| {
        let text = text.trim().trim_matches(['[', ']']);
        text.parse().ok().map(|ip: IpAddr| ip.to_canonical())
    };
    let wanted = address(ip);
    find_ban(access_list::IP_BAN, |entry| {
        address(text_of(entry, "ip")) == wanted
    })
}

fn text_of<'a>(entry: &'a Compound, name: &str) -> &'a str {
    entry.get(name).and_then(Nbt::as_str).unwrap_or_default()
}

/// The entry of a ban list that `is` it.
fn find_ban(list: u32, is: impl Fn(&Compound) -> bool) -> Result<Option<Ban>> {
    let mut found = None;
    raw::server::ban_entries(list, &mut |entry| {
        if found.is_none()
            && let Ok(Nbt::Compound(entry)) = Nbt::from_json(entry)
            && is(&entry)
        {
            found = Some(Ban {
                reason: text_of(&entry, "reason").to_owned(),
                expires: date_millis(text_of(&entry, "expires")),
                source: text_of(&entry, "source").to_owned(),
                created: date_millis(text_of(&entry, "created")),
            });
        }
    })?;
    Ok(found)
}

/// A date of the ban lists (`2026-11-24 14:05:09 +0100`) in milliseconds since the Unix epoch;
/// `None` for other text (`forever`).
fn date_millis(text: &str) -> Option<i64> {
    let mut parts = text.split(' ');
    let (date, time, zone) = (parts.next()?, parts.next()?, parts.next()?);
    let numbers = |text: &str, by: char| -> Option<[i64; 3]> {
        let mut all = text.splitn(3, by).map(|n| n.parse::<i64>().ok());
        Some([all.next()??, all.next()??, all.next()??])
    };
    let ([year, month, day], [hour, minute, second]) = (numbers(date, '-')?, numbers(time, ':')?);
    let zone: i64 = zone.parse().ok()?;
    let in_range = (0..=999_999_999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..60).contains(&second)
        && zone.abs() < 2400;
    if !in_range {
        return None;
    }
    // Days since 1970, with years that begin in March.
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let leap_days = year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    let days = year * 365 + leap_days + (153 * month + 2) / 5 + day - 719_469;
    let offset = zone / 100 * 60 + zone % 100;
    Some(((days * 24 + hour) * 60 + minute - offset) * 60_000 + second * 1000)
}

/// Puts a player on the whitelist. `name` as for [`ban`].
pub fn add_to_whitelist(player: Uuid, name: &str) -> Result<()> {
    set_access(
        access_list::WHITELIST,
        (player, name),
        true,
        &Ban::default(),
    )
}

/// Makes a player an operator. `name` as for [`ban`].
pub fn add_operator(player: Uuid, name: &str) -> Result<()> {
    set_access(access_list::OPERATOR, (player, name), true, &Ban::default())
}

/// Bans an IP address, whose players are kicked, and replaces an earlier ban of it.
/// `InvalidArgument` for a text that is no address.
pub fn ban_ip(ip: &str, ban: &Ban) -> Result<()> {
    set_access(access_list::IP_BAN, (Uuid::NIL, ip), true, ban)
}

/// Lifts the ban of an IP address.
pub fn pardon_ip(ip: &str) -> Result<()> {
    set_access(access_list::IP_BAN, (Uuid::NIL, ip), false, &Ban::default())
}

/// Whether an IP address is banned now.
pub fn is_ip_banned(ip: &str) -> Result<bool> {
    raw::server::access_get(access_list::IP_BAN, Uuid::NIL, ip)
}

/// Whether the whitelist is on. Whether it lets a player in:
/// [`OfflinePlayer::may_join`](crate::OfflinePlayer::may_join).
pub fn whitelist_on() -> Result<bool> {
    raw::server::access_get(access_list::WHITELIST_ON, Uuid::NIL, "")
}

/// Switches the whitelist on or off for good, as `/whitelist on` and `off`: with
/// `enforce-whitelist` who is not on it is kicked.
pub fn set_whitelist_on(on: bool) -> Result<()> {
    let nobody = (Uuid::NIL, "");
    set_access(access_list::WHITELIST_ON, nobody, on, &Ban::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_of_the_ban_lists() {
        for (text, expected) in [
            ("1970-01-01 01:00:00 +0100", Some(0)),
            ("2024-02-29 23:59:59 +0000", Some(1_709_251_199_000)),
            ("2017-07-13 23:10:00 -0330", Some(1_500_000_000_000)),
            ("2096-10-02 07:06:40 +0000", Some(4_000_000_000_000)),
            ("forever", None),
            ("2024-13-01 00:00:00 +0000", None),
        ] {
            assert_eq!(date_millis(text), expected, "{text}");
        }
    }

    #[test]
    fn unavailable_figures_are_none() {
        let record = ServerResources {
            size: soulshale_abi::size_of::<ServerResources>(),
            memory_used: 1 << 30,
            memory_limit: -1,
            cpu_used: 0.0,
            cpu_cores: -1.0,
        };
        let expected = Resources {
            memory_used: Some(1 << 30),
            cpu_used: Some(0.0),
            ..Resources::default()
        };
        assert_eq!(Resources::from(record), expected);
    }
}
