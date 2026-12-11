//! Encryption at rest for what Ferro saves of a page: typed text and
//! back/forward history (ADR 0009).
//!
//! - **Cipher.** XChaCha20-Poly1305 (RustCrypto), a fresh random 192-bit
//!   nonce per seal. Tampering, a wrong key or data sealed for another
//!   purpose all fail to open; nothing is ever half-decrypted.
//! - **Key.** 256 random bits, made once per profile and kept in the OS
//!   keychain: Keychain on macOS, Credential Manager on Windows, the Secret
//!   Service (GNOME Keyring, KWallet) on Linux. It is never written to a
//!   file. Without a keychain, callers keep page state in memory only.
//! - **Memory.** Keys and opened plaintext are wiped when dropped, and no
//!   `Debug` output shows them.

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use std::fmt;
use zeroize::{Zeroize, Zeroizing};

/// Start of every sealed blob, then a format version byte.
const MAGIC: &[u8; 4] = b"FVLT";
const VERSION: u8 = 1;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;

/// A 256-bit key. Wiped on drop; `Debug` never shows it.
#[derive(Clone)]
pub struct Key(Zeroizing<[u8; KEY_LEN]>);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(<hidden>)")
    }
}

impl Key {
    /// A new random key from the OS generator.
    pub fn generate() -> Self {
        let mut key = XChaCha20Poly1305::generate_key(&mut OsRng);
        let mut bytes = [0u8; KEY_LEN];
        bytes.copy_from_slice(&key);
        key.zeroize();
        Self(Zeroizing::new(bytes))
    }

    /// `None` unless `bytes` is exactly 32 bytes long.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let array: [u8; KEY_LEN] = bytes.try_into().ok()?;
        Some(Self(Zeroizing::new(array)))
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&*self.0).into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    /// Not a sealed blob, or one from a newer format.
    #[error("not sealed data, or an unknown format")]
    Format,
    /// The key is not the one it was sealed with, the purpose differs, or
    /// the data was changed.
    #[error("could not decrypt: wrong key, or the data was altered")]
    Decrypt,
}

/// The authenticated header: magic, version and purpose, so a blob sealed
/// for one use cannot be opened as another.
fn associated_data(purpose: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(MAGIC.len() + 1 + purpose.len());
    aad.extend_from_slice(MAGIC);
    aad.push(VERSION);
    aad.extend_from_slice(purpose.as_bytes());
    aad
}

/// Encrypt `plaintext` for `purpose` (a fixed label such as
/// `"ferro.session.page-state"`).
pub fn seal(key: &Key, purpose: &str, plaintext: &[u8]) -> Vec<u8> {
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let aad = associated_data(purpose);
    // Encryption only fails if the message exceeds the cipher's limit (about
    // 256 GiB), far beyond anything Ferro seals.
    let ciphertext = key
        .cipher()
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .unwrap_or_default();
    let mut out = Vec::with_capacity(MAGIC.len() + 1 + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    out
}

/// Decrypt what `seal` made with the same key and purpose. The plaintext is
/// wiped when dropped.
pub fn open(key: &Key, purpose: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let header = MAGIC.len() + 1;
    if sealed.len() < header + NONCE_LEN + TAG_LEN
        || &sealed[..MAGIC.len()] != MAGIC
        || sealed[MAGIC.len()] != VERSION
    {
        return Err(VaultError::Format);
    }
    let nonce = XNonce::from_slice(&sealed[header..header + NONCE_LEN]);
    let aad = associated_data(purpose);
    key.cipher()
        .decrypt(
            nonce,
            Payload {
                msg: &sealed[header + NONCE_LEN..],
                aad: &aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Decrypt)
}

/// Why no key could be had from the keychain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// No keychain on this system, or it is locked or refused access.
    #[error("keychain unavailable: {0}")]
    Unavailable(String),
    /// The keychain holds something for Ferro that is not a key.
    #[error("keychain entry is not a valid key")]
    Invalid,
}

/// The profile's key in the OS keychain. One entry per profile directory.
#[derive(Debug, Clone)]
pub struct OsKeychain {
    service: String,
    account: String,
}

impl OsKeychain {
    pub const SERVICE: &'static str = "Ferro Browser";

    /// The entry for the profile at `profile_dir`.
    pub fn for_profile(profile_dir: &str) -> Self {
        Self {
            service: Self::SERVICE.to_owned(),
            account: format!("page-state key: {profile_dir}"),
        }
    }

    /// The stored key, or a new one stored first. Blocks on the keychain,
    /// which can show the user an unlock prompt; call it once, at startup.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub fn load_or_create(&self) -> Result<Key, KeyError> {
        let entry = keyring::Entry::new(&self.service, &self.account)
            .map_err(|e| KeyError::Unavailable(e.to_string()))?;
        match entry.get_secret() {
            Ok(secret) => {
                let secret = Zeroizing::new(secret);
                Key::from_bytes(&secret).ok_or(KeyError::Invalid)
            }
            Err(keyring::Error::NoEntry) => {
                let key = Key::generate();
                entry
                    .set_secret(&key.0[..])
                    .map_err(|e| KeyError::Unavailable(e.to_string()))?;
                // Read it back: if another process stored a key at the same
                // moment, both use whichever the keychain kept.
                let stored = Zeroizing::new(
                    entry
                        .get_secret()
                        .map_err(|e| KeyError::Unavailable(e.to_string()))?,
                );
                tracing::info!("created the page-state key in the OS keychain");
                Key::from_bytes(&stored).ok_or(KeyError::Invalid)
            }
            Err(e) => Err(KeyError::Unavailable(e.to_string())),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    pub fn load_or_create(&self) -> Result<Key, KeyError> {
        Err(KeyError::Unavailable(
            "no keychain support on this system".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PURPOSE: &str = "test.purpose";

    #[test]
    fn round_trip() {
        let key = Key::generate();
        let sealed = seal(&key, PURPOSE, b"typed text");
        assert_eq!(&open(&key, PURPOSE, &sealed).unwrap()[..], b"typed text");
        assert!(!sealed.windows(5).any(|w| w == b"typed"), "not plaintext");
    }

    #[test]
    fn each_seal_uses_a_new_nonce() {
        let key = Key::generate();
        assert_ne!(seal(&key, PURPOSE, b"x"), seal(&key, PURPOSE, b"x"));
    }

    #[test]
    fn wrong_key_purpose_or_tampering_fails() {
        let key = Key::generate();
        let sealed = seal(&key, PURPOSE, b"secret");
        assert_eq!(
            open(&Key::generate(), PURPOSE, &sealed),
            Err(VaultError::Decrypt)
        );
        assert_eq!(open(&key, "other", &sealed), Err(VaultError::Decrypt));
        for i in [0, 4, 5, 20, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert!(open(&key, PURPOSE, &bad).is_err(), "byte {i}");
        }
        assert_eq!(open(&key, PURPOSE, &sealed[..20]), Err(VaultError::Format));
        assert_eq!(open(&key, PURPOSE, b""), Err(VaultError::Format));
    }

    #[test]
    fn keys_are_hidden_and_sized() {
        let key = Key::generate();
        assert_eq!(format!("{key:?}"), "Key(<hidden>)");
        assert!(Key::from_bytes(&[0; 31]).is_none());
        let copy = Key::from_bytes(&key.0[..]).unwrap();
        let sealed = seal(&key, PURPOSE, b"a");
        assert!(open(&copy, PURPOSE, &sealed).is_ok());
    }
}
