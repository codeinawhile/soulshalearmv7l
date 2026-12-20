//! Way H of plugin world access for the plugin host ([`Handover`]): a thread that needs a
//! world it does not hold asks the world's slot ([`crate::world_slots::WorldSlot::handover`]),
//! and the world's owner lends the world at its next safe point
//! (`docs/architecture/plugin-world-access.md`).

use soulshale_handover::Refused;
use soulshale_plugin_host::api::World;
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

impl Services {
    /// The slot of the loaded world `index`.
    fn slot(&self, index: u32) -> Option<std::sync::Arc<WorldSlot>> {
        let frame = self.frame.upgrade()?;
        let id = WorldId(u16::try_from(index).ok()?);
        let generation = frame.parts().world.dimensions.generation(id)?;
        frame.plugin().worlds.get(id, generation)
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
        slot.handover
            .call(whole, |world, lent_whole| f(world, lent_whole))
    }

    fn entity_world(&self, entity: u128) -> Option<u32> {
        // No index of all entities: the gate asks the worlds themselves in the handover that
        // makes the call.
        self.player_world(entity)
    }

    fn worlds(&self, out: &mut dyn FnMut(u32)) {
        if let Some(frame) = self.frame.upgrade() {
            for id in frame.parts().world.dimensions.worlds() {
                out(u32::from(id.0));
            }
        }
    }

    fn hold(&self, world: &mut dyn World, f: &mut dyn FnMut()) {
        match self.slot(world.handle().index) {
            // A callback's view, lent as the view of a step: calls that need the whole world
            // wait for the owner's next point that has it.
            Some(slot) => slot.handover.hold(world, false, f),
            None => f(),
        }
    }
}
