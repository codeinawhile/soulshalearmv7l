//! What the log says about an own-format world into which someone copied a Vanilla, Paper or
//! Spigot world (#2493): which files are converted, which exist twice, and which are not used.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use soulshale_nbt::Tag;
use soulshale_platform::fs;
use soulshale_storage::format::{Doubled, Remaining};
use soulshale_storage::level_dat::LevelData;

/// Doubled regions named in the message; the rest are counted.
const MAX_LISTED: usize = 20;

/// Logs what [`lines`] finds.
pub(super) fn report(
    dir: &Path,
    level_name: &str,
    dimension_dirs: &[PathBuf],
    remaining: &Remaining,
    converting: bool,
) {
    for line in lines(dir, level_name, dimension_dirs, remaining, converting) {
        log::warn!("World \"{level_name}\": {line}");
    }
}

/// One message per finding, for the operator.
fn lines(
    dir: &Path,
    level_name: &str,
    dimension_dirs: &[PathBuf],
    remaining: &Remaining,
    converting: bool,
) -> Vec<String> {
    let level_dir = dir.join(level_name);
    let mut out = Vec::new();
    let files = remaining.files;
    if files > 0 {
        let mut text = format!(
            "{files} world files of another server (.mca) lie in a world that Soulshale has \
             already created. This happens when a world is copied into a folder that Soulshale \
             has used before. "
        );
        text.push_str(if converting {
            "They are converted now."
        } else {
            "The server uses them as they are. To convert them, set storage.convert-world = true \
             in soulshale.toml and restart the server. For the main world you can also stop the \
             server and run `soulshale convert --to soulshale`. If the copied world should replace the old one completely, stop the server, move the \
             world folder away and copy your world again."
        });
        out.push(text);
    }
    if !remaining.doubled.is_empty() {
        out.push(doubled(dir, &remaining.doubled));
    }
    if (files > 0 || !remaining.doubled.is_empty()) && only_ours(&level_dir) {
        out.push(format!(
            "{} was only ever saved by Soulshale. If the .mca files come from another server, \
             its spawn point, time and other world settings are not used. To use them, stop the \
             server and replace this file with the level.dat of the copied world.",
            level_dir.join("level.dat").display()
        ));
    }
    out.extend(seeds(&level_dir));
    let unread = old_folders(dir, level_name, dimension_dirs);
    if !unread.is_empty() {
        out.push(format!(
            "the server does not read these folders: {}. They are from a world saved before \
             Minecraft 26.1, but level.dat is from a newer one, so they were not taken over. To \
             use that world, stop the server, move the world folder away and copy your old world \
             again, with its level.dat.",
            unread.join(", ")
        ));
    }
    out
}

/// Which regions exist twice and what the operator can do.
pub(super) fn doubled(dir: &Path, doubled: &[Doubled]) -> String {
    let mut text = format!(
        "parts of the world exist twice ({} regions), once as .mca files (Vanilla, Paper or Spigot) and \
         once as .swr files (Soulshale). The server cannot know which one you want, so it uses \
         neither, changes neither, and these parts stay empty and locked. Stop the server, move \
         the files you do not want out of the world folder (keep them as a backup), and start \
         it again:",
        doubled.len()
    );
    for region in doubled.iter().take(MAX_LISTED) {
        let files: Vec<String> = region
            .files
            .iter()
            .map(|f| f.display().to_string())
            .collect();
        let folder = region.dir.strip_prefix(dir).unwrap_or(&region.dir);
        let _ = write!(text, "\n  - {}: {}", folder.display(), files.join(", "));
    }
    let more = doubled.len().saturating_sub(MAX_LISTED);
    if more > 0 {
        let _ = write!(
            text,
            "\n  - and {more} more: every .mca file with a .swr file of the same name"
        );
    }
    text
}

/// Whether no other server ever saved this `level.dat`.
fn only_ours(level_dir: &Path) -> bool {
    LevelData::read(level_dir).is_ok_and(|level| {
        level.is_some_and(|level| {
            !level.server_brands.is_empty() && level.server_brands.iter().all(|b| b == "soulshale")
        })
    })
}

/// The world's own generation settings win over the ones Paper keeps with the overworld: says
/// so when their seeds differ.
fn seeds(level_dir: &Path) -> Option<String> {
    use soulshale_data::names::dimension::OVERWORLD;
    let read = |dir: &Path| {
        let id = crate::world_setup::WORLD_GEN_SETTINGS;
        let seed = soulshale_storage::read_saved_data(dir, id)
            .ok()??
            .get("seed")
            .and_then(Tag::as_i64)?;
        Some((soulshale_storage::saved_data_path(dir, id), seed))
    };
    let (used, seed) = read(level_dir)?;
    let (ignored, other) = read(&soulshale_storage::dimension_dir(level_dir, OVERWORLD))?;
    (seed != other).then(|| {
        format!(
            "there are two seeds. The server uses {seed} from {} and ignores {other} from {}, \
             where Paper keeps it. New chunks do not fit to chunks made with the other seed. \
             Stop the server and delete the file with the seed you do not want.",
            used.display(),
            ignored.display()
        )
    })
}

/// Folders of the layout before 26.1 that still hold chunks or players. The upgrade moves them
/// ([`soulshale_storage::world_fix`]) unless `level.dat` is of a newer version.
fn old_folders(dir: &Path, level_name: &str, dimension_dirs: &[PathBuf]) -> Vec<String> {
    let level_dir = dir.join(level_name);
    let beside = |suffix: &str| dir.join(format!("{level_name}{suffix}"));
    [
        (level_dir.join("region"), "mca"),
        (level_dir.join("DIM-1/region"), "mca"),
        (level_dir.join("DIM1/region"), "mca"),
        (beside("_nether").join("DIM-1/region"), "mca"),
        (beside("_the_end").join("DIM1/region"), "mca"),
        (level_dir.join("playerdata"), "dat"),
    ]
    .into_iter()
    .filter(|(folder, _)| {
        folder
            .parent()
            .is_none_or(|d| !dimension_dirs.iter().any(|w| w == d))
    })
    .filter(|(folder, ext)| {
        fs::read_dir(folder).is_ok_and(|mut entries| {
            entries.any(|e| e.is_ok_and(|e| e.path().extension().is_some_and(|x| x == *ext)))
        })
    })
    .map(|(folder, _)| {
        folder
            .strip_prefix(dir)
            .unwrap_or(&folder)
            .display()
            .to_string()
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soulshale_nbt::Compound;

    /// The messages name the doubled files, the ignored seed, a level.dat of this server and
    /// folders of the old layout.
    #[test]
    fn a_copied_world_is_explained() {
        let dir = std::env::temp_dir().join(format!("soulshale-copied-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let level = dir.join("world");
        let overworld = level.join("dimensions/minecraft/overworld");
        fs::create_dir_all(level.join("playerdata")).unwrap();
        fs::create_dir_all(&overworld).unwrap();
        let found = |remaining: &Remaining| {
            lines(
                &dir,
                "world",
                std::slice::from_ref(&overworld),
                remaining,
                false,
            )
        };
        assert_eq!(found(&Remaining::default()), Vec::<String>::new());
        for (folder, seed) in [(&level, 1_i64), (&overworld, 2)] {
            let id = crate::world_setup::WORLD_GEN_SETTINGS;
            soulshale_storage::write_saved_data(folder, id, Compound::new().with("seed", seed))
                .unwrap();
        }
        fs::write(level.join("playerdata/a.dat"), b"").unwrap();
        let mut data = LevelData::new("world");
        data.add_brand("soulshale", true);
        data.write(&level).unwrap();
        let remaining = Remaining {
            files: 3,
            doubled: vec![Doubled {
                dir: overworld.clone(),
                files: vec!["region/r.0.0.mca".into(), "region/r.0.0.swr".into()],
            }],
            ..Remaining::default()
        };
        let text = found(&remaining).join("\n");
        for part in [
            "3 world files",
            "soulshale convert --to soulshale",
            "overworld: region/r.0.0.mca, region/r.0.0.swr",
            "only ever saved by Soulshale",
            "uses 1 from",
            "ignores 2 from",
            "world/playerdata",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        data.add_brand("Paper", true);
        data.write(&level).unwrap();
        assert!(!found(&remaining).join("\n").contains("only ever saved"));
        fs::remove_dir_all(dir).unwrap();
    }
}
