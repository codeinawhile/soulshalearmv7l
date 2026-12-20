//! The Open Bukkit Layer: which release belongs to a server version (the pin the server's own
//! auto-setup installs, `crates/soulshale-plugin-bridge/openbukkit.txt`), or a branch of the
//! layer built from source; and how it goes into `plugins/openbukkit/`.

use crate::proc::{self, StepResult, Stream};
use crate::progress::{Failure, Reporter};
use crate::repo::LAYER_URL;
use crate::tools::{self, Env};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const PIN_FILE: &str = "crates/soulshale-plugin-bridge/openbukkit.txt";

/// Which layer to build with the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LayerSource {
    /// The release the server version pins (what its auto-setup would install).
    #[default]
    Pinned,
    /// The layer's main branch, built from source.
    Main,
    /// The layer's branch of the same name as the server's, built from source.
    SameBranch,
}

/// The layer pin of a server version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub java: Option<u32>,
    /// (sha256, archive name)
    pub archives: Vec<(String, String)>,
}

pub fn parse_pin(text: &str) -> Option<Pin> {
    let mut pin = Pin::default();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        if let Some(v) = line.strip_prefix("version ") {
            pin.version = v.trim().to_owned();
        } else if let Some(j) = line.strip_prefix("java ") {
            pin.java = j.trim().parse().ok();
        } else if let Some((sha, file)) = line.split_once("  ") {
            pin.archives
                .push((sha.trim().to_owned(), file.trim().to_owned()));
        }
    }
    (!pin.version.is_empty()).then_some(pin)
}

/// The pin's archive for this machine (name, sha256).
pub fn pinned_archive(pin: &Pin) -> Option<(String, String)> {
    let want = format!("openbukkit-{}-{}.tar.gz", pin.version, tools::host_triple());
    pin.archives
        .iter()
        .find(|(_, f)| *f == want)
        .map(|(s, f)| (f.clone(), s.clone()))
}

/// What the run does for the layer.
#[derive(Clone, Debug)]
pub enum Plan {
    /// Download the pinned release archive (checked against the pin).
    Release {
        version: String,
        file: String,
        sha256: String,
    },
    /// Build this branch or tag of the layer.
    Source { git_ref: String },
}

/// `official`: the layer comes from its official repository, whose releases the pin names; a
/// fork's pinned version is built from its tag.
pub fn plan(
    source: LayerSource,
    server_branch: &str,
    pin: Option<&Pin>,
    official: bool,
) -> Result<Plan, Failure> {
    match source {
        LayerSource::Main => Ok(Plan::Source {
            git_ref: "main".to_owned(),
        }),
        LayerSource::SameBranch => Ok(Plan::Source {
            git_ref: server_branch.to_owned(),
        }),
        LayerSource::Pinned => {
            let Some(pin) = pin else {
                return Err(Failure::new(
                    "This version pins no Bukkit layer",
                    format!("{PIN_FILE} is missing or names no version."),
                    &[
                        "Choose the layer's main branch under More options",
                        "Or build without the Bukkit layer",
                    ],
                ));
            };
            Ok(match pinned_archive(pin).filter(|_| official) {
                Some((file, sha256)) => Plan::Release {
                    version: pin.version.clone(),
                    file,
                    sha256,
                },
                // No release archive for this machine (or a fork): the pinned version built from
                // its tag.
                None => Plan::Source {
                    git_ref: format!("v{}", pin.version),
                },
            })
        }
    }
}

/// `java = <release>` of the layer's plugin.toml.
pub fn java_release(layer_src: &Path) -> u32 {
    toml_value(&layer_src.join("package").join("plugin.toml"), "java")
        .and_then(|v| v.parse().ok())
        .unwrap_or(25)
}

/// A `key = value` line of a small TOML file, without quotes.
pub fn toml_value(file: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
    })
}

/// Downloads and unpacks the pinned release; returns its `openbukkit/` folder.
pub fn fetch_release(
    rep: &Reporter,
    base: &Path,
    version: &str,
    file: &str,
    sha256: &str,
    show: impl FnMut(&str),
) -> StepResult<PathBuf> {
    let repo = LAYER_URL.trim_end_matches(".git");
    let url = format!("{repo}/releases/download/v{version}/{file}");
    let archive = base.join("downloads").join(file);
    crate::net::download(rep, &url, &archive, Some(sha256), show)?;
    let stage = base.join("stage").join("layer");
    crate::fsx::unpack(&archive, &stage)?;
    let _ = std::fs::remove_file(&archive);
    Ok(stage.join("openbukkit"))
}

/// Builds the layer from source (its scripts/build.sh); returns its `openbukkit/` folder.
pub fn build_source(
    rep: &Reporter,
    env: &Env,
    src: &Path,
    mut show: impl FnMut(&str),
) -> StepResult<PathBuf> {
    let bash = env.bash.clone().unwrap_or_else(|| PathBuf::from("bash"));
    let mut cmd = env.cmd(bash);
    cmd.arg("scripts/build.sh").current_dir(src);
    proc::run(rep, cmd, "The layer's build", |kind, line| {
        let l = line.trim();
        if l.starts_with("Compiling")
            || l.starts_with("done ")
            || l.starts_with("started ")
            || l.starts_with("built ")
        {
            show(l);
        }
        kind == Stream::Out
    })
    .map_err(|e| {
        proc::tool_failure(
            e,
            "The Bukkit layer does not build",
            &[
                "Details shows the build's messages",
                "Try the pinned layer under More options, or build without it",
            ],
        )
    })?;
    let out = src
        .join("build")
        .join("dist")
        .join("plugins")
        .join("openbukkit");
    if !out.join("plugin.toml").is_file() {
        return Err(Failure::new(
            "The Bukkit layer build made no package",
            format!("{} is missing", out.display()),
            &["Details shows the build's messages"],
        )
        .into());
    }
    Ok(out)
}

/// Puts a layer package into `<server>/plugins/openbukkit/`. Its config.toml, Java runtime,
/// downloaded libraries and plugin data stay; the layer's own files (and its compat folder,
/// whose jars change between versions) are replaced.
pub fn install(package: &Path, server_dir: &Path) -> Result<PathBuf, Failure> {
    let dest = server_dir.join("plugins").join("openbukkit");
    let compat = dest.join("compat");
    if compat.is_dir() {
        std::fs::remove_dir_all(&compat)
            .map_err(|e| crate::fsx::io_failure("remove", &compat, &e))?;
    }
    crate::fsx::copy_tree(package, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_pin() {
        let text = "# comment\nversion 0.1.46\njava 25\n\
            aaaa  openbukkit-0.1.46-x86_64-unknown-linux-gnu.tar.gz\n\
            bbbb  openbukkit-0.1.46-x86_64-pc-windows-msvc.tar.gz\n";
        let pin = parse_pin(text).unwrap_or_default();
        assert_eq!(pin.version, "0.1.46");
        assert_eq!(pin.java, Some(25));
        assert_eq!(pin.archives.len(), 2);
        assert_eq!(parse_pin("# only a comment\n"), None);
    }

    #[test]
    fn pinned_without_archive_builds_the_tag() {
        let pin = Pin {
            version: "0.1.46".into(),
            java: None,
            archives: Vec::new(),
        };
        match plan(LayerSource::Pinned, "dev", Some(&pin), true) {
            Ok(Plan::Source { git_ref }) => assert_eq!(git_ref, "v0.1.46"),
            other => panic!("unexpected plan {other:?}"),
        }
    }

    #[test]
    fn a_fork_builds_the_pinned_tag() {
        let archive = format!("openbukkit-0.1.46-{}.tar.gz", tools::host_triple());
        let pin = Pin {
            version: "0.1.46".into(),
            java: None,
            archives: vec![("aaaa".into(), archive)],
        };
        assert!(matches!(
            plan(LayerSource::Pinned, "dev", Some(&pin), true),
            Ok(Plan::Release { .. })
        ));
        match plan(LayerSource::Pinned, "dev", Some(&pin), false) {
            Ok(Plan::Source { git_ref }) => assert_eq!(git_ref, "v0.1.46"),
            other => panic!("unexpected plan {other:?}"),
        }
    }
}
