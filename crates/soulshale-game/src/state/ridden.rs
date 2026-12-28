//! The players that teleports of their vehicles took along, for the plugins' `PLAYERS_CARRIED`.

use soulshale_base::Vec3;
use soulshale_base::hash::FxHashMap;
use soulshale_world::entity::{EntityId, EntityStore};

/// Teleports in their order since the world last took them: such a rider is at its new place at
/// once, not only as the entities tick.
#[derive(Debug, Default)]
pub struct Carried(Vec<(EntityId, Option<(Vec3, Vec3)>)>);

impl Carried {
    /// The teleport of its vehicle took `rider` along, which was at `from`; only players count.
    pub fn came_along(&mut self, store: &EntityStore, rider: EntityId, from: Option<Vec3>) {
        if let (Some(from), Some(e)) = (from, store.get(rider))
            && e.kind() == soulshale_data::entity::ids::PLAYER
        {
            self.0.push((rider, Some((from, e.pos()))));
        }
    }

    /// `id` itself was teleported: what carried it before does not count any more.
    pub fn itself(&mut self, id: EntityId) {
        if !self.0.is_empty() {
            self.0.push((id, None));
        }
    }

    /// How many there are, for [`Self::take`].
    pub fn mark(&self) -> usize {
        self.0.len()
    }

    /// Takes all: for each player where its first one took it from and its last one to, of all
    /// and of those since `mark`.
    pub fn take(&mut self, mark: usize) -> [FxHashMap<EntityId, (Vec3, Vec3)>; 2] {
        let steps = std::mem::take(&mut self.0);
        [&steps[..], steps.get(mark..).unwrap_or_default()].map(|steps| {
            let mut ways = FxHashMap::default();
            for &(id, way) in steps {
                match way {
                    Some((from, to)) => ways.entry(id).or_insert((from, to)).1 = to,
                    None => {
                        ways.remove(&id);
                    }
                }
            }
            ways
        })
    }

    /// Forgets all.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}
