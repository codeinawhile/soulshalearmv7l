//! A record deleted from a region without a file leaves nothing to sync; what is written into the
//! file afterwards does.

#![allow(clippy::unwrap_used, clippy::disallowed_methods, reason = "a test")]

use std::sync::Arc;

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{CompletionTarget, Priority, StoreOp, Token};
use soulshale_chunk::store::{ChunkStore, DimensionId, RecordKey};
use soulshale_storage::blocking;
use soulshale_storage::{Compression, IoPool, RegionStore, StoreSettings, WorldFormat};

#[test]
fn a_delete_without_a_file_keeps_the_region_on_disk() {
    let dir = std::env::temp_dir().join(format!("soulshale-delete-{}", std::process::id()));
    let (pos, beside) = (ChunkPos::new(5, 3), ChunkPos::new(20, 20));
    let poi = RecordKey::poi(DimensionId(0), pos);
    let mut bytes = vec![1; 500];
    bytes[0] = Compression::None.id();
    let bytes: Arc<[u8]> = Arc::from(bytes);
    for format in [WorldFormat::Anvil, WorldFormat::Soulshale] {
        let open = || {
            let pool = IoPool::new(2).unwrap();
            RegionStore::new(
                dir.join(format.name()),
                format,
                StoreSettings::default(),
                pool,
            )
        };
        let store = open();
        let answers = |store: &RegionStore| (store.on_disk(pos), store.on_disk(beside));
        let submit = |store: &RegionStore, op| {
            let (to, done) = CompletionTarget::channel();
            store.submit(Token(0), vec![op], Priority::Background, to);
            done.recv().unwrap();
        };
        submit(&store, StoreOp::Delete(poi));
        assert_eq!(answers(&store), (true, true), "{format:?}: nothing to sync");

        let written = blocking::put(&store, vec![(poi, Arc::clone(&bytes))]);
        assert!(written.iter().all(Result::is_ok));
        assert_eq!(answers(&store), (false, false), "{format:?}: not synced");
        blocking::commit(&store).unwrap();
        assert_eq!(answers(&store), (true, true), "{format:?}");

        submit(&store, StoreOp::Delete(poi));
        assert_eq!(answers(&store), (false, false), "{format:?}: a real delete");
        blocking::commit(&store).unwrap();
        assert_eq!(answers(&store), (true, true), "{format:?}");
        drop(store);
        let read = blocking::get(&open(), &[poi]).remove(0).unwrap();
        assert!(read.is_none(), "{format:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
