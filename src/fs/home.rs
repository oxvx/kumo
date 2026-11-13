//! Paths under the home directory.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::env::DATA_REPO_NAME;
use crate::{Error, Result};

/// A path under the home directory in `~/...` form.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HomePath(String);

impl HomePath {
    /// The part after `~/`.
    pub fn relative(&self) -> &str {
        &self.0[2..]
    }

    /// The path with `~` replaced by `home`.
    pub fn expand(&self, home: &Path) -> PathBuf {
        home.join(self.relative())
    }
}

impl FromStr for HomePath {
    type Err = Error;

    fn from_str(path: &str) -> Result<Self> {
        let reason = match path.strip_prefix("~/") {
            None => Some("must start with ~/"),
            Some(rest) if rest.chars().any(char::is_control) => {
                Some("contains a control character")
            }
            Some(rest) if rest.split('/').any(|s| matches!(s, "" | "." | "..")) => {
                Some("has an empty, '.' or '..' segment")
            }
            Some(rest)
                if rest
                    .split('/')
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case(DATA_REPO_NAME)) =>
            {
                Some("is inside the data repository")
            }
            Some(_) => None,
        };
        match reason {
            Some(reason) => Err(Error::InvalidHomePath {
                path: path.to_owned(),
                reason,
            }),
            None => Ok(Self(path.to_owned())),
        }
    }
}

impl TryFrom<String> for HomePath {
    type Error = Error;

    fn try_from(path: String) -> Result<Self> {
        path.parse()
    }
}

impl From<HomePath> for String {
    fn from(path: HomePath) -> Self {
        path.0
    }
}

impl fmt::Display for HomePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_path_rules() {
        for ok in [
            "~/a",
            "~/.ssh/config",
            "~/dir/.env",
            "~/.kumorc",
            "~/a/.kumo",
        ] {
            assert!(ok.parse::<HomePath>().is_ok(), "{ok}");
        }
        for bad in [
            "~",
            "~/",
            "/abs",
            "a",
            "~/a//b",
            "~/a/",
            "~/./a",
            "~/a/../b",
            "~/..",
            "~/../x",
            "~/a\0b",
            "~/a\nb",
            "~/a\tb",
            "~/a\u{1b}[31m",
            "~/a\u{7f}",
            "~/a\u{85}",
            "~/.kumo",
            "~/.kumo/x",
            "~/.KUMO/x",
            "~/.Kumo",
        ] {
            assert!(bad.parse::<HomePath>().is_err(), "{bad:?}");
        }
        for (path, expected) in [
            ("~/.KUMO/x", "is inside the data repository"),
            ("~/a/../b", "has an empty, '.' or '..' segment"),
            ("~/a\nb", "contains a control character"),
        ] {
            assert!(
                matches!(
                    path.parse::<HomePath>(),
                    Err(Error::InvalidHomePath { reason, .. }) if reason == expected
                ),
                "{path}"
            );
        }
    }

    #[test]
    fn errors_escape_control_characters() {
        let err = "~/a\u{1b}[31m\n".parse::<HomePath>().unwrap_err();
        let shown = err.to_string();
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(shown.contains(r"~/a\u{1b}[31m\n"), "{shown}");
    }

    #[test]
    fn expands_the_tilde() {
        let path: HomePath = "~/.ssh/config".parse().unwrap();
        assert_eq!(path.relative(), ".ssh/config");
        assert_eq!(
            path.expand(Path::new("/home/user")),
            Path::new("/home/user/.ssh/config")
        );
    }
}
