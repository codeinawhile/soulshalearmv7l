//! Per-dimension read-through index. Only writes still in the mailbox or retained for
//! retry hold record bytes in memory. Encoding workers never do file I/O.
use super::{
    Arc, AtomicUsize, Blob, ChunkPos, FxHashMap, Journal, Key, Mutex, Ordering, Path, RecordMeta,
    RegionStore, StoreOp, StoreResult, Stream, WorldFormat, blocking, invalid, io, lock, record,
};
use crate::writer::FileWriter;
use soulshale_chunk::store::{CompletionTarget, Token};

type Slot = (Stream, ChunkPos);
type Value = Option<(RecordMeta, Arc<[u8]>)>;

enum Version {
    Queued(Arc<Value>),
    Written(Blob),
}

pub(crate) struct Stage {
    pub(super) store: RegionStore,
    dir: Arc<Path>,
    pub(super) dimension: String,
    index: Mutex<FxHashMap<Slot, Version>>,
    bytes: AtomicUsize,
}

#[derive(Clone)]
pub(crate) struct Staging {
    stage: Arc<Stage>,
    writer: FileWriter,
    journal: Arc<Journal>,
}

impl Staging {
    pub fn new(
        store: RegionStore,
        writer: &FileWriter,
        dir: &Path,
        dimension: &str,
    ) -> io::Result<Option<Self>> {
        let Some(journal) = writer.journal() else {
            return Ok(None);
        };
        let rel = dir.strip_prefix(&journal.base).map_err(io::Error::other)?;
        record::check_dir(rel)?;
        super::checked(&journal.base, rel)?;
        let stage = Arc::new(Stage {
            store,
            dir: rel.into(),
            dimension: dimension.to_owned(),
            index: Mutex::default(),
            bytes: 0.into(),
        });
        Ok(Some(Self {
            stage,
            writer: writer.clone(),
            journal: journal.clone(),
        }))
    }

    pub fn abort(&self) {
        self.journal.abort();
    }
    pub fn backlog(&self) -> usize {
        self.stage.bytes.load(Ordering::Relaxed)
    }

    pub fn submit(
        &self,
        op: &StoreOp,
        format: WorldFormat,
        token: Token,
        index: usize,
        to: &CompletionTarget,
    ) -> bool {
        let key = op.key();
        let slot = (key.stream, key.pos);
        let value = match op {
            StoreOp::Put { meta, bytes, .. } => Some((*meta, bytes.clone())),
            StoreOp::Delete(_) => None,
            StoreOp::Get(_) | StoreOp::Meta(_) => {
                let map = lock(&self.stage.index);
                let meta_only = matches!(op, StoreOp::Meta(_));
                let result = match map.get(&slot) {
                    None => return false,
                    Some(Version::Queued(v)) => match &**v {
                        None => StoreResult::Missing,
                        Some((meta, _)) if meta_only => StoreResult::Meta(*meta),
                        Some((meta, b)) => StoreResult::Record(*meta, b.clone()),
                    },
                    Some(Version::Written(b)) if b.len == 0 => StoreResult::Missing,
                    Some(Version::Written(b)) if meta_only => StoreResult::Meta(b.meta),
                    Some(Version::Written(b)) => {
                        let (b, to) = (b.clone(), to.clone());
                        drop(map);
                        self.writer.submit_record(move || {
                            to.post(
                                token,
                                index,
                                match b.read() {
                                    Ok(bytes) => StoreResult::Record(b.meta, bytes.into()),
                                    Err(e) => StoreResult::Failed(e),
                                },
                            );
                        });
                        return true;
                    }
                };
                drop(map);
                to.post(token, index, result);
                return true;
            }
        };
        let value = Arc::new(value);
        let size = value.as_ref().as_ref().map_or(0, |(_, b)| b.len());
        let stage = self.stage.clone();
        let writer = self.writer.clone();
        let journal = self.journal.clone();
        let to = to.clone();
        stage.bytes.fetch_add(size, Ordering::Relaxed);
        let mut map = lock(&self.stage.index);
        map.insert(slot, Version::Queued(value.clone()));
        drop(map);
        self.writer.submit_record(move || {
            let tag = format!(
                "journal:{}:{:?}:{}:{}",
                stage.dir.display(),
                slot.0,
                slot.1.x,
                slot.1.z
            );
            let owner = stage.clone();
            let result = writer.write_or_keep(tag, move || {
                let (meta, bytes) = value
                    .as_ref()
                    .as_ref()
                    .map_or((RecordMeta::default(), &[][..]), |(m, b)| (*m, &b[..]));
                let key = Key::Region(owner.dir.clone(), format, slot.0, slot.1);
                let blob = journal.put(key, meta, bytes, Some(&owner))?;
                let mut pending = lock(&owner.index);
                if matches!(pending.get(&slot),Some(Version::Queued(p)) if Arc::ptr_eq(p,&value)) {
                    pending.insert(slot, Version::Written(blob));
                }
                Ok(())
            });
            stage.bytes.fetch_sub(size, Ordering::Relaxed);
            to.post(
                token,
                index,
                result.map_or_else(StoreResult::Failed, |()| StoreResult::Done),
            );
        });
        true
    }

    pub fn commit(&self, round: u64, to: CompletionTarget) {
        let journal = self.journal.clone();
        self.writer
            .submit(move || to.post_commit(round, journal.sync()));
    }
}

impl Stage {
    pub(super) fn forget(&self, key: Slot, installed: &Blob) {
        let mut map = lock(&self.index);
        if matches!(map.get(&key),Some(Version::Written(b)) if b.matches(installed)) {
            map.remove(&key);
        }
    }
    pub(super) fn apply(&self, ops: Vec<StoreOp>) -> io::Result<()> {
        for result in blocking::run(&self.store, ops) {
            match result {
                StoreResult::Done => {}
                StoreResult::Failed(e) => return Err(e),
                _ => return Err(invalid()),
            }
        }
        Ok(())
    }
}
