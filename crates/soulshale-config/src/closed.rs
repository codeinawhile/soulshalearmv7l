//! The dimensions a server owner switched off where Paper reads it: a closed dimension is not
//! loaded, and its saved files stay as they are.

use std::path::Path;

use soulshale_data::names::dimension::{THE_END, THE_NETHER};
use soulshale_platform::fs;

use crate::migrate::{BUKKIT_YML, PAPER_GLOBAL, Yaml, yaml_error};

/// The key of `server.properties` that closes the Nether (an older Vanilla setting; Paper moves it
/// to `misc.enable-nether`).
const ALLOW_NETHER: &str = "allow-nether";

/// The closed dimensions of the server in `dir`, each with the setting that closes it.
///
/// Paper 26.4 has `misc.enable-nether` and `misc.enable-end` in `config/paper-global.yml` and
/// moves `allow-nether` of `server.properties` and `settings.allow-end` of `bukkit.yml` there.
/// Here nothing is moved, so either file closes the dimension.
pub fn closed_dimensions(dir: &Path) -> Vec<(&'static str, String)> {
    let yaml = |file: &str| {
        let text = fs::read_to_string(dir.join(file)).ok()?;
        if let Some(error) = yaml_error(&text) {
            log::error!(
                "{file} is no valid YAML ({error}): it closes neither the Nether nor the End"
            );
            return None;
        }
        Some(Yaml::parse(&text))
    };
    let (bukkit, paper) = (yaml(BUKKIT_YML), yaml(PAPER_GLOBAL));
    let off = |yml: &Option<Yaml>, file: &str, path: [&str; 2]| {
        let value = yml.as_ref()?.at(&path)?.text()?;
        ["false", "no", "off"]
            .iter()
            .any(|no| value.eq_ignore_ascii_case(no))
            .then(|| format!("{}: {value} in {file}", path.join(".")))
    };
    let nether = off(&paper, PAPER_GLOBAL, ["misc", "enable-nether"]).or_else(|| {
        let (_, text) = crate::read_properties(&dir.join(crate::PROPERTIES_FILE)).ok()?;
        let value = crate::properties::parse(&text?).remove(ALLOW_NETHER)?;
        // As Paper, which takes everything but `true` as no.
        (value != "true").then(|| format!("{ALLOW_NETHER}={value} in {}", crate::PROPERTIES_FILE))
    });
    let end = off(&paper, PAPER_GLOBAL, ["misc", "enable-end"])
        .or_else(|| off(&bukkit, BUKKIT_YML, ["settings", "allow-end"]));
    [(THE_NETHER, nether), (THE_END, end)]
        .into_iter()
        .filter_map(|(dimension, by)| Some((dimension, by?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_of_paper_closes_its_dimension() {
        let dir = std::env::temp_dir().join(format!("soulshale-closed-{}", std::process::id()));
        let closed = |files: &[(&str, &str)]| {
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("config")).unwrap();
            for (file, text) in files {
                fs::write(dir.join(file), text).unwrap();
            }
            let closed = closed_dimensions(&dir);
            closed.into_iter().map(|(d, _)| d).collect::<Vec<_>>()
        };
        assert_eq!(closed(&[]), [] as [&str; 0]);
        assert_eq!(
            closed(&[
                (BUKKIT_YML, "settings:\n  allow-end: true\n"),
                (
                    PAPER_GLOBAL,
                    "misc:\n  enable-end: true\n  enable-nether: true\n"
                ),
                ("server.properties", "allow-nether=true\n"),
            ]),
            [] as [&str; 0]
        );
        assert_eq!(
            closed(&[(BUKKIT_YML, "settings:\n  allow-end: false # closed\n")]),
            [THE_END]
        );
        assert_eq!(
            closed(&[("server.properties", "allow-nether=false\n")]),
            [THE_NETHER]
        );
        assert_eq!(
            closed(&[(
                PAPER_GLOBAL,
                "misc:\n  enable-end: false\n  enable-nether: false\n"
            )]),
            [THE_NETHER, THE_END]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
