//! Downloads over HTTPS: the branch list (git's HTTP ref list, no git needed), source archives,
//! tools, checked by SHA-256 where a checksum is known.

use crate::proc::{StepError, StepResult};
use crate::progress::{Failure, Reporter};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const USER_AGENT: &str = concat!("soulshale-builder/", env!("CARGO_PKG_VERSION"));

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_body(Some(Duration::from_secs(120)))
            .user_agent(USER_AGENT)
            .build()
            .new_agent()
    })
}

fn host(url: &str) -> &str {
    url.split("://")
        .nth(1)
        .and_then(|r| r.split('/').next())
        .unwrap_or(url)
}

/// A download that failed, explained.
pub fn net_failure(url: &str, err: &str) -> Failure {
    let host = host(url);
    if err.contains("404") {
        return Failure::new(
            "Not found",
            format!("{url} does not exist (HTTP 404)."),
            &[
                "Check the branch or commit you picked",
                "Refresh the branch list and try again",
            ],
        );
    }
    Failure::new(
        format!("No connection to {host}"),
        format!("{host} could not be reached: {err}. Nothing in your server folder was changed."),
        &[
            "Check your internet connection or proxy",
            "Try again in a few minutes",
        ],
    )
}

/// A small text resource.
pub fn get_text(url: &str) -> Result<String, Failure> {
    let mut res = agent()
        .get(url)
        .call()
        .map_err(|e| net_failure(url, &e.to_string()))?;
    res.body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| net_failure(url, &e.to_string()))
}

/// A refs listing of a public repository by its https URL: (name, commit) of its branches and
/// tags.
pub fn list_refs(repo_url: &str) -> Result<Vec<(String, String)>, Failure> {
    let url = format!(
        "{}/info/refs?service=git-upload-pack",
        repo_url.trim_end_matches('/')
    );
    let body = get_text(&url)?;
    Ok(parse_refs(&body))
}

/// Parses git's smart HTTP ref advertisement (pkt-lines: four hex digits of length, then
/// `<sha> <ref>`, the first ref followed by NUL and the capabilities).
pub fn parse_refs(body: &str) -> Vec<(String, String)> {
    let mut refs = Vec::new();
    let mut rest = body;
    while rest.len() >= 4 {
        let Ok(len) = usize::from_str_radix(&rest[..4], 16) else {
            break;
        };
        if len == 0 {
            rest = &rest[4..];
            continue;
        }
        if len < 4 || len > rest.len() {
            break;
        }
        let line = rest[4..len].trim_end_matches('\n');
        let line = line.split('\0').next().unwrap_or("");
        if let Some((sha, name)) = line.split_once(' ')
            && sha.len() == 40
            && sha.bytes().all(|b| b.is_ascii_hexdigit())
        {
            refs.push((name.to_owned(), sha.to_owned()));
        }
        rest = &rest[len..];
    }
    refs
}

/// The branches among `refs` (name, commit), sorted: dev, main, then by name.
pub fn branches(refs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = refs
        .into_iter()
        .filter_map(|(r, sha)| r.strip_prefix("refs/heads/").map(|b| (b.to_owned(), sha)))
        .collect();
    let rank = |b: &str| match b {
        "dev" => 0,
        "main" => 1,
        _ => 2,
    };
    list.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0)));
    list
}

/// A JSON answer of GitHub's API (`path` after api.github.com/); `Ok(None)` when it has no such
/// thing (404).
pub fn github_api(path: &str) -> Result<Option<serde_json::Value>, String> {
    let url = format!("https://api.github.com/{path}");
    let mut res = match agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(res) => res,
        Err(ureq::Error::StatusCode(404 | 422)) => return Ok(None),
        Err(ureq::Error::StatusCode(403 | 429)) => {
            return Err("GitHub's limit of requests without an account is reached".to_owned());
        }
        Err(e) => return Err(e.to_string()),
    };
    let text = res
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// The first line and date of a commit's message (GitHub's API; only for showing it).
pub fn commit_title(repo: &str, sha: &str) -> Option<(String, String)> {
    let url = format!("https://api.github.com/repos/{repo}/commits/{sha}");
    let mut res = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let text = res
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let msg = v["commit"]["message"].as_str()?.lines().next()?.to_owned();
    let date = v["commit"]["committer"]["date"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    Some((msg, date))
}

fn mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_048_576.0)
}

/// Downloads `url` to `dest` (through a .part file), reporting "<label> 12.3 / 45.6 MB" through
/// `show`. With `sha256` the file must have that checksum.
pub fn download(
    rep: &Reporter,
    url: &str,
    dest: &Path,
    sha256: Option<&str>,
    mut show: impl FnMut(&str),
) -> StepResult<()> {
    rep.log(&format!("download {url}"));
    let part = dest.with_extension("part");
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::fsx::io_failure("create", dir, &e))?;
    }
    let mut res = agent()
        .get(url)
        .call()
        .map_err(|e| net_failure(url, &e.to_string()))?;
    let total = res.body().content_length();
    let mut reader = res.body_mut().with_config().limit(u64::MAX).reader();
    let mut file =
        std::fs::File::create(&part).map_err(|e| crate::fsx::io_failure("write", &part, &e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    let mut last = Instant::now();
    loop {
        if rep.cancelled() {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err(StepError::Cancelled);
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| net_failure(url, &e.to_string()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| crate::fsx::io_failure("write", &part, &e))?;
        hasher.update(&buf[..n]);
        got += n as u64;
        if last.elapsed() > Duration::from_millis(150) {
            last = Instant::now();
            match total {
                Some(t) => show(&format!("{} / {} MB", mb(got), mb(t))),
                None => show(&format!("{} MB", mb(got))),
            }
        }
    }
    file.flush()
        .map_err(|e| crate::fsx::io_failure("write", &part, &e))?;
    drop(file);
    if let Some(want) = sha256 {
        let have = hex(&hasher.finalize());
        if !have.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(&part);
            return Err(Failure::new(
                "Download damaged",
                format!("{url} has the SHA-256 {have}, expected {want}. The file was not used."),
                &["Try again; a proxy or a broken connection can damage downloads"],
            )
            .into());
        }
    }
    std::fs::rename(&part, dest).map_err(|e| crate::fsx::io_failure("write", dest, &e))?;
    show(&format!("{} MB", mb(got)));
    Ok(())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(line: &str) -> String {
        format!("{:04x}{line}", line.len() + 4)
    }

    #[test]
    fn parses_ref_advertisement() {
        let sha = "9514b884d2bc72c70b987da4edf8c3838b1c7aa5";
        let body = [
            pkt("# service=git-upload-pack\n"),
            "0000".to_owned(),
            pkt(&format!(
                "{sha} HEAD\0multi_ack symref=HEAD:refs/heads/main\n"
            )),
            pkt(&format!("{sha} refs/heads/dev\n")),
            "0000".to_owned(),
        ]
        .concat();
        let refs = parse_refs(&body);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].0, "HEAD");
        assert_eq!(refs[1], ("refs/heads/dev".to_owned(), sha.to_owned()));
    }
}
