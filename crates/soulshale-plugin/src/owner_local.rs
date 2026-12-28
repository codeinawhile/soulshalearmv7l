//! [`OwnerLocal`]: state per owner for concurrent plugins.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use crate::ctx::{Ctx, Owner};
use crate::error::Result;

/// A value per owner: handlers of a concurrent plugin that run on different owners at once
/// each get their owner's value, without contention between owners. The value of a world ends
/// with the world: loaded again it starts with a new one.
#[derive(Debug, Default)]
pub struct OwnerLocal<T> {
    values: RwLock<HashMap<OwnerKey, Arc<Mutex<T>>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OwnerKey {
    Global,
    Exclusive,
    /// Its index and generation.
    World(u32, u32),
    Entity(u128),
    Background,
}

impl From<Owner> for OwnerKey {
    fn from(owner: Owner) -> OwnerKey {
        match owner {
            Owner::Global => OwnerKey::Global,
            Owner::Exclusive => OwnerKey::Exclusive,
            Owner::World(w) | Owner::Region(w, _) => OwnerKey::World(w.index, w.generation),
            Owner::Entity(e) => OwnerKey::Entity(e.to_u128()),
            Owner::Background => OwnerKey::Background,
        }
    }
}

impl<T: Default + Send> OwnerLocal<T> {
    /// An empty map.
    pub fn new() -> Self {
        OwnerLocal {
            values: RwLock::new(HashMap::new()),
        }
    }

    /// Runs `f` with the value of the context's owner (a default one the first time).
    pub fn with<R>(&self, ctx: &Ctx<'_>, f: impl FnOnce(&mut T) -> R) -> Result<R> {
        let key = OwnerKey::from(ctx.owner()?);
        let found = self
            .values
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned();
        let value = if let Some(value) = found {
            value
        } else {
            let mut values = self.values.write().unwrap_or_else(PoisonError::into_inner);
            if let OwnerKey::World(index, _) = key {
                // The world this one took the place of is gone.
                values
                    .retain(|k, _| *k == key || !matches!(k, OwnerKey::World(i, _) if *i == index));
            }
            Arc::clone(values.entry(key).or_default())
        };
        let mut value = value.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(f(&mut value))
    }
}
