//! What comes before the data pack functions of a tick, and with the worlds side by side the
//! functions themselves: before the worlds tick, with every world at hand, where Vanilla runs
//! them. Functions share storages and scores and reach every world, so beside a ticking world they
//! would read and write what is not theirs.

use std::sync::Arc;

use soulshale_plugin_host::GlobalWorlds as _;

use super::world_thread::{TickTimes, WorldMsg};
use super::{Server, Worlds, lent};
use crate::world::idle::{IdleWorlds, with_registered};
use crate::world::{WorldId, WorldTask};

impl Server {
    /// When functions are due (`#minecraft:tick`, `#minecraft:load`, `/schedule`): every world
    /// handles its players' input on its thread, as Vanilla handles the packets before the
    /// functions, then lends itself. What a command among it does in another world is done first:
    /// a function must not find there what the command already took. Then the overworld's tick
    /// runs here up to the scheduled functions ([`ServerWorld::functions_ahead`]). Its thread
    /// takes it on from there. Worlds that tick one after another run the functions in the
    /// overworld's tick: only its input and the waiting commands come ahead.
    ///
    /// [`ServerWorld::functions_ahead`]: crate::world::ServerWorld::functions_ahead
    pub(super) fn functions_ahead(
        &mut self,
        times: TickTimes,
        outboxes: &mut [Vec<(WorldId, WorldTask)>],
    ) {
        let now = times.packet_time.saturating_add(1);
        if !times.runs_normally || !self.global.systems.game.functions_due(now) {
            return;
        }
        let Some(outbox) = outboxes.first_mut() else {
            return;
        };
        let global = Arc::clone(&self.global);
        let frame = Arc::clone(&self.frame);
        let compute = self.compute.clone();
        let shared = (&compute, &*global, &frame);
        match &mut self.worlds {
            Worlds::Sequential(worlds) => {
                let _owned = crate::plugins::own_worlds(&global, worlds.iter().flatten());
                if let Some((Some(overworld), after)) = worlds.split_first_mut() {
                    let others = IdleWorlds::new(&mut [], after);
                    let ctx = times.context(WorldId(0), shared, outbox);
                    let mut ctx = ctx.with_others(&others);
                    with_registered(&others, || overworld.input_ahead(&mut ctx));
                }
            }
            Worlds::Parallel(threads) => {
                for thread in threads.iter().flatten().filter(|t| !t.is_parked()) {
                    let _ = thread.sender.send(WorldMsg::Input(times));
                }
            }
        }
        let mut worlds = lent::LentWorlds::new(self);
        worlds.lend();
        // A world crashed in its input: a function would find it missing, and the server stops.
        if !worlds.has_all() {
            return;
        }
        worlds.run_held_commands();
        if let Some((overworld, others)) = worlds.overworld_and_others() {
            let ctx = times.context(WorldId(0), shared, outbox);
            let mut ctx = ctx.with_others(&others);
            with_registered(&others, || overworld.functions_ahead(&mut ctx));
        }
    }
}
