//! The plugin of `tests/switch.rs`: every call it gets writes a line into the folder of
//! `SOULSHALE_SWITCH_OUT`, so the test sees which calls come before and after it is turned off.

#![forbid(unsafe_code)]
#![allow(
    clippy::panic,
    reason = "a test plugin: it crashes when it is asked to"
)]

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use soulshale_plugin::prelude::*;
use soulshale_plugin::scheduler::{every, run_on};
use soulshale_plugin::{Concurrent, Owner, Serialized, Subscription, SuggestRequest};

/// How often this library was loaded: 1 in every fresh copy.
static LOADS: AtomicU32 = AtomicU32::new(0);

fn folder() -> PathBuf {
    std::env::var_os("SOULSHALE_SWITCH_OUT").map_or_else(PathBuf::new, PathBuf::from)
}

fn note(line: &str) {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder().join("calls.txt"));
    if let Ok(mut file) = file {
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

struct Switchy;

/// Held by every command added while the server runs: its count tells how many are left.
static HELD: std::sync::LazyLock<Arc<()>> = std::sync::LazyLock::new(Arc::default);

fn kind_of(name: &str) -> Result<u32> {
    soulshale_plugin::raw::events::kind_of(name)
}

/// Held by the command `last`: writes a line when its handler is dropped.
struct Last(String);

impl Drop for Last {
    fn drop(&mut self) {
        if self.0 == "last" {
            note("dropped last");
        }
    }
}

/// The handler the message `hear <event>` added last.
static HEARS: Mutex<Option<Subscription>> = Mutex::new(None);

fn hears() -> Option<Subscription> {
    HEARS.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// Hears the event `name` of a shop; ends itself at the price 0.
fn hear(ctx: &Ctx<'_>, name: &str) -> Result<()> {
    let held = Arc::clone(&HELD);
    let heard = ctx.on_plugin_event::<Switchy, Concurrent, _>(name, move |_, _, e| {
        let price = e.get::<f64>("price")?;
        note(&format!("heard {} {price}", e.get::<String>("item")?));
        if price == 0.0 {
            note(&format!("ended {:?}", hears().map(Subscription::cancel)));
        }
        // Still here after it ended itself.
        note(&format!("{} held", Arc::strong_count(&held) - 1));
        Ok(())
    })?;
    *HEARS.lock().unwrap_or_else(PoisonError::into_inner) = Some(heard);
    Ok(())
}

/// How many handlers `race <event>` adds and ends, one after the other.
const ROUNDS: u32 = 300;
/// What they saw: ended, freed, and calls after or while they were freed.
static ENDED: AtomicU32 = AtomicU32::new(0);
static FREED: AtomicU32 = AtomicU32::new(0);
static BAD: AtomicU32 = AtomicU32::new(0);

/// One handler of a race. It outlives the handler, so a call after its end is seen.
#[derive(Default)]
struct Round {
    heard: AtomicU32,
    running: AtomicU32,
    freed: AtomicBool,
    ended: AtomicBool,
    handler: OnceLock<Subscription>,
}

impl Round {
    fn end(&self) {
        if self.handler.get().is_some_and(|h| h.cancel().is_ok()) {
            ENDED.fetch_add(1, Ordering::SeqCst);
            self.ended.store(true, Ordering::SeqCst);
        }
    }
}

/// What the handler of a round holds.
struct OfRound(&'static Round);

impl Drop for OfRound {
    fn drop(&mut self) {
        if self.0.running.load(Ordering::SeqCst) != 0 || self.0.freed.swap(true, Ordering::SeqCst) {
            BAD.fetch_add(1, Ordering::SeqCst);
        }
        FREED.fetch_add(1, Ordering::SeqCst);
    }
}

/// Adds and ends handlers of the event `name` while other threads fire it: every second one ends
/// itself, on whichever threads it runs.
fn race(ctx: &Ctx<'_>, name: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(60);
    for i in 0..ROUNDS {
        let round: &'static Round = Box::leak(Box::default());
        let held = OfRound(round);
        let itself = i % 2 == 0;
        let handler = ctx.on_plugin_event::<Switchy, Concurrent, _>(name, move |_, _, _| {
            // The whole of it: a closure would take the reference alone and leave the rest behind.
            let OfRound(round) = &held;
            round.running.fetch_add(1, Ordering::SeqCst);
            round.heard.fetch_add(1, Ordering::SeqCst);
            if itself {
                round.end();
            }
            std::thread::yield_now();
            if round.freed.load(Ordering::SeqCst) {
                BAD.fetch_add(1, Ordering::SeqCst);
            }
            round.running.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })?;
        let _ = round.handler.set(handler);
        while !round.ended.load(Ordering::SeqCst) {
            if Instant::now() > until {
                return Err(Error::msg("the race hangs"));
            }
            if !itself && round.heard.load(Ordering::SeqCst) > 0 {
                round.end();
            }
            std::thread::yield_now();
        }
    }
    Ok(())
}

/// Completes the last word of `/<name> <line>` with `two`.
fn last_word(request: &SuggestRequest<'_>) -> Result<Vec<String>> {
    let typed = request.remaining();
    request.set_start(typed.rfind(' ').map_or(0, |at| at + 1))?;
    // Refused ones change nothing: behind the text, and inside a character.
    for offset in [
        typed.len() + 1,
        usize::MAX,
        typed.find('é').map_or(99, |at| at + 1),
    ] {
        if let Err(e) = request.set_start(offset) {
            note(&format!("start {:?}", e.code()));
        }
    }
    Ok(vec!["two".to_owned()])
}

/// What the chat messages `add <name>`, `remove <name>` and so on do.
fn change_commands(ctx: &Ctx<'_>, message: &str) -> Result<()> {
    let (what, name) = message.split_once(' ').unwrap_or((message, ""));
    let command = |name: &str| {
        let held = Arc::clone(&HELD);
        let last = Last(name.to_owned());
        Command::<Switchy, Concurrent>::literal(name)
            .executes(move |_, ctx, inv| {
                let _ = &last;
                let left = Arc::strong_count(&held) - 1;
                note(&format!("ran {}, {left} held", inv.line()));
                if inv.line().ends_with("once") {
                    note(&format!("removed {}", ctx.remove_command(inv.line())?));
                }
                Ok(1)
            })
            .then(
                Command::argument("line", ArgType::GreedyString)
                    .suggests_async(|_, request| last_word(request)),
            )
    };
    match what {
        "add" => ctx.command(command(name))?,
        "remove" => note(&format!("removed {}", ctx.remove_command(name)?)),
        "taken" => note(&format!("{:?}", soulshale_plugin::taken_commands()?)),
        "listened" => note(&format!(
            "{}",
            soulshale_plugin::has_handlers(kind_of(name)?)?
        )),
        "hear" => hear(ctx, name)?,
        "unhear" => {
            note(&format!("ended {:?}", hears().map(Subscription::cancel)));
            note(&format!("{} held", Arc::strong_count(&HELD) - 1));
        }
        "race" => race(ctx, name)?,
        "raced" => {
            let [ended, freed, bad] = [&ENDED, &FREED, &BAD].map(|n| n.load(Ordering::SeqCst));
            note(&format!("{ended} ended, {freed} freed, {bad} bad"));
        }
        "keep" => {
            ctx.on_plugin_event::<Switchy, Concurrent, _>(name, |_, _, _| {
                note("kept");
                Ok(())
            })?;
        }
        "toggle" => {
            for _ in 0..2_000 {
                ctx.command(command(name))?;
                ctx.remove_command(name)?;
            }
            note(&format!("{} held", Arc::strong_count(&HELD) - 1));
        }
        "wrong" => {
            // The state of a concurrent plugin never becomes `&mut`.
            let serialized = ctx.command(Command::<Switchy>::literal("wrong"));
            note(&format!("wrong {:?}", serialized.map_err(|e| e.code())));
            let argument = Command::<Switchy, Concurrent>::argument("wrong", ArgType::Word);
            note(&format!(
                "wrong {:?}",
                ctx.command(argument).map_err(|e| e.code())
            ));
            let handler =
                ctx.on_plugin_event::<Switchy, Serialized, _>("shop-api:changed", |_, _, _| Ok(()));
            note(&format!("wrong {:?}", handler.map_err(|e| e.code())));
        }
        _ => {}
    }
    Ok(())
}

impl ConcurrentPlugin for Switchy {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        note(&format!(
            "load {}",
            LOADS.fetch_add(1, Ordering::Relaxed) + 1
        ));
        load.on::<event::PlayerChat>().handle(|_, ctx, e| {
            let message = e.text().to_owned();
            note(&format!("chat {message}"));
            if message == "slow" {
                while !folder().join("go").exists() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                note("slow ended");
            }
            if message == "crash" {
                run_on(Owner::Global, 0, |_| panic!("asked to"))?;
            }
            change_commands(ctx, &message)
        })?;
        load.command(Command::literal("switchy").executes(|_, _, _| Ok(1)))?;
        Ok(Switchy)
    }

    fn enable(&self, _ctx: &Ctx<'_>) -> Result<()> {
        note("enable");
        every(Owner::Global, 0, 1, |_| {
            note("task");
            Ok(())
        })?;
        Ok(())
    }

    fn disable(&self, ctx: &Ctx<'_>) -> Result<()> {
        note("disable");
        if hears().is_some() {
            let late = hear(ctx, "shop-api:changed").map_err(|e| e.code());
            note(&format!("too late {late:?}"));
        }
        Ok(())
    }
}

soulshale_plugin::export_plugin!(concurrent Switchy);
