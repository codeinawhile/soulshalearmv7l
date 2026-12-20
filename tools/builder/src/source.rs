//! The sources: a branch, tag or commit of a repository, fetched as GitHub's source archive and
//! kept in one folder per repository, so a rebuild only compiles what changed.

use crate::net;
use crate::proc::StepResult;
use crate::progress::{Failure, Reporter};
use std::path::{Path, PathBuf};

pub const SERVER_REPO: &str = "hthoene/soulshale";
pub const LAYER_REPO: &str = "hthoene/open-bukkit-layer";

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The commit of a branch or tag; a commit hash (also an abbreviated one) is taken as it is.
pub fn resolve(repo: &str, git_ref: &str) -> Result<String, Failure> {
    let r = git_ref.trim();
    if is_sha(r) || (r.len() >= 7 && r.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Ok(r.to_lowercase());
    }
    let refs = net::list_refs(repo)?;
    let find = |name: String| {
        refs.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| s.clone())
    };
    find(format!("refs/tags/{r}^{{}}"))
        .or_else(|| find(format!("refs/heads/{r}")))
        .or_else(|| find(format!("refs/tags/{r}")))
        .ok_or_else(|| {
            Failure::new(
                format!("\"{r}\" not found"),
                format!("{repo} has no branch or tag \"{r}\"."),
                &[
                    "Pick another branch",
                    "For a commit, enter its hash under More options",
                ],
            )
        })
}

/// Fetches `rev` of `repo` into `<base>/src/<name>` (only changed files are written; `keep`
/// lists top-level folders that stay, such as build output). Returns the folder.
pub fn fetch(
    rep: &Reporter,
    base: &Path,
    repo: &str,
    rev: &str,
    keep: &[&str],
    show: impl FnMut(&str),
) -> StepResult<PathBuf> {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let url = format!("https://codeload.github.com/{repo}/tar.gz/{rev}");
    let archive = base.join("downloads").join(format!("{name}.tar.gz"));
    net::download(rep, &url, &archive, None, show)?;
    let dir = base.join("src").join(name);
    rep.status(&format!("Unpacking {name} ({})", &rev[..rev.len().min(7)]));
    let written = crate::fsx::sync_tar_gz(rep, &archive, &dir, keep)?;
    rep.log(&format!("{name}: {written} files changed"));
    let _ = std::fs::remove_file(&archive);
    Ok(dir)
}
