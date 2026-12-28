//! Who holds the key of a world: while it is opened, deleted, moved or copied to, nobody else does
//! what would get in the way.

use std::sync::atomic::Ordering;

use super::{Dimension, Dimensions, now, within};

/// Holds the key of a world while it is being opened: its files are not deleted and no other
/// world gets its slot meanwhile. Dropped without the world loaded, the slot rests and is free
/// again.
#[derive(Debug)]
#[must_use]
pub struct Reserved {
    dimensions: Dimensions,
    pub(super) key: String,
    /// Nobody else reserves the key meanwhile.
    only: bool,
}

impl Reserved {
    /// Reserves the key once more, also one only this holder may reserve.
    pub fn again(&self) -> Reserved {
        let mut changes = self.dimensions.0.changes();
        *changes.reserved.entry(self.key.clone()).or_default() += 1;
        Reserved {
            dimensions: self.dimensions.clone(),
            key: self.key.clone(),
            only: false,
        }
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let mut changes = self.dimensions.0.changes();
        if self.only {
            changes.new.remove(&self.key);
        }
        if let Some(n) = changes.reserved.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                changes.reserved.remove(&self.key);
            }
        }
        if let Some(index) = self.dimensions.index_of(&self.key) {
            changes.since.insert(index, now());
        }
    }
}

/// Holds the key of a world whose files are being deleted or moved: it cannot be opened meanwhile.
#[derive(Debug)]
#[must_use]
pub struct Deleting {
    dimensions: Dimensions,
    key: String,
}

impl Deleting {
    /// Its folder is gone: nothing finds the world any more, its handles are refused, and a new
    /// world of its key starts afresh.
    pub fn done(self) {
        let mut changes = self.dimensions.0.changes();
        changes.known.remove(&self.key);
        if let Some(index) = self.dimensions.index_of(&self.key) {
            self.dimensions.0.put(index, None);
            changes.since.insert(index, now());
        }
    }
}

impl Drop for Deleting {
    fn drop(&mut self) {
        self.dimensions.0.changes().deleting.remove(&self.key);
    }
}

/// Holds the key a running world is being copied to: nobody opens or deletes a world there until
/// the copy has its place.
#[derive(Debug)]
#[must_use]
pub struct Copying {
    dimensions: Dimensions,
    key: String,
}

impl Drop for Copying {
    fn drop(&mut self) {
        self.dimensions.0.changes().copies.remove(&self.key);
    }
}

impl Dimensions {
    /// Reserves the key of a world that is about to be opened, before its folder is read. Fails
    /// for an invalid key, while the world is being deleted and while somebody else creates it
    /// ([`Dimensions::reserve_new`]).
    pub fn reserve(&self, key: &str) -> Result<Reserved, String> {
        self.reserve_as(key, false)
    }

    /// [`Dimensions::reserve`] of a world that must not be there yet, for one caller alone: fails
    /// as well while the key is loaded, on its way out or reserved, and until the result is
    /// dropped nobody else reserves it. The caller looks for its files afterwards.
    pub fn reserve_new(&self, key: &str) -> Result<Reserved, String> {
        self.reserve_as(key, true)
    }

    fn reserve_as(&self, key: &str, only: bool) -> Result<Reserved, String> {
        if !soulshale_storage::valid_dimension_key(key) {
            return Err(format!("{key:?} is not a valid dimension key"));
        }
        let mut changes = self.0.changes();
        if changes.new.contains(key) {
            return Err(format!("world {key} is being created"));
        }
        if only {
            let there = |d: &Dimension| {
                d.folder.is_none()
                    || d.loaded.load(Ordering::Acquire)
                    || d.closing.load(Ordering::Acquire) != 0
            };
            let known = self.index_of(key).and_then(|i| self.slot(i));
            if changes.reserved.contains_key(key) || known.is_some_and(there) {
                return Err(format!("there is a world {key} already"));
            }
        }
        if let Some(gone) = changes.deleting.iter().find(|gone| within(key, gone)) {
            return Err(format!("world {gone} is being deleted or moved"));
        }
        if changes.copies.contains(key) {
            return Err(format!("world {key} is still being copied"));
        }
        *changes.reserved.entry(key.to_owned()).or_default() += 1;
        if only {
            changes.new.insert(key.to_owned());
        }
        Ok(Reserved {
            dimensions: self.clone(),
            key: key.to_owned(),
            only,
        })
    }

    /// Reserves the key of an extra world whose files are about to be deleted, or one of the two of
    /// a world about to be moved. Fails while it, or a world in its folder, is loaded, being
    /// opened, deleted or moved already.
    pub fn begin_delete(&self, key: &str) -> Result<Deleting, String> {
        let mut changes = self.0.changes();
        let loaded = (0..self.len())
            .filter_map(|i| self.slot(i))
            .filter(|d| d.folder.is_none() || d.loaded.load(Ordering::Acquire))
            .find(|d| within(&d.id, key));
        if let Some(loaded) = loaded {
            return Err(format!("world {} is loaded", loaded.id));
        }
        if let Some(opening) = changes.reserved.keys().find(|k| within(k, key)) {
            return Err(format!("world {opening} is being opened or closed"));
        }
        if let Some(other) = changes
            .deleting
            .iter()
            .find(|k| within(k, key) || within(key, k))
        {
            return Err(format!("world {other} is being deleted or moved already"));
        }
        if let Some(copy) = changes
            .copies
            .iter()
            .find(|k| within(k, key) || within(key, k))
        {
            return Err(format!("world {copy} is still being copied"));
        }
        changes.deleting.insert(key.to_owned());
        Ok(Deleting {
            dimensions: self.clone(),
            key: key.to_owned(),
        })
    }

    /// Reserves the key of the world a running one is about to be copied to. Fails while it is
    /// loaded, being opened, deleted or copied to already.
    pub fn begin_copy(&self, key: &str) -> Result<Copying, String> {
        let mut changes = self.0.changes();
        let loaded = |d: &Dimension| d.folder.is_none() || d.loaded.load(Ordering::Acquire);
        if changes.reserved.contains_key(key)
            || changes.copies.contains(key)
            || self
                .index_of(key)
                .and_then(|i| self.slot(i))
                .is_some_and(loaded)
        {
            return Err(format!("there is a world {key} already"));
        }
        if let Some(gone) = changes
            .deleting
            .iter()
            .find(|gone| within(key, gone) || within(gone, key))
        {
            return Err(format!("world {gone} is being deleted or moved"));
        }
        changes.copies.insert(key.to_owned());
        Ok(Copying {
            dimensions: self.clone(),
            key: key.to_owned(),
        })
    }
}
