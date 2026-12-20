//! Files: unpacking archives, keeping a source folder in step with an archive (only changed
//! files are written, so cargo rebuilds only what changed) and copying.

use crate::proc::{StepError, StepResult};
use crate::progress::{Failure, Reporter};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// An I/O error, explained.
pub fn io_failure(action: &str, path: &Path, err: &std::io::Error) -> Failure {
    let shown = path.display();
    match err.kind() {
        std::io::ErrorKind::StorageFull => Failure::new(
            "The disk is full",
            format!("Could not {action} {shown}: no space left."),
            &[
                "Free some disk space (a build needs about 10 GB)",
                "Then click Build again",
            ],
        ),
        std::io::ErrorKind::PermissionDenied => Failure::new(
            "No permission",
            format!("Could not {action} {shown}: permission denied."),
            &[
                "Pick a folder you can write to",
                "If the server is running, stop it first",
            ],
        ),
        _ => Failure::new(
            format!("Could not {action} a file"),
            format!("{shown}: {err}"),
            &[
                "Check that the folder exists and is not open in another program",
                "Then click Build again",
            ],
        ),
    }
}

/// A path inside an archive, without its first component, only if it stays inside.
fn inner_path(path: &Path, strip_first: bool) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut comps = path.components();
    if strip_first {
        comps.next()?;
    }
    for c in comps {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Brings `dest` to the content of the source archive (`.tar.gz` with one top folder, as
/// GitHub serves them): files that differ are written, files not in the archive are removed
/// (except the top-level names in `keep`, e.g. `target`). Returns the number of files written.
pub fn sync_tar_gz(
    rep: &Reporter,
    archive: &Path,
    dest: &Path,
    keep: &[&str],
) -> StepResult<usize> {
    let file = std::fs::File::open(archive).map_err(|e| io_failure("read", archive, &e))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    std::fs::create_dir_all(dest).map_err(|e| io_failure("create", dest, &e))?;
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut written = 0;
    let entries = tar.entries().map_err(|e| io_failure("read", archive, &e))?;
    for entry in entries {
        if rep.cancelled() {
            return Err(StepError::Cancelled);
        }
        let mut entry = entry.map_err(|e| io_failure("read", archive, &e))?;
        let Some(rel) = entry.path().ok().and_then(|p| inner_path(&p, true)) else {
            continue;
        };
        let target = dest.join(&rel);
        seen.insert(rel);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| io_failure("create", &target, &e))?;
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut data)
            .map_err(|e| io_failure("read", archive, &e))?;
        if std::fs::read(&target).is_ok_and(|old| old == data) {
            continue;
        }
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| io_failure("create", dir, &e))?;
        }
        std::fs::write(&target, &data).map_err(|e| io_failure("write", &target, &e))?;
        #[cfg(unix)]
        if let Ok(mode) = entry.header().mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777));
        }
        written += 1;
    }
    remove_unlisted(dest, dest, &seen, keep)?;
    Ok(written)
}

fn remove_unlisted(
    root: &Path,
    dir: &Path,
    seen: &HashSet<PathBuf>,
    keep: &[&str],
) -> StepResult<()> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        if dir == root && keep.iter().any(|k| rel == Path::new(k)) {
            continue;
        }
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if !seen.contains(rel) {
            let res = if is_dir {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            res.map_err(|e| io_failure("remove", &path, &e))?;
        } else if is_dir {
            remove_unlisted(root, &path, seen, keep)?;
        }
    }
    Ok(())
}

/// Unpacks a `.tar.gz` or `.zip` into `dest` (emptied first).
pub fn unpack(archive: &Path, dest: &Path) -> Result<(), Failure> {
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(|e| io_failure("remove", dest, &e))?;
    }
    std::fs::create_dir_all(dest).map_err(|e| io_failure("create", dest, &e))?;
    let name = archive.to_string_lossy();
    if name.ends_with(".zip") {
        let file = std::fs::File::open(archive).map_err(|e| io_failure("read", archive, &e))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| {
            Failure::new(
                "Damaged archive",
                format!("{name}: {e}"),
                &["Click Build again"],
            )
        })?;
        zip.extract(dest).map_err(|e| {
            Failure::new(
                "Could not unpack",
                format!("{name}: {e}"),
                &["Click Build again"],
            )
        })?;
    } else {
        let file = std::fs::File::open(archive).map_err(|e| io_failure("read", archive, &e))?;
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        tar.set_preserve_permissions(true);
        tar.unpack(dest)
            .map_err(|e| io_failure("unpack", dest, &e))?;
    }
    Ok(())
}

/// The only folder in `dir` (archives with one top folder), else `dir` itself.
pub fn single_child(dir: &Path) -> PathBuf {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .map(|r| r.flatten().collect())
        .unwrap_or_default();
    match entries.as_slice() {
        [one] if one.file_type().is_ok_and(|t| t.is_dir()) => one.path(),
        _ => dir.to_path_buf(),
    }
}

/// Copies a folder tree into `dest` (merging, files overwritten).
pub fn copy_tree(src: &Path, dest: &Path) -> Result<(), Failure> {
    std::fs::create_dir_all(dest).map_err(|e| io_failure("create", dest, &e))?;
    let read = std::fs::read_dir(src).map_err(|e| io_failure("read", src, &e))?;
    for entry in read.flatten() {
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            copy_tree(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| io_failure("write", &to, &e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_stay_inside() {
        assert_eq!(
            inner_path(Path::new("top/a/b.rs"), true),
            Some(PathBuf::from("a/b.rs"))
        );
        assert_eq!(inner_path(Path::new("top/../x"), true), None);
        assert_eq!(inner_path(Path::new("top/"), true), None);
    }
}
