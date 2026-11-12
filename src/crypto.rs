//! Key types and the primitives shared by the sealed key and store encryption.
//!
//! Every function here takes associated data as plain bytes; callers decide what it binds to.

pub(crate) mod file;
pub mod kdf;
pub mod sealed;
pub(crate) mod values;

use std::fmt;

use aes_gcm_siv::aead::{Aead, KeyInit, Payload};
use aes_gcm_siv::{Aes256GcmSiv, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use sha2::Sha256;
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

/// The random key that encrypts every store in a data repository.
pub struct DataKey(Zeroizing<[u8; 32]>);

impl DataKey {
    pub fn generate() -> Result<Self> {
        Ok(Self(Zeroizing::new(random()?)))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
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
    pub fn generate() -> Result<Self> {
        Ok(Self(random()?))
    }

    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// The two store keys (file and values) derived from a [`DataKey`].
pub struct StoreKeys {
    file: Zeroizing<[u8; 32]>,
    values: Zeroizing<[u8; 32]>,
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
        }
    }

    pub(crate) fn file(&self) -> &[u8; 32] {
        &self.file
    }

    pub(crate) fn values(&self) -> &[u8; 32] {
        &self.values
    }
}

impl fmt::Debug for StoreKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StoreKeys(..)")
    }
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
pub(crate) fn siv_seal(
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

/// Reverses [`siv_seal`]. `None` when the input is shorter than a tag or does not authenticate.
pub(crate) fn siv_open(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    sealed: &[u8],
) -> Option<Vec<u8>> {
    cipher(key)
        .decrypt(&Nonce::from(*nonce), Payload { msg: sealed, aad })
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
        assert_ne!(a.file(), a.values());
    }

    #[test]
    fn b64_accepts_only_canonical_standard_base64() {
        assert_eq!(b64_decode("AAEC"), Some(vec![0, 1, 2]));
        assert_eq!(b64_decode("AA=="), Some(vec![0]));
        assert_eq!(b64_decode("AA"), None, "missing padding");
        assert_eq!(b64_decode("AB=="), None, "non-zero trailing bits");
        assert_eq!(b64_decode("AA ="), None, "whitespace");
        assert_eq!(b64_decode("-_8="), None, "URL alphabet");
    }

    #[test]
    fn siv_round_trips_and_binds_aad() {
        let key = [1; 32];
        let sealed = siv_seal(&key, &FIXED_NONCE, b"aad", b"hello").unwrap();
        assert_eq!(sealed.len(), 5 + 16);
        assert_eq!(
            siv_open(&key, &FIXED_NONCE, b"aad", &sealed).as_deref(),
            Some(&b"hello"[..])
        );
        assert_eq!(siv_open(&key, &FIXED_NONCE, b"other", &sealed), None);
        assert_eq!(siv_open(&[2; 32], &FIXED_NONCE, b"aad", &sealed), None);
    }

    #[test]
    fn debug_does_not_show_key_bytes() {
        let data_key = DataKey::from_bytes([0xAB; 32]);
        let keys = StoreKeys::derive(&data_key);
        assert_eq!(format!("{data_key:?}"), "DataKey(..)");
        assert_eq!(format!("{keys:?}"), "StoreKeys(..)");
    }
}
