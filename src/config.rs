//! Machine settings: `.git/kumo/config.toml`.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::de::Error as _;
use serde::{Deserialize, Serialize};

use crate::fs::{self, atomic};
use crate::{Error, Result};

const FILE: &str = "config.toml";

/// Longest machine name accepted, in characters.
const MAX_MACHINE_NAME_CHARS: usize = 64;

/// The reason given for a name longer than [`MAX_MACHINE_NAME_CHARS`].
const TOO_LONG: &str = "is longer than 64 characters";

/// The settings of this machine.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub machine: MachineName,
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|source| Error::Parse { file: FILE, source })
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }

    /// `None` when the file does not exist. Text that is not UTF-8 is a parse error.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let Some(bytes) = fs::read_optional(path)? else {
            return Ok(None);
        };
        let text = std::str::from_utf8(&bytes).map_err(|e| Error::Parse {
            file: FILE,
            source: toml::de::Error::custom(e),
        })?;
        Self::from_toml(text).map(Some)
    }

    /// Writes the file with mode 0600. Its directory must already exist.
    pub fn save(&self, path: &Path) -> Result<()> {
        atomic::write_private_following_links(path, self.to_toml()?.as_bytes())
    }
}

/// The name of this machine, written into every commit as `Machine: <name>`. Not empty, at most
/// `MAX_MACHINE_NAME_CHARS` characters, no control characters and no whitespace at either end.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MachineName(String);

impl MachineName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for MachineName {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        let reason = if name.is_empty() {
            Some("is empty")
        } else if name.chars().count() > MAX_MACHINE_NAME_CHARS {
            Some(TOO_LONG)
        } else if name.chars().any(char::is_control) {
            Some("contains a control character")
        } else if name.trim() != name {
            Some("starts or ends with whitespace")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(Error::InvalidMachineName {
                name: name.to_owned(),
                reason,
            }),
            None => Ok(Self(name.to_owned())),
        }
    }
}

impl TryFrom<String> for MachineName {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        name.parse()
    }
}

impl From<MachineName> for String {
    fn from(name: MachineName) -> Self {
        name.0
    }
}

impl fmt::Display for MachineName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::file_mode;

    fn config(machine: &str) -> Config {
        Config {
            machine: machine.parse().unwrap(),
        }
    }

    #[test]
    fn machine_name_rules() {
        assert!(TOO_LONG.contains(&MAX_MACHINE_NAME_CHARS.to_string()));
        let longest = "a".repeat(MAX_MACHINE_NAME_CHARS);
        let longest_hangul = "가".repeat(MAX_MACHINE_NAME_CHARS);
        for ok in [
            "a",
            "My Mac",
            "작업용 맥",
            longest.as_str(),
            longest_hangul.as_str(),
        ] {
            assert!(ok.parse::<MachineName>().is_ok(), "{ok}");
        }
        let too_long = "a".repeat(MAX_MACHINE_NAME_CHARS + 1);
        let too_long_hangul = "가".repeat(MAX_MACHINE_NAME_CHARS + 1);
        for bad in [
            "",
            " a",
            "a ",
            "a\nb",
            "a\tb",
            "a\u{7f}",
            "a\u{85}",
            too_long.as_str(),
            too_long_hangul.as_str(),
        ] {
            assert!(
                matches!(
                    bad.parse::<MachineName>(),
                    Err(Error::InvalidMachineName { .. })
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn error_message_escapes_control_characters() {
        let err = "a\nb".parse::<MachineName>().unwrap_err();
        assert!(err.to_string().contains("a\\nb"), "{err}");
    }

    #[test]
    fn round_trips_its_exact_text() {
        let text = config("a").to_toml().unwrap();
        assert_eq!(text, "machine = \"a\"\n");
        assert_eq!(Config::from_toml(&text).unwrap(), config("a"));
    }

    #[test]
    fn rejects_invalid_config_text() {
        for bad in ["", "machine = \"a\"\nextra = 1\n", "machine = \"\"\n"] {
            assert!(
                matches!(
                    Config::from_toml(bad),
                    Err(Error::Parse {
                        file: "config.toml",
                        ..
                    })
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn loads_and_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), None);
        config("Work Mac").save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), Some(config("Work Mac")));
        assert_eq!(file_mode(&path), 0o600);
    }

    #[test]
    fn load_reports_text_that_is_not_utf8_as_a_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, b"machine = \"\xff\"\n").unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(Error::Parse {
                file: "config.toml",
                ..
            })
        ));
    }
}
