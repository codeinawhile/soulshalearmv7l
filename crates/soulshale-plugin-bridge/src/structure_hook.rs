//! The plugins' structure hook ([`soulshale_plugin_host::api::StructureHook`]) as the hook of a
//! world's generator.

use std::sync::Arc;

use soulshale_abi::BlockPos;
use soulshale_chunk::slots::{
    StructureDecision, StructureHook, StructurePart, StructureTransform, commit_step, give_up_step,
    step_given_up,
};
use soulshale_data::block::BlockState;
use soulshale_plugin_host::api;

/// A call of the plugins for one structure part.
pub type Question = Box<dyn FnOnce() -> api::StructureDecision + Send>;

/// Runs a [`Question`] on a thread that does not lose its core while a handler holds its plugin's
/// lock, which the tick may need: compute workers may run at a lowered OS priority.
pub type Ask = Box<dyn Fn(Question) -> api::StructureDecision + Send + Sync>;

/// A world's structure hook for its generator.
pub struct Hook {
    hook: Arc<api::StructureHook>,
    ask: Ask,
}

impl Hook {
    /// The plugins' `hook`, asked through `ask`.
    pub fn new(hook: api::StructureHook, ask: Ask) -> Hook {
        Hook {
            hook: Arc::new(hook),
            ask,
        }
    }
}

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Hook").field(&self.hook).finish()
    }
}

impl StructureHook for Hook {
    fn wants(&self) -> bool {
        self.hook.wants()
    }

    fn placing(&self, part: &StructurePart<'_>) -> StructureDecision {
        // The handlers of a step run once: one that was taken over asks nobody.
        if step_given_up() || !commit_step() {
            return StructureDecision::Skip;
        }
        let (min, max) = part.bounds;
        let pos = |p: soulshale_base::BlockPos| BlockPos {
            x: p.x,
            y: p.y,
            z: p.z,
        };
        let (structure, chunk) = (part.structure.to_owned(), [part.chunk.x, part.chunk.z]);
        let bounds = (pos(min), pos(max));
        let hook = Arc::clone(&self.hook);
        let question = Box::new(move || {
            hook.placing(&api::StructurePart {
                structure: &structure,
                chunk,
                bounds,
            })
        });
        match (self.ask)(question) {
            api::StructureDecision::Place => StructureDecision::Place,
            api::StructureDecision::Skip => StructureDecision::Skip,
            api::StructureDecision::GiveUp => {
                give_up_step();
                StructureDecision::Skip
            }
            api::StructureDecision::Transform(t) => {
                StructureDecision::Transform(Box::new(Transformers(t)))
            }
        }
    }
}

/// The plugins' transformers of one structure part.
struct Transformers(api::StructureTransformers);

impl StructureTransform for Transformers {
    fn block(
        &mut self,
        pos: soulshale_base::BlockPos,
        state: BlockState,
        world: BlockState,
    ) -> BlockState {
        let at = BlockPos {
            x: pos.x,
            y: pos.y,
            z: pos.z,
        };
        let out = self.0.block(at, u32::from(state.0), u32::from(world.0));
        u16::try_from(out)
            .ok()
            .map(BlockState)
            .filter(|s| s.is_valid())
            .unwrap_or(state)
    }

    fn entity(&mut self, data: &mut String) -> bool {
        self.0.entity(data)
    }
}
