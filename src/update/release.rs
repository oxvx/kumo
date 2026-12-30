//! Reads the latest release from GitHub and downloads its files, with `curl`.

use std::time::Duration;

use serde::Deserialize;

use crate::crypto::ContentHash;
use crate::curl::{self, Fetched, Request};
use crate::env::Env;
use crate::git::parse::sanitize_stderr;
use crate::proc::Running;
use crate::update::Version;
use crate::{Error, Result};

const LATEST_URL: &str = "https://api.github.com/repos/oxvx/kumo/releases/latest";

/// What the URL of a file of a release starts with, before `<tag>/<name>`.
const DOWNLOAD_URL: &str = "https://github.com/oxvx/kumo/releases/download";

/// The archive of a release for the CPU this build is for.
const ARCHIVE: &str = if cfg!(target_arch = "aarch64") {
    "kumo-aarch64-apple-darwin.tar.gz"
} else {
    "kumo-x86_64-apple-darwin.tar.gz"
};

/// `curl` options of every request here. `curl` ends a transfer slower than 1 KiB/s for 30 seconds.
const CURL_OPTIONS: [&str; 11] = [
    "-L",
    "--proto-redir",
    "=https",
    "--max-redirs",
    "5",
    "--connect-timeout",
    "10",
    "--speed-limit",
    "1024",
    "--speed-time",
    "30",
];

/// A release that has an archive for this machine.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Release {
    pub(super) version: Version,
    /// The SHA-256 of [`ARCHIVE`].
    archive_hash: ContentHash,
}

/// The fields kumo reads of a release. GitHub sends others too.
#[derive(Deserialize)]
struct Response {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

/// Reads the latest release.
pub(super) fn latest(env: &Env, running: &Running) -> Result<Release> {
    let request = Request {
        url: LATEST_URL,
        options: &CURL_OPTIONS,
        max_bytes: 1024 * 1024,
        max_time: Duration::from_secs(15),
    };
    parse(&get(env, running, &request)?)
}

impl Release {
    /// Downloads the archive for this machine and checks its SHA-256.
    pub(super) fn archive(&self, env: &Env, running: &Running) -> Result<Vec<u8>> {
        let request = Request {
            url: &format!("{DOWNLOAD_URL}/v{}/{ARCHIVE}", self.version),
            options: &CURL_OPTIONS,
            max_bytes: 32 * 1024 * 1024,
            max_time: Duration::from_secs(30 * 60),
        };
        let bytes = get(env, running, &request).map_err(|error| match error {
            Error::ReleaseNotFound => Error::BadRelease("its file cannot be found on GitHub"),
            error => error,
        })?;
        if ContentHash::of(&bytes) != self.archive_hash {
            return Err(Error::BadRelease("its file does not match its SHA-256"));
        }
        Ok(bytes)
    }
}

fn parse(json: &[u8]) -> Result<Release> {
    let response: Response = serde_json::from_slice(json)
        .map_err(|_| Error::BadRelease("GitHub's answer does not describe a release"))?;
    if response.draft || response.prerelease {
        return Err(Error::BadRelease("it is a draft or a prerelease"));
    }
    let version = response
        .tag_name
        .strip_prefix('v')
        .and_then(|version| version.parse().ok())
        .ok_or(Error::BadRelease("its tag is not a version of kumo"))?;
    let archive = response
        .assets
        .iter()
        .find(|asset| asset.name == ARCHIVE)
        .ok_or(Error::BadRelease("it has no file for this Mac"))?;
    let archive_hash = archive
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .and_then(|hex| hex.parse().ok())
        .ok_or(Error::BadRelease("its file has no SHA-256"))?;
    Ok(Release {
        version,
        archive_hash,
    })
}

/// The body of the answer to `request`, which must have the status 200.
fn get(env: &Env, running: &Running, request: &Request) -> Result<Vec<u8>> {
    let failed = |reason: String| Err(Error::DownloadFailed { reason });
    let fetched = curl::get(env, running, request).map_err(|source| Error::ToolSpawn {
        program: "curl",
        source,
    })?;
    let answer = match fetched {
        Fetched::Answer(answer) => answer,
        Fetched::Failed { stderr } => return failed(sanitize_stderr(&stderr)),
        Fetched::Stopped => return Err(Error::Quitting),
        Fetched::TimedOut => return failed("it took too long".to_owned()),
        Fetched::TooLarge => return failed("the file is too large".to_owned()),
    };
    match answer.status.as_str() {
        "200" => Ok(answer.body),
        "403" | "429" => Err(Error::RateLimited),
        "404" => Err(Error::ReleaseNotFound),
        "" => failed("curl gave no HTTP status".to_owned()),
        status => failed(format!(
            "HTTP status {}",
            sanitize_stderr(status.as_bytes())
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn json(tag: &str, flags: &str, assets: &str) -> String {
        format!(r#"{{"tag_name": "{tag}", {flags}, "assets": [{assets}], "id": 7}}"#)
    }

    const PUBLISHED: &str = r#""draft": false, "prerelease": false"#;

    fn asset(name: &str, digest: &str) -> String {
        format!(r#"{{"name": "{name}", "digest": {digest}, "size": 3}}"#)
    }

    #[test]
    fn a_release_is_read_from_its_tag_and_the_file_for_this_mac() {
        let other = asset("kumo-other.tar.gz", "null");
        let mine = asset(ARCHIVE, &format!(r#""sha256:{HASH}""#));
        let json = json("v1.2.2612280", PUBLISHED, &format!("{other}, {mine}"));
        let release = parse(json.as_bytes()).unwrap();
        assert_eq!(release.version, "1.2.2612280".parse().unwrap());
        assert_eq!(release.archive_hash.to_string(), HASH);
    }

    #[test]
    fn a_release_kumo_cannot_install_is_refused() {
        let good = asset(ARCHIVE, &format!(r#""sha256:{HASH}""#));
        for (json, reason) in [
            (
                "<html>".to_owned(),
                "GitHub's answer does not describe a release",
            ),
            (
                json("v1.2.3", r#""draft": true, "prerelease": false"#, &good),
                "it is a draft or a prerelease",
            ),
            (
                json("v1.2.3", r#""draft": false, "prerelease": true"#, &good),
                "it is a draft or a prerelease",
            ),
            (
                json("1.2.3", PUBLISHED, &good),
                "its tag is not a version of kumo",
            ),
            (
                json("v1.2.3/../x", PUBLISHED, &good),
                "its tag is not a version of kumo",
            ),
            (
                json("v1.2.3", PUBLISHED, &asset("other", "null")),
                "it has no file for this Mac",
            ),
            (
                json("v1.2.3", PUBLISHED, &asset(ARCHIVE, "null")),
                "its file has no SHA-256",
            ),
            (
                json(
                    "v1.2.3",
                    PUBLISHED,
                    &asset(ARCHIVE, &format!(r#""sha512:{HASH}""#)),
                ),
                "its file has no SHA-256",
            ),
        ] {
            assert!(
                matches!(parse(json.as_bytes()), Err(Error::BadRelease(r)) if r == reason),
                "{json}"
            );
        }
    }
}
