//! The save points plugins ask for (`players.save_soon`): each joint save of all worlds and
//! players that somebody waits for has a number, and the newest number on disk is told.
//!
//! One per server, with its [`FileWriter`](crate::writer::FileWriter). Any thread asks; the
//! global owner starts the saves; the storage writer reports how they ended. No lock, and
//! nothing happens while nobody asks.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use soulshale_platform::time::Duration;

/// The shortest time between two saves for those who ask.
const SHORTEST: Duration = Duration::from_secs(1);
/// After this many failures in a row the time between two tries no longer grows.
const MOST_DOUBLINGS: u32 = 5;

/// The numbers of the save points somebody asked for.
#[derive(Debug)]
pub struct SavePoints {
    /// The number of the next save point.
    next: AtomicU64,
    /// Somebody waits for the next save point.
    wanted: AtomicBool,
    /// Every save point up to this one is on disk.
    on_disk: AtomicU64,
    /// The save points in a row that could not be written.
    failed: AtomicU32,
}

impl Default for SavePoints {
    fn default() -> Self {
        Self {
            next: 1.into(),
            wanted: false.into(),
            on_disk: 0.into(),
            failed: 0.into(),
        }
    }
}

impl SavePoints {
    /// Asks for a save of everything as it is now and returns the number of the save point that
    /// has it. Several who ask before it begins share it.
    pub fn ask(&self) -> u64 {
        // The number first: a save that begins in between is answered by the one after it,
        // which has a higher number. The other way round nobody might want the number read.
        let number = self.next.load(Ordering::SeqCst);
        self.wanted.store(true, Ordering::SeqCst);
        number
    }

    /// Whether somebody waits for a save point that has not begun.
    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Acquire)
    }

    /// The time from the beginning of one save point to the next, longer while they fail.
    pub fn pause(&self) -> Duration {
        let failed = self.failed.load(Ordering::Relaxed).min(MOST_DOUBLINGS);
        SHORTEST.saturating_mul(1_u32.wrapping_shl(failed))
    }

    /// A joint save begins: its number if somebody waits for one. Before anything of it is
    /// captured, so what a caller changed before it asked is in it.
    #[must_use]
    pub fn begin(&self) -> Option<u64> {
        self.wanted
            .swap(false, Ordering::SeqCst)
            .then(|| self.next.fetch_add(1, Ordering::SeqCst))
    }

    /// No moment for the save point that began was found: the next one answers for it.
    pub fn put_off(&self) {
        self.wanted.store(true, Ordering::SeqCst);
    }

    /// The save point `number` is on disk with everything before it, or it is not: then the next
    /// one, which has its state or a newer one, answers for it.
    pub fn ended(&self, number: u64, on_disk: bool) {
        if on_disk {
            self.failed.store(0, Ordering::Relaxed);
            self.on_disk.fetch_max(number, Ordering::AcqRel);
        } else {
            self.failed.fetch_add(1, Ordering::Relaxed);
            self.put_off();
        }
    }

    /// The newest save point on disk, 0 before the first.
    pub fn on_disk(&self) -> u64 {
        self.on_disk.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_answered_by_the_first_save_point_on_disk_from_it_on() {
        let points = SavePoints::default();
        assert_eq!(points.begin(), None, "nobody asked");
        let number = points.ask();
        assert_eq!(points.ask(), number, "both share the next one");
        assert_eq!(points.begin(), Some(number));
        let later = points.ask();
        assert!(later > number, "the save that runs may lack its changes");
        points.ended(number, false);
        assert_eq!(points.on_disk(), 0);
        assert_eq!(points.pause(), SHORTEST * 2);
        assert_eq!(points.begin(), Some(later));
        points.ended(later, true);
        assert_eq!((points.on_disk(), points.wanted()), (later, false));
        assert_eq!(points.pause(), SHORTEST);
        // One that failed is tried again also when nobody asks any more.
        let last = points.ask();
        assert_eq!(points.begin(), Some(last));
        points.ended(last, false);
        assert!(points.wanted() && points.begin() > Some(last));
    }
}
