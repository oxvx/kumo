//! File encryption: `ciphertext ‖ tag` of a whole file.

use crate::crypto::{FIXED_NONCE, StoreKeys, siv_open, siv_seal};
use crate::{Error, Result};

pub fn seal(keys: &StoreKeys, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    siv_seal(keys.file(), &FIXED_NONCE, aad, plaintext)
}

/// Fails with [`Error::CorruptStore`] when `sealed` does not authenticate.
pub fn open(keys: &StoreKeys, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
    siv_open(keys.file(), &FIXED_NONCE, aad, sealed).ok_or(Error::CorruptStore)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{DataKey, TAG_LEN};

    fn keys() -> StoreKeys {
        StoreKeys::derive(&DataKey::from_bytes([3; 32]))
    }

    #[test]
    fn round_trips_any_bytes() {
        let keys = keys();
        for input in [&b""[..], b"text\n", &[0, 0xFF, 0xFE, b'\n', 0]] {
            let sealed = seal(&keys, b"aad", input).unwrap();
            assert_eq!(sealed.len(), input.len() + TAG_LEN);
            assert_eq!(open(&keys, b"aad", &sealed).unwrap(), input);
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
    fn open_rejects_unauthenticated_content() {
        let keys = keys();
        let sealed = seal(&keys, b"aad", b"secret").unwrap();
        let other = StoreKeys::derive(&DataKey::from_bytes([9; 32]));
        for (keys, aad, sealed) in [
            (&keys, &b"other"[..], &sealed[..]),
            (&keys, b"aad", &sealed[..TAG_LEN - 1]),
            (&keys, b"aad", b""),
            (&other, b"aad", &sealed[..]),
        ] {
            assert!(matches!(open(keys, aad, sealed), Err(Error::CorruptStore)));
        }
    }
}
