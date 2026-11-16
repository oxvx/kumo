//! File encryption: `ciphertext ‖ tag` of a whole file.

use crate::Result;
use crate::crypto::{FIXED_NONCE, StoreKeys, siv_decrypt, siv_encrypt};

pub(crate) fn encrypt(keys: &StoreKeys, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    siv_encrypt(keys.file(), &FIXED_NONCE, aad, plaintext)
}

/// `None` when `ciphertext` does not authenticate.
pub(crate) fn decrypt(keys: &StoreKeys, aad: &[u8], ciphertext: &[u8]) -> Option<Vec<u8>> {
    siv_decrypt(keys.file(), &FIXED_NONCE, aad, ciphertext)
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
            let ciphertext = encrypt(&keys, b"aad", input).unwrap();
            assert_eq!(ciphertext.len(), input.len() + TAG_LEN);
            assert_eq!(decrypt(&keys, b"aad", &ciphertext).unwrap(), input);
        }
    }

    #[test]
    fn same_input_gives_same_output() {
        let keys = keys();
        assert_eq!(
            encrypt(&keys, b"aad", b"x").unwrap(),
            encrypt(&keys, b"aad", b"x").unwrap()
        );
    }

    #[test]
    fn unauthenticated_input_does_not_decrypt() {
        let keys = keys();
        let ciphertext = encrypt(&keys, b"aad", b"secret").unwrap();
        let other = StoreKeys::derive(&DataKey::from_bytes([9; 32]));
        for (keys, aad, ciphertext) in [
            (&keys, &b"other"[..], &ciphertext[..]),
            (&keys, b"aad", &ciphertext[..TAG_LEN - 1]),
            (&keys, b"aad", b""),
            (&other, b"aad", &ciphertext[..]),
        ] {
            assert_eq!(decrypt(keys, aad, ciphertext), None);
        }
    }
}
