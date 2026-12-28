//! The error of a failed backup or world as every plugin may read it: paths below the server folder are
//! relative to it; other paths and the access data of `backup.remote` are left out.

use std::path::Path;

use soulshale_storage::backup::remote::Remote;

/// Stands for what is left out.
const LEFT_OUT: &str = "(left out)";

/// `error` without paths outside the server folder `dir` and without the access data of
/// `remote`. A path has no end mark in an error's text, and may hold a `": "` itself: from a path
/// outside on everything goes but the system's own text of an error at the end.
pub(super) fn for_plugins(error: &str, dir: &Path, remote: Option<&Remote>) -> String {
    let mut text = error.to_owned();
    if let Some(remote) = remote {
        // First: a secret key may look like a path.
        for secret in access_data(remote) {
            text = without(&text, secret);
        }
    }
    // Below a relative server folder the paths are relative already.
    let shown = dir.display().to_string();
    let shown = shown.trim_end_matches(['/', '\\']);
    if dir.is_absolute() && !shown.is_empty() {
        for separator in ["/", "\\"] {
            text = text.replace(&format!("{shown}{separator}"), "");
        }
    }
    let cause = system_error(&text);
    let named = &text[..text.len() - cause.len()];
    let Some(from) = outside(named) else {
        return text;
    };
    let before = named[..from].trim_end_matches(LEFT_OUT);
    format!("{before}{LEFT_OUT}{cause}")
}

/// What of `remote` no plugin may read, longer texts before their parts.
fn access_data(remote: &Remote) -> impl Iterator<Item = &str> {
    let endpoint = remote.endpoint.as_str();
    let rest = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (user, host) = authority.rsplit_once('@').unwrap_or(("", authority));
    let password = user.split_once(':').map_or("", |(_, password)| password);
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    let name = name.trim_start_matches('[').trim_end_matches(']');
    [
        remote.secret_key.as_str(),
        &remote.access_key,
        endpoint,
        authority,
        user,
        password,
        host,
        name,
    ]
    .into_iter()
    .filter(|secret| !secret.is_empty())
}

/// `text` with [`LEFT_OUT`] for each `secret`, also in other upper and lower case, as host names
/// are written.
fn without(text: &str, secret: &str) -> String {
    let (lower, secret) = (text.to_ascii_lowercase(), secret.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for (at, found) in lower.match_indices(&secret) {
        out.push_str(&text[end..at]);
        out.push_str(LEFT_OUT);
        end = at + found.len();
    }
    out.push_str(&text[end..]);
    out
}

/// The `": Permission denied (os error 13)"` at the end of `text`; empty when it does not end
/// with exactly the text the system has for the number.
fn system_error(text: &str) -> &str {
    let number = text
        .strip_suffix(')')
        .and_then(|t| t.rsplit_once("(os error "))
        .and_then(|(_, number)| number.parse().ok());
    let Some(number) = number else {
        return "";
    };
    let cause = format!(": {}", std::io::Error::from_raw_os_error(number));
    if text.ends_with(&cause) {
        &text[text.len() - cause.len()..]
    } else {
        ""
    }
}

/// Where the first path starts in `text` that may lead out of the server folder: an absolute
/// one, or for one with `..` the whole text before it, as its start cannot be told.
fn outside(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let separator = |i: usize| matches!(bytes.get(i), Some(b'/' | b'\\'));
    // Signs like quotes and dashes, also those beyond ASCII, may stand before a path.
    let inside_name = |i: usize| {
        let before = text[..i].chars().next_back();
        before.is_some_and(|c| c.is_alphanumeric() || "._-+@".contains(c))
    };
    let absolute = text.char_indices().map(|(i, _)| i).find(|&i| {
        let drive = bytes[i].is_ascii_alphabetic() && bytes.get(i + 1) == Some(&b':');
        (separator(i) || drive && separator(i + 2)) && !inside_name(i)
    });
    let upwards = text
        .match_indices("..")
        .any(|(i, _)| separator(i + 2) && !inside_name(i));
    if upwards { Some(0) } else { absolute }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told_with(endpoint: &str, error: &str) -> String {
        let remote = Remote {
            endpoint: endpoint.to_owned(),
            bucket: "worlds".to_owned(),
            prefix: String::new(),
            region: "auto".to_owned(),
            path_style: true,
            access_key: "AKIA123".to_owned(),
            secret_key: "ab/cd+ef".to_owned(),
        };
        for_plugins(error, Path::new("/srv/my server"), Some(&remote))
    }

    fn told(error: &str) -> String {
        told_with("https://s3.example.com:9000", error)
    }

    #[test]
    fn only_paths_of_the_server_folder_stay() {
        // On Linux the text of the second one has a `/` itself.
        for number in [13, 5] {
            let why = std::io::Error::from_raw_os_error(number).to_string();
            assert_eq!(told(&why), why);
            assert_eq!(
                told(&format!("/srv/my server/world/region/r.0.0.swr: {why}")),
                format!("world/region/r.0.0.swr: {why}")
            );
            for path in [
                "/mnt/disk 2/backups/a.zst",
                "/mnt/a: b/a: c.zst",
                "/srv/my server 2/a.zst",
                "/srv/my server/../backups/a.zst",
                "/srv/my server/backups/../../a.zst",
                "../backups/a.zst",
                "D:\\backups\\a.zst",
                "D:/backups/a.zst",
                "\\\\nas\\backups\\a: b\\a.zst",
                "\\\\?\\D:\\backups\\a.zst",
                "\\\\?\\UNC\\nas\\backups\\a.zst",
            ] {
                assert_eq!(
                    told(&format!("{path}: {why}")),
                    format!("(left out): {why}"),
                    "{path}"
                );
                assert_eq!(told(&format!("{path}: gone: {path}")), "(left out)");
                // Without a cause the end may be the path's.
                assert_eq!(told(path), "(left out)");
            }
        }
        assert_eq!(
            told("/srv/my server/world and /mnt/a: b would be the same folder in the backup"),
            "world and (left out)"
        );
        assert_eq!(
            told("cannot read \u{201e}/etc/x"),
            "cannot read \u{201e}(left out)"
        );
        assert_eq!(told("/mnt/a: my disk (os error 13)"), "(left out)");
        assert_eq!(told("w\u{f6}/a.zst: bad hash"), "w\u{f6}/a.zst: bad hash");
    }

    #[test]
    fn the_access_data_of_the_remote_goes() {
        let error = "PUT https://s3.example.com:9000/worlds/a as AKIA123 with ab/cd+ef: refused";
        assert_eq!(told(error), "PUT (left out)");
        assert_eq!(
            told("no route to S3.example.com:9000"),
            "no route to (left out)"
        );
        for endpoint in [
            "https://joe:pass@s3.example.com:9000/base",
            "joe:pass@s3.example.com",
        ] {
            for error in [
                "no route to s3.example.com",
                "refused: joe:pass",
                "refused: pass",
                "refused: s3.example.com:9000",
            ] {
                let told = told_with(endpoint, error);
                for secret in ["example", "joe", "pass"] {
                    assert!(!told.contains(secret), "{endpoint}, {error}: {told}");
                }
            }
        }
        assert_eq!(
            told_with("http://[fd00::1]:9000", "no route to fd00::1"),
            "no route to (left out)"
        );
    }
}
