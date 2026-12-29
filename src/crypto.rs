//! Key types, content hashes and the primitives shared by the sealed key and store encryption.
//!
//! Every function here takes associated data as plain bytes; callers decide what it binds to.

pub(crate) mod file;
pub mod kdf;
pub(crate) mod mac;
pub mod sealed;
pub(crate) mod values;

use std::fmt::{self, Write as _};
use std::str::FromStr;

use aes_gcm_siv::aead::{Aead, KeyInit, Payload};
use aes_gcm_siv::{Aes256GcmSiv, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub use secrecy::SecretString;

use crate::{Error, Result};

/// Nonce for store encryption. Store encryption is deterministic: the same key, AAD and plaintext
/// give the same ciphertext.
pub(crate) const FIXED_NONCE: [u8; 12] = [0; 12];

/// Length of the AES-GCM-SIV tag appended to every ciphertext.
pub(crate) const TAG_LEN: usize = 16;

const FILE_INFO: &[u8] = b"kumo-v1 file";
const VALUES_INFO: &[u8] = b"kumo-v1 values";
const MAC_INFO: &[u8] = b"kumo-v1 mac";

/// The random key that encrypts every store in a data repository.
pub struct DataKey(Zeroizing<[u8; 32]>);

impl DataKey {
    pub(crate) fn generate() -> Result<Self> {
        Ok(Self(Zeroizing::new(random()?)))
    }

    pub(crate) fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for DataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DataKey(..)")
    }
}

/// Identifies a data key. Stored in plaintext in `kumo.toml`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyId([u8; 16]);

impl KeyId {
    pub(crate) fn generate() -> Result<Self> {
        Ok(Self(random()?))
    }

    pub(crate) fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// The store keys derived from a [`DataKey`]: file and values encryption, and the MAC.
pub struct StoreKeys {
    file: Zeroizing<[u8; 32]>,
    values: Zeroizing<[u8; 32]>,
    mac: Zeroizing<[u8; 32]>,
}

impl StoreKeys {
    pub fn derive(data_key: &DataKey) -> Self {
        let hkdf = Hkdf::<Sha256>::new(None, data_key.as_bytes());
        let expand = |info: &[u8]| {
            let mut out = Zeroizing::new([0u8; 32]);
            hkdf.expand(info, out.as_mut_slice())
                .expect("32 bytes is a valid HKDF-SHA256 output length");
            out
        };
        Self {
            file: expand(FILE_INFO),
            values: expand(VALUES_INFO),
            mac: expand(MAC_INFO),
        }
    }

    pub(crate) fn file(&self) -> &[u8; 32] {
        &self.file
    }

    pub(crate) fn values(&self) -> &[u8; 32] {
        &self.values
    }

    pub(crate) fn mac(&self) -> &[u8; 32] {
        &self.mac
    }
}

impl fmt::Debug for StoreKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StoreKeys(..)")
    }
}

/// SHA-256 of a file's decoded content. Written as 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    pub fn of(content: &[u8]) -> Self {
        Self(Sha256::digest(content).into())
    }
}

impl FromStr for ContentHash {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        hex_decode(s)
            .map(Self)
            .ok_or_else(|| Error::InvalidContentHash(s.to_owned()))
    }
}

impl TryFrom<String> for ContentHash {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<ContentHash> for String {
    fn from(hash: ContentHash) -> Self {
        hash.to_string()
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex_encode(&self.0))
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentHash({self})")
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Decodes exactly `2 * N` lowercase hex digits.
pub(crate) fn hex_decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut bytes = [0u8; N];
    let (pairs, _) = digits.as_chunks::<2>();
    for (byte, pair) in bytes.iter_mut().zip(pairs) {
        *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(bytes)
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(Error::Random)?;
    Ok(bytes)
}

pub(crate) fn b64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Decodes standard padded base64, accepting only the one canonical spelling of each value.
pub(crate) fn b64_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(text).ok()?;
    (STANDARD.encode(&bytes) == text).then_some(bytes)
}

fn cipher(key: &[u8; 32]) -> Aes256GcmSiv {
    Aes256GcmSiv::new_from_slice(key).expect("a 32-byte key fits AES-256")
}

/// AES-256-GCM-SIV encryption. Returns `ciphertext ‖ tag`.
pub(crate) fn siv_encrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    cipher(key)
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::Encrypt)
}

/// Reverses [`siv_encrypt`]. `None` when the input is shorter than a tag or does not
/// authenticate.
pub(crate) fn siv_decrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
) -> Option<Vec<u8>> {
    cipher(key)
        .decrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_is_deterministic_and_separates_keys() {
        let data_key = DataKey::from_bytes([7; 32]);
        let a = StoreKeys::derive(&data_key);
        let b = StoreKeys::derive(&data_key);
        assert_eq!(a.file(), b.file());
        assert_eq!(a.values(), b.values());
        assert_eq!(a.mac(), b.mac());
        assert_ne!(a.file(), a.values());
        assert_ne!(a.file(), a.mac());
        assert_ne!(a.values(), a.mac());
    }

    #[test]
    fn b64_accepts_only_canonical_standard_base64() {
        assert_eq!(b64_decode("AAEC"), Some(vec![0, 1, 2]));
        assert_eq!(b64_decode("AA=="), Some(vec![0]));
        assert_eq!(b64_decode("AA"), None, "missing padding");
        assert_eq!(b64_decode("AB=="), None, "non-zero trailing bits");
        assert_eq!(b64_decode("AA ="), None, "whitespace");
        assert_eq!(b64_decode("AAEC\n"), None, "trailing line break");
        assert_eq!(b64_decode("AAEC\nAAEC"), None, "wrapped lines");
        assert_eq!(b64_decode("-_8="), None, "URL alphabet");
    }

    #[test]
    fn siv_round_trips_and_binds_aad() {
        let key = [1; 32];
        let ciphertext = siv_encrypt(&key, &FIXED_NONCE, b"aad", b"hello").unwrap();
        assert_eq!(ciphertext.len(), 5 + 16);
        assert_eq!(
            siv_decrypt(&key, &FIXED_NONCE, b"aad", &ciphertext).as_deref(),
            Some(&b"hello"[..])
        );
        assert_eq!(siv_decrypt(&key, &FIXED_NONCE, b"other", &ciphertext), None);
        assert_eq!(
            siv_decrypt(&key, &FIXED_NONCE, b"aad", &[0; TAG_LEN]),
            None,
            "a wrong tag of empty content"
        );
        assert_eq!(
            siv_decrypt(&[2; 32], &FIXED_NONCE, b"aad", &ciphertext),
            None
        );
    }

    #[test]
    fn content_hash_is_sha256_in_lowercase_hex() {
        let empty = ContentHash::of(b"");
        assert_eq!(
            empty.to_string(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(empty.to_string().parse::<ContentHash>().unwrap(), empty);
        assert_eq!(
            format!("{empty:?}"),
            "ContentHash(e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855)"
        );
        for bad in [
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855",
            "e3b0c442",
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b85g",
        ] {
            assert!(bad.parse::<ContentHash>().is_err(), "{bad}");
        }
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex_encode(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(hex_decode::<3>("00abff"), Some([0x00, 0xab, 0xff]));
        assert_eq!(hex_decode::<3>("00ABFF"), None);
        assert_eq!(hex_decode::<3>("00abf"), None);
    }

    #[test]
    fn debug_does_not_show_key_bytes() {
        let data_key = DataKey::from_bytes([0xAB; 32]);
        let keys = StoreKeys::derive(&data_key);
        assert_eq!(format!("{data_key:?}"), "DataKey(..)");
        assert_eq!(format!("{keys:?}"), "StoreKeys(..)");
    }
}
