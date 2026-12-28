//! Restarts (`/soulshale restart`, `restart.schedule`): a countdown in the chat (the last ten
//! seconds also above the hotbar), then the server saves and exits with `restart.exit-code`,
//! which a process manager restarts. With `restart.keep-players` (Linux) the process instead
//! replaces itself with the server program and hands it the players' connections
//! ([`soulshale_net::handover`]).

use soulshale_platform::time::{Duration, Instant, UNIX_EPOCH};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use soulshale_protocol::text::{Arg, Component, style};

use super::lock;
use crate::global::Global;
use crate::server::Server;

/// Seconds left at which the countdown speaks.
const MARKS: [u64; 17] = [
    3600, 1800, 1200, 600, 300, 240, 180, 120, 60, 30, 15, 10, 5, 4, 3, 2, 1,
];

/// A scheduled restart.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    /// When the server stops.
    pub(crate) at: Instant,
    /// The reason (empty for none).
    pub(crate) reason: String,
    /// The seconds left the countdown spoke at last.
    announced: u64,
    /// The seconds left it speaks at; `None`: [`MARKS`].
    marks: Option<std::sync::Arc<[u32]>>,
    /// The scheduled task that started it (`[schedule.tasks.<name>]`).
    pub(crate) task: Option<String>,
}

impl Plan {
    /// Whole seconds left (rounded up).
    pub(crate) fn seconds_left(&self) -> u64 {
        let left = self
            .at
            .saturating_duration_since(soulshale_platform::time::now());
        left.as_secs() + u64::from(left.subsec_nanos() > 0)
    }
}

/// The restart countdown.
#[derive(Debug)]
pub(crate) struct Restarts {
    /// A restart is scheduled: the tick reads only this.
    pending: AtomicBool,
    plan: Mutex<Option<Plan>>,
    /// The exit code once the server stops for a restart; -1 for a plain stop.
    exit_code: AtomicI32,
    /// The restart hands the players to the new process (`restart.keep-players`).
    keep_players: AtomicBool,
    /// The local minute of the day (since the Unix epoch) of the last scheduled restart
    /// started, so a cancelled one does not start again.
    last_scheduled: Mutex<Option<i64>>,
    /// [`Restarts::set_end`].
    end: Mutex<Option<End>>,
}

/// Ends the process with an exit code while the server's thread is stuck in a plugin.
struct End(Box<dyn FnOnce(u8) + Send>);

impl std::fmt::Debug for End {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("End")
    }
}

impl Default for Restarts {
    fn default() -> Self {
        Restarts {
            pending: AtomicBool::new(false),
            plan: Mutex::new(None),
            exit_code: AtomicI32::new(-1),
            keep_players: AtomicBool::new(false),
            last_scheduled: Mutex::new(None),
            end: Mutex::new(None),
        }
    }
}

impl Restarts {
    /// The scheduled restart.
    pub(crate) fn plan(&self) -> Option<Plan> {
        if !self.pending.load(Ordering::Relaxed) {
            return None;
        }
        lock(&self.plan).clone()
    }

    /// The scheduled restart for the plugins. It stays there while the server stops for it.
    pub(crate) fn planned(&self) -> Option<soulshale_plugin_bridge::RestartPlan> {
        let plan = lock(&self.plan);
        let plan = plan.as_ref()?;
        let running = self.restarting();
        Some(soulshale_plugin_bridge::RestartPlan {
            seconds: if running { 0 } else { plan.seconds_left() },
            running,
            reason: plan.reason.clone(),
        })
    }

    /// Sets what ends the process where the server's thread cannot return
    /// ([`crate::Server::end_with`]).
    pub(crate) fn set_end(&self, end: Box<dyn FnOnce(u8) + Send>) {
        *lock(&self.end) = Some(End(end));
    }

    /// Ends the process with `code`, from any thread.
    pub(crate) fn end(&self, code: u8) {
        let end = lock(&self.end).take();
        log::logger().flush();
        match end {
            Some(End(end)) => end(code),
            None => soulshale_platform::process::exit(i32::from(code)),
        }
    }

    /// The process's exit code: `restart.exit-code` after a restart, else 0.
    pub(crate) fn exit_code(&self) -> u8 {
        u8::try_from(self.exit_code.load(Ordering::Relaxed)).unwrap_or(0)
    }

    /// Whether the server stops for a restart.
    pub(crate) fn restarting(&self) -> bool {
        self.exit_code.load(Ordering::Relaxed) >= 0
    }

    /// Whether the server stops for a restart that keeps the players connected.
    pub(crate) fn keeps_players(&self) -> bool {
        self.restarting() && self.keep_players.load(Ordering::Relaxed)
    }
}

/// `1h 5m`, `5m 30s`, `10s`.
pub(crate) fn duration_text(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if m > 0 {
        parts.push(format!("{m}m"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s}s"));
    }
    parts.join(" ")
}

fn countdown_text(seconds: u64, reason: &str) -> Component {
    let time = Arg::Component(Box::new(style::value(duration_text(seconds))));
    let line = if reason.is_empty() {
        Component::translatable_args("soulshale.restart.countdown", vec![time])
            .fallback("The server restarts in %s.")
    } else {
        Component::translatable_args(
            "soulshale.restart.countdown.reason",
            vec![time, Arg::String(reason.to_owned())],
        )
        .fallback("The server restarts in %s: %s")
    };
    style::text(line)
}

fn announce(global: &Global, seconds: u64, reason: &str) {
    let line = countdown_text(seconds, reason);
    broadcast(global, line.clone());
    if seconds <= 10 {
        let line = global.roster.chat.look.short(line);
        global.roster.players.broadcast_system(line, true, None);
    }
}

/// A notice in the server's own name for everyone and the log.
fn broadcast(global: &Global, line: Component) {
    let line = global.roster.chat.look.message(line);
    log::info!(
        "{}",
        global.edge.console_text(&style::colorless(line.clone()))
    );
    global.roster.players.broadcast_system(line, false, None);
}

/// Schedules a restart in `seconds` (replacing one); `false` when a plugin cancelled it
/// (`SERVER_RESTART_SCHEDULE`). Runs on the server.
pub(crate) fn schedule(server: &mut Server, seconds: u64, reason: &str) -> bool {
    schedule_with(server, seconds, reason, None, None)
}

/// [`schedule`] with the seconds left it speaks at (`None`: the default ones) and the
/// scheduled task that starts it.
pub(crate) fn schedule_with(
    server: &mut Server,
    seconds: u64,
    reason: &str,
    marks: Option<std::sync::Arc<[u32]>>,
    task: Option<String>,
) -> bool {
    if !super::events::restart(server, true, seconds, reason) {
        return false;
    }
    let restarts = &server.frame().operator.restart;
    *lock(&restarts.plan) = Some(Plan {
        at: soulshale_platform::time::now() + Duration::from_secs(seconds),
        reason: reason.to_owned(),
        announced: seconds,
        marks,
        task,
    });
    restarts.pending.store(true, Ordering::Relaxed);
    if seconds > 0 {
        announce(server.global(), seconds, reason);
    }
    true
}

/// Cancels the scheduled restart; the plan it had, `None` also once the server stops for it.
/// Runs on the server.
pub(crate) fn cancel(server: &mut Server) -> Option<Plan> {
    let restarts = &server.frame().operator.restart;
    if restarts.restarting() {
        return None;
    }
    let plan = lock(&restarts.plan).take()?;
    restarts.pending.store(false, Ordering::Relaxed);
    super::events::restart(server, false, plan.seconds_left(), &plan.reason);
    broadcast(
        server.global(),
        style::text(
            Component::translatable_args("soulshale.restart.cancelled", vec![])
                .fallback("The restart was cancelled."),
        ),
    );
    Some(plan)
}

/// The message a player taken over from the previous server process gets once it is back in
/// the game: how long the restart took for it.
pub(crate) fn resumed_message(pause: Duration) -> Component {
    let seconds = Arg::Component(Box::new(style::value(format!(
        "{:.1}s",
        pause.as_secs_f64()
    ))));
    style::text(
        Component::translatable_args("soulshale.restart.resumed", vec![seconds])
            .fallback("The server restarted in %s."),
    )
}

/// The message players are kicked with when the server stops for a restart.
pub(crate) fn kick_message(frame: &std::sync::Arc<crate::frame::Frame>) -> Option<Component> {
    frame.operator.restart.restarting().then(|| {
        Component::translatable_args("soulshale.restart.kick", vec![])
            .fallback("The server is restarting")
    })
}

/// Runs once per tick: the countdown, the stop when it ends, and once per second the
/// `restart.schedule` times.
pub(crate) fn tick(server: &mut Server, tick: u64) {
    let frame = std::sync::Arc::clone(server.frame());
    let global = std::sync::Arc::clone(server.global_arc());
    if tick.is_multiple_of(20) && !server.config().server.restart.schedule.is_empty() {
        check_schedule(server);
    }
    let restarts = &frame.operator.restart;
    if !restarts.pending.load(Ordering::Relaxed) {
        return;
    }
    let mut speak = None;
    let mut stop = false;
    if let Some(plan) = lock(&restarts.plan).as_mut() {
        let left = plan.seconds_left();
        if left == 0 {
            stop = true;
        } else if left < plan.announced
            && plan.marks.as_ref().map_or(MARKS.contains(&left), |marks| {
                u32::try_from(left).is_ok_and(|left| marks.contains(&left))
            })
        {
            plan.announced = left;
            speak = Some((left, plan.reason.clone()));
        }
    }
    if let Some((left, reason)) = speak {
        announce(&global, left, &reason);
    }
    if stop {
        let config = &server.config().server.restart;
        let code = config.exit_code;
        restarts.exit_code.store(i32::from(code), Ordering::Relaxed);
        restarts.pending.store(false, Ordering::Relaxed);
        let keep = config.keep_players && global.host.hands_over();
        restarts.keep_players.store(keep, Ordering::Relaxed);
        if keep {
            log::info!("Restarting the server; players stay connected");
            let line = global.roster.chat.look.message(style::text(
                Component::translatable_args("soulshale.restart.now.kept", vec![])
                    .fallback("The server restarts now, you stay connected."),
            ));
            global.roster.players.broadcast_system(line, false, None);
        } else if config.keep_players {
            log::info!(
                "Restarting the server (exit code {code}); keeping the players connected needs \
                 Linux"
            );
        } else {
            log::info!("Restarting the server (exit code {code})");
        }
        server.stop();
    }
}

/// Starts the countdown of a `restart.schedule` time once it is `restart.countdown` seconds
/// away.
fn check_schedule(server: &mut Server) {
    let frame = std::sync::Arc::clone(server.frame());
    let restart = server.config().server.restart.clone();
    let now = i64::try_from(
        soulshale_platform::time::wall()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    )
    .unwrap_or(0);
    let local = now + local_offset(now);
    let countdown = i64::from(restart.countdown);
    for time in &restart.schedule {
        let Some(at) = parse_time(time) else {
            continue;
        };
        let until = (at - local.rem_euclid(86_400)).rem_euclid(86_400);
        if until > countdown {
            continue;
        }
        // The local minute of this occurrence, so it starts once.
        let occurrence = (local + until) / 60;
        let mut last = lock(&frame.operator.restart.last_scheduled);
        if *last == Some(occurrence) || frame.operator.restart.plan().is_some() {
            continue;
        }
        *last = Some(occurrence);
        drop(last);
        let reason = Component::translatable_args("soulshale.restart.scheduled", vec![])
            .fallback("Scheduled restart");
        let reason = server.global().edge.console_text(&reason);
        schedule(server, u64::try_from(until).unwrap_or(0), &reason);
    }
}

/// Seconds of the day of `HH:MM`.
pub(crate) fn parse_time(text: &str) -> Option<i64> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 3600 + m * 60)
}

#[cfg(unix)]
fn local_offset(secs: i64) -> i64 {
    crate::commands::local_offset(secs)
}

#[cfg(not(unix))]
fn local_offset(_secs: i64) -> i64 {
    0
}
