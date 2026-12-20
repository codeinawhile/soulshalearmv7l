//! Which commit of the layer fits a server commit. The layer builds against the plugin ABI of a
//! server commit (`soulshale-abi` pinned by `rev` in its openbukkit-jvm/Cargo.toml); a server
//! whose history holds that commit offers this ABI, as the ABI only grows. A newer layer may call
//! what the server does not have yet, so the newest layer commit whose pin the server has is the
//! one that fits. Asked through GitHub (raw files and its API), so it needs no Git.

use std::collections::HashMap;

pub const ABI_PIN_FILE: &str = "openbukkit-jvm/Cargo.toml";
/// How many earlier pins are tried before giving up.
const TRIES: usize = 8;

/// The answer for one server and layer commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fit {
    /// This layer commit fits; `older`: not the branch's newest one, which needs a newer server.
    Commit { sha: String, older: bool },
    /// No layer commit of the last pins fits: the server is older than all of them.
    None,
    /// Not known (no GitHub repository, offline, GitHub's request limit).
    Unknown(String),
}

/// The server commit the layer's ABI pin names (`rev = "…"` of soulshale-abi).
pub fn abi_rev(cargo_toml: &str) -> Option<String> {
    let line = cargo_toml
        .lines()
        .find(|l| l.trim_start().starts_with("soulshale-abi"))?;
    let rest = line.split_once("rev")?.1;
    let rev = rest.split('"').nth(1)?.trim();
    (!rev.is_empty()).then(|| rev.to_owned())
}

/// The commits before each change of the pin file, newest first (from GitHub's commit list of
/// that file): the newest layer commit that still has the pin of the change before.
pub fn before_changes(commits: &serde_json::Value) -> Vec<String> {
    commits
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|c| c["parents"][0]["sha"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `rev` is in the history of `server_sha` (GitHub's compare status).
fn server_has(server_slug: &str, rev: &str, server_sha: &str) -> Result<bool, String> {
    match crate::net::github_api(&format!("repos/{server_slug}/compare/{rev}...{server_sha}"))? {
        Some(v) => match v["status"].as_str() {
            Some("ahead" | "identical") => Ok(true),
            Some(_) => Ok(false),
            None => Err("GitHub gave no answer".to_owned()),
        },
        // The server's repository does not know the pinned commit.
        None => Ok(false),
    }
}

/// The newest commit from `layer_head` back whose ABI pin `server_sha` has.
pub fn pick(server_slug: &str, server_sha: &str, layer_slug: &str, layer_head: &str) -> Fit {
    match try_pick(server_slug, server_sha, layer_slug, layer_head) {
        Ok(fit) => fit,
        Err(e) => Fit::Unknown(e),
    }
}

fn try_pick(
    server_slug: &str,
    server_sha: &str,
    layer_slug: &str,
    layer_head: &str,
) -> Result<Fit, String> {
    let mut checked: HashMap<String, bool> = HashMap::new();
    let mut earlier: Option<Vec<String>> = None;
    let mut sha = layer_head.to_owned();
    for i in 0..TRIES {
        let url = format!("https://raw.githubusercontent.com/{layer_slug}/{sha}/{ABI_PIN_FILE}");
        let toml = crate::net::get_text(&url).map_err(|f| f.title)?;
        let rev = abi_rev(&toml).ok_or_else(|| format!("{ABI_PIN_FILE} pins no soulshale-abi"))?;
        let has = match checked.get(&rev) {
            Some(has) => *has,
            None => {
                let has = server_has(server_slug, &rev, server_sha)?;
                checked.insert(rev, has);
                has
            }
        };
        if has {
            return Ok(Fit::Commit { sha, older: i > 0 });
        }
        if earlier.is_none() {
            let path = format!(
                "repos/{layer_slug}/commits?sha={layer_head}&path={ABI_PIN_FILE}&per_page={TRIES}"
            );
            earlier = Some(
                crate::net::github_api(&path)?
                    .map(|v| before_changes(&v))
                    .unwrap_or_default(),
            );
        }
        match earlier.as_ref().and_then(|e| e.get(i)) {
            Some(prev) => sha.clone_from(prev),
            None => break,
        }
    }
    Ok(Fit::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_abi_pin() {
        let toml = "[dependencies]\nlibc = \"0.2\"\n\
            soulshale-abi = { git = \"https://github.com/hthoene/soulshale\", rev = \"a31a0922\" }\n";
        assert_eq!(abi_rev(toml).as_deref(), Some("a31a0922"));
        assert_eq!(abi_rev("[dependencies]\nlibc = \"0.2\"\n"), None);
    }

    #[test]
    fn takes_the_commit_before_each_change() {
        let v = serde_json::json!([
            {"sha": "c3", "parents": [{"sha": "c2"}]},
            {"sha": "b3", "parents": [{"sha": "b2"}, {"sha": "x"}]},
            {"sha": "a1", "parents": []},
        ]);
        assert_eq!(before_changes(&v), vec!["c2".to_owned(), "b2".to_owned()]);
    }
}
