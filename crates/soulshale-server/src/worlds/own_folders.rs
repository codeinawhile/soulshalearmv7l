//! The worlds in folders of their own beside the default world, loaded or not, for a backup.

use std::io;
use std::path::{Path, PathBuf};

use soulshale_platform::fs;

/// What a backup takes of the server folder besides the worlds it knows already.
#[derive(Default)]
pub(crate) struct OwnFolders {
    /// The folders of worlds the server can load.
    pub(crate) worlds: Vec<PathBuf>,
    /// The folders with a world that stay out, and why.
    pub(crate) left_out: Vec<(PathBuf, &'static str)>,
}

/// Finds the worlds directly in the server folder `server_dir`, where [`super::world_folder`]
/// loads them from, besides those in the folders `known`. `level_name` is the default world,
/// `backups` the folder of the backups.
pub(crate) fn own_folder_worlds(
    server_dir: &Path,
    level_name: &str,
    known: &[PathBuf],
    backups: &Path,
) -> io::Result<OwnFolders> {
    // Links and names in another case lead to the same folder.
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let known: Vec<PathBuf> = known.iter().map(|k| real(k)).collect();
    let backups = real(backups);
    let mut found = OwnFolders::default();
    for entry in fs::read_dir(server_dir)? {
        let folder = entry?.path();
        if !folder.join("level.dat").is_file() && !super::holds_world_settings(&folder) {
            continue;
        }
        let at = real(&folder);
        if at.starts_with(&backups) || known.iter().any(|k| at.starts_with(k)) {
            continue;
        }
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let why = if soulshale_storage::old_world::is_kept_original(&name, level_name) {
            "it is the world as it was before its upgrade"
        } else if super::dimension_key(&name).is_err() {
            "the server loads no world with such a name"
        } else if known.iter().any(|k| k.starts_with(&at)) {
            "another world of the backup is in it"
        } else {
            found.worlds.push(folder);
            continue;
        };
        found.left_out.push((folder, why));
    }
    found.worlds.sort();
    Ok(found)
}
