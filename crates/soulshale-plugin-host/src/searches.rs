//! How many searches for structures and biomes run beside the worlds at once. They run on the
//! threads that ask for them, so without a limit many would keep the chunk workers from the cores.

use std::sync::atomic::{AtomicUsize, Ordering};

use soulshale_handover::{Wait, owner_wait};

/// The places for searches.
#[derive(Debug)]
pub(crate) struct Searches {
    free: AtomicUsize,
}

impl Default for Searches {
    fn default() -> Self {
        Searches {
            free: AtomicUsize::new(1),
        }
    }
}

/// The place of a running search, free again when dropped.
pub(crate) struct Place<'a>(&'a Searches);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.free.fetch_add(1, Ordering::Release);
    }
}

impl Searches {
    /// Lets `places` searches run at once, at least one. Before the first search.
    pub(crate) fn set_places(&self, places: usize) {
        self.free.store(places.max(1), Ordering::Release);
    }

    /// Waits for a place. Only for searches that call no plugin: those that have a place then
    /// wait for nothing the caller may hold, such as its plugin's lock.
    pub(crate) fn place(&self) -> Place<'_> {
        owner_wait(Wait::Receive, || {
            let taken =
                (self.free).try_update(Ordering::Acquire, Ordering::Relaxed, |n| n.checked_sub(1));
            taken.ok().map(drop)
        });
        Place(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_more_searches_run_at_once_than_there_are_places() {
        let searches = Searches::default();
        searches.set_places(2);
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    let _place = searches.place();
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    running.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert!((1..=2).contains(&most.into_inner()));
        assert_eq!(searches.free.into_inner(), 2);
    }
}
