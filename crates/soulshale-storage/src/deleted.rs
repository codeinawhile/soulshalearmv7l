//! Deleting a world without ever leaving half of it.
//!
//! Its folder first goes as a whole, with one rename ([`Taken::take`]), into a folder nothing
//! loads worlds from ([`DIR`]); from then on the world is gone. Its files are removed there, once
//! the rename is on the disk ([`Taken::remove`]), and what a stop in between left is removed at
//! the next start ([`clear`]).

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use soulshale_platform::fs;

use crate::files::sync_parent;

/// The folder deleted worlds wait in to be removed, next to them; unfinished copies of worlds are
/// written there too ([`staging`]).
pub const DIR: &str = ".deleted-worlds";

/// A new empty folder in `base`'s [`DIR`] for a world that is still being written: nothing loads it,
/// backups leave it out, and what a stop leaves of it goes at the next start.
pub fn staging(base: &Path) -> io::Result<PathBuf> {
    plain_folder(base, Path::new(DIR))?;
    fs::create_dir_all(base.join(DIR))?;
    loop {
        let folder = next_in(base);
        match fs::create_dir(&folder) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            created => return created.map(|()| folder),
        }
    }
}

fn next_in(base: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    base.join(DIR).join(number.to_string())
}

/// Folders on their way out.
#[derive(Debug, Default)]
#[must_use]
pub struct Taken(Vec<(PathBuf, PathBuf)>);

impl Taken {
    /// Moves the folder `base`/`inner` into `base`'s [`DIR`]; nothing to do when it does not
    /// exist. `base` may be a link, nothing below it.
    pub fn take(&mut self, base: &Path, inner: &Path) -> io::Result<()> {
        if !plain_folder(base, inner)? {
            return Ok(());
        }
        plain_folder(base, Path::new(DIR))?;
        fs::create_dir_all(base.join(DIR))?;
        loop {
            let to = next_in(base);
            if to.try_exists()? {
                continue;
            }
            let from = base.join(inner);
            fs::rename(&from, &to)?;
            self.0.push((from, to));
            return Ok(());
        }
    }

    /// Moves everything back.
    pub fn put_back(self) -> io::Result<()> {
        self.0
            .iter()
            .rev()
            .try_for_each(|(from, to)| fs::rename(to, from))
    }

    /// Removes the files for good. Not before both ends of each rename are on the disk: a power
    /// failure could bring a folder back with some of its files.
    pub fn remove(self) -> io::Result<()> {
        for (from, to) in &self.0 {
            sync_parent(to)?;
            sync_parent(from)?;
        }
        self.0.iter().try_for_each(|(_, to)| fs::remove_dir_all(to))
    }
}

/// Whether `base`/`inner` is a folder; an error when it leads out of `base` or through a link.
pub fn plain_folder(base: &Path, inner: &Path) -> io::Result<bool> {
    let refuse = |path: &Path| {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is no folder of its own", path.display()),
        ))
    };
    let mut path = base.to_path_buf();
    if inner.as_os_str().is_empty() {
        return refuse(&path);
    }
    for part in inner.components() {
        path.push(part);
        if !matches!(part, Component::Normal(_)) {
            return refuse(&path);
        }
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return refuse(&path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Moves the folder `base`/`from` to `base`/`to` with one rename that is on the disk when this
/// returns. Nothing to do when `to` is the only folder of the two: it was moved before. Whether `to`
/// exists now; an error when both do, or when one leads out of `base` or through a link.
pub fn move_folder(base: &Path, from: &Path, to: &Path) -> io::Result<bool> {
    let there = plain_folder(base, to)?;
    match plain_folder(base, from) {
        Ok(true) => {}
        Ok(false) => return Ok(there),
        // Something else is in that place, so the folder never went there.
        Err(_) if there => return Ok(true),
        Err(e) => return Err(e),
    }
    let (from, to) = (base.join(from), base.join(to));
    if there {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("both {} and {} exist", from.display(), to.display()),
        ));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&from, &to)?;
    // The folders above may be new as well.
    for new in to.ancestors().take_while(|path| *path != base) {
        sync_parent(new)?;
    }
    sync_parent(&from)?;
    Ok(true)
}

/// Removes what earlier runs left in the [`DIR`] of `base`.
pub fn clear(base: &Path) -> io::Result<()> {
    if plain_folder(base, Path::new(DIR))? {
        fs::remove_dir_all(base.join(DIR))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("soulshale-deleted-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dimensions/a/region")).unwrap();
        fs::write(dir.join("dimensions/a/region/r.0.0.mca"), "chunks").unwrap();
        dir
    }

    /// A stop at any point leaves the whole world or none, and the next start the empty place.
    #[test]
    fn a_world_goes_whole() {
        let base = temp("whole");
        let world = base.join("dimensions/a");
        let mut taken = Taken::default();
        taken.take(&base, Path::new("dimensions/none")).unwrap();
        taken.take(&base, Path::new("dimensions/a")).unwrap();
        assert!(!world.exists());
        taken.put_back().unwrap();
        assert!(world.join("region/r.0.0.mca").is_file());

        let mut taken = Taken::default();
        taken.take(&base, Path::new("dimensions/a")).unwrap();
        drop(taken); // stopped here
        assert!(!world.exists() && base.join(DIR).exists());
        clear(&base).unwrap();
        assert!(!base.join(DIR).exists());

        fs::create_dir_all(&world).unwrap();
        let mut taken = Taken::default();
        taken.take(&base, Path::new("dimensions/a")).unwrap();
        taken.remove().unwrap();
        assert_eq!(fs::read_dir(base.join(DIR)).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&base);
    }

    /// A folder is under one name, also when the move is done again; nothing is written over.
    #[test]
    fn a_folder_moves_once() {
        let base = temp("move");
        let (a, b) = (Path::new("dimensions/a"), Path::new("dimensions/x/b"));
        for _ in 0..2 {
            assert!(move_folder(&base, a, b).unwrap());
            assert!(!base.join(a).exists() && base.join(b).join("region/r.0.0.mca").is_file());
        }
        fs::create_dir_all(base.join(a)).unwrap();
        assert!(move_folder(&base, a, b).is_err() && base.join(a).is_dir());
        assert!(!move_folder(&base, Path::new("no"), Path::new("none")).unwrap());
        assert!(move_folder(&base, b, Path::new("../outside")).is_err());
        // A move that failed goes back past what was in its way.
        fs::write(base.join("file"), "in the way").unwrap();
        assert!(move_folder(&base, b, Path::new("file/a")).is_err());
        assert!(move_folder(&base, Path::new("file/a"), b).unwrap());
        let _ = fs::remove_dir_all(&base);
    }

    /// Nothing outside is moved: not by the path and not through a link.
    #[cfg(unix)]
    #[test]
    fn nothing_outside_is_taken() {
        let (base, outside) = (temp("inside"), temp("outside"));
        for link in ["dimensions/link", "linked"] {
            std::os::unix::fs::symlink(outside.join("dimensions"), base.join(link)).unwrap();
        }
        for path in ["", "..", "dimensions/../..", "dimensions/link", "linked/a"] {
            let taken = Taken::default().take(&base, Path::new(path));
            assert!(taken.is_err(), "{path:?}");
        }
        assert!(outside.join("dimensions/a/region/r.0.0.mca").is_file());
        std::os::unix::fs::symlink(&outside, base.join(DIR)).unwrap();
        assert!(
            Taken::default()
                .take(&base, Path::new("dimensions/a"))
                .is_err()
        );
        assert!(clear(&base).is_err());
        assert!(base.join("dimensions/a").is_dir() && outside.exists());
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }
}
