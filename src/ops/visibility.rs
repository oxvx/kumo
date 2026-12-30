//! Whether anyone can read a remote, found with one request that carries no credentials.

use std::time::Duration;

use crate::curl::{self, Answer, Fetched, Request};
use crate::env::Env;
use crate::git::Git;
use crate::proc::Running;
use crate::{Error, Result};

/// `curl` follows no redirects and does not read `[]{}` in the URL as patterns.
const CURL_OPTIONS: [&str; 5] = [
    "--globoff",
    "--connect-timeout",
    "5",
    "-H",
    "Git-Protocol: version=2",
];

const MAX_TIME: Duration = Duration::from_secs(10);
const MAX_BYTES: u64 = 64 * 1024;

/// The content type of a git server's answer to [`refs_url`].
const REFS_TYPE: &str = "application/x-git-upload-pack-advertisement";

/// The hosts whose repositories have the same path in SSH and HTTPS URLs, with or without `.git`.
const SAME_PATH_HOSTS: [&str; 4] = ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org"];

/// Who can read a remote.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Visibility {
    /// The server asks for credentials, or the remote is a path on this machine.
    NotPublic,
    /// The server sends the repository to anyone who can reach it.
    Public,
    Unknown,
}

/// Checks the remote that git reaches with `url`. A failed request gives
/// [`Visibility::Unknown`], and one that `running` stopped [`Error::Quitting`].
pub(super) fn check(env: &Env, url: &str, running: &Running) -> Result<Visibility> {
    let used = Git::url_in_use(url, &env.git_env)?;
    let url = match target(&used) {
        Target::Local => return Ok(Visibility::NotPublic),
        Target::Unknown => return Ok(Visibility::Unknown),
        Target::Https(url) => url,
    };
    match curl::get(env, running, &request(&url)) {
        Ok(fetched) => judge(&fetched),
        Err(_) => Ok(Visibility::Unknown),
    }
}

fn request(url: &str) -> Request<'_> {
    Request {
        url,
        options: &CURL_OPTIONS,
        max_bytes: MAX_BYTES,
        max_time: MAX_TIME,
    }
}

fn judge(fetched: &Fetched) -> Result<Visibility> {
    match fetched {
        Fetched::Answer(answer) => Ok(judge_answer(answer)),
        Fetched::Stopped => Err(Error::Quitting),
        Fetched::Failed { .. } | Fetched::TimedOut | Fetched::TooLarge => Ok(Visibility::Unknown),
    }
}

fn judge_answer(answer: &Answer) -> Visibility {
    match answer.status.as_str() {
        "200" if answer.content_type == REFS_TYPE && starts_as_refs(&answer.body) => {
            Visibility::Public
        }
        "401" => Visibility::NotPublic,
        _ => Visibility::Unknown,
    }
}

/// Whether `body` starts as a git server's answer to [`refs_url`] does: a length of 4 hex digits,
/// then the service or the version.
fn starts_as_refs(body: &[u8]) -> bool {
    body.split_at_checked(4).is_some_and(|(length, line)| {
        length.iter().all(u8::is_ascii_hexdigit)
            && (line.starts_with(b"# service=git-upload-pack") || line.starts_with(b"version 2"))
    })
}

/// What to ask about a remote URL.
#[derive(PartialEq, Eq, Debug)]
enum Target {
    /// Nothing: a path on this machine.
    Local,
    /// This HTTPS URL, which has no user information.
    Https(String),
    /// Nothing: which HTTPS URL reads the same repository is not known.
    Unknown,
}

/// Reads `url` as git does: `<scheme>://…`, `[<user>@]<host>:<path>` with no `/` before the `:`,
/// or a path.
fn target(url: &str) -> Target {
    let https = if let Some((scheme, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        match scheme.to_ascii_lowercase().as_str() {
            "file" => return Target::Local,
            "https" => refs_url(authority, path),
            "ssh" | "git+ssh" | "ssh+git" => ssh_refs_url(authority, path),
            _ => None,
        }
    } else {
        match url.split_once(':') {
            Some((authority, path)) if !authority.contains('/') => ssh_refs_url(authority, path),
            _ => return Target::Local,
        }
    };
    https.map_or(Target::Unknown, Target::Https)
}

/// [`refs_url`] of the repository that `git@<host>` serves at `path` over SSH; `None` for a host
/// other than [`SAME_PATH_HOSTS`], another user or another port.
fn ssh_refs_url(authority: &str, path: &str) -> Option<String> {
    let host = authority.strip_prefix("git@")?.to_ascii_lowercase();
    let host = match host.split_once(':') {
        None => host.as_str(),
        Some((host, "22")) => host,
        Some(("ssh.github.com", "443")) => "github.com",
        Some(_) => return None,
    };
    if !SAME_PATH_HOSTS.contains(&host) {
        return None;
    }
    refs_url(host, path)
}

/// The URL that git reads first when it fetches from the repository at `path` of `host`, which may
/// have a port; on [`SAME_PATH_HOSTS`], the one for the path with `.git`. `None` when either is
/// empty or has a character that a URL does not hold as it is, or that ends the path or gives user
/// information, and on [`SAME_PATH_HOSTS`] when the path is not [`is_plain`].
fn refs_url(host: &str, path: &str) -> Option<String> {
    let typed = path;
    let path = path.trim_end_matches('/');
    let host_ok = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b));
    let path_ok = path
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"?#@\\".contains(&b));
    if !host_ok || !path_ok || host.is_empty() || path.is_empty() {
        return None;
    }
    let name = host.to_ascii_lowercase();
    let folder = if SAME_PATH_HOSTS.contains(&name.strip_suffix(":443").unwrap_or(&name)) {
        let path = path.trim_start_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if !is_plain(path) {
            return None;
        }
        format!("{path}.git/")
    } else if typed.ends_with('/') {
        typed.to_owned()
    } else {
        format!("{typed}/")
    };
    Some(format!(
        "https://{host}/{folder}info/refs?service=git-upload-pack"
    ))
}

/// Whether `path`, without its `.git`, is spelled as [`SAME_PATH_HOSTS`] name repositories. `curl`
/// or the server may read another spelling as a different repository once `.git` follows it.
fn is_plain(path: &str) -> bool {
    !path.to_ascii_lowercase().ends_with(".git")
        && path.split('/').all(|name| {
            !matches!(name, "." | "..")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use proptest::prelude::*;

    use super::*;
    use crate::env::Clock;

    fn https(repository: &str) -> Target {
        Target::Https(format!(
            "https://{repository}.git/info/refs?service=git-upload-pack"
        ))
    }

    #[test]
    fn urls_of_the_same_repository_ask_the_same_url() {
        for url in [
            "https://github.com/me/data.git",
            "https://github.com/me/data",
            "https://github.com/me/data/",
            "https://github.com/me/data.git/",
            "HTTPS://github.com/me/data",
            "https://github.com/me/data//",
            "https://github.com//me/data",
            "ssh://git@github.com//me/data",
            "git@github.com:me/data.git",
            "git@github.com:/me/data",
            "git@GitHub.com:me/data.git",
            "ssh://git@github.com/me/data.git",
            "ssh://git@github.com:22/me/data",
            "ssh://git@ssh.github.com:443/me/data.git",
        ] {
            assert_eq!(target(url), https("github.com/me/data"), "{url}");
        }
        for host in SAME_PATH_HOSTS {
            assert_eq!(
                target(&format!("git@{host}:me/data.git")),
                https(&format!("{host}/me/data"))
            );
        }
        for host in ["GitHub.com", "github.com:443", "GitLab.com:443"] {
            assert_eq!(
                target(&format!("https://{host}/me/data")),
                https(&format!("{host}/me/data"))
            );
        }
    }

    #[test]
    fn other_https_hosts_are_asked_for_the_path_as_typed() {
        for (typed, folder) in [
            ("git.example.com:8443/a/b/data", "/"),
            ("git.example.com/data.git", "/"),
            ("git.example.com/data.git/", ""),
            ("git.example.com/data//", ""),
            ("[::1]:8443/data", "/"),
            ("example.com/a%20b/{c}", "/"),
            ("github.com.example.com/me/data", "/"),
            ("github.com./me/data", "/"),
            ("git.example.com/data/.", "/"),
            ("git.example.com/x/../data.GIT", "/"),
            ("git.example.com/x/%2e%2E/data;x", "/"),
        ] {
            assert_eq!(
                target(&format!("https://{typed}")),
                Target::Https(format!(
                    "https://{typed}{folder}info/refs?service=git-upload-pack"
                ))
            );
        }
    }

    #[test]
    fn paths_on_this_mac_are_local() {
        for url in [
            "/tmp/remote.git",
            "../remote.git",
            "remote",
            "./a:b",
            "file:///tmp/remote.git",
            "",
        ] {
            assert_eq!(target(url), Target::Local, "{url}");
        }
    }

    #[test]
    fn urls_without_a_known_https_url_are_unknown() {
        for url in [
            "http://github.com/me/data.git",
            "git://github.com/me/data.git",
            "https://me:token@github.com/me/data.git",
            "https://github.com/me/data?x",
            "https://github.com/me/data#x",
            "https://github.com/me/a b",
            "https://github.com/me/데이터",
            "https://github.com/me/data/.",
            "https://github.com/me/data.git/.",
            "https://github.com/me/data/./",
            "https://github.com/me/x/../data",
            "https://github.com/me/data%2Egit",
            "https://github.com:443/me/data/%2e",
            "https://github.com/me/data.GIT",
            "https://github.com/me/data.git.git",
            "https://github.com/me/data;x",
            "https://github.com/~me/data",
            "git@github.com:me/data/.",
            "git@github.com:me/data.GIT",
            "https://github.com/",
            "https://github.com",
            "https:///me/data",
            "github-work:me/data.git",
            "git@github-work:me/data.git",
            "git@example.com:me/data.git",
            "me@github.com:me/data.git",
            "github.com:me/data.git",
            "git@github.com:~me/data.git",
            "git@github.com:me/a%20b.git",
            "git@github.com:",
            "git@github.com://me/data",
            "ssh://git@github.com:2222/me/data.git",
            "ssh://git@ssh.github.com/me/data.git",
            "ssh://git@gitlab.com:443/me/data.git",
            "ext::sh -c true",
        ] {
            assert_eq!(target(url), Target::Unknown, "{url}");
        }
    }

    proptest! {
        #[test]
        fn a_request_goes_to_https_without_user_information(
            url in "(https://|ssh://git@|git@github\\.com:|)[ -~\u{e9}]{0,40}"
        ) {
            if let Target::Https(asked) = target(&url) {
                prop_assert!(asked.starts_with("https://"), "{}", asked);
                prop_assert!(!asked.contains('@'), "{}", asked);
                prop_assert!(asked.bytes().all(|b| b.is_ascii_graphic()), "{}", asked);
                prop_assert!(
                    asked.ends_with("/info/refs?service=git-upload-pack"),
                    "{}",
                    asked
                );
            }
        }
    }

    /// The macOS `curl`, with a proxy on this machine that nothing listens at, so that no request
    /// leaves it. `curl` reads every option before it connects, and ends with 2 at a wrong one.
    #[test]
    fn the_curl_of_macos_accepts_the_options() {
        let curl_env = [
            ("PATH", "/usr/bin:/bin"),
            ("https_proxy", "http://127.0.0.1:1"),
            ("no_proxy", ""),
            ("NO_PROXY", ""),
        ];
        let env = Env {
            home: PathBuf::from("/h"),
            clock: Clock::System,
            git_env: Vec::new(),
            curl_env: curl_env
                .map(|(name, value)| (name.into(), value.into()))
                .to_vec(),
            current_exe: None,
        };
        let asked = request("https://example.invalid/data.git/info/refs?service=git-upload-pack");
        match curl::get(&env, &Running::default(), &asked).unwrap() {
            Fetched::Failed { stderr } => {
                let stderr = String::from_utf8_lossy(&stderr);
                assert!(stderr.starts_with("curl: (7) "), "{stderr}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_request_without_an_answer_is_unknown_unless_it_was_stopped() {
        for fetched in [
            Fetched::Failed { stderr: Vec::new() },
            Fetched::TimedOut,
            Fetched::TooLarge,
        ] {
            let judged = judge(&fetched);
            assert!(
                matches!(judged, Ok(Visibility::Unknown)),
                "{fetched:?}: {judged:?}"
            );
        }
        assert!(matches!(judge(&Fetched::Stopped), Err(Error::Quitting)));
    }

    #[test]
    fn only_an_answer_of_a_git_server_is_public() {
        let judged = |status: &str, content_type: &str, body: &str| {
            judge_answer(&Answer {
                status: status.to_owned(),
                content_type: content_type.to_owned(),
                body: body.as_bytes().to_vec(),
            })
        };
        for body in [
            "001e# service=git-upload-pack\n0000000eversion 2\n",
            "001d# service=git-upload-pack0000000eversion 2\n",
            "000eversion 2\n",
        ] {
            assert_eq!(judged("200", REFS_TYPE, body), Visibility::Public, "{body}");
        }
        for (status, content_type, body) in [
            ("200", "text/html", "001e# service=git-upload-pack\n"),
            ("200", REFS_TYPE, "<html>Sign in</html>"),
            ("200", REFS_TYPE, "001"),
            ("200", REFS_TYPE, ""),
            ("302", REFS_TYPE, "000eversion 2\n"),
            ("403", "", ""),
            ("404", "", ""),
            ("429", "", ""),
            ("500", "", ""),
            ("", "", ""),
        ] {
            assert_eq!(
                judged(status, content_type, body),
                Visibility::Unknown,
                "{status} {content_type} {body}"
            );
        }
        assert_eq!(
            judged("401", "text/plain", "Repository not found."),
            Visibility::NotPublic
        );
    }
}
