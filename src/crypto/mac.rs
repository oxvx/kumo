//! HMAC-SHA256 over an entry context and the bytes it authenticates, for stores that are not
//! encrypted as a whole.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::crypto::StoreKeys;

/// Length of a MAC in bytes.
pub(crate) const MAC_LEN: usize = 32;

fn hmac(keys: &StoreKeys, context: &[u8], bytes: &[u8]) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(keys.mac())
        .expect("HMAC accepts a key of any length");
    mac.update(context);
    mac.update(bytes);
    mac
}

/// The MAC of `context ‖ bytes`.
pub(crate) fn compute(keys: &StoreKeys, context: &[u8], bytes: &[u8]) -> [u8; MAC_LEN] {
    hmac(keys, context, bytes).finalize().into_bytes().into()
}

/// Whether `mac` is the MAC of `context ‖ bytes`. Compares in constant time.
pub(crate) fn verify(keys: &StoreKeys, context: &[u8], bytes: &[u8], mac: &[u8]) -> bool {
    hmac(keys, context, bytes).verify_slice(mac).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DataKey;

    fn keys(byte: u8) -> StoreKeys {
        StoreKeys::derive(&DataKey::from_bytes([byte; 32]))
    }

    #[test]
    fn verifies_only_the_same_key_context_and_bytes() {
        let keys = keys(1);
        let mac = compute(&keys, b"ctx", b"content");
        assert_eq!(compute(&keys, b"ctx", b"content"), mac);
        assert!(verify(&keys, b"ctx", b"content", &mac));
        assert!(!verify(&keys, b"ctX", b"content", &mac));
        assert!(!verify(&keys, b"ctx", b"contenT", &mac));
        assert!(!verify(&self::keys(2), b"ctx", b"content", &mac));
        assert!(!verify(&keys, b"ctx", b"content", &mac[..MAC_LEN - 1]));
        assert!(!verify(
            &keys,
            b"ctx",
            b"content",
            &[mac.as_slice(), &[0]].concat()
        ));
        assert!(!verify(&keys, b"ctx", b"content", b""));
    }
}
