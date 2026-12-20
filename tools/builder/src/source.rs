//! The sources: a branch, tag or commit of a repository, kept in one folder per repository, so a
//! rebuild only compiles what changed. The official repositories come as GitHub's source archive;
//! a fork comes through Git (repo.rs).

use crate::net;
use crate::proc::StepResult;
use crate::progress::{Failure, Reporter};
use crate::repo::{self, Repo};
use std::path::{Path, PathBuf};

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The commit of a branch or tag of an official repository; a commit hash (also an abbreviated
/// one) is taken as it is.
fn resolve(repo: &Repo, git_ref: &str) -> Result<String, Failure> {
    let r = git_ref.trim();
    if is_sha(r) || (r.len() >= 7 && r.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Ok(r.to_lowercase());
    }
    let refs = net::list_refs(&repo.url)?;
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
                format!("{} has no branch or tag \"{r}\".", repo.label()),
                &[
                    "Pick another branch",
                    "For a commit, enter its hash under More options",
                ],
            )
        })
}

/// Fetches `rev` of `repo` into its folder under `<base>/src` (only changed files are written;
/// `keep` lists top-level folders that stay, such as build output) and returns the folder and
/// the commit. `what` names it in the status line ("the source").
pub fn fetch(
    rep: &Reporter,
    base: &Path,
    repo: &Repo,
    rev: &str,
    keep: &[&str],
    what: &str,
) -> StepResult<(PathBuf, String)> {
    if rev.trim().is_empty() || rev.starts_with('-') {
        return Err(Failure::new(
            format!("\"{rev}\" is no version"),
            "Enter a branch, tag or commit hash.",
            &["Pick a branch from the list"],
        )
        .into());
    }
    let Some(slug) = repo.slug.as_deref().filter(|_| repo.official) else {
        let git = crate::tools::git(rep, base)?;
        return repo::fetch_git(rep, &git, base, repo, rev, keep);
    };
    rep.status(&format!("Looking up {rev}"));
    let sha = resolve(repo, rev)?;
    let short = &sha[..sha.len().min(7)];
    let url = format!("https://codeload.github.com/{slug}/tar.gz/{sha}");
    let archive = base
        .join("downloads")
        .join(format!("{}.tar.gz", repo.name()));
    net::download(rep, &url, &archive, None, |p| {
        rep.status(&format!("Downloading {what} of {rev} ({short}) · {p}"));
    })?;
    let dir = repo.dir(base);
    rep.status(&format!("Unpacking {} ({short})", repo.name()));
    let written = crate::fsx::sync_tar_gz(rep, &archive, &dir, keep)?;
    rep.log(&format!("{}: {written} files changed", repo.name()));
    let _ = std::fs::remove_file(&archive);
    Ok((dir, sha))
}
