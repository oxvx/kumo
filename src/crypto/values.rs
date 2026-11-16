//! Value tokens for values encryption: `ENC[base64(ciphertext ‖ tag)]`.

use crate::Result;
use crate::crypto::{FIXED_NONCE, StoreKeys, b64_decode, b64_encode, siv_decrypt, siv_encrypt};

const PREFIX: &str = "ENC[";
const SUFFIX: &str = "]";

pub(crate) fn encrypt_token(keys: &StoreKeys, aad: &[u8], value: &str) -> Result<String> {
    let ciphertext = siv_encrypt(keys.values(), &FIXED_NONCE, aad, value.as_bytes())?;
    Ok(format!("{PREFIX}{}{SUFFIX}", b64_encode(&ciphertext)))
}

/// Whether `text` has the exact form `ENC[...]` with only base64 characters inside.
pub(crate) fn is_token(text: &str) -> bool {
    payload(text).is_some()
}

/// `None` when the token is malformed, does not authenticate, or decrypts to non-UTF-8 bytes.
pub(crate) fn decrypt_token(keys: &StoreKeys, aad: &[u8], token: &str) -> Option<String> {
    let ciphertext = b64_decode(payload(token)?)?;
    let plaintext = siv_decrypt(keys.values(), &FIXED_NONCE, aad, &ciphertext)?;
    String::from_utf8(plaintext).ok()
}

fn payload(token: &str) -> Option<&str> {
    let inner = token.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    inner
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        .then_some(inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DataKey;

    fn keys() -> StoreKeys {
        StoreKeys::derive(&DataKey::from_bytes([4; 32]))
    }

    #[test]
    fn round_trips_and_is_deterministic() {
        let keys = keys();
        for value in ["", "s3cr3t", "\"quoted\" # comment", "값"] {
            let token = encrypt_token(&keys, b"aad", value).unwrap();
            assert!(is_token(&token));
            assert_eq!(encrypt_token(&keys, b"aad", value).unwrap(), token);
            assert_eq!(decrypt_token(&keys, b"aad", &token).as_deref(), Some(value));
        }
    }

    #[test]
    fn other_aad_or_key_fails() {
        let keys = keys();
        let token = encrypt_token(&keys, b"000000000001\0KEY", "v").unwrap();
        assert_eq!(decrypt_token(&keys, b"000000000001\0OTHER", &token), None);
        assert_eq!(decrypt_token(&keys, b"000000000002\0KEY", &token), None);
        let other = StoreKeys::derive(&DataKey::from_bytes([9; 32]));
        assert_eq!(decrypt_token(&other, b"000000000001\0KEY", &token), None);
    }

    #[test]
    fn token_shape() {
        assert!(is_token("ENC[]"));
        assert!(is_token("ENC[AAEC]"));
        assert!(is_token("ENC[a+/=]"));
        assert!(!is_token("ENC[a]b"));
        assert!(!is_token("xENC[a]"));
        assert!(!is_token("ENC[a-b]"));
        assert!(!is_token("ENC[a]]"));
        assert!(!is_token(" ENC[a]"));
        assert!(!is_token("ENC[a"));
    }

    #[test]
    fn malformed_tokens_do_not_decrypt() {
        let keys = keys();
        assert_eq!(decrypt_token(&keys, b"aad", "ENC[]"), None);
        assert_eq!(decrypt_token(&keys, b"aad", "ENC[AAEC]"), None);
        assert_eq!(decrypt_token(&keys, b"aad", "plain"), None);
    }
}
