//! `kumo.toml`: the format version and the sealed data key.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::crypto::kdf::{KdfParams, Salt};
use crate::crypto::sealed::{CIPHERTEXT_LEN, SealedKey};
use crate::crypto::{KeyId, b64_decode, b64_encode};
use crate::{Error, Result};

/// The data format this build reads and writes.
pub const FORMAT: i64 = 1;

const FILE: &str = super::META_FILE;

/// Reads `format` from any TOML text, without checking the other fields.
pub fn read_format(text: &str) -> Result<i64> {
    format_of(&parse_table(text)?)
}

fn parse_table(text: &str) -> Result<toml::Table> {
    toml::from_str(text).map_err(|source| Error::Parse { file: FILE, source })
}

fn format_of(table: &toml::Table) -> Result<i64> {
    match table.get("format") {
        Some(toml::Value::Integer(format)) => Ok(*format),
        Some(_) => Err(Error::InvalidMeta("format is not an integer")),
        None => Err(Error::InvalidMeta("format is missing")),
    }
}

/// The contents of `kumo.toml`. The sealed key is absent until the first encrypted entry is added.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Meta {
    pub sealed_key: Option<SealedKey>,
}

impl Meta {
    /// Reads and parses `kumo.toml` in the work tree `data_repo`.
    pub fn load(data_repo: &Path) -> Result<Self> {
        let path = data_repo.join(FILE);
        let bytes = std::fs::read(&path).map_err(Error::io("read", &path))?;
        Self::from_toml_bytes(&bytes)
    }

    /// [`Meta::from_toml`] on file contents, which must be UTF-8.
    pub fn from_toml_bytes(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidMeta("not UTF-8"))?;
        Self::from_toml(text)
    }

    pub fn from_toml(text: &str) -> Result<Self> {
        let table = parse_table(text)?;
        let format = format_of(&table)?;
        if format != FORMAT {
            return Err(Error::UnsupportedFormat { found: format });
        }
        let raw: MetaToml = table
            .try_into()
            .map_err(|source| Error::Parse { file: FILE, source })?;
        let sealed_key = raw.sealed_key.map(SealedKey::try_from).transpose()?;
        Ok(Self { sealed_key })
    }

    pub fn to_toml(&self) -> Result<String> {
        let raw = MetaToml {
            format: FORMAT,
            sealed_key: self.sealed_key.as_ref().map(SealedKeyToml::from),
        };
        Ok(toml::to_string(&raw)?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MetaToml {
    format: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed_key: Option<SealedKeyToml>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SealedKeyToml {
    key_id: B64<16>,
    nonce: B64<12>,
    ciphertext: B64<CIPHERTEXT_LEN>,
    scrypt: ScryptToml,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScryptToml {
    log_n: u8,
    r: u32,
    p: u32,
    salt: B64<32>,
}

impl TryFrom<SealedKeyToml> for SealedKey {
    type Error = Error;

    fn try_from(raw: SealedKeyToml) -> Result<Self> {
        Ok(Self {
            key_id: KeyId::from_bytes(raw.key_id.0),
            params: KdfParams::new(raw.scrypt.log_n, raw.scrypt.r, raw.scrypt.p)?,
            salt: Salt::from_bytes(raw.scrypt.salt.0),
            nonce: raw.nonce.0,
            ciphertext: raw.ciphertext.0,
        })
    }
}

impl From<&SealedKey> for SealedKeyToml {
    fn from(sealed: &SealedKey) -> Self {
        Self {
            key_id: B64(*sealed.key_id.as_bytes()),
            nonce: B64(sealed.nonce),
            ciphertext: B64(sealed.ciphertext),
            scrypt: ScryptToml {
                log_n: sealed.params.log_n(),
                r: sealed.params.r(),
                p: sealed.params.p(),
                salt: B64(*sealed.salt.as_bytes()),
            },
        }
    }
}

/// Exactly `N` bytes, written as canonical standard base64.
struct B64<const N: usize>([u8; N]);

impl<const N: usize> Serialize for B64<N> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&b64_encode(&self.0))
    }
}

impl<'de, const N: usize> Deserialize<'de> for B64<N> {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        b64_decode(&text)
            .and_then(|bytes| <[u8; N]>::try_from(bytes).ok())
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom(format!("expected {N} bytes of base64")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::SecretString;
    use crate::crypto::kdf::test_params;

    fn with_sealed_key() -> Meta {
        let (sealed, _) = SealedKey::create(&SecretString::from("p"), test_params()).unwrap();
        Meta {
            sealed_key: Some(sealed),
        }
    }

    #[test]
    fn round_trips_with_and_without_sealed_key() {
        let empty = Meta::default();
        assert_eq!(empty.to_toml().unwrap(), "format = 1\n");
        assert_eq!(Meta::from_toml(&empty.to_toml().unwrap()).unwrap(), empty);

        let meta = with_sealed_key();
        let text = meta.to_toml().unwrap();
        assert!(
            text.contains("[sealed_key]\nkey_id = ")
                && text.contains("\nciphertext = ")
                && text.contains("[sealed_key.scrypt]"),
            "{text}"
        );
        assert_eq!(Meta::from_toml(&text).unwrap(), meta);
    }

    #[test]
    fn load_reads_kumo_toml_in_the_work_tree() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Meta::load(dir.path()),
            Err(Error::Io { action: "read", .. })
        ));
        std::fs::write(dir.path().join("kumo.toml"), "format = 1\n").unwrap();
        assert_eq!(Meta::load(dir.path()).unwrap(), Meta::default());
    }

    #[test]
    fn from_toml_bytes_needs_utf8() {
        assert_eq!(
            Meta::from_toml_bytes(b"format = 1\n").unwrap(),
            Meta::default()
        );
        assert!(matches!(
            Meta::from_toml_bytes(b"format = 1\n# \xff\n"),
            Err(Error::InvalidMeta("not UTF-8"))
        ));
    }

    #[test]
    fn newer_format_is_reported_before_other_errors() {
        let err = Meta::from_toml("format = 99\nfuture = true\n").unwrap_err();
        assert!(matches!(err, Error::UnsupportedFormat { found: 99 }));
    }

    #[test]
    fn other_formats_are_unsupported_with_a_hint() {
        for format in [0, 2] {
            let err = Meta::from_toml(&format!("format = {format}\n")).unwrap_err();
            assert!(
                matches!(err, Error::UnsupportedFormat { found } if found == format),
                "{format}"
            );
            assert!(err.to_string().contains("update kumo"), "{err}");
        }
    }

    #[test]
    fn read_format_ignores_other_fields() {
        let text = "format = 99\nfuture = true\n[new_table]\nx = 1\n";
        assert_eq!(read_format(text).unwrap(), 99);
    }

    #[test]
    fn rejects_bad_files() {
        assert!(matches!(Meta::from_toml(""), Err(Error::InvalidMeta(_))));
        assert!(matches!(
            Meta::from_toml("format = \"1\"\n"),
            Err(Error::InvalidMeta(_))
        ));
        assert!(matches!(
            Meta::from_toml("format = 1\nextra = 1\n"),
            Err(Error::Parse { .. })
        ));

        let text = with_sealed_key().to_toml().unwrap();
        for field in ["key_id", "nonce", "ciphertext", "salt"] {
            let prefix = format!("\n{field} = \"");
            assert!(text.contains(&prefix), "{field}");
            let longer = text.replacen(&prefix, &format!("{prefix}AAAA"), 1);
            assert!(
                matches!(Meta::from_toml(&longer), Err(Error::Parse { .. })),
                "{field}"
            );
        }
        let unknown_in_key = text.replacen("[sealed_key]\n", "[sealed_key]\nextra = 1\n", 1);
        assert!(matches!(
            Meta::from_toml(&unknown_in_key),
            Err(Error::Parse { .. })
        ));
        let unknown_in_scrypt = text.replacen(
            "[sealed_key.scrypt]\n",
            "[sealed_key.scrypt]\nextra = 1\n",
            1,
        );
        assert!(matches!(
            Meta::from_toml(&unknown_in_scrypt),
            Err(Error::Parse { .. })
        ));
        let old_table = text.replace("[sealed_key", "[key");
        assert!(matches!(
            Meta::from_toml(&old_table),
            Err(Error::Parse { .. })
        ));
        let no_scrypt = text.split("[sealed_key.scrypt]").next().unwrap();
        assert!(matches!(
            Meta::from_toml(no_scrypt),
            Err(Error::Parse { .. })
        ));
        let weak = text.replace("log_n = 4", "log_n = 0");
        assert!(matches!(
            Meta::from_toml(&weak),
            Err(Error::InvalidKdfParams { .. })
        ));
    }
}
