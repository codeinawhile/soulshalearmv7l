//! Which files a conversion takes, and what an own-format world still holds in Anvil files.

use super::{Job, STREAMS, WorldFormat, journal, region_files};
use crate::service::{Group, groups};

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
};

/// A region that exists in both formats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doubled {
    /// The dimension folder.
    pub dir: PathBuf,
    /// Its files below the folder, the Anvil ones first.
    pub files: Vec<PathBuf>,
}

/// The Anvil files of an own-format world.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remaining {
    /// Region files a conversion to the own format converts.
    pub files: usize,
    /// Regions that stay locked because they exist in both formats.
    pub doubled: Vec<Doubled>,
    /// Why other regions stay locked (a file is missing).
    pub broken: Vec<String>,
    /// A conversion of these files stopped before it was done.
    pub pending: bool,
}

/// What the own-format world `level_dir` still holds in Anvil files.
pub fn remaining(
    server_dir: &Path,
    level_dir: &Path,
    dimension_dirs: &[PathBuf],
) -> io::Result<Remaining> {
    let journal = journal::read_journal(level_dir)?;
    let mut out = Remaining {
        pending: journal.is_some(),
        ..Remaining::default()
    };
    let verified = journal.map(|j| j.verified).unwrap_or_default();
    for dir in dimension_dirs {
        for group in unlisted(server_dir, dir, &verified)?.into_values() {
            if group.doubled() {
                out.doubled.push(Doubled {
                    dir: dir.clone(),
                    files: group.anvil.into_iter().chain(group.own).collect(),
                });
            } else if let Some(reason) = group.locked(dir) {
                out.broken.push(reason);
            } else {
                let files = group
                    .anvil
                    .iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "mca"));
                out.files = out.files.saturating_add(files.count());
            }
        }
    }
    Ok(out)
}

type Verified = HashMap<PathBuf, (String, String)>;

/// The regions of a dimension folder without the targets a stopped conversion verified.
fn unlisted(
    server_dir: &Path,
    dir: &Path,
    verified: &Verified,
) -> io::Result<BTreeMap<(i32, i32), Group>> {
    groups(dir, &|path| {
        path.strip_prefix(server_dir)
            .is_ok_and(|relative| verified.contains_key(relative))
    })
}

/// The files of a conversion.
pub(super) struct Work {
    pub(super) jobs: Vec<Job>,
    /// Targets verified by a stopped run, with the hashes of source and target.
    pub(super) kept: Vec<(PathBuf, String, String)>,
    /// A verified target is gone (an interrupted roll back): the journal is written anew.
    pub(super) dropped: bool,
}

/// The files to convert into `to`; `mixed`: only the regions of an own-format world that are
/// completely in Anvil files.
pub(super) fn work(
    server_dir: &Path,
    dimension_dirs: &[PathBuf],
    to: WorldFormat,
    mixed: bool,
    mut verified: Verified,
) -> io::Result<Work> {
    let mut work = Work {
        jobs: Vec::new(),
        kept: Vec::new(),
        dropped: false,
    };
    for (index, dimension) in dimension_dirs.iter().enumerate() {
        let groups = if mixed {
            unlisted(server_dir, dimension, &verified)?
        } else {
            BTreeMap::new()
        };
        for (stream, folder) in STREAMS {
            for (source, region) in region_files(&dimension.join(folder), to.other())? {
                if groups
                    .get(&region)
                    .is_some_and(|group| group.locked(dimension).is_some())
                {
                    continue;
                }
                let target = source.with_extension(to.extension());
                let relative = target
                    .strip_prefix(server_dir)
                    .map_err(|_| journal::conflict(&target))?;
                if let Some((before, after)) = verified.remove(relative) {
                    // Removed by an interrupted roll back: converted again.
                    if !target.try_exists()? {
                        work.dropped = true;
                    } else if journal::stamp(&source, region)? != before
                        || journal::stamp(&target, region)? != after
                    {
                        return Err(journal::conflict(&target));
                    } else {
                        work.kept.push((relative.to_path_buf(), before, after));
                        continue;
                    }
                }
                if target.try_exists()? {
                    return Err(journal::conflict(&target));
                }
                work.jobs.push(Job {
                    dimension: index,
                    stream,
                    region,
                    source,
                    target,
                });
            }
        }
    }
    if let Some(path) = verified.keys().next() {
        return Err(journal::conflict(&server_dir.join(path)));
    }
    Ok(work)
}
