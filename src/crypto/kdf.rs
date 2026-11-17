//! Passphrase key derivation with scrypt.

use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

use crate::crypto::random;
use crate::{Error, Result};

const PRODUCTION_MIN_LOG_N: u8 = 17;
const MAX_LOG_N: u8 = 20;
const MAX_R: u32 = 16;
const MAX_P: u32 = 4;
/// Largest memory scrypt may use. scrypt uses `128 * r * 2^log_n` bytes.
const MAX_MEMORY_BYTES: u64 = 1 << 30;

#[cfg(all(feature = "insecure-test-kdf", not(debug_assertions)))]
compile_error!("insecure-test-kdf is only for test builds");

/// Smallest scrypt `log_n` accepted. Only builds with the `insecure-test-kdf` feature go lower.
pub const MIN_LOG_N: u8 = if cfg!(feature = "insecure-test-kdf") {
    1
} else {
    PRODUCTION_MIN_LOG_N
};

/// Validated scrypt parameters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KdfParams {
    log_n: u8,
    r: u32,
    p: u32,
}

impl KdfParams {
    /// [`Error::InvalidKdfParams`] unless `log_n` is at least [`MIN_LOG_N`], every parameter is
    /// within its maximum and the memory scrypt needs is within `MAX_MEMORY_BYTES`.
    pub fn new(log_n: u8, r: u32, p: u32) -> Result<Self> {
        Self::with_min(log_n, r, p, MIN_LOG_N)
    }

    fn with_min(log_n: u8, r: u32, p: u32, min_log_n: u8) -> Result<Self> {
        let in_range = (min_log_n..=MAX_LOG_N).contains(&log_n)
            && (1..=MAX_R).contains(&r)
            && (1..=MAX_P).contains(&p)
            && (128 * u64::from(r)) << log_n <= MAX_MEMORY_BYTES;
        if !in_range || scrypt::Params::new(log_n, r, p).is_err() {
            return Err(Error::InvalidKdfParams { log_n, r, p });
        }
        Ok(Self { log_n, r, p })
    }

    pub fn log_n(&self) -> u8 {
        self.log_n
    }

    pub fn r(&self) -> u32 {
        self.r
    }

    pub fn p(&self) -> u32 {
        self.p
    }
}

/// The parameters for a new data key.
impl Default for KdfParams {
    fn default() -> Self {
        Self {
            log_n: 19,
            r: 8,
            p: 1,
        }
    }
}

/// The scrypt salt of a sealed key.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Salt([u8; 32]);

impl Salt {
    pub(crate) fn generate() -> Result<Self> {
        Ok(Self(random()?))
    }

    pub(crate) fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Derives the key that seals the data key from a passphrase.
pub(crate) fn derive_kek(
    passphrase: &SecretString,
    params: KdfParams,
    salt: &Salt,
) -> Zeroizing<[u8; 32]> {
    let scrypt_params = scrypt::Params::new(params.log_n, params.r, params.p)
        .expect("KdfParams are validated on construction");
    let mut kek = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(
        passphrase.expose_secret().as_bytes(),
        salt.as_bytes(),
        &scrypt_params,
        kek.as_mut_slice(),
    )
    .expect("32 bytes is a valid scrypt output length");
    kek
}

/// Scrypt parameters far below the production minimum.
#[cfg(test)]
pub(crate) fn test_kdf() -> KdfParams {
    KdfParams::with_min(4, 8, 1, 1).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn production(log_n: u8, r: u32, p: u32) -> Result<KdfParams> {
        KdfParams::with_min(log_n, r, p, PRODUCTION_MIN_LOG_N)
    }

    #[test]
    fn production_limits() {
        assert!(production(16, 8, 1).is_err());
        assert!(production(17, 8, 1).is_ok());
        assert!(production(19, 8, 1).is_ok());
        assert!(production(20, 8, 1).is_ok());
        assert!(production(21, 8, 1).is_err());
        assert!(production(19, 0, 1).is_err());
        assert!(production(19, 17, 1).is_err());
        assert!(production(19, 8, 0).is_err());
        assert!(production(19, 8, 5).is_err());
        assert!(production(20, 16, 1).is_err(), "needs 2 GiB");
    }

    #[test]
    fn default_is_valid_in_production() {
        let d = KdfParams::default();
        assert_eq!(production(d.log_n(), d.r(), d.p()).unwrap(), d);
    }

    #[test]
    fn same_input_same_kek_and_salt_matters() {
        let pass = SecretString::from("correct horse");
        let params = test_kdf();
        let salt = Salt::from_bytes([1; 32]);
        let a = derive_kek(&pass, params, &salt);
        let b = derive_kek(&pass, params, &salt);
        let c = derive_kek(&pass, params, &Salt::from_bytes([2; 32]));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
