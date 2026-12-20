//! Way H of plugin world access for the plugin host ([`Handover`]): a thread that needs a
//! world it does not hold asks the world's slot ([`crate::world_slots::WorldSlot::handover`]),
//! and the world's owner lends the world at its next safe point
//! (`docs/architecture/plugin-world-access.md`).

use soulshale_abi::{Status, Uuid, status};
use soulshale_handover::Refused;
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

impl Services {
    /// The slot of the loaded world `index`.
    fn slot(&self, index: u32) -> Option<std::sync::Arc<WorldSlot>> {
        let frame = self.frame.upgrade()?;
        let id = WorldId(u16::try_from(index).ok()?);
        let generation = frame.parts().world.dimensions.generation(id)?;
        frame.plugin().worlds.get(id, generation)
    }
}

/// The status of a call the owner did not serve.
fn refused(refused: Refused) -> Status {
    match refused {
        Refused::Closed => status::NOT_FOUND,
        // The owner cannot lend it without waiting for this thread, or this thread has it in
        // a use it cannot lend: as a call from a thread that does not own the world.
        Refused::Declined | Refused::Reentrant => status::WRONG_OWNER,
    }
}

impl Handover for Services {
    fn with_world(
        &self,
        index: u32,
        whole: bool,
        f: &mut dyn FnMut(&mut dyn World, bool),
    ) -> Result<(), Status> {
        let slot = self.slot(index).ok_or(status::NOT_FOUND)?;
        slot.handover
            .call(whole, |world, lent_whole| f(world, lent_whole))
            .map_err(refused)
    }

    fn entity_world(&self, entity: u128) -> Option<u32> {
        if let Some(world) = self.player_world(entity) {
            return Some(world);
        }
        // No index of all entities: the loaded worlds are asked one after another, each lent
        // at its owner's next safe point (later calls on the one that has it use the lease).
        let frame = self.frame.upgrade()?;
        let subject = Subject::Entity(Uuid::from_u128(entity));
        let worlds: Vec<WorldId> = frame.parts().world.dimensions.worlds().collect();
        worlds.into_iter().find_map(|id| {
            let index = u32::from(id.0);
            let slot = self.slot(index)?;
            slot.handover
                .call(false, |world, _| world.owns(&subject))
                .is_ok_and(|owns| owns)
                .then_some(index)
        })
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
