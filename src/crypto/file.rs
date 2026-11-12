//! File encryption: `HEADER ‖ ciphertext ‖ tag`.

use crate::crypto::{FIXED_NONCE, StoreKeys, siv_open, siv_seal};
use crate::{Error, Result};

/// Marks a store encrypted as a whole file.
pub(crate) const HEADER: &[u8; 6] = b"KUMO1\0";

pub fn seal(keys: &StoreKeys, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    let sealed = siv_seal(keys.file(), &FIXED_NONCE, aad, plaintext)?;
    Ok([HEADER, sealed.as_slice()].concat())
}

/// Fails with [`Error::EncryptionMismatch`] without the header, and [`Error::CorruptStore`] when
/// the rest does not authenticate.
pub fn open(keys: &StoreKeys, aad: &[u8], stored: &[u8]) -> Result<Vec<u8>> {
    let sealed = stored
        .strip_prefix(HEADER)
        .ok_or(Error::EncryptionMismatch)?;
    siv_open(keys.file(), &FIXED_NONCE, aad, sealed).ok_or(Error::CorruptStore)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DataKey;

    fn keys() -> StoreKeys {
        StoreKeys::derive(&DataKey::from_bytes([3; 32]))
    }

    #[test]
    fn round_trips_any_bytes() {
        let keys = keys();
        for input in [&b""[..], b"text\n", &[0, 0xFF, 0xFE, b'\n', 0]] {
            let stored = seal(&keys, b"aad", input).unwrap();
            assert!(stored.starts_with(HEADER));
            assert_eq!(open(&keys, b"aad", &stored).unwrap(), input);
        }
    }

    #[test]
    fn same_input_gives_same_output() {
        let keys = keys();
        assert_eq!(
            seal(&keys, b"aad", b"x").unwrap(),
            seal(&keys, b"aad", b"x").unwrap()
        );
    }

    #[test]
    fn open_rejects_missing_header_and_unauthenticated_content() {
        let keys = keys();
        let stored = seal(&keys, b"aad", b"secret").unwrap();
        assert!(matches!(
            open(&keys, b"other", &stored),
            Err(Error::CorruptStore)
        ));
        assert!(matches!(
            open(&keys, b"aad", b"plain text"),
            Err(Error::EncryptionMismatch)
        ));
        assert!(matches!(
            open(&keys, b"aad", &stored[..HEADER.len() + 15]),
            Err(Error::CorruptStore)
        ));
        assert!(matches!(
            open(&keys, b"aad", HEADER),
            Err(Error::CorruptStore)
        ));
        let other = StoreKeys::derive(&DataKey::from_bytes([9; 32]));
        assert!(matches!(
            open(&other, b"aad", &stored),
            Err(Error::CorruptStore)
        ));
    }
}
