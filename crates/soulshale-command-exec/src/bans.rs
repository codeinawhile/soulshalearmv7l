//! The ban commands (Vanilla's `BanPlayerCommands`, `BanIpCommands`, `BanListCommands`,
//! `PardonCommand`, `PardonIpCommand`) and the ban check at login (`canPlayerLogin`).

use crate::syntax::{BanListKind, CommandId};
use soulshale_abi::events::kick_cause;
use soulshale_command::error::CommandError;
use soulshale_command::{Arg as ErrArg, Parsed};
use soulshale_game::hooks::{Event, EventKind};
use soulshale_game::level::Level;
use soulshale_protocol::text::{Arg, Component};

use super::Env;
use super::source::CommandSource;
use crate::access::{Access, Ban, IpBan, UserBan};
use crate::player_list::Uuid;

fn missing(name: &str) -> CommandError {
    CommandError::new(
        "command.exception",
        vec![ErrArg::Str(format!("missing argument {name}"))],
    )
}

/// `BanListEntry.getReasonMessage`.
fn reason_message(ban: &Ban) -> Component {
    match &ban.reason {
        Some(reason) => Component::text(reason.as_str()),
        None => Component::translatable("multiplayer.disconnect.banned.reason.default", vec![]),
    }
}

/// `InetAddresses.isInetAddress`.
fn is_ip(text: &str) -> bool {
    crate::access::canonical_ip(text)
        .parse::<std::net::IpAddr>()
        .is_ok()
}

/// The disconnect reason of a banned player (`ip` = `None`) or address, if banned
/// (`PlayerList.canPlayerLogin`).
pub fn ban_reason(access: &Access, uuid: u128, ip: Option<&str>) -> Option<Component> {
    let (ban, key) = match ip {
        None => (access.ban_of(uuid)?.ban, "multiplayer.disconnect.banned"),
        Some(ip) => (
            access.ip_ban_of(ip)?.ban,
            "multiplayer.disconnect.banned_ip",
        ),
    };
    let mut reason = Component::translatable(format!("{key}.reason"), vec![reason_message(&ban)]);
    if let Some(expiry) = ban.expiry_text() {
        reason = reason.append(Component::translatable_args(
            format!("{key}.expiration"),
            vec![Arg::String(expiry)],
        ));
    }
    Some(reason)
}

/// A change of a ban list.
#[derive(Debug)]
pub enum BanChange<'a> {
    /// Bans a player.
    Ban(UserBan),
    /// Lifts a player's ban.
    Pardon(u128),
    /// Bans an address.
    BanIp(IpBan),
    /// Lifts the ban of an address.
    PardonIp(&'a str),
}

/// Changes a ban list, then tells the plugins (`BAN_CHANGE`); whether the list changed. A ban
/// that was over already is lifted without an event. `level`: that of `world` when the caller has
/// it at hand.
pub fn change_bans(
    access: &Access,
    frame: &dyn crate::CommandFrame,
    (world, level): (crate::WorldId, Option<&Level>),
    change: BanChange<'_>,
) -> bool {
    use soulshale_abi::{events::event::BAN_CHANGE, server::access_list};
    let wanted = frame.wants_event(BAN_CHANGE);
    // The list takes the entry: a copy of it only for a listener.
    let (list, add, told) = match change {
        BanChange::Ban(entry) => {
            let told = wanted.then(|| (entry.uuid.0, entry.name.clone(), entry.ban.clone()));
            if !access.ban(entry) {
                return false;
            }
            (access_list::BAN, true, told)
        }
        BanChange::BanIp(mut entry) => {
            entry.ip = crate::access::canonical_ip(&entry.ip);
            let told = wanted.then(|| (0, entry.ip.clone(), entry.ban.clone()));
            if !access.ban_ip(entry) {
                return false;
            }
            (access_list::IP_BAN, true, told)
        }
        BanChange::Pardon(player) => {
            let Some(was) = access.pardon(player) else {
                return false;
            };
            let told = (wanted && !was.ban.expired()).then_some((was.uuid.0, was.name, was.ban));
            (access_list::BAN, false, told)
        }
        BanChange::PardonIp(ip) => {
            let Some(was) = access.pardon_ip(ip) else {
                return false;
            };
            let told = (wanted && !was.ban.expired()).then_some((0, was.ip, was.ban));
            (access_list::IP_BAN, false, told)
        }
    };
    if let Some((player, name, ban)) = told {
        let mut event = Event {
            entity: player,
            text: name,
            cause: list,
            value: i64::from(add),
            extra: ban.expires_millis().unwrap_or(0),
            key: ban.reason.unwrap_or_default(),
            other_type: ban.source,
            ..Event::new(EventKind::BanChange)
        };
        frame.fire_event(world, level, &mut event);
    }
    true
}

/// [`change_bans`] for a command.
fn change(source: &CommandSource, env: &Env<'_>, change: BanChange<'_>) -> bool {
    let level = env.level_ref(source.world);
    let place = (source.world, level.as_deref());
    change_bans(&env.global.roster.access, env.frame, place, change)
}

/// The reason argument as plain text (`MessageArgument.getMessage(...).getString()`).
fn reason(
    env: &Env<'_>,
    source: &CommandSource,
    parsed: &Parsed<CommandId>,
) -> Result<Option<String>, CommandError> {
    parsed
        .args
        .message("reason")
        .map(|m| super::dispatch::resolve_message(env, source, m).map(|c| c.plain()))
        .transpose()
}

/// `BanPlayerCommands.banPlayers`.
fn ban(
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let global = env.global;
    let access = &global.roster.access;
    let profiles = super::dispatch::profiles(env, source, parsed)?;
    let reason = reason(env, source, parsed)?;
    let mut count = 0i32;
    for p in &profiles {
        if access.is_banned(p.uuid) {
            continue;
        }
        let ban = Ban::now(source.text_name(), reason.clone());
        let message = reason_message(&ban);
        let banned = UserBan {
            uuid: Uuid(p.uuid),
            name: p.name.clone(),
            ban,
        };
        change(source, env, BanChange::Ban(banned));
        count = count.saturating_add(1);
        source.send_success(
            global,
            Component::translatable(
                "commands.ban.success",
                vec![Component::text(p.name.as_str()), message],
            ),
            true,
        );
        let reason = Component::translatable("multiplayer.disconnect.banned", vec![]);
        // A plugin may keep the player.
        if let Some(world) = global.roster.players.world_of(Uuid(p.uuid))
            && let Some((sink, _)) = global.roster.players.connection(Uuid(p.uuid))
            && let Some(reason) =
                super::exec::ask_kick(env, world, p.uuid, &reason, kick_cause::BANNED)
        {
            sink.kick(reason);
        }
    }
    if count == 0 {
        return Err(CommandError::new("commands.ban.failed", vec![]));
    }
    Ok(count)
}

/// `BanIpCommands.banIpOrName`.
fn ban_ip(
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let global = env.global;
    let access = &global.roster.access;
    let target = parsed
        .args
        .string("target")
        .ok_or_else(|| missing("target"))?;
    let online = global.roster.players.snapshot();
    let ip = if is_ip(target) {
        crate::access::canonical_ip(target)
    } else {
        crate::access::unique_name(|| online.iter(), target, |p| p.name.as_str(), |p| p.uuid.0)
            .map(|p| crate::access::canonical_ip(&p.ip))
            .ok_or_else(|| CommandError::new("commands.banip.invalid", vec![]))?
    };
    if access.is_ip_banned(&ip) {
        return Err(CommandError::new("commands.banip.failed", vec![]));
    }
    let players: Vec<_> = online
        .into_iter()
        .filter(|p| crate::access::canonical_ip(&p.ip) == ip)
        .collect();
    let ban = Ban::now(source.text_name(), reason(env, source, parsed)?);
    let message = reason_message(&ban);
    let banned = IpBan {
        ip: ip.clone(),
        ban,
    };
    change(source, env, BanChange::BanIp(banned));
    source.send_success(
        global,
        Component::translatable_args(
            "commands.banip.success",
            vec![Arg::String(ip), Arg::from(message)],
        ),
        true,
    );
    let n = i32::try_from(players.len()).unwrap_or(i32::MAX);
    if !players.is_empty() {
        let names = players
            .iter()
            .map(|p| soulshale_game::player::display_name(&p.name, p.uuid.0))
            .collect();
        source.send_success(
            global,
            Component::translatable_args(
                "commands.banip.info",
                vec![Arg::Int(n), Arg::from(super::exec::format_list(names))],
            ),
            true,
        );
    }
    for p in &players {
        let reason = Component::translatable("multiplayer.disconnect.ip_banned", vec![]);
        if let Some(reason) =
            super::exec::ask_kick(env, p.world, p.uuid.0, &reason, kick_cause::IP_BANNED)
        {
            p.sink.kick(reason);
        }
    }
    Ok(n)
}

/// `BanListCommands.showList`.
fn ban_list(kind: BanListKind, source: &CommandSource, env: &Env<'_>) -> i32 {
    let global = env.global;
    let access = &global.roster.access;
    // `getEntries` of the `HashMap`s, keyed by UUID and by address.
    let users = || {
        super::teams::java_hash_order(
            access
                .bans()
                .into_iter()
                .map(|b| (b.uuid.to_string(), b.name, b.ban))
                .collect(),
            |(key, _, _)| key.as_str(),
        )
        .into_iter()
        .map(|(_, name, ban)| (name, ban))
        .collect::<Vec<_>>()
    };
    let ips = || {
        super::teams::java_hash_order(
            access
                .ip_bans()
                .into_iter()
                .map(|b| (b.ip, b.ban))
                .collect(),
            |(ip, _)| ip.as_str(),
        )
    };
    let list = match kind {
        BanListKind::All => {
            let mut all = users();
            all.extend(ips());
            all
        }
        BanListKind::Ips => ips(),
        BanListKind::Players => users(),
    };
    let n = i32::try_from(list.len()).unwrap_or(i32::MAX);
    if list.is_empty() {
        source.send_success(
            global,
            Component::translatable("commands.banlist.none", vec![]),
            false,
        );
    } else {
        source.send_success(
            global,
            Component::translatable_args("commands.banlist.list", vec![Arg::Int(n)]),
            false,
        );
        for (name, ban) in &list {
            source.send_success(
                global,
                Component::translatable_args(
                    "commands.banlist.entry",
                    vec![
                        Arg::from(Component::text(name.as_str())),
                        Arg::String(ban.source.clone()),
                        Arg::from(reason_message(ban)),
                    ],
                ),
                false,
            );
        }
    }
    n
}

/// Runs a ban command.
pub fn run(
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let global = env.global;
    match parsed.command {
        CommandId::Ban => ban(parsed, source, env),
        CommandId::BanIp => ban_ip(parsed, source, env),
        CommandId::BanList(kind) => Ok(ban_list(kind, source, env)),
        CommandId::Pardon => {
            let profiles = super::dispatch::profiles(env, source, parsed)?;
            let mut count = 0i32;
            for p in &profiles {
                if change(source, env, BanChange::Pardon(p.uuid)) {
                    count = count.saturating_add(1);
                    source.send_success(
                        global,
                        Component::translatable(
                            "commands.pardon.success",
                            vec![Component::text(p.name.as_str())],
                        ),
                        true,
                    );
                }
            }
            if count == 0 {
                return Err(CommandError::new("commands.pardon.failed", vec![]));
            }
            Ok(count)
        }
        CommandId::PardonIp => {
            let ip = parsed
                .args
                .string("target")
                .ok_or_else(|| missing("target"))?;
            if !is_ip(ip) {
                return Err(CommandError::new("commands.pardonip.invalid", vec![]));
            }
            if !change(source, env, BanChange::PardonIp(ip)) {
                return Err(CommandError::new("commands.pardonip.failed", vec![]));
            }
            source.send_success(
                global,
                Component::translatable_args(
                    "commands.pardonip.success",
                    vec![Arg::String(ip.clone())],
                ),
                true,
            );
            Ok(1)
        }
        _ => Err(CommandError::new("command.unknown.command", vec![])),
    }
}
