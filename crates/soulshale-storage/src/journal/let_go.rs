//! Worlds that go before the published log does. The files of such a world are written first, and
//! its owner may delete or replace them while the log still brings those of the others up to date.
//! A file next to the log names the folders the log says nothing about any more: a start after a
//! kill leaves them alone.
use super::{Arc, Group, Key, Log, Path, PathBuf, files, fs, invalid, io};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The dimension folders a log no longer counts for, relative to the server folder.
pub(super) type Folders = BTreeSet<Arc<Path>>;

fn path(log: &Path) -> PathBuf {
    log.with_extension("done")
}

/// The first line: the log this is about. A file of an earlier log means nothing.
fn head(log: &Log) -> io::Result<String> {
    let mut head = String::new();
    for byte in log.digest.ok_or_else(invalid)? {
        let _ = write!(head, "{byte:02x}");
    }
    Ok(head)
}

/// Notes on the disk that the records in `folders` are taken out of the published `log` at `at`.
fn note(at: &Path, log: &Log, folders: &Folders) -> io::Result<()> {
    let mut text = head(log)?;
    for folder in folders {
        let name = folder.to_str().filter(|name| !name.contains('\n'));
        text.push('\n');
        text.push_str(name.ok_or_else(invalid)?);
    }
    let path = path(at);
    files::write_atomic(&path, text.as_bytes(), false)?;
    files::sync_parent(&path)
}

/// Takes the records out of the `log` at `at` that a server let go before it was killed.
pub(super) fn forget_gone(at: &Path, log: &mut Log) -> io::Result<()> {
    let text = match files::read_limited(&path(at), files::MAX_FILE) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| invalid())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut lines = text.split('\n');
    if lines.next() != Some(&*head(log)?) {
        return Ok(());
    }
    let gone: BTreeSet<&Path> = lines.map(Path::new).collect();
    (log.entries).retain(|key, _| !matches!(key, Key::Region(dir, ..) if gone.contains(&**dir)));
    Ok(())
}

/// Removes the note of a log that is gone or replaced; one that stays means nothing.
pub(super) fn clear(at: &Path) {
    let _ = fs::remove_file(path(at));
}

impl Group {
    /// Takes the region records of `dimension`, which are in their files, out of this published
    /// group, whose log is at `at`: from now on neither this server nor a later start writes them
    /// again. `false`: the note of it failed, and the group stays as it is.
    pub(super) fn let_go(&mut self, at: &Path, dimension: &str) -> bool {
        let Some(log) = &self.log else {
            return true;
        };
        let own: Vec<Key> = (log.entries.keys())
            .filter(|key| matches!(key, Key::Region(..)) && self.of_dimension(key, dimension))
            .cloned()
            .collect();
        if own.is_empty() {
            return true;
        }
        let mut gone = self.gone.clone();
        gone.extend(own.iter().filter_map(|key| match key {
            Key::Region(dir, ..) => Some(dir.clone()),
            Key::Player(_) | Key::Waiting(_) => None,
        }));
        if let Err(e) = note(at, log, &gone) {
            log::debug!("Cannot let go of {dimension}: {e}");
            return false;
        }
        for key in &own {
            if let (Key::Region(dir, _, stream, pos), Some(b)) = (key, log.entries.get(key))
                && let Some(stage) = self.stores.get(dir)
            {
                stage.forget((*stream, *pos), b);
            }
        }
        self.gone = gone;
        self.forget(&own);
        true
    }
}
