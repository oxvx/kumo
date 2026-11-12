//! One tracked file: `entries/<id>.toml`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::crypto::random;
use crate::data::syntax::{Secrets, Syntax};
use crate::{Error, Result};

/// Names an entry: 6 random bytes written as 12 lowercase hex digits. Both `entries/<id>.toml`
/// and `store/<id>` use it as their file name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EntryId([u8; 6]);

impl EntryId {
    pub fn generate() -> Result<Self> {
        Ok(Self(random()?))
    }
}

impl FromStr for EntryId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let invalid = || Error::InvalidEntryId(s.to_owned());
        let digits = s.as_bytes();
        if digits.len() != 12 {
            return Err(invalid());
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        let mut bytes = [0u8; 6];
        let (pairs, _) = digits.as_chunks::<2>();
        for (byte, pair) in bytes.iter_mut().zip(pairs) {
            *byte = (nibble(pair[0]).ok_or_else(invalid)? << 4)
                | nibble(pair[1]).ok_or_else(invalid)?;
        }
        Ok(Self(bytes))
    }
}

impl TryFrom<String> for EntryId {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl fmt::Display for EntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl From<EntryId> for String {
    fn from(id: EntryId) -> Self {
        id.to_string()
    }
}

/// A path under the home directory in `~/...` form.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HomePath(String);

impl HomePath {
    /// The part after `~/`.
    pub fn relative(&self) -> &str {
        &self.0[2..]
    }
}

impl FromStr for HomePath {
    type Err = Error;

    fn from_str(path: &str) -> Result<Self> {
        let reason = match path.strip_prefix("~/") {
            None => Some("must start with ~/"),
            Some(rest) if rest.contains('\0') => Some("contains NUL"),
            Some(rest) if rest.split('/').any(|s| matches!(s, "" | "." | "..")) => {
                Some("has an empty, '.' or '..' segment")
            }
            Some(rest)
                if rest
                    .split('/')
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case(".kumo")) =>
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

/// Unix permission bits, at most `0777`. Written as 4 octal digits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Permissions(u16);

impl Permissions {
    pub fn new(mode: u16) -> Result<Self> {
        if mode > 0o777 {
            return Err(Error::InvalidPermissions(format!("{mode:o}")));
        }
        Ok(Self(mode))
    }

    pub fn mode(&self) -> u16 {
        self.0
    }
}

impl FromStr for Permissions {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let invalid = || Error::InvalidPermissions(s.to_owned());
        if !(3..=4).contains(&s.len()) || !s.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return Err(invalid());
        }
        let mode = u16::from_str_radix(s, 8).map_err(|_| invalid())?;
        Self::new(mode).map_err(|_| invalid())
    }
}

impl TryFrom<String> for Permissions {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<Permissions> for String {
    fn from(p: Permissions) -> Self {
        p.to_string()
    }
}

impl fmt::Display for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04o}", self.0)
    }
}

/// What part of a file is encrypted in its store.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Encryption {
    None,
    Values(Secrets),
    File,
}

/// A tracked file. The id is the file name, not part of the content.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(try_from = "EntryToml", into = "EntryToml")]
pub struct Entry {
    pub path: HomePath,
    pub permissions: Permissions,
    pub encryption: Encryption,
}

impl Entry {
    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|source| Error::Parse {
            file: "entry",
            source,
        })
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum EncryptionName {
    None,
    Values,
    File,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryToml {
    path: HomePath,
    permissions: Permissions,
    encryption: EncryptionName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    syntax: Option<Syntax>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secrets: Option<Vec<String>>,
}

impl TryFrom<EntryToml> for Entry {
    type Error = Error;

    fn try_from(raw: EntryToml) -> Result<Self> {
        let encryption = match (raw.encryption, raw.syntax, raw.secrets) {
            (EncryptionName::Values, Some(syntax), Some(names)) => {
                Encryption::Values(Secrets::parse(syntax, names)?)
            }
            (EncryptionName::Values, _, _) => {
                return Err(Error::InvalidEntry(
                    "values encryption needs syntax and secrets",
                ));
            }
            (_, Some(_), _) | (_, _, Some(_)) => {
                return Err(Error::InvalidEntry(
                    "syntax and secrets are only for values encryption",
                ));
            }
            (EncryptionName::None, None, None) => Encryption::None,
            (EncryptionName::File, None, None) => Encryption::File,
        };
        Ok(Self {
            path: raw.path,
            permissions: raw.permissions,
            encryption,
        })
    }
}

impl From<Entry> for EntryToml {
    fn from(entry: Entry) -> Self {
        let (encryption, syntax, secrets) = match entry.encryption {
            Encryption::None => (EncryptionName::None, None, None),
            Encryption::Values(secrets) => (
                EncryptionName::Values,
                Some(secrets.syntax()),
                Some(secrets.into_names()),
            ),
            Encryption::File => (EncryptionName::File, None, None),
        };
        Self {
            path: entry.path,
            permissions: entry.permissions,
            encryption,
            syntax,
            secrets,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_id_parses_only_lowercase_hex() {
        let id: EntryId = "00ff10a0b0c0".parse().unwrap();
        assert_eq!(id.to_string(), "00ff10a0b0c0");
        for bad in [
            "00FF10A0B0C0",
            "00ff10a0b0c",
            "00ff10a0b0c0a",
            "00ff10a0b0cg",
            "",
        ] {
            assert!(bad.parse::<EntryId>().is_err(), "{bad}");
        }
        let generated = EntryId::generate().unwrap();
        assert_eq!(generated.to_string().parse::<EntryId>().unwrap(), generated);
    }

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
            "~/a\0b",
            "~/.kumo",
            "~/.kumo/x",
            "~/.KUMO/x",
            "~/.Kumo",
        ] {
            assert!(bad.parse::<HomePath>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "~/.ssh/config".parse::<HomePath>().unwrap().relative(),
            ".ssh/config"
        );
    }

    #[test]
    fn permissions_rules() {
        assert_eq!("644".parse::<Permissions>().unwrap().to_string(), "0644");
        assert_eq!("0600".parse::<Permissions>().unwrap().mode(), 0o600);
        for bad in ["0888", "12", "01777", "4755", "0o644", "+644", ""] {
            assert!(bad.parse::<Permissions>().is_err(), "{bad}");
        }
        assert!(Permissions::new(0o1000).is_err());
    }

    fn entry(encryption: Encryption) -> Entry {
        Entry {
            path: "~/.config/app/.env".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption,
        }
    }

    fn dotenv(names: &[&str]) -> Encryption {
        let names = names.iter().map(|&n| n.to_owned()).collect();
        Encryption::Values(Secrets::parse(Syntax::Dotenv, names).unwrap())
    }

    #[test]
    fn round_trips_every_encryption() {
        for encryption in [Encryption::None, Encryption::File, dotenv(&["B", "A"])] {
            let e = entry(encryption);
            assert_eq!(Entry::from_toml(&e.to_toml().unwrap()).unwrap(), e);
        }
    }

    #[test]
    fn writes_the_documented_fields() {
        assert_eq!(
            entry(dotenv(&["B", "A"])).to_toml().unwrap(),
            "path = \"~/.config/app/.env\"\npermissions = \"0600\"\nencryption = \"values\"\nsyntax = \"dotenv\"\nsecrets = [\"A\", \"B\"]\n"
        );
        assert_eq!(
            entry(Encryption::None).to_toml().unwrap(),
            "path = \"~/.config/app/.env\"\npermissions = \"0600\"\nencryption = \"none\"\n"
        );
    }

    #[test]
    fn rejects_invalid_entries() {
        let base = "path = \"~/.env\"\npermissions = \"0600\"\n";
        for bad in [
            "encryption = \"values\"\nsyntax = \"json\"\nsecrets = [\"A\"]\n",
            "encryption = \"values\"\nsyntax = \"Dotenv\"\nsecrets = [\"A\"]\n",
            "encryption = \"values\"\nsyntax = \"dotenv\"\nsecret_vars = [\"A\"]\n",
            "encryption = \"whole\"\n",
            "encryption = \"file\"\nextra = 1\n",
            "mode = \"file\"\n",
        ] {
            assert!(Entry::from_toml(&format!("{base}{bad}")).is_err(), "{bad}");
        }
        for bad in [
            "path = \"/etc/hosts\"\npermissions = \"0644\"\nencryption = \"file\"\n",
            "source = \"~/.env\"\npermissions = \"0644\"\nencryption = \"file\"\n",
        ] {
            assert!(Entry::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_invalid_field_combinations() {
        const NEEDS: &str = "values encryption needs syntax and secrets";
        const ONLY_VALUES: &str = "syntax and secrets are only for values encryption";
        const EMPTY: &str = "secrets is empty";
        let check = |fields: &str| {
            let text = format!("path = \"~/.env\"\npermissions = \"0600\"\n{fields}");
            Entry::try_from(toml::from_str::<EntryToml>(&text).unwrap())
        };
        for (fields, expected) in [
            ("encryption = \"values\"\n", NEEDS),
            ("encryption = \"values\"\nsecrets = [\"A\"]\n", NEEDS),
            ("encryption = \"values\"\nsyntax = \"dotenv\"\n", NEEDS),
            ("encryption = \"file\"\nsecrets = [\"A\"]\n", ONLY_VALUES),
            ("encryption = \"file\"\nsyntax = \"dotenv\"\n", ONLY_VALUES),
            (
                "encryption = \"none\"\nsyntax = \"dotenv\"\nsecrets = [\"A\"]\n",
                ONLY_VALUES,
            ),
            (
                "encryption = \"values\"\nsyntax = \"dotenv\"\nsecrets = []\n",
                EMPTY,
            ),
        ] {
            assert!(
                matches!(check(fields), Err(Error::InvalidEntry(msg)) if msg == expected),
                "{fields}"
            );
        }
        assert!(matches!(
            check("encryption = \"values\"\nsyntax = \"dotenv\"\nsecrets = [\"A\", \"A\"]\n"),
            Err(Error::DuplicateSecret(_))
        ));
        assert!(matches!(
            check("encryption = \"values\"\nsyntax = \"dotenv\"\nsecrets = [\"1A\"]\n"),
            Err(Error::InvalidVarName(_))
        ));
    }
}
