//! A player data store that may never answer (a plugin's, its database gone): once the server
//! stops, the storage writer does not wait for it without end, as every other small file waits
//! behind its calls.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use soulshale_nbt::Compound;
use soulshale_platform::time::{Duration, Instant, now};

use super::{JsonFile, PlayerRecordStore};
use crate::health::StorageHealth;
use crate::writer::on_writer;

type Call = Box<dyn FnOnce(&dyn PlayerRecordStore) + Send>;

/// A [`PlayerRecordStore`] whose calls from the storage writer, and its close, run on a thread of
/// their own. While the server stops, one that takes longer than the limit counts as failed. The
/// store may still do it later, so nobody learns more than that it was not confirmed; until that
/// call returned, the store gets no other one from the writer. Other threads call it themselves.
pub struct Bounded {
    store: Arc<dyn PlayerRecordStore>,
    /// Whose store it is, for the console.
    owner: String,
    health: StorageHealth,
    limit: Duration,
    line: Mutex<Line>,
}

/// The thread of the calls.
#[derive(Default)]
struct Line {
    calls: Option<Sender<Call>>,
    /// The end of the last call, when the wait for it was given up.
    hangs: Option<mpsc::Receiver<()>>,
}

impl std::fmt::Debug for Bounded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bounded")
            .field("owner", &self.owner)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl Bounded {
    /// The calls of `store`, which belongs to `owner`; `health` tells that the server stops.
    pub fn new(
        store: Arc<dyn PlayerRecordStore>,
        owner: String,
        health: StorageHealth,
        limit: Duration,
    ) -> Bounded {
        Bounded {
            store,
            owner,
            health,
            limit,
            line: Mutex::default(),
        }
    }

    fn ask<R: Send + 'static>(
        &self,
        what: &str,
        call: impl FnOnce(&dyn PlayerRecordStore) -> io::Result<R> + Send + 'static,
    ) -> io::Result<R> {
        if on_writer() {
            self.bounded(what, call)
        } else {
            call(&*self.store)
        }
    }

    fn bounded<R: Send + 'static>(
        &self,
        what: &str,
        call: impl FnOnce(&dyn PlayerRecordStore) -> io::Result<R> + Send + 'static,
    ) -> io::Result<R> {
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(end) = line.hangs.take()
            && matches!(end.try_recv(), Err(mpsc::TryRecvError::Empty))
        {
            line.hangs = Some(end);
            return Err(self.no_answer(what));
        }
        let (answer, answered) = mpsc::channel();
        let (end, ended) = mpsc::channel::<()>();
        let call: Call = Box::new(move |store| {
            // Dropped after the call, also when it panics.
            let _end = end;
            let _ = answer.send(call(store));
        });
        self.calls(&mut line)?
            .send(call)
            .map_err(|_| io::Error::other("the thread of the player data store ended"))?;
        let mut stops: Option<Instant> = None;
        let mut told = false;
        let look = self.limit.min(Duration::from_secs(1));
        loop {
            match answered.recv_timeout(look) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other(format!("{} panicked: {what}", self.owner)));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !self.health.stopping() {
                continue;
            }
            let lasts = now().saturating_duration_since(*stops.get_or_insert_with(now));
            if lasts >= self.limit {
                line.hangs = Some(ended);
                let error = self.no_answer(what);
                log::error!("{error}. The server goes on with the stop");
                return Err(error);
            }
            if !told && lasts.saturating_mul(2) >= self.limit {
                told = true;
                log::warn!(
                    "The stop waits for the player data store of {}: {what} takes more than {} s",
                    self.owner,
                    lasts.as_secs()
                );
            }
        }
    }

    fn no_answer(&self, what: &str) -> io::Error {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{} does not answer: {what}", self.owner),
        )
    }

    fn calls<'a>(&self, line: &'a mut Line) -> io::Result<&'a Sender<Call>> {
        if line.calls.is_none() {
            let (calls, queue) = mpsc::channel::<Call>();
            let store = Arc::clone(&self.store);
            soulshale_platform::thread::named("Player data store".to_owned()).spawn(move || {
                for call in queue {
                    let call = std::panic::AssertUnwindSafe(|| call(&*store));
                    let _ = std::panic::catch_unwind(call);
                }
            })?;
            line.calls = Some(calls);
        }
        (line.calls.as_ref()).ok_or_else(|| io::Error::other("no thread for the player data store"))
    }
}

impl PlayerRecordStore for Bounded {
    fn read_data(&self, uuid: u128) -> io::Result<Option<Compound>> {
        self.ask("reading a player", move |store| store.read_data(uuid))
    }

    fn write_data(&self, uuid: u128, data: &Compound) -> io::Result<()> {
        if !on_writer() {
            return self.store.write_data(uuid, data);
        }
        let data = data.clone();
        self.bounded("saving a player", move |store| {
            store.write_data(uuid, &data)
        })
    }

    fn read_json(&self, kind: JsonFile, uuid: u128) -> io::Result<Option<String>> {
        self.ask("reading a player", move |store| store.read_json(kind, uuid))
    }

    fn write_json(&self, kind: JsonFile, uuid: u128, text: &str) -> io::Result<()> {
        if !on_writer() {
            return self.store.write_json(kind, uuid, text);
        }
        let text = text.to_owned();
        self.bounded("saving a player", move |store| {
            store.write_json(kind, uuid, &text)
        })
    }

    fn known(&self) -> io::Result<Vec<u128>> {
        self.store.known()
    }

    fn on_disk(&self, uuid: u128) -> bool {
        self.store.on_disk(uuid)
    }

    fn replace_unreadable(
        &self,
        uuid: u128,
        merge: &mut dyn FnMut(Option<Compound>) -> Compound,
    ) -> io::Result<()> {
        self.store.replace_unreadable(uuid, merge)
    }

    fn close(&self) {
        let closed = self.bounded("closing it", |store| {
            store.close();
            Ok(())
        });
        if let Err(e) = closed {
            log::warn!("The player data store was not closed: {e}");
        }
    }
}
