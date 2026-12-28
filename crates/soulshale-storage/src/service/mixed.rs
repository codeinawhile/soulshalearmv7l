//! A region has one owner for terrain, entities and POI. Even an empty file
//! records that ownership after the last deletion, including through compaction.

use super::{IoPool, RegionStore, StoreSettings};
use crate::swr::{OLD_EXTENSION, current_name};
use crate::{
    AnvilCodec, Compression, KeepUnreadable, OldChunks, OwnCodec, WorldFormat, upgrade::Upgrades,
};
use soulshale_base::{ChunkPos, hash::FxHashMap};
use soulshale_chunk::store::{ChunkStoreProvider, DimensionId};
use soulshale_chunk::{
    ChunkStatus, ProtoChunk,
    slots::WorldInfo,
    store::{ChunkCodec, ChunkStore, Decoded, RecordMeta},
};
use soulshale_platform::fs;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct Routes {
    anvil: FxHashMap<(i32, i32), Option<String>>,
}

impl Routes {
    pub(super) fn format(&self, region: (i32, i32), default: WorldFormat) -> WorldFormat {
        if self.anvil.contains_key(&region) {
            WorldFormat::Anvil
        } else {
            default
        }
    }

    pub(super) fn check(&self, region: (i32, i32)) -> io::Result<()> {
        if let Some(Some(reason)) = self.anvil.get(&region) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, reason.clone()));
        }
        Ok(())
    }

    fn scan(dir: &Path, persist: bool) -> io::Result<Self> {
        let Scan {
            groups,
            ledger,
            previous,
        } = scan(dir, &|_| false)?;
        let mut routes = Self::default();
        for (region, group) in groups {
            // A store only opens `.swr` files: it would find this region empty.
            let not_renamed = persist && group.own.iter().any(|p| old_name(p));
            if group.anvil.is_empty() && group.lost.is_none() && !not_renamed {
                continue;
            }
            let locked = group.locked(dir).or_else(|| {
                not_renamed.then(|| {
                    format!(
                        "{}: region {region:?} still has .vwr files; restart the server",
                        dir.display()
                    )
                })
            });
            // Doubled regions are listed together, with what to do, when the world opens.
            if let Some(reason) = &locked
                && !group.doubled()
            {
                log::error!("{reason}");
            }
            routes.anvil.insert(region, locked);
        }
        if persist {
            let path = dir.join(INVENTORY);
            if !routes.anvil.is_empty() {
                let bytes = serde_json::to_vec(&ledger)?;
                if previous.as_ref() != Some(&bytes) {
                    crate::files::write_atomic(&path, &bytes, false)?;
                    crate::files::sync_parent(&path)?;
                }
            } else if previous.is_some() {
                fs::remove_file(&path)?;
                crate::files::sync_parent(&path)?;
            }
        }
        Ok(routes)
    }
}

/// The files of one region in a dimension folder, as paths below it.
#[derive(Default)]
pub(crate) struct Group {
    /// Anvil's, with its external chunks (`c.<x>.<z>.mcc`).
    pub(crate) anvil: BTreeSet<PathBuf>,
    /// The own format's, also those that still have their old name (`.vwr`).
    pub(crate) own: BTreeSet<PathBuf>,
    /// Why the region is locked although it has one format.
    lost: Option<String>,
}

impl Group {
    /// Whether the region exists in both formats: which one is right only the operator knows.
    pub(crate) fn doubled(&self) -> bool {
        !self.anvil.is_empty() && !self.own.is_empty()
    }

    /// Why nothing may read or write the region; `None` when it has one complete owner.
    pub(crate) fn locked(&self, dir: &Path) -> Option<String> {
        if self.doubled() {
            let files: Vec<String> = self
                .anvil
                .iter()
                .chain(&self.own)
                .map(|p| p.display().to_string())
                .collect();
            return Some(format!(
                "{}: this part of the world exists twice, as .mca and as .swr files ({}); \
                 it stays locked until the files of one kind are moved out of the world folder",
                dir.display(),
                files.join(", ")
            ));
        }
        self.lost.clone()
    }

    fn has(&self, path: &Path) -> bool {
        self.anvil.contains(path) || self.own.iter().any(|p| current_name(p) == path)
    }

    /// A file that is there with its old and its new name: somebody copied an old file in.
    fn twice(&self) -> Option<&PathBuf> {
        self.own
            .iter()
            .find(|p| old_name(p) && self.own.contains(&current_name(p)))
    }

    /// Whether the operator chose between the two formats this region had when `known` was
    /// written: one is gone, the other is complete, and no terrain went with the first.
    fn settled(&self, known: &BTreeSet<PathBuf>) -> bool {
        let (anvil, own): (Vec<&PathBuf>, Vec<&PathBuf>) = known
            .iter()
            .partition(|p| p.extension().is_some_and(|e| e == "mca"));
        let (kept, gone) = match (self.anvil.is_empty(), self.own.is_empty()) {
            (false, true) => (anvil, own),
            (true, false) => (own, anvil),
            _ => return false,
        };
        let terrain = |paths: &[&PathBuf]| paths.iter().any(|p| p.starts_with("region"));
        !kept.is_empty()
            && !gone.is_empty()
            && kept.iter().all(|p| self.has(p))
            && (terrain(&kept) || !terrain(&gone))
    }
}

/// Whether `path` is an own-format file with the name from before the rename.
fn old_name(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == OLD_EXTENSION)
}

struct Scan {
    groups: BTreeMap<(i32, i32), Group>,
    /// What [`INVENTORY`] should say now.
    ledger: Inventory,
    previous: Option<Vec<u8>>,
}

/// The regions of the dimension folder `dir`. Files `ours` tells are left out: the verified
/// targets of an unfinished conversion lie next to their originals.
fn scan(dir: &Path, ours: &dyn Fn(&Path) -> bool) -> io::Result<Scan> {
    let previous = match crate::files::read_limited(&dir.join(INVENTORY), crate::files::MAX_FILE) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut groups = BTreeMap::<(i32, i32), Group>::new();
    let mut ledger = Inventory::new();
    for folder in ["region", "entities", "poi"] {
        let entries = match fs::read_dir(dir.join(folder)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let mut parts = name.split('.');
            let (Some(kind), Some(x), Some(z), Some(ext), None) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let (Ok(x), Ok(z)) = (x.parse::<i32>(), z.parse::<i32>()) else {
                continue;
            };
            let region = match (kind, ext) {
                ("r", "mca" | "swr" | OLD_EXTENSION) => (x, z),
                ("c", "mcc") => ChunkPos::new(x, z).region(),
                _ => continue,
            };
            if name != format!("{kind}.{x}.{z}.{ext}") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("noncanonical region path {}", path.display()),
                ));
            }
            if ours(&path) {
                continue;
            }
            let relative = Path::new(folder).join(name);
            if kind == "r" {
                ledger.insert((region, current_name(&relative)));
            }
            let group = groups.entry(region).or_default();
            if ext == "mca" || ext == "mcc" {
                group.anvil.insert(relative);
            } else {
                group.own.insert(relative);
            }
        }
    }
    for (&(rx, rz), group) in &mut groups {
        let alone = group.anvil.iter().find(|path| {
            path.extension().is_some_and(|e| e == "mcc")
                && !group
                    .anvil
                    .contains(&path.with_file_name(format!("r.{rx}.{rz}.mca")))
        });
        group.lost = alone.map(|path| format!("{} has no region file", dir.join(path).display()));
        if let Some(old) = group.twice() {
            group.lost = Some(format!(
                "{}: {} and {} are the same part of the world, the first one with the file name of \
                 older versions. The server cannot know which one you want, so this part stays \
                 locked. Stop the server, move the one you do not want out of the world folder, \
                 and start it again",
                dir.display(),
                old.display(),
                current_name(old).display()
            ));
        }
    }
    if let Some(bytes) = &previous {
        let mut known = BTreeMap::<(i32, i32), BTreeSet<PathBuf>>::new();
        for (region, path) in serde_json::from_slice::<Inventory>(bytes)? {
            if !ours(&dir.join(&path)) {
                known.entry(region).or_default().insert(current_name(&path));
            }
        }
        for (region, paths) in known {
            let group = groups.entry(region).or_default();
            if group.settled(&paths) {
                continue;
            }
            if let Some(path) = paths.iter().find(|p| !group.has(p)) {
                group.lost.get_or_insert_with(|| {
                    format!(
                        "{} is missing from mixed storage; restore a consistent backup",
                        dir.join(path).display()
                    )
                });
            }
            ledger.extend(paths.into_iter().map(|path| (region, path)));
        }
    }
    Ok(Scan {
        groups,
        ledger,
        previous,
    })
}

type Inventory = BTreeSet<((i32, i32), PathBuf)>;
pub(crate) const INVENTORY: &str = "soulshale-regions.json";

/// The regions of the dimension folder `dir` without the files `ours` tells.
pub(crate) fn groups(
    dir: &Path,
    ours: &dyn Fn(&Path) -> bool,
) -> io::Result<BTreeMap<(i32, i32), Group>> {
    Ok(scan(dir, ours)?.groups)
}

/// Takes `regions`, converted to the own format, out of the inventory of `dir`.
pub(crate) fn forget_regions(dir: &Path, regions: &BTreeSet<(i32, i32)>) -> io::Result<()> {
    let path = dir.join(INVENTORY);
    let bytes = match crate::files::read_limited(&path, crate::files::MAX_FILE) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut ledger: Inventory = serde_json::from_slice(&bytes)?;
    ledger.retain(|(region, _)| !regions.contains(region));
    crate::files::write_atomic(&path, &serde_json::to_vec(&ledger)?, false)?;
    crate::files::sync_parent(&path)
}

pub(crate) fn check_groups(dir: &Path) -> io::Result<()> {
    let routes = Routes::scan(dir, false)?;
    for &region in routes.anvil.keys() {
        routes.check(region)?;
    }
    Ok(())
}

/// Provider of [`RegionStore`]s on one [`IoPool`].
#[derive(Clone, Debug)]
pub struct RegionStoreProvider {
    /// The world format of the files.
    pub format: WorldFormat,
    /// The IO threads.
    pub pool: IoPool,
    /// Settings of every store.
    pub settings: StoreSettings,
}

impl ChunkStoreProvider for RegionStoreProvider {
    fn create(&self, world: &WorldInfo, _: DimensionId) -> io::Result<Arc<dyn ChunkStore>> {
        Ok(Arc::new(RegionStore::new(
            world.dir.clone(),
            self.format,
            self.settings,
            self.pool.clone(),
        )))
    }
}

type StoragePair = (Arc<dyn ChunkStore>, Arc<dyn ChunkCodec>);

impl RegionStoreProvider {
    /// One inventory for file and codec selection. A decode error locks
    /// the same position in the raw store, even after eviction or unload.
    pub fn paired(
        &self,
        world: &WorldInfo,
        compression: Compression,
        level: i32,
        upgrades: Arc<Upgrades>,
    ) -> io::Result<StoragePair> {
        self.paired_with_writer(
            world,
            compression,
            level,
            upgrades,
            OldChunks::default(),
            None,
        )
    }

    /// Connect both built-in stores to the same recovery journal.
    pub fn paired_with_writer(
        &self,
        world: &WorldInfo,
        compression: Compression,
        level: i32,
        upgrades: Arc<Upgrades>,
        old_chunks: OldChunks,
        writer: Option<&crate::writer::FileWriter>,
    ) -> io::Result<StoragePair> {
        let routes = if self.format == WorldFormat::Soulshale {
            Routes::scan(&world.dir, true)?
        } else {
            Routes::default()
        };
        let mixed = self.format == WorldFormat::Soulshale && !routes.anvil.is_empty();
        let routes = mixed.then(|| Arc::new(routes));
        let mut store = RegionStore::with_routes(
            world.dir.clone(),
            self.format,
            self.settings,
            self.pool.clone(),
            routes.clone(),
        );
        if let Some(writer) = writer {
            store.staging =
                crate::journal::Staging::new(store.clone(), writer, &world.dir, &world.dimension)?;
        }
        let dir = world.dir.join("unreadable");
        let blocked = Arc::clone(&store.inner.blocked);
        let anvil = || AnvilCodec::new(world, compression).with_old_chunks(old_chunks);
        let own = || OwnCodec::new(world, level).with_upgrades(upgrades);
        let codec: Arc<dyn ChunkCodec> = match (routes, self.format) {
            (Some(routes), _) => Arc::new(
                KeepUnreadable::new(
                    MixedCodec {
                        routes,
                        anvil: anvil(),
                        own: own(),
                    },
                    dir,
                )
                .guard(blocked),
            ),
            (None, WorldFormat::Anvil) => {
                Arc::new(KeepUnreadable::new(anvil(), dir).guard(blocked))
            }
            (None, WorldFormat::Soulshale) => {
                Arc::new(KeepUnreadable::new(own(), dir).guard(blocked))
            }
        };
        Ok((Arc::new(store), codec))
    }
}

struct MixedCodec {
    routes: Arc<Routes>,
    anvil: AnvilCodec,
    own: OwnCodec,
}

impl MixedCodec {
    fn at(&self, pos: ChunkPos) -> io::Result<&dyn ChunkCodec> {
        self.routes.check(pos.region())?;
        Ok(
            match self.routes.format(pos.region(), WorldFormat::Soulshale) {
                WorldFormat::Anvil => &self.anvil,
                WorldFormat::Soulshale => &self.own,
            },
        )
    }
}

#[deny(
    clippy::missing_trait_methods,
    reason = "a wrapper: a default here would hide the inner one's answer"
)]
impl ChunkCodec for MixedCodec {
    fn decode(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        record: &[u8],
    ) -> io::Result<Decoded<ProtoChunk>> {
        self.at(pos)?.decode(pos, meta, record)
    }
    fn stored_status(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        record: &[u8],
    ) -> io::Result<ChunkStatus> {
        self.at(pos)?.stored_status(pos, meta, record)
    }
    fn encode(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        self.at(chunk.pos)?.encode(chunk)
    }
    fn decode_entities(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        record: &[u8],
    ) -> io::Result<Decoded<Vec<Arc<[u8]>>>> {
        self.at(pos)?.decode_entities(pos, meta, record)
    }
    fn encode_entities(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        self.at(chunk.pos)?.encode_entities(chunk)
    }
    fn decode_poi(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        record: &[u8],
    ) -> io::Result<Decoded<Option<Arc<[u8]>>>> {
        self.at(pos)?.decode_poi(pos, meta, record)
    }
    fn encode_poi(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        self.at(chunk.pos)?.encode_poi(chunk)
    }
    fn chunks_per_job(&self) -> usize {
        self.anvil.chunks_per_job()
    }
}
