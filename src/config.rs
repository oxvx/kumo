//! Machine settings: `.git/kumo/config.toml`.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::env::Paths;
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
    /// The colors of the screens; `None` when none has been chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Appearance>,
}

/// The colors kumo draws its screens in.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Fixed colors for a dark terminal background.
    Dark,
    /// Fixed colors for a light terminal background.
    Light,
    /// The terminal's own default colors, its six normal accent colors and text modifiers.
    Terminal,
}

impl Config {
    /// Bytes that are not UTF-8 TOML are an [`Error::Parse`].
    pub fn from_toml(bytes: &[u8]) -> Result<Self> {
        toml::from_slice(bytes).map_err(|source| Error::Parse {
            file: FILE.to_owned(),
            source,
        })
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }

    /// `None` when the file does not exist.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        fs::read_optional(path)?
            .map(|bytes| Self::from_toml(&bytes))
            .transpose()
    }

    /// Writes [`Paths::config`] with mode 0600. Its directory must already exist.
    pub fn save(&self, paths: &Paths) -> Result<()> {
        let toml = self.to_toml()?;
        atomic::write_private_following_links(&paths.config, toml.as_bytes(), &paths.tmp)
    }
}

/// The name of this machine, written into every commit as `Machine: <name>`. Not empty, at most 64
/// characters, no control characters and no whitespace at either end.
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
    use proptest::prelude::*;

    use super::*;
    use crate::fs::file_mode;

    fn config(machine: &str) -> Config {
        Config {
            machine: machine.parse().unwrap(),
            theme: None,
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
        assert!(err.to_string().contains("control character"), "{err}");
    }

    #[test]
    fn round_trips_its_exact_text() {
        let text = config("a").to_toml().unwrap();
        assert_eq!(text, "machine = \"a\"\n");
        assert_eq!(Config::from_toml(text.as_bytes()).unwrap(), config("a"));
    }

    #[test]
    fn round_trips_its_exact_text_with_a_theme() {
        let with_theme = Config {
            theme: Some(Appearance::Light),
            ..config("a")
        };
        let text = with_theme.to_toml().unwrap();
        assert_eq!(text, "machine = \"a\"\ntheme = \"light\"\n");
        assert_eq!(Config::from_toml(text.as_bytes()).unwrap(), with_theme);
    }

    #[test]
    fn reads_each_theme_name() {
        for (name, appearance) in [
            ("dark", Appearance::Dark),
            ("light", Appearance::Light),
            ("terminal", Appearance::Terminal),
        ] {
            let text = format!("machine = \"a\"\ntheme = \"{name}\"\n");
            assert_eq!(
                Config::from_toml(text.as_bytes()).unwrap().theme,
                Some(appearance)
            );
        }
    }

    #[test]
    fn a_file_without_a_theme_has_none() {
        let config = Config::from_toml(b"machine = \"a\"\n").unwrap();
        assert_eq!(config.theme, None);
    }

    #[test]
    fn rejects_invalid_config_text() {
        for bad in [
            &b""[..],
            b"machine = \"a\"\nextra = 1\n",
            b"machine = \"\"\n",
            b"machine = \"\xff\"\n",
            b"machine = \"a\"\ntheme = \"blue\"\n",
            b"machine = \"a\"\ntheme = 1\n",
            b"machine = \"a\"\ntheme = \"Light\"\n",
        ] {
            assert!(
                matches!(
                    Config::from_toml(bad),
                    Err(Error::Parse { file, .. }) if file == "config.toml"
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn loads_and_saves() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        std::fs::create_dir_all(&paths.machine_dir).unwrap();
        assert_eq!(Config::load(&paths.config).unwrap(), None);
        config("Work Mac").save(&paths).unwrap();
        let loaded = Config::load(&paths.config).unwrap();
        assert_eq!(loaded, Some(config("Work Mac")));
        assert_eq!(file_mode(&paths.config), 0o600);
    }

    #[test]
    fn load_reports_text_that_is_not_utf8_as_a_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, b"machine = \"\xff\"\n").unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(Error::Parse { file, .. }) if file == "config.toml"
        ));
    }

    /// Mostly whitespace, control, invisible, quoting and escape characters.
    fn odd_char() -> impl Strategy<Value = char> {
        let listed = prop::sample::select(vec![
            ' ', '\t', '\0', '\u{7f}', '\u{85}', '\u{9f}', '\u{a0}', '\u{1680}', '\u{2000}',
            '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{200b}',
            '\u{200f}', '\u{feff}', '\'', '’', '"', '\\',
        ]);
        prop_oneof![8 => listed, 1 => any::<char>()]
    }

    /// One repeated character, up to two of them replaced by an odd one, often at an end. The
    /// length is near one of the limits.
    fn name_chars() -> impl Strategy<Value = Vec<char>> {
        let position = prop_oneof![Just(0), Just(usize::MAX), 0..MAX_MACHINE_NAME_CHARS];
        let near_longest = MAX_MACHINE_NAME_CHARS - 2..=MAX_MACHINE_NAME_CHARS + 2;
        (
            prop::sample::select(vec!['a', '가', '😀']),
            prop_oneof![0..4_usize, near_longest],
            prop::collection::vec((position, odd_char()), 0..3),
        )
            .prop_map(|(repeated, len, replaced)| {
                let mut chars = vec![repeated; len];
                if let Some(last) = len.checked_sub(1) {
                    for (at, odd) in replaced {
                        chars[at.min(last)] = odd;
                    }
                }
                chars
            })
    }

    /// The rules of [`MachineName`], with the characters they name written out.
    fn follows_the_rules(name: &[char]) -> bool {
        let is_control = |c: &char| matches!(c, '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}');
        // Without the whitespace that is also a control character.
        let is_space = |c: &char| {
            " \u{a0}\u{1680}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}".contains(*c)
                || ('\u{2000}'..='\u{200a}').contains(c)
        };
        (1..=MAX_MACHINE_NAME_CHARS).contains(&name.len())
            && !name.iter().any(is_control)
            && !name.first().is_some_and(is_space)
            && !name.last().is_some_and(is_space)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn a_machine_name_is_accepted_exactly_when_it_follows_the_rules(chars in name_chars()) {
            let name: String = chars.iter().collect();
            let parsed = name.parse::<MachineName>();
            prop_assert_eq!(parsed.is_ok(), follows_the_rules(&chars), "{:?}", name);
            if let Ok(machine) = parsed {
                prop_assert_eq!(machine.as_str(), name);
                let config = Config { machine, theme: None };
                let text = config.to_toml().unwrap();
                prop_assert_eq!(Config::from_toml(text.as_bytes()).unwrap(), config);
            }
        }
    }
}
