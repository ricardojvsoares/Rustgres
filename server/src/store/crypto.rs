use super::StoreError;
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use std::{io::Write, path::Path};

const NONCE_BYTES: usize = 24;

/// Encrypts short texts. Each ciphertext is valid only for the purpose it was made for: a saved
/// password for the id of its connection, a secret of an SSH server for what `connections.rs`
/// chooses, and a device cookie for what `http/auth.rs` does.
#[derive(Clone)]
pub struct Cipher(XChaCha20Poly1305);

impl Cipher {
    pub fn new(key: [u8; 32]) -> Self {
        Cipher(XChaCha20Poly1305::new(&key.into()))
    }

    pub fn encrypt(&self, purpose: &str, text: &str) -> Result<Vec<u8>, StoreError> {
        let mut nonce = [0; NONCE_BYTES];
        random(&mut nonce)?;
        let payload = Payload { msg: text.as_bytes(), aad: purpose.as_bytes() };
        let encrypted = self.0.encrypt(&XNonce::from(nonce), payload);
        let encrypted = encrypted.map_err(|_| StoreError::Other("Cannot encrypt".into()))?;
        Ok([nonce.as_slice(), &encrypted].concat())
    }

    pub fn decrypt(&self, purpose: &str, stored: &[u8]) -> Result<String, StoreError> {
        let (nonce, encrypted) =
            stored.split_first_chunk::<NONCE_BYTES>().ok_or(StoreError::WrongKey)?;
        let payload = Payload { msg: encrypted, aad: purpose.as_bytes() };
        let plain = self.0.decrypt(&XNonce::from(*nonce), payload);
        String::from_utf8(plain.map_err(|_| StoreError::WrongKey)?)
            .map_err(|_| StoreError::WrongKey)
    }
}

fn random(bytes: &mut [u8]) -> Result<(), StoreError> {
    getrandom::fill(bytes).map_err(|e| StoreError::Other(format!("No random numbers: {e}")))
}

pub fn load_key(path: &Path) -> Result<[u8; 32], StoreError> {
    let bytes = std::fs::read(path).map_err(|e| cannot_use(path, &e))?;
    let invalid = |_| StoreError::Other(format!("{} is not a valid key file.", path.display()));
    bytes.try_into().map_err(invalid)
}

fn cannot_use(path: &Path, e: &std::io::Error) -> StoreError {
    StoreError::Other(format!("Cannot use {}: {e}", path.display()))
}

/// Makes a new key, and the file that keeps it.
pub fn create_key(path: &Path) -> Result<[u8; 32], StoreError> {
    let io = |e: std::io::Error| cannot_use(path, &e);
    let mut key = [0; 32];
    random(&mut key)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path).map_err(io)?;
    file.write_all(&key).and_then(|()| file.sync_all()).map_err(io)?;
    Ok(key)
}
