use super::{entries, STORAGE_ERROR};
use chacha20poly1305::{
    aead::{rand_core::RngCore, Aead, AeadCore, OsRng},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use keyring::{Entry, Error};
use std::{fs::OpenOptions, path::Path};
use zeroize::Zeroizing;

const KEY_ERROR: &str =
    "Хранилище ключей недоступно. Разблокируйте системную связку ключей для записи и отправки.";
const NONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;

fn entry() -> Result<Entry, &'static str> {
    Entry::new("com.skynet.signal.client", "outbox-v1").map_err(|_| KEY_ERROR)
}

pub(super) fn prepare(directory: &Path) -> Result<(), &'static str> {
    let entry = entry()?;
    // Two processes must not create different keys for the same outbox.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("key.lock"))
        .map_err(|_| STORAGE_ERROR)?;
    lock.lock().map_err(|_| STORAGE_ERROR)?;
    match entry.get_secret() {
        Ok(key) => (Zeroizing::new(key).len() == KEY_LEN)
            .then_some(())
            .ok_or(KEY_ERROR),
        Err(Error::NoEntry) if entries(directory)?.is_empty() => {
            let mut key = Zeroizing::new([0_u8; KEY_LEN]);
            OsRng.try_fill_bytes(&mut key[..]).map_err(|_| KEY_ERROR)?;
            entry.set_secret(&key[..]).map_err(|_| KEY_ERROR)
        }
        _ => Err(KEY_ERROR),
    }
}

pub(super) fn crypt(input: &[u8], encrypt: bool) -> Result<Vec<u8>, &'static str> {
    let key = Zeroizing::new(entry()?.get_secret().map_err(|_| KEY_ERROR)?);
    let cipher = XChaCha20Poly1305::new_from_slice(&key).map_err(|_| KEY_ERROR)?;
    if encrypt {
        seal(&cipher, input)
    } else {
        open(&cipher, input)
    }
}

fn seal(cipher: &XChaCha20Poly1305, input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let sealed = cipher.encrypt(&nonce, input).map_err(|_| STORAGE_ERROR)?;
    let mut output = Vec::with_capacity(NONCE_LEN + sealed.len());
    output.extend_from_slice(&nonce);
    output.extend_from_slice(&sealed);
    Ok(output)
}

fn open(cipher: &XChaCha20Poly1305, input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let (nonce, sealed) = input.split_at_checked(NONCE_LEN).ok_or(STORAGE_ERROR)?;
    cipher
        .decrypt(XNonce::from_slice(nonce), sealed)
        .map_err(|_| STORAGE_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbox_ciphertext_round_trips_and_rejects_tampering() {
        let cipher = XChaCha20Poly1305::new_from_slice(&[42; KEY_LEN]).unwrap();
        let audio = b"RIFF encrypted test audio";
        let mut sealed = seal(&cipher, audio).unwrap();
        assert_ne!(sealed, seal(&cipher, audio).unwrap());
        assert_eq!(open(&cipher, &sealed).unwrap(), audio);
        assert!(open(&cipher, &sealed[..NONCE_LEN - 1]).is_err());
        let wrong_key = XChaCha20Poly1305::new_from_slice(&[43; KEY_LEN]).unwrap();
        assert!(open(&wrong_key, &sealed).is_err());
        sealed[NONCE_LEN] ^= 1;
        assert!(open(&cipher, &sealed).is_err());
    }
}
