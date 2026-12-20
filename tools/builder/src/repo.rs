//! The repositories the builder fetches from: the official ones, or a fork given by its Git URL
//! in Settings. Official ones come as GitHub's source archives and need no Git; a fork is fetched
//! with Git, so the machine's own Git login (credential manager, SSH key) reaches a private one.
//! The builder never stores a login.

use crate::net;
use crate::proc::{self, StepResult, Stream};
use crate::progress::{Failure, Reporter};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SERVER_URL: &str = "https://github.com/hthoene/soulshale.git";
pub const LAYER_URL: &str = "https://github.com/hthoene/open-bukkit-layer.git";

/// A repository to fetch from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub url: String,
    /// `owner/name` on github.com (source archives, commit titles, raw files).
    pub slug: Option<String>,
    pub official: bool,
}

impl Repo {
    /// The repository `url` names; empty means the official one (`official_url`).
    pub fn new(url: &str, official_url: &str) -> Self {
        let url = url.trim();
        let official_slug = github_slug(official_url);
        let slug = github_slug(if url.is_empty() { official_url } else { url });
        let lower = |s: &Option<String>| s.as_deref().map(str::to_lowercase);
        let official = url.is_empty() || (slug.is_some() && lower(&slug) == lower(&official_slug));
        Self {
            url: if official { official_url } else { url }.to_owned(),
            slug,
            official,
        }
    }

    pub fn server(url: &str) -> Self {
        Self::new(url, SERVER_URL)
    }

    pub fn layer(url: &str) -> Self {
        Self::new(url, LAYER_URL)
    }

    /// The repository's name: the last part of its path, without `.git`.
    pub fn name(&self) -> &str {
        let path = self.url.trim_end_matches('/');
        let last = path.rsplit(['/', ':']).next().unwrap_or(path);
        last.strip_suffix(".git").unwrap_or(last)
    }

    /// How the window names it: `owner/name` on GitHub, else the URL without its scheme.
    pub fn label(&self) -> String {
        match &self.slug {
            Some(s) => s.clone(),
            None => self
                .url
                .split_once("://")
                .map_or(self.url.as_str(), |(_, r)| r)
                .trim_end_matches(".git")
                .to_owned(),
        }
    }

    /// The folder of its sources under `<base>/src`: a fork gets one of its own, so it never
    /// mixes with the official sources.
    pub fn dir(&self, base: &Path) -> PathBuf {
        let name = if self.official {
            self.name().to_owned()
        } else {
            let hash = Sha256::digest(self.url.as_bytes());
            format!("{}-{}", self.name(), &net::hex(&hash)[..10])
        };
        base.join("src").join(name)
    }
}

/// `owner/name` of a github.com URL (https or SSH).
pub fn github_slug(url: &str) -> Option<String> {
    let u = url.trim();
    let path = u
        .strip_prefix("https://github.com/")
        .or_else(|| u.strip_prefix("ssh://git@github.com/"))
        .or_else(|| u.strip_prefix("git@github.com:"))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| format!("{owner}/{name}"))
}

/// Checks a URL typed in Settings: returns it cleaned up, or what is wrong with it.
pub fn check_url(input: &str) -> Result<String, String> {
    let u = input.trim().trim_end_matches('/');
    if u.is_empty() {
        return Ok(String::new());
    }
    if u.chars().any(|c| c.is_whitespace() || c.is_control()) || u.starts_with('-') {
        return Err("A Git URL has no spaces.".to_owned());
    }
    let u = if u.contains("://") || u.contains('@') {
        u.to_owned()
    } else {
        // `github.com/owner/name`
        format!("https://{u}")
    };
    if let Some(rest) = u.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.contains('@') {
            return Err(
                "Leave the login out of the URL: Git asks for it or uses your saved login."
                    .to_owned(),
            );
        }
        if host.is_empty() || !rest.contains('/') {
            return Err("The URL names no repository.".to_owned());
        }
        return Ok(u);
    }
    if u.starts_with("ssh://") || scp_like(&u) {
        return Ok(u);
    }
    Err("Use an https:// or SSH URL (git@host:owner/name.git).".to_owned())
}

/// `user@host:path`, Git's short SSH form.
fn scp_like(u: &str) -> bool {
    let Some((user_host, path)) = u.split_once(':') else {
        return false;
    };
    let Some((user, host)) = user_host.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && !path.is_empty()
        && !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// Git, if this machine has it: on the `PATH`, Git for Windows, or the builder's portable Git.
pub fn git_path(base: &Path) -> Option<PathBuf> {
    let mut candidates = vec![proc::which("git")];
    if cfg!(windows) {
        candidates.push(
            std::env::var_os("ProgramFiles")
                .map(|p| PathBuf::from(p).join("Git").join("cmd").join("git.exe")),
        );
        candidates.push(Some(base.join("git").join("cmd").join("git.exe")));
    }
    candidates.into_iter().flatten().find(|p| p.is_file())
}

/// A Git command that never waits for a typed password (a credential manager may still ask in
/// its own window) and speaks only https and SSH.
fn git(program: &Path) -> Command {
    let mut cmd = proc::command(program);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:ssh")
        .env("GCM_INTERACTIVE", "auto")
        .stdin(Stdio::null());
    cmd
}

/// The branches and tags of a repository: (ref name, commit).
pub fn list_refs(repo: &Repo, base: &Path) -> Result<Vec<(String, String)>, Failure> {
    let git_bin = if repo.official { None } else { git_path(base) };
    let Some(git_bin) = git_bin else {
        if repo.url.starts_with("https://") {
            return net::list_refs(&repo.url);
        }
        return Err(no_git());
    };
    let out = git(&git_bin)
        .args(["ls-remote", "--heads", "--tags", &repo.url])
        .output()
        .map_err(|e| Failure::new("Git did not start", e.to_string(), &[]))?;
    if !out.status.success() {
        return Err(git_failure(repo, &String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (sha, name) = l.split_once('\t')?;
            Some((name.trim().to_owned(), sha.trim().to_owned()))
        })
        .collect())
}

fn no_git() -> Failure {
    Failure::new(
        "Git is needed for this repository",
        "Repositories other than the official ones are fetched with Git.",
        &[
            "Linux: install git with your package manager · macOS: xcode-select --install",
            "Windows: click Build; the builder sets up a portable Git",
            "Or reset the repository to the official one in Settings",
        ],
    )
}

/// What Git's error output means for the user.
fn git_failure(repo: &Repo, stderr: &str) -> Failure {
    let label = repo.label();
    let detail = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Git failed")
        .trim()
        .to_owned();
    let low = stderr.to_lowercase();
    if low.contains("authentication")
        || low.contains("could not read username")
        || low.contains("permission denied")
        || low.contains("terminal prompts disabled")
        || low.contains("host key verification")
    {
        Failure::new(
            format!("No access to {label}"),
            detail,
            &[
                "Check the URL in Settings",
                "For a private repository, log in to Git on this computer (credential manager or SSH key)",
            ],
        )
    } else if low.contains("not found") || low.contains("does not exist") {
        Failure::new(
            format!("{label} not found"),
            detail,
            &[
                "Check the URL in Settings",
                "Or reset it to the official repository",
            ],
        )
    } else {
        Failure::new(
            format!("Could not reach {label}"),
            detail,
            &["Check the internet connection", "Check the URL in Settings"],
        )
    }
}

/// Fetches `rev` (branch, tag or commit) of a fork into its folder with Git and checks it out;
/// only files that differ change, and the `keep` folders (build output) stay. Returns the folder
/// and the commit.
pub fn fetch_git(
    rep: &Reporter,
    git_bin: &Path,
    base: &Path,
    repo: &Repo,
    rev: &str,
    keep: &[&str],
) -> StepResult<(PathBuf, String)> {
    let dir = repo.dir(base);
    std::fs::create_dir_all(&dir).map_err(|e| crate::fsx::io_failure("create", &dir, &e))?;
    let run = |args: &[&str], what: &str| -> StepResult<String> {
        let mut cmd = git(git_bin);
        cmd.arg("-C").arg(&dir).args(args);
        let mut err = String::new();
        let mut out = String::new();
        let result = proc::run(rep, cmd, "git", |kind, line| {
            if kind == Stream::Err {
                if line.contains('%') {
                    rep.status(&format!("{what} · {}", line.trim()));
                    return false;
                }
                err.push_str(line);
                err.push('\n');
            } else {
                out.push_str(line);
            }
            true
        });
        match result {
            Ok(()) => Ok(out.trim().to_owned()),
            Err(proc::RunError::Cancelled) => Err(proc::StepError::Cancelled),
            Err(_) => Err(git_failure(repo, &err).into()),
        }
    };
    if !dir.join(".git").is_dir() {
        run(&["init", "-q"], "Preparing")?;
    }
    // The URL may have changed in Settings; Windows' Git must not turn line ends into CRLF
    // (the layer's shell scripts would break).
    run(&["config", "core.autocrlf", "false"], "Preparing")?;
    let _ = run(&["remote", "remove", "origin"], "Preparing");
    run(&["remote", "add", "origin", &repo.url], "Preparing")?;
    let what = format!("Fetching {}", repo.label());
    rep.status(&what);
    run(
        &[
            "fetch",
            "--progress",
            "--prune",
            "--force",
            "--tags",
            "--filter=blob:none",
            "origin",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
        &what,
    )?;
    let sha = [
        format!("refs/remotes/origin/{rev}^{{commit}}"),
        format!("refs/tags/{rev}^{{commit}}"),
        format!("{rev}^{{commit}}"),
    ]
    .iter()
    .find_map(|r| run(&["rev-parse", "--verify", "--quiet", r], "Looking up").ok())
    .filter(|s| !s.is_empty())
    .ok_or_else(|| {
        Failure::new(
            format!("\"{rev}\" not found"),
            format!("{} has no branch, tag or commit \"{rev}\".", repo.label()),
            &[
                "Pick another branch",
                "For a commit, enter its hash under More options",
            ],
        )
    })?;
    rep.status(&format!("Checking out {}", &sha[..sha.len().min(7)]));
    run(
        &[
            "-c",
            "advice.detachedHead=false",
            "checkout",
            "-q",
            "--force",
            "--detach",
            &sha,
        ],
        "Checking out",
    )?;
    let mut clean = vec!["clean", "-q", "-ffdx"];
    let excludes: Vec<String> = keep.iter().map(|k| format!("--exclude=/{k}")).collect();
    clean.extend(excludes.iter().map(String::as_str));
    run(&clean, "Cleaning")?;
    Ok((dir, sha))
}

/// Refuses a folder that is not the expected project before anything is built from it.
pub fn check_project(dir: &Path, repo: &Repo, server: bool) -> Result<(), Failure> {
    let ok = if server {
        let root = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
        let main =
            std::fs::read_to_string(dir.join("crates/soulshale/Cargo.toml")).unwrap_or_default();
        root.contains("[workspace]") && main.contains("name = \"soulshale\"")
    } else {
        dir.join("scripts/build.sh").is_file() && dir.join("package/plugin.toml").is_file()
    };
    if ok {
        return Ok(());
    }
    let what = if server {
        "a Soulshale repository"
    } else {
        "an Open Bukkit Layer repository"
    };
    Err(Failure::new(
        format!("Not {what}"),
        format!("{} does not have the files of {what}.", repo.label()),
        &[
            "Check the URL in Settings",
            "Or reset it to the official repository",
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_and_forks() {
        assert!(Repo::server("").official);
        assert!(Repo::server("git@github.com:HThoene/soulshale.git").official);
        assert!(Repo::server("https://github.com/hthoene/soulshale").official);
        let fork = Repo::server("https://github.com/someone/soulshale.git");
        assert!(!fork.official);
        assert_eq!(fork.label(), "someone/soulshale");
        assert_eq!(fork.name(), "soulshale");
        let other = Repo::server("https://git.example.org/team/server.git");
        assert_eq!(other.label(), "git.example.org/team/server");
        assert_eq!(other.slug, None);
    }

    #[test]
    fn checks_urls() {
        assert_eq!(
            check_url("github.com/someone/soulshale").as_deref(),
            Ok("https://github.com/someone/soulshale")
        );
        assert!(check_url("git@github.com:someone/soulshale.git").is_ok());
        assert!(check_url("ssh://git@example.org/x.git").is_ok());
        assert!(check_url("https://user:secret@github.com/a/b").is_err());
        assert!(check_url("ext::sh -c id").is_err());
        assert!(check_url("--upload-pack=x").is_err());
        assert!(check_url("file:///tmp/x").is_err());
        assert_eq!(check_url("  ").as_deref(), Ok(""));
    }
}
