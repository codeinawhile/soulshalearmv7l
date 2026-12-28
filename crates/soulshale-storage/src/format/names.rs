//! The own format's region files ended in `.vwr` once, a leftover of the project's first name.
//! A world with such files gets today's names (`.swr`) before it opens.
//!
//! Servers that only know the old names must never open a renamed world: they would find no
//! chunks and generate it anew. So everything they decide by changes first, each step on the disk
//! before the next one: the guard ([`write_guard`]), the journal of an unfinished conversion, the
//! marker, and only then the files. A start that was interrupted leaves files with either name,
//! and the next one goes on. The files keep their contents, so nothing is read or rewritten.
//!
//! Old files that come later, out of a backup, are renamed at the next start. One whose region
//! has a new file too is left alone, and the region stays locked ([`crate::service`]).

use super::{WorldFormat, journal, marker_path, read_marker, region_files, write_marker_of};
use crate::files;
use crate::swr::{OLD_EXTENSION, current_name};

use soulshale_platform::fs;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

/// The folder in which versions before 0.1.0-beta.6 look for the marker.
const FIRST_DIR: &str = "vanillite";

const GUARD: &str = "\
format = \"swr\"
# Soulshale versions before 0.1.0-beta.6 look for this file. It makes them refuse this world,
# which they cannot read, instead of generating it anew. Later versions do not need it.
";

/// Whether `dir`, a world's `vanillite/` folder, holds only the guard and no data of that time.
pub(super) fn is_guard(dir: &Path) -> bool {
    dir.ends_with(FIRST_DIR) && fs::read(dir.join("format")).is_ok_and(|b| b == GUARD.as_bytes())
}

/// Makes the first versions, which do not know `soulshale/format`, refuse the world.
pub(super) fn write_guard(level_dir: &Path) -> io::Result<()> {
    let dir = level_dir.join(FIRST_DIR);
    if is_guard(&dir) {
        return Ok(());
    }
    let path = dir.join("format");
    files::write_atomic(&path, GUARD.as_bytes(), false)?;
    files::sync_parent(&path)?;
    files::sync_parent(&dir)
}

/// Takes the guard out of a world that is in the Anvil format now, which every version reads.
pub(super) fn remove_guard(level_dir: &Path) -> io::Result<()> {
    let dir = level_dir.join(FIRST_DIR);
    if is_guard(&dir) {
        fs::remove_file(dir.join("format"))?;
        // Stays if it holds anything else.
        let _ = fs::remove_dir(&dir);
    }
    Ok(())
}

/// The files below `dimension_dirs` to rename, by folder.
fn old_files(dimension_dirs: &[PathBuf]) -> io::Result<Vec<(PathBuf, Vec<PathBuf>)>> {
    let mut found = Vec::new();
    for dir in dimension_dirs {
        for (_, folder) in super::STREAMS {
            let folder = dir.join(folder);
            let (old, new): (Vec<PathBuf>, Vec<PathBuf>) =
                region_files(&folder, WorldFormat::Soulshale)?
                    .into_iter()
                    .map(|(path, _)| path)
                    .partition(|p| p.extension().is_some_and(|e| e == OLD_EXTENSION));
            let new: HashSet<PathBuf> = new.into_iter().collect();
            let old: Vec<PathBuf> = old
                .into_iter()
                .filter(|p| !new.contains(&current_name(p)))
                .collect();
            if !old.is_empty() {
                found.push((folder, old));
            }
        }
    }
    Ok(found)
}

/// Whether [`adopt_names`] has something to do in the world `level_dir`.
pub fn has_old_names(level_dir: &Path, dimension_dirs: &[PathBuf]) -> io::Result<bool> {
    Ok(match read_marker(level_dir)? {
        Some(marker) => marker.old_names || !old_files(dimension_dirs)?.is_empty(),
        None => false,
    } || journal::has_old_names(level_dir)?)
}

/// Gives the own-format files of the locked world `level_dir` their new names. Does nothing in an
/// Anvil world without an unfinished conversion.
pub fn adopt_names(level_dir: &Path, dimension_dirs: &[PathBuf]) -> io::Result<()> {
    let marker = read_marker(level_dir)?;
    let old_journal = journal::has_old_names(level_dir)?;
    if marker.is_none() && journal::read_journal(level_dir)?.is_none() {
        return Ok(());
    }
    let found = old_files(dimension_dirs)?;
    let old_marker = marker.as_ref().is_some_and(|m| m.old_names);
    if found.is_empty() && !old_marker && !old_journal {
        return Ok(());
    }
    if marker.is_some() {
        write_guard(level_dir)?;
    }
    if old_journal {
        journal::renew_header(level_dir)?;
    }
    if let Some(marker) = marker.filter(|m| m.old_names) {
        write_marker_of(level_dir, marker.data_version, &marker.older)?;
        files::sync_parent(&marker_path(level_dir))?;
    }
    let mut renamed = 0_usize;
    for (folder, paths) in found {
        for path in paths {
            fs::rename(&path, current_name(&path))
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
            renamed = renamed.saturating_add(1);
        }
        files::sync_directory(&folder)?;
    }
    log::info!(
        "The region files of {} end in .swr now instead of .vwr ({renamed} renamed, contents \
         unchanged). Older versions of Soulshale refuse this world from now on",
        level_dir.display()
    );
    Ok(())
}
