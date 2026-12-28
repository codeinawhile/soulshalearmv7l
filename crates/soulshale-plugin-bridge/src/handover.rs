//! Way H of plugin world access for the plugin host ([`Handover`]): a thread that needs a
//! world it does not hold asks the world's slot ([`crate::world_slots::WorldSlot::handover`]),
//! and the world's owner lends the world at its next safe point
//! (`docs/architecture/plugin-world-access.md`).

use soulshale_command_exec::{LeftLevels, OtherLevels};
use soulshale_game::level::Level;
use soulshale_handover::Refused;
use soulshale_plugin_host::api::write_behind::WriteBehind;
use soulshale_plugin_host::api::{Subject, World};
use soulshale_plugin_host::{Handover, ServerHost};
use soulshale_server_state::WorldId;

use crate::Services;
use crate::world_slots::WorldSlot;

/// What a world's slot lends: the world as plugins reach it, whole or the view of a step.
#[derive(Debug)]
pub struct PluginWorlds;

impl soulshale_handover::Lend for PluginWorlds {
    type World<'a> = dyn World + 'a;
}

/// The slot of the loaded world `index` of `frame`.
fn slot_in(frame: &dyn crate::PluginFrame, index: u32) -> Option<std::sync::Arc<WorldSlot>> {
    let id = WorldId(u16::try_from(index).ok()?);
    let generation = frame.parts().world.dimensions.generation(id)?;
    frame.plugin().worlds.get(id, generation)
}

impl Services {
    /// The slot of the loaded world `index`.
    fn slot(&self, index: u32) -> Option<std::sync::Arc<WorldSlot>> {
        slot_in(&*self.frame.upgrade()?, index)
    }
}

impl Handover for Services {
    fn with_world(
        &self,
        index: u32,
        whole: bool,
        f: &mut dyn FnMut(&mut dyn World, bool),
    ) -> Result<(), Refused> {
        let slot = self.slot(index).ok_or(Refused::Closed)?;
        // A world lent whole keeps no queue: the writes that wait there apply before the call,
        // which else read what they change as it was, and its own write made them come too late.
        let f = &mut |world: &mut dyn World, lent_whole: bool| {
            if lent_whole && slot.writes.is_pending() {
                slot.writes.apply(world, true, None);
            }
            f(world, lent_whole);
        };
        if let Some(frame) = self.frame.upgrade() {
            // Sequential dimensions: a world that waits for its turn while this thread ticks
            // another one is this thread's to use at once, held whole for the call.
            let id = WorldId(u16::try_from(index).map_err(|_| Refused::Closed)?);
            // A new world that still prepares has no owner that lends it before the server
            // thread attaches it: a wait of that thread, or of one it waits for, never ended.
            if !frame.parts().world.dimensions.is_loaded(id)
                && !slot.handover.held()
                && !soulshale_handover::generating()
            {
                return Err(Refused::Closed);
            }
            let mut result = None;
            let idle = frame.with_idle_world(id, &mut |ports| {
                let mut world = crate::PluginWorld(ports, &*frame);
                slot.handover.hold(&mut world, true, || {
                    result = Some(slot.handover.call(whole, |w, lent_whole| f(w, lent_whole)));
                });
            });
            if idle {
                return result.unwrap_or(Err(Refused::Reentrant));
            }
            // A level a command of this thread left for another world (`execute in`): lent
            // whole without its ports, as to the commands it runs there.
            let left = frame.with_left_level(id, &mut |level| {
                let hooks = crate::Hooks::of_world(frame.plugin(), frame.parts().world, id);
                let mut lent = soulshale_game::hooks::LentLevel::with_entities(level);
                let mut view = hooks.lent_view(&mut lent);
                slot.handover.hold(&mut view, false, || {
                    result = Some(slot.handover.call(whole, |w, lent_whole| f(w, lent_whole)));
                });
            });
            if left {
                return result.unwrap_or(Err(Refused::Reentrant));
            }
        }
        slot.handover
            .call(whole, |world, lent_whole| f(world, lent_whole))
    }

    fn entity_world(&self, entity: u128) -> Option<u32> {
        // No index of all entities: the gate asks the worlds themselves in the handover that
        // makes the call.
        self.player_world(entity)
    }

    fn writes_of(&self, index: u32, f: &mut dyn FnMut(&WriteBehind)) {
        if let Some(slot) = self.slot(index) {
            f(&slot.writes);
        }
    }

    fn worlds(&self, out: &mut dyn FnMut(u32)) {
        if let Some(frame) = self.frame.upgrade() {
            for id in frame.parts().world.dimensions.worlds() {
                out(u32::from(id.0));
            }
        }
    }

    fn open(&self, world: &mut dyn World, f: &mut dyn FnMut()) {
        let frame = self.frame.upgrade();
        let handle = world.handle();
        let key = crate::world_slots::key(handle.index, handle.generation);
        // The worlds that wait for their turn while this thread ticks another one are open with
        // it (sequential dimensions, a console command's other worlds).
        let inside = || match &frame {
            Some(frame) => frame.open_idle_worlds(f),
            None => f(),
        };
        // Most events of a host call: every world the caller around it opened is open with it.
        if soulshale_handover::open_inside::<PluginWorlds, _, _>(key, world, inside).is_ok() {
            return;
        }
        let index = handle.index;
        let own = (frame.as_ref()).and_then(|frame| slot_in(&**frame, index));
        // Inside a host call (an event it fires) also the worlds the caller around it opened or
        // holds and does not use: where they do not open with this one, each on its own.
        let mut around = Vec::new();
        if soulshale_handover::nested()
            && !own
                .as_ref()
                .is_some_and(|slot| slot.handover.others_open_too())
        {
            self.worlds(&mut |i| {
                if i != index
                    && let Some(slot) = self.slot(i)
                    && slot.handover.is_free_here()
                {
                    around.push(slot);
                }
            });
        }
        let mut f = || match &frame {
            // The worlds that wait for their turn while this thread ticks another one are
            // open with it (sequential dimensions, a console command's other worlds).
            Some(frame) => frame.open_idle_worlds(&mut || open_again(&around, f)),
            None => f(),
        };
        match own {
            // A callback's view, as in `hold`: calls that need the whole world wait for the
            // owner's next point that has it.
            Some(slot) => slot.handover.open(world, false, f),
            None => f(),
        }
    }

    fn is_away(&self, index: u32) -> bool {
        self.slot(index).is_some_and(|slot| slot.handover.is_away())
    }

    fn published(&self, subject: &Subject, visitor: &mut dyn FnMut(&mut dyn World)) {
        let Subject::World(world) = *subject else {
            return;
        };
        let Some(frame) = self.frame.upgrade() else {
            return;
        };
        let parts = frame.parts();
        let current = u16::try_from(world.index)
            .ok()
            .and_then(|id| parts.world.dimensions.generation(WorldId(id)));
        if current != Some(world.generation) {
            return;
        }
        let Some(slot) = self.slot(world.index) else {
            return;
        };
        // `Level::own_spawn`, else the server's (`block_spawn::spawn`).
        let spawn = slot
            .published_spawn()
            .or_else(|| parts.world.level.spawn_reader().read());
        let terrain = slot.published_terrain().cloned();
        let tags = terrain.as_ref().map(|_| parts.systems.game.tags());
        let heard = (frame.plugin().plugins).wants(soulshale_abi::events::event::STRUCTURES_LOCATE);
        crate::last_tick::visit_world(world, spawn, terrain.zip(tags), heard, visitor);
    }

    fn building(&self, subject: &Subject, visitor: &mut dyn FnMut(&mut dyn World)) {
        let Subject::World(world) = *subject else {
            return;
        };
        let Some(frame) = self.frame.upgrade() else {
            return;
        };
        let dimensions = &frame.parts().world.dimensions;
        let Some(id) = u16::try_from(world.index).ok().map(WorldId) else {
            return;
        };
        if dimensions.generation(id) != Some(world.generation) {
            return;
        }
        if let Some(spawn) = dimensions.building_spawn(id) {
            crate::last_tick::visit_world(world, Some(spawn), None, false, visitor);
        }
    }

    fn published_player(&self, subject: &Subject, visitor: &mut dyn FnMut(&mut dyn World)) {
        if let Some(frame) = self.frame.upgrade() {
            crate::last_tick::visit_published(&frame.parts().roster.players, subject, visitor);
        }
    }

    fn hold(&self, world: &mut dyn World, f: &mut dyn FnMut()) {
        self.hold_worlds(world, false, f);
    }

    fn hold_for_generators(&self, world: &mut dyn World, f: &mut dyn FnMut()) {
        self.hold_worlds(world, true, f);
    }
}

impl Services {
    /// Runs `f` while this thread holds `world` and the worlds that wait with it for the
    /// threads that wait for them, with `generators` only for generator code.
    fn hold_worlds(&self, world: &mut dyn World, generators: bool, f: &mut dyn FnMut()) {
        let frame = self.frame.upgrade();
        let index = world.handle().index;
        let mut f = || match &frame {
            // The worlds that wait for their turn while this thread ticks another one wait
            // with it (sequential dimensions), also those its callback opened.
            Some(frame) => frame.hold_idle_worlds(generators, &mut || {
                // Asked at every poll of a waiting thread: no walk over all worlds without need.
                if !soulshale_handover::opens_worlds() {
                    return f();
                }
                let mut opened = Vec::new();
                self.worlds(&mut |i| {
                    if i != index
                        && let Some(slot) = self.slot(i)
                        && slot.handover.opened_here()
                    {
                        opened.push(slot);
                    }
                });
                hold_opened(&opened, generators, f);
            }),
            None => f(),
        };
        match self.slot(index) {
            // A callback's view, lent as the view of a step: calls that need the whole world
            // wait for the owner's next point that has it.
            Some(slot) => hold_slot(&slot, world, false, generators, &mut f),
            None => f(),
        }
    }
}

/// Runs `f` while this thread holds `world` for `slot`.
fn hold_slot(
    slot: &WorldSlot,
    world: &mut dyn World,
    whole: bool,
    generators: bool,
    f: &mut dyn FnMut(),
) {
    if generators {
        slot.handover.hold_for_generators(world, whole, f);
    } else {
        slot.handover.hold(world, whole, f);
    }
}

/// Runs `f` with the worlds of `slots`, which this thread has around a host call and does not use
/// ([`soulshale_handover::Slot::is_free_here`]), open to the threads that wait for them.
fn open_again(slots: &[std::sync::Arc<WorldSlot>], f: &mut dyn FnMut()) {
    let Some((first, rest)) = slots.split_first() else {
        return f();
    };
    // Most are open around the host call; one this thread holds is opened through a call on it.
    let again = first.handover.open_again(|| open_again(rest, &mut *f));
    if again.is_ok() {
        return;
    }
    let mut ran = false;
    let opened = first.handover.call(false, |world, whole| {
        ran = true;
        first.handover.open(world, whole, || open_again(rest, f));
    });
    if opened.is_err() && !ran {
        open_again(rest, f);
    }
}

/// Runs `f`, which must not wait, with the levels `others` of the other worlds a command of this
/// thread has at hand, also those that are open while the plugin's code runs: they are taken back
/// until `f` returns. A world some other call uses stays out, as for the command itself.
///
/// It never waits, neither for a world nor for a lock: nobody else gets the worlds it took before
/// it ends. So it takes only those that are this thread's to use at once, and no plugin code runs
/// inside: the writes that wait for these worlds stay in their queues, as for a declared argument.
pub(crate) fn with_open_levels(
    frame: &dyn crate::PluginFrame,
    others: OtherLevels<'_>,
    f: &mut dyn FnMut(OtherLevels<'_>),
) {
    take_open_levels(frame, others, 0, f);
}

/// [`with_open_levels`] for the worlds from index `from` on.
fn take_open_levels(
    frame: &dyn crate::PluginFrame,
    others: OtherLevels<'_>,
    from: usize,
    f: &mut dyn FnMut(OtherLevels<'_>),
) {
    for index in from..others.world_count() {
        if !others.has(index) || others.level(index).is_some() {
            continue;
        }
        let Ok(id) = u16::try_from(index).map(WorldId) else {
            break;
        };
        let slot = slot_in(frame, u32::from(id.0));
        let Some(slot) = slot.filter(|slot| slot.handover.is_free_here()) else {
            continue;
        };
        let mut ran = false;
        // Not asked for whole: a call for more than what is open here would wait for an owner.
        let _ = slot.handover.call(false, |world, _| {
            let level = world.level_mut().and_then(|l| l.downcast_mut::<Level>());
            if let Some(level) = level {
                ran = true;
                let levels = LeftLevels::new(id, level, others);
                take_open_levels(frame, OtherLevels::new(&levels), index + 1, f);
            }
        });
        if ran {
            return;
        }
    }
    f(others);
}

/// Runs `f` while this thread holds the worlds of `slots`, which it opened and reaches only
/// through their slots now ([`soulshale_handover::Slot::opened_here`]): the waits inside `f`
/// lend them to the threads that wait for them (H).
fn hold_opened(slots: &[std::sync::Arc<WorldSlot>], generators: bool, f: &mut dyn FnMut()) {
    let Some((first, rest)) = slots.split_first() else {
        return f();
    };
    let held = first.handover.call(true, |world, whole| {
        hold_slot(first, world, whole, generators, &mut || {
            hold_opened(rest, generators, f);
        });
    });
    if held.is_err() {
        hold_opened(rest, generators, f);
    }
}
