//! The data key sealed with a passphrase.

use secrecy::SecretString;
use zeroize::Zeroizing;

use crate::crypto::kdf::{KdfParams, Salt, derive_kek};
use crate::crypto::{DataKey, KeyId, TAG_LEN, random, siv_open, siv_seal};
use crate::{Error, Result};

/// Prefix of the sealed plaintext. A passphrase is correct when decryption succeeds and this matches.
const MAGIC: &[u8; 7] = b"kumo-v1";

const PLAINTEXT_LEN: usize = MAGIC.len() + 32;

/// Length of [`SealedKey::ciphertext`]: the magic and data key, plus the tag.
pub(crate) const CIPHERTEXT_LEN: usize = PLAINTEXT_LEN + TAG_LEN;

/// The data key sealed with a passphrase, as stored in `kumo.toml`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SealedKey {
    pub(crate) key_id: KeyId,
    pub(crate) params: KdfParams,
    pub(crate) salt: Salt,
    pub(crate) nonce: [u8; 12],
    pub(crate) ciphertext: [u8; CIPHERTEXT_LEN],
}

impl SealedKey {
    /// Creates a new data key and seals it with `passphrase`.
    pub fn create(passphrase: &SecretString, params: KdfParams) -> Result<(Self, DataKey)> {
        let data_key = DataKey::generate()?;
        let sealed = Self::seal(KeyId::generate()?, &data_key, passphrase, params)?;
        Ok((sealed, data_key))
    }

    /// Seals an existing data key with `passphrase`, using a new salt and nonce.
    pub fn seal(
        key_id: KeyId,
        data_key: &DataKey,
        passphrase: &SecretString,
        params: KdfParams,
    ) -> Result<Self> {
        let salt = Salt::generate()?;
        let nonce = random()?;
        let kek = derive_kek(passphrase, &params, &salt);

        let mut plaintext = Zeroizing::new([0u8; PLAINTEXT_LEN]);
        plaintext[..MAGIC.len()].copy_from_slice(MAGIC);
        plaintext[MAGIC.len()..].copy_from_slice(data_key.as_bytes());

        let ciphertext = siv_seal(&kek, &nonce, key_id.as_bytes(), plaintext.as_slice())?;
        let ciphertext = ciphertext
            .try_into()
            .expect("sealing the fixed-size plaintext gives CIPHERTEXT_LEN bytes");
        Ok(Self {
            key_id,
            params,
            salt,
            nonce,
            ciphertext,
        })
    }

    pub fn key_id(&self) -> KeyId {
        self.key_id
    }

    /// Opens the sealed key. Fails with [`Error::WrongPassphrase`] for any wrong or tampered input.
    pub fn open(&self, passphrase: &SecretString) -> Result<DataKey> {
        let kek = derive_kek(passphrase, &self.params, &self.salt);
        let plaintext = siv_open(&kek, &self.nonce, self.key_id.as_bytes(), &self.ciphertext)
            .map(Zeroizing::new)
            .ok_or(Error::WrongPassphrase)?;
        let key = plaintext
            .strip_prefix(MAGIC.as_slice())
            .and_then(|rest| <&[u8; 32]>::try_from(rest).ok())
            .ok_or(Error::WrongPassphrase)?;
        Ok(DataKey::from_bytes(*key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::kdf::test_params;

    fn pass(s: &str) -> SecretString {
        SecretString::from(s)
    }

    fn is_wrong_passphrase(r: &Result<DataKey>) -> bool {
        matches!(r, Err(Error::WrongPassphrase))
    }

    #[test]
    fn create_then_open_returns_the_data_key() {
        let (sealed, key) = SealedKey::create(&pass("right"), test_params()).unwrap();
        let opened = sealed.open(&pass("right")).unwrap();
        assert_eq!(opened.as_bytes(), key.as_bytes());
    }

    #[test]
    fn wrong_passphrase_is_rejected() {
        let (sealed, _) = SealedKey::create(&pass("right"), test_params()).unwrap();
        assert!(is_wrong_passphrase(&sealed.open(&pass("wrong"))));
    }

    #[test]
    fn tampering_is_reported_as_wrong_passphrase() {
        let (sealed, _) = SealedKey::create(&pass("right"), test_params()).unwrap();

        let mut other_id = sealed.clone();
        other_id.key_id = KeyId::from_bytes([9; 16]);
        assert!(is_wrong_passphrase(&other_id.open(&pass("right"))));

        let mut flipped = sealed.clone();
        flipped.ciphertext[0] ^= 1;
        assert!(is_wrong_passphrase(&flipped.open(&pass("right"))));

        let mut other_nonce = sealed.clone();
        other_nonce.nonce[0] ^= 1;
        assert!(is_wrong_passphrase(&other_nonce.open(&pass("right"))));
    }

    #[test]
    fn bad_magic_is_rejected() {
        let mut sealed = SealedKey::create(&pass("right"), test_params()).unwrap().0;
        let kek = derive_kek(&pass("right"), &sealed.params, &sealed.salt);
        let mut plaintext = [0u8; PLAINTEXT_LEN];
        plaintext[..MAGIC.len()].copy_from_slice(b"other-1");
        let ciphertext =
            siv_seal(&kek, &sealed.nonce, sealed.key_id.as_bytes(), &plaintext).unwrap();
        sealed.ciphertext = ciphertext.try_into().unwrap();
        assert!(is_wrong_passphrase(&sealed.open(&pass("right"))));
    }

    #[test]
    fn every_seal_uses_fresh_randomness() {
        let (a, key_a) = SealedKey::create(&pass("p"), test_params()).unwrap();
        let (b, key_b) = SealedKey::create(&pass("p"), test_params()).unwrap();
        assert_ne!(a.key_id, b.key_id);
        assert_eq!(a.key_id(), a.key_id);
        assert_ne!(a.salt, b.salt);
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(key_a.as_bytes(), key_b.as_bytes());

        let again = SealedKey::seal(a.key_id, &key_a, &pass("p"), test_params()).unwrap();
        assert_ne!(again.nonce, a.nonce);
    }

    #[test]
    fn resealing_changes_the_passphrase_but_keeps_the_key() {
        let (sealed, key) = SealedKey::create(&pass("old"), test_params()).unwrap();
        let resealed = SealedKey::seal(sealed.key_id, &key, &pass("new"), test_params()).unwrap();
        assert_eq!(resealed.key_id, sealed.key_id);
        assert_ne!(resealed.salt, sealed.salt);
        assert!(is_wrong_passphrase(&resealed.open(&pass("old"))));
        let opened = resealed.open(&pass("new")).unwrap();
        assert_eq!(opened.as_bytes(), key.as_bytes());
    }
}
