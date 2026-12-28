//! What keeps the worlds in one group: the links between them, what is on its way, and the one
//! group of a part of the open records, the players without the worlds.
use super::{
    Arc, FxHashMap, Group, Journal, Key, Log, Ordering, Published, fs, invalid, io, lock, path,
};

#[derive(Default)]
pub(super) struct Links {
    sequence: u64,
    worlds: FxHashMap<u16, u64>,
}

/// Keeps a group open until the receiving owner has placed the travelling inventory.
#[derive(Debug)]
pub struct Transit(Arc<Journal>);

impl Drop for Transit {
    fn drop(&mut self) {
        self.0.travel.fetch_sub(1, Ordering::Release);
    }
}

impl Journal {
    /// Mark both owners before moving an inventory across world boundaries.
    pub fn link(&self, world: u16) {
        let mut links = lock(&self.dependencies);
        links.sequence = links.sequence.saturating_add(1);
        let sequence = links.sequence;
        links.worlds.insert(world, sequence);
    }

    /// Keep a transfer queued between owners out of a save point.
    pub fn travelling(self: &Arc<Self>, source: u16, target: u16) -> Transit {
        if source != target {
            self.link(source);
            self.link(target);
        }
        self.travel.fetch_add(1, Ordering::AcqRel);
        Transit(self.clone())
    }

    /// No consistent cut exists while a traveller is between worlds.
    pub fn in_transit(&self) -> bool {
        self.travel.load(Ordering::Acquire) != 0
    }

    pub(crate) fn sequence(&self) -> u64 {
        lock(&self.dependencies).sequence
    }

    pub(crate) fn committed(&self, sequence: u64) {
        lock(&self.dependencies).worlds.retain(|_, s| *s > sequence);
    }

    /// A refusal schedules a common cut, never the requested operation.
    pub fn independent(&self, world: u16) -> io::Result<()> {
        if lock(&self.dependencies).worlds.contains_key(&world) {
            self.request();
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "retry after a joint world save",
            ));
        }
        Ok(())
    }

    /// Publishes the staged player records alone (automatic saving is off): the worlds'
    /// records stay in the open group, and no region file changes.
    pub(crate) fn publish_players(&self) -> io::Result<()> {
        let player = |_: &Group, key: &Key| matches!(key, Key::Player(_) | Key::Waiting(_));
        self.publish_part(player)?;
        // Those of an earlier group whose file could not be written.
        let _guard = lock(&self.publishing);
        let mut sealed = lock(&self.sealed);
        if sealed.as_ref().is_some_and(|group| group.any(player))
            && let Published::Waiting(e) = self.install(&path(&self.level), &mut sealed, None)?
            && sealed.as_ref().is_some_and(|group| group.any(player))
        {
            return Err(e);
        }
        Ok(())
    }

    /// Publishes the records of `dimension` alone, without those of players: for a world that went
    /// with a joint cut published before and changed nothing since that a player or another
    /// world could have.
    pub(crate) fn publish_dimension(&self, dimension: &str) -> io::Result<()> {
        self.publish_part(|group, key| {
            matches!(key, Key::Region(..)) && group.of_dimension(key, dimension)
        })
    }

    /// Copies the records `include` picks into a sealed log of their own and installs it; the
    /// others stay in the open group.
    fn publish_part(&self, include: impl Fn(&Group, &Key) -> bool) -> io::Result<()> {
        let _guard = lock(&self.publishing);
        let p = path(&self.level);
        let mut sealed = lock(&self.sealed);
        self.publishable(&p, sealed.as_ref())?;
        let mut open = lock(&self.open);
        let Some(log) = &open.log else {
            return Ok(());
        };
        let own: Vec<Key> = log
            .entries
            .keys()
            .filter(|key| include(&open, key))
            .cloned()
            .collect();
        if own.is_empty() {
            return Ok(());
        }
        let tmp = p.with_extension("local.tmp");
        if tmp.try_exists()? {
            fs::remove_file(&tmp)?;
        }
        let mut local = Log::create(&tmp)?;
        let mut group = Group::default();
        for key in &own {
            let b = log.entries.get(key).ok_or_else(invalid)?;
            local.put(key.clone(), b.meta, &b.read()?, b.token)?;
            match key {
                Key::Player(id) | Key::Waiting(id) => {
                    if let Some(owner) = open.owners.get(id) {
                        group.owners.insert(*id, owner.clone());
                    }
                }
                Key::Region(dir, ..) => {
                    let stage = open.stores.get(dir).ok_or_else(invalid)?;
                    group.stores.insert(dir.clone(), stage.clone());
                }
            }
        }
        group.log = Some(local);
        if let Some(left) = sealed.as_ref() {
            group.take_over(left)?;
        }
        group.log.as_mut().ok_or_else(invalid)?.seal()?;
        fs::rename(&tmp, &p)?;
        // Not the records taken over: the open group may hold a newer version of them.
        open.forget(&own);
        *sealed = Some(group);
        drop(open);
        let published = self.install(&p, &mut sealed, None)?;
        let mut open = lock(&self.open);
        if open.log.as_ref().is_some_and(|log| log.entries.is_empty())
            && fs::remove_file(p.with_extension("tmp")).is_ok()
        {
            open.log = None;
            self.staged.store(false, Ordering::Release);
        }
        drop(open);
        match published {
            Published::Waiting(e) if sealed.as_ref().is_some_and(|g| g.any(&include)) => Err(e),
            _ => Ok(()),
        }
    }
}
