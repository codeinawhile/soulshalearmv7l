//! A backup that waits for its start: until the worlds that are being unloaded have written their
//! last records, and those that are being opened or created are open. A world that takes longer
//! than [`OPEN_WAIT`] does not hold it up any more: a new one stays out of the backup
//! ([`half_created`]), the files of another one are copied as they are, and only while they are
//! being converted the backup waits on.

use std::path::{Path, PathBuf};

use soulshale_platform::time::{Duration, Instant};

use super::Server;
use super::backup::{BackupDone, NotStarted};
use super::world_convert::Converting;
use crate::dimensions::Dimensions;

/// How long a backup waits for worlds that are being opened.
const OPEN_WAIT: Duration = Duration::from_secs(60);

pub(super) struct WaitingBackup {
    label: Option<String>,
    then: Option<BackupDone>,
    /// Until when it waits for worlds that are being opened.
    pub(super) until: Instant,
}

impl std::fmt::Debug for WaitingBackup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaitingBackup")
            .field("label", &self.label)
            .field("until", &self.until)
            .finish_non_exhaustive()
    }
}

/// Tells which folders of the default world `level_dir` hold a world that is still being created.
pub(super) fn half_created(dims: Dimensions, level_dir: PathBuf) -> impl Fn(&Path) -> bool {
    move |folder| {
        let half = soulshale_storage::new_world::unfinished(folder)
            && (dims.opening().iter())
                .any(|key| soulshale_storage::dimension_dir(&level_dir, key) == folder);
        if half {
            log::warn!(
                "The backup leaves out {}: the world is still being created",
                folder.display()
            );
        }
        half
    }
}

impl Server {
    /// Whether a backup cannot start now; `late` once it waited for [`OPEN_WAIT`].
    pub(super) fn backup_must_wait(&self, late: bool) -> bool {
        if self.unloads.holds_backup() {
            return true;
        }
        if !late {
            return !self.preparing.is_empty();
        }
        self.files_move() || !self.converting.values().all(Converting::keep_files)
    }

    /// Whether the files of a world are being converted.
    fn files_move(&self) -> bool {
        self.converting.values().any(Converting::moving)
    }

    /// Whether a backup keeps the worlds from being unloaded or copied. One that waits does so too,
    /// so that its turn comes, but not while a conversion, which may take long, holds it up.
    pub(super) fn backup_holds_worlds(&self) -> bool {
        self.backup_copies() || (self.waiting_backup.is_some() && !self.files_move())
    }

    pub(super) fn wait_with_backup(&mut self, label: Option<String>, then: Option<BackupDone>) {
        log::info!("The backup starts when the worlds being opened or unloaded are done");
        self.waiting_backup = Some(WaitingBackup {
            label,
            then,
            until: soulshale_platform::time::now() + OPEN_WAIT,
        });
    }

    /// Starts the backup that waits once it can.
    pub(super) fn start_waiting_backup(&mut self) {
        let now = soulshale_platform::time::now();
        let Some(late) = self.waiting_backup.as_ref().map(|w| w.until <= now) else {
            return;
        };
        if self.backup_must_wait(late) {
            return;
        }
        let Some(WaitingBackup { label, then, .. }) = self.waiting_backup.take() else {
            return;
        };
        let automatic = label.is_none();
        match self.begin_backup(label, then) {
            // Its end was told already.
            Err(NotStarted::Thread(_)) if automatic => self.backup_due.soon(),
            Err(why @ NotStarted::Cancelled) => {
                self.frame.operator.backups.not_started(&why.to_string());
            }
            _ => {}
        }
    }

    /// The server stops: plugins hear of the backup that still waits while they can cancel it.
    pub(super) fn announce_waiting_backup(&mut self) {
        if self.waiting_backup.is_some() && !crate::operator::events::backup_start(self) {
            log::info!("A plugin cancelled the backup");
            self.refuse_waiting_backup(&NotStarted::Cancelled);
        }
    }

    /// Makes the backup that still waits from the worlds the stop has `saved`.
    pub(super) fn finish_waiting_backup(&mut self, saved: bool) {
        if self.waiting_backup.is_none() {
            return;
        }
        if !saved || self.backup_must_wait(true) {
            log::warn!("No backup: {}", NotStarted::Stopped);
            self.refuse_waiting_backup(&NotStarted::Stopped);
        } else if let Some(waiting) = self.waiting_backup.take() {
            log::info!("Making the backup that waited before the server ends");
            // An error is told already.
            let _ = self.copy_worlds(waiting.label, waiting.then, true);
        }
    }

    fn refuse_waiting_backup(&mut self, why: &NotStarted) {
        let then = self.waiting_backup.take().and_then(|w| w.then);
        let why = why.to_string();
        if let Some(then) = then {
            then(Err(why.clone()));
        }
        self.frame.operator.backups.not_started(&why);
    }
}
