//! The stored maps of the world: `<world>/data/minecraft/maps/<id>.dat` and their index.

use std::path::{Path, PathBuf};

use soulshale_game::map::{MapFiles, data_id};
use soulshale_nbt::Compound;
use soulshale_storage::saved_data::{read_saved_data, saved_data_path};

/// The maps below a world folder.
pub(crate) struct WorldMaps {
    dir: PathBuf,
}

impl WorldMaps {
    pub(crate) fn new(dir: &Path) -> WorldMaps {
        WorldMaps {
            dir: dir.to_owned(),
        }
    }
}

impl MapFiles for WorldMaps {
    fn load(&self, id: &str) -> Option<Compound> {
        read_saved_data(&self.dir, id).unwrap_or_else(|e| {
            log::error!("Cannot read {id}: {e}");
            None
        })
    }

    fn is_stored(&self, id: i32) -> bool {
        saved_data_path(&self.dir, &data_id(id)).exists()
    }

    fn stored_ids(&self) -> Vec<i32> {
        let file = saved_data_path(&self.dir, &data_id(0));
        let Some(Ok(entries)) = file.parent().map(soulshale_platform::fs::read_dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                name.to_str()?.strip_suffix(".dat")?.parse().ok()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use soulshale_game::map::{INDEX_ID, MapData, Maps};
    use soulshale_nbt::Tag;
    use soulshale_storage::write_saved_data;

    use super::*;

    /// Creates a map in a world with the maps 0 and `highest` and `index` as the file of the
    /// map index; the new map's id. The existing maps stay as they are.
    fn new_map(name: &str, highest: i32, index: Option<&[u8]>) -> i32 {
        let dir = std::env::temp_dir().join(format!("vl-maps-{name}-{}", std::process::id()));
        let _ = soulshale_platform::fs::remove_dir_all(&dir);
        let old = MapData::fresh(640.0, 0.0, 2, true, false, "minecraft:overworld".into());
        for id in [0, highest] {
            write_saved_data(&dir, &data_id(id), old.save()).unwrap();
        }
        let index_file = saved_data_path(&dir, INDEX_ID);
        if let Some(bytes) = index {
            soulshale_platform::fs::write(&index_file, bytes).unwrap();
        }
        let read = |id| soulshale_platform::fs::read(saved_data_path(&dir, &data_id(id))).unwrap();
        let before = [read(0), read(highest)];

        let maps = Maps::new(Box::new(WorldMaps::new(&dir)));
        let id = maps.free_id();
        let new = MapData::fresh(0.0, 0.0, 0, true, false, "minecraft:overworld".into());
        maps.set(id, new);
        for (id, data) in maps.take_dirty() {
            write_saved_data(&dir, &id, data).unwrap();
        }
        assert_eq!([read(0), read(highest)], before, "{name}");
        // The next start goes on from the index written now.
        let again = Maps::new(Box::new(WorldMaps::new(&dir)));
        assert_eq!(again.free_id(), id + 1, "{name}");
        soulshale_platform::fs::remove_dir_all(&dir).unwrap();
        id
    }

    fn uncompressed(last: Tag) -> Vec<u8> {
        let mut bytes = Vec::new();
        let index = Compound::new().with("map", last);
        soulshale_nbt::write::write_named("", &index, &mut bytes).unwrap();
        bytes
    }

    /// `idcounts.dat` of 1.12 (a short) and 1.13 (an int) is not compressed.
    #[test]
    fn uncompressed_map_index_is_read() {
        // Vanilla's numbering, also below a map with a higher id.
        assert_eq!(new_map("1.12", 9, Some(&uncompressed(Tag::Short(3)))), 4);
        assert_eq!(new_map("1.13", 0, Some(&uncompressed(Tag::Int(0)))), 1);
    }

    #[test]
    fn new_map_never_replaces_an_existing_one() {
        assert_eq!(new_map("damaged", 5, Some(b"garbage")), 6);
        assert_eq!(new_map("missing", 5, None), 6);
        // An index that started at 0 again.
        assert_eq!(new_map("low", 1, Some(&uncompressed(Tag::Int(0)))), 2);
    }
}
