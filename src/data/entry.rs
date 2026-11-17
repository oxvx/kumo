//! One tracked file: `entries/<id>.toml`.

use std::collections::BTreeMap;
use std::fmt;
use std::io::ErrorKind;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::crypto::{hex_decode, hex_encode, random};
use crate::data::syntax::{Secrets, Syntax};
use crate::fs::Permissions;
use crate::fs::home::HomePath;
use crate::{Error, Result};

/// Names an entry: 6 random bytes written as 12 lowercase hex digits. Both `entries/<id>.toml`
/// and `store/<id>` use it as their file name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
        hex_decode(s)
            .map(Self)
            .ok_or_else(|| Error::InvalidEntryId(s.to_owned()))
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
        f.write_str(&hex_encode(&self.0))
    }
}

impl fmt::Debug for EntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EntryId({self})")
    }
}

impl From<EntryId> for String {
    fn from(id: EntryId) -> Self {
        id.to_string()
    }
}

/// What part of a file is encrypted in its store.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Encryption {
    None,
    Values(Secrets),
    File,
}

impl Encryption {
    /// The name written in `entries/<id>.toml` and authenticated by stores.
    pub fn name(&self) -> &'static str {
        EncryptionName::of(self).as_str()
    }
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
    /// Parses the entry file of `id`. Bytes that are not UTF-8 TOML are an [`Error::Parse`] naming
    /// `entries/<id>.toml`.
    pub fn from_toml(id: EntryId, bytes: &[u8]) -> Result<Self> {
        toml::from_slice(bytes).map_err(|source| Error::Parse {
            file: super::entry_file(id),
            source,
        })
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }
}

/// Reads the entries directory `dir`, in which every item must be a regular `<id>.toml` file. A
/// missing directory has no entries; anything else at `dir`, even a symlink to a directory, is an
/// error. A file that cannot be read is an [`Error::Io`]; one that is not UTF-8 TOML is an
/// [`Error::Parse`] naming it.
pub fn load_entries(dir: &Path) -> Result<BTreeMap<EntryId, Entry>> {
    match std::fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(Error::io("list", dir)(ErrorKind::NotADirectory.into())),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(Error::io("inspect", dir)(e)),
    }
    let mut entries = BTreeMap::new();
    for item in std::fs::read_dir(dir).map_err(Error::io("list", dir))? {
        let item = item.map_err(Error::io("list", dir))?;
        let path = item.path();
        let id = id_from_file_name(&item.file_name().to_string_lossy())?;
        let file_type = item.file_type().map_err(Error::io("inspect", &path))?;
        if !file_type.is_file() {
            return Err(Error::NotAFile { path });
        }
        let bytes = std::fs::read(&path).map_err(Error::io("read", &path))?;
        entries.insert(id, Entry::from_toml(id, &bytes)?);
    }
    Ok(entries)
}

/// The id in an entry file name, `<id>.toml`.
pub fn id_from_file_name(name: &str) -> Result<EntryId> {
    name.strip_suffix(".toml")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| Error::InvalidEntryFileName(name.to_owned()))
}

/// The `encryption` field of an entry file.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "&'static str")]
enum EncryptionName {
    None,
    Values,
    File,
}

impl EncryptionName {
    const ALL: [Self; 3] = [Self::None, Self::Values, Self::File];

    fn of(encryption: &Encryption) -> Self {
        match encryption {
            Encryption::None => Self::None,
            Encryption::Values(_) => Self::Values,
            Encryption::File => Self::File,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Values => "values",
            Self::File => "file",
        }
    }
}

impl TryFrom<String> for EncryptionName {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|encryption| encryption.as_str() == name)
            .ok_or(Error::InvalidEntry("unknown encryption"))
    }
}

impl From<EncryptionName> for &'static str {
    fn from(name: EncryptionName) -> Self {
        name.as_str()
    }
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
            (EncryptionName::Values, Some(syntax), Some(identifiers)) => {
                Encryption::Values(Secrets::new(syntax, identifiers)?)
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
        let (syntax, secrets) = match &entry.encryption {
            Encryption::Values(secrets) => (
                Some(secrets.syntax()),
                Some(
                    secrets
                        .identifiers()
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                ),
            ),
            Encryption::None | Encryption::File => (None, None),
        };
        Self {
            encryption: EncryptionName::of(&entry.encryption),
            path: entry.path,
            permissions: entry.permissions,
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
        assert_eq!(format!("{id:?}"), "EntryId(00ff10a0b0c0)");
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
    fn entry_file_names_are_the_id_and_toml() {
        assert_eq!(
            id_from_file_name("00ff10a0b0c0.toml").unwrap(),
            "00ff10a0b0c0".parse().unwrap()
        );
        for bad in [
            "00ff10a0b0c0",
            "00ff10a0b0c0.TOML",
            "00FF10A0B0C0.toml",
            ".toml",
        ] {
            assert!(
                matches!(id_from_file_name(bad), Err(Error::InvalidEntryFileName(n)) if n == bad),
                "{bad}"
            );
        }
    }

    const ID_FILE: &str = "entries/00ff10a0b0c0.toml";

    fn id() -> EntryId {
        "00ff10a0b0c0".parse().unwrap()
    }

    fn entry(encryption: Encryption) -> Entry {
        Entry {
            path: "~/.config/app/.env".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption,
        }
    }

    fn dotenv(identifiers: &[&str]) -> Encryption {
        let identifiers = identifiers.iter().map(|&i| i.to_owned()).collect();
        Encryption::Values(Secrets::new(Syntax::Dotenv, identifiers).unwrap())
    }

    #[test]
    fn round_trips_every_encryption() {
        for encryption in [Encryption::None, Encryption::File, dotenv(&["B", "A"])] {
            let e = entry(encryption);
            let text = e.to_toml().unwrap();
            assert!(
                text.contains(&format!("encryption = \"{}\"", e.encryption.name())),
                "{text}"
            );
            assert_eq!(Entry::from_toml(id(), text.as_bytes()).unwrap(), e);
        }
    }

    #[test]
    fn writes_the_fields_in_order() {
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
            assert!(
                matches!(
                    Entry::from_toml(id(), format!("{base}{bad}").as_bytes()),
                    Err(Error::Parse { file, .. }) if file == ID_FILE
                ),
                "{bad}"
            );
        }
        for bad in [
            "path = \"/etc/hosts\"\npermissions = \"0644\"\nencryption = \"file\"\n",
            "source = \"~/.env\"\npermissions = \"0644\"\nencryption = \"file\"\n",
            "path = \"~/.env\"\npermissions = \"0888\"\nencryption = \"file\"\n",
            "path = \"~/.env\"\npermissions = 600\nencryption = \"file\"\n",
        ] {
            assert!(
                matches!(
                    Entry::from_toml(id(), bad.as_bytes()),
                    Err(Error::Parse { file, .. }) if file == ID_FILE
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn load_names_an_entry_file_that_is_not_utf8() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("entries");
        std::fs::create_dir(&dir).unwrap();
        let text = entry(Encryption::File).to_toml().unwrap();
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(b"# \xff\n");
        std::fs::write(dir.join(format!("{}.toml", id())), bytes).unwrap();
        let err = load_entries(&dir).unwrap_err();
        assert!(
            matches!(&err, Error::Parse { file, .. } if file == ID_FILE),
            "{err:?}"
        );
        assert_eq!(err.to_string(), format!("cannot parse {ID_FILE}"));
    }

    #[test]
    fn loads_every_entry_file() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("entries");
        assert!(load_entries(&dir).unwrap().is_empty());

        std::fs::create_dir(&dir).unwrap();
        let e = entry(Encryption::File);
        std::fs::write(dir.join("00ff10a0b0c0.toml"), e.to_toml().unwrap()).unwrap();
        let loaded = load_entries(&dir).unwrap();
        assert_eq!(
            loaded.into_iter().collect::<Vec<_>>(),
            [("00ff10a0b0c0".parse().unwrap(), e)]
        );
    }

    #[test]
    fn rejects_odd_entry_files() {
        let text = entry(Encryption::File).to_toml().unwrap();
        for name in ["README", "00FF10A0B0C0.toml"] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("entries");
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join(name), &text).unwrap();
            assert!(
                matches!(load_entries(&dir), Err(Error::InvalidEntryFileName(n)) if n == name),
                "{name}"
            );
        }

        for linked in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("entries");
            std::fs::create_dir(&dir).unwrap();
            let item = dir.join("00ff10a0b0c0.toml");
            if linked {
                std::fs::write(root.path().join("real.toml"), &text).unwrap();
                std::os::unix::fs::symlink("../real.toml", &item).unwrap();
            } else {
                std::fs::create_dir(&item).unwrap();
            }
            assert!(
                matches!(load_entries(&dir), Err(Error::NotAFile { .. })),
                "{linked}"
            );
        }

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("real")).unwrap();
        std::os::unix::fs::symlink("real", root.path().join("entries")).unwrap();
        assert!(matches!(
            load_entries(&root.path().join("entries")),
            Err(Error::Io { action: "list", .. })
        ));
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
