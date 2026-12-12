//! Profile data kept in an encrypted file of its own (downloads, history,
//! bookmarks): sealed with the session's key and cipher (ADR 0009), and
//! replaced atomically. A blob sealed for one purpose does not open as
//! another.

use crate::write_atomic;
use rb_vault::Key;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("could not read the file: {0}")]
    Io(#[from] io::Error),
    #[error("the file is too large")]
    TooLarge,
    #[error("could not decrypt the file (another key, or damaged)")]
    Sealed(#[from] rb_vault::VaultError),
    #[error("the file is damaged: {0}")]
    Damaged(String),
}

/// Encrypt `value` and write it to `path`.
pub fn save<T: Serialize + ?Sized>(
    path: &Path,
    key: &Key,
    purpose: &str,
    value: &T,
) -> io::Result<()> {
    let json = zeroize::Zeroizing::new(serde_json::to_vec(value).map_err(io::Error::other)?);
    write_atomic(path, &rb_vault::seal(key, purpose, &json), false)
}

/// Read what `save` wrote; the default value when there is no file. Files
/// over `max_bytes` are refused rather than read into memory.
pub fn load<T: DeserializeOwned + Default>(
    path: &Path,
    key: &Key,
    purpose: &str,
    max_bytes: u64,
) -> Result<T, StoreError> {
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e.into()),
    };
    if size > max_bytes {
        return Err(StoreError::TooLarge);
    }
    let sealed = std::fs::read(path)?;
    let json = rb_vault::open(key, purpose, &sealed)?;
    serde_json::from_slice(&json).map_err(|e| StoreError::Damaged(e.to_string()))
}
