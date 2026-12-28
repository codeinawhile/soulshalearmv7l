//! Directories and locks that keep commands running at the same time in one checkout apart:
//! every run has a result directory of its own, and a shared build worktree one user at a time.

use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::Result;

/// Names the directory a started `loadtest` or `bench` writes its results to, instead of a new
/// one of its own: `ab` reads the result of exactly the run it started.
pub(crate) const RESULT_DIR: &str = "SOULSHALE_RESULT_DIR";

/// The result directory of this run: the one its caller named with [`RESULT_DIR`], else a new
/// one below `base` named `stamp`.
pub(crate) fn result_dir(base: &Path, stamp: &str) -> Result<PathBuf> {
    std::env::var_os(RESULT_DIR).map_or_else(|| fresh(base, stamp), |dir| Ok(PathBuf::from(dir)))
}

/// Creates a new directory `name` below `base`, or `name-2`, `name-3`, ... when another run
/// (e.g. one started in the same second) has it already.
pub(crate) fn fresh(base: &Path, name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(base).map_err(|e| format!("{}: {e}", base.display()))?;
    let mut dir = base.join(name);
    let mut next = 2;
    loop {
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                dir = base.join(format!("{name}-{next}"));
                next += 1;
            }
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
}

/// Waits until no other process uses the build worktrees below `dir`; they are this process's
/// until the returned file is dropped (or the process ends).
pub(crate) fn lock_worktrees(dir: &Path) -> Result<File> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("lock");
    let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => return Ok(file),
        Err(TryLockError::WouldBlock) => {
            println!("== waiting for another run that uses {}", dir.display());
        }
        Err(TryLockError::Error(e)) => return Err(format!("{}: {e}", path.display())),
    }
    file.lock()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::fresh;

    #[test]
    fn runs_with_the_same_name_get_directories_of_their_own() {
        let base = std::env::temp_dir().join(format!("xtask-run-dirs-{}", std::process::id()));
        let dirs = std::thread::scope(|s| {
            let runs: Vec<_> = (0..4).map(|_| s.spawn(|| fresh(&base, "A"))).collect();
            let mut dirs: Vec<_> = runs
                .into_iter()
                .filter_map(|r| r.join().ok()?.ok())
                .collect();
            dirs.sort();
            dirs
        });
        let _ = std::fs::remove_dir_all(&base);
        let expected = ["A", "A-2", "A-3", "A-4"].map(|n| base.join(n));
        assert_eq!(dirs, expected);
    }
}
