//! Reads the files that hold a private key.

use crate::secret::Secret;
use russh::keys::{Error, PrivateKey, decode_secret_key};

pub(super) const UNREADABLE: &str = "This is not a private key that Rustgres can read.";
const NEEDS_PASSPHRASE: &str = "The private key needs its passphrase.";
const WRONG_PASSPHRASE: &str = "The passphrase does not open the private key.";
const OLD_ENCRYPTION: &str =
    "The private key is encrypted in an old way. Convert it with: ssh-keygen -p -f <file>";

/// How a key is protected.
#[derive(PartialEq)]
enum Lock {
    Open,
    Passphrase,
    /// In a way that the library cannot open.
    Old,
}

/// Reads a key in the format of OpenSSH, PEM or PuTTY. A passphrase for a key that has none is
/// ignored. This is slow on purpose for some keys, so do not call it in an async thread.
///
/// The library has a different error for each format, and for a wrong passphrase it often reports a
/// damaged file. So this finds out by itself which of the two it is.
pub fn read(key: &Secret, passphrase: Option<&Secret>) -> Result<PrivateKey, &'static str> {
    let text = key.expose().trim();
    match lock(text) {
        Lock::Open => decode_secret_key(text, None).map_err(|_| UNREADABLE),
        Lock::Old => Err(OLD_ENCRYPTION),
        Lock::Passphrase => {
            let passphrase = passphrase.ok_or(NEEDS_PASSPHRASE)?.expose();
            decode_secret_key(text, Some(passphrase)).map_err(|_| WRONG_PASSPHRASE)
        }
    }
}

fn lock(text: &str) -> Lock {
    let locked = |yes| if yes { Lock::Passphrase } else { Lock::Open };
    let first = text.lines().next().unwrap_or_default();
    if first.starts_with("PuTTY-User-Key-File-") {
        return locked(!text.lines().any(|line| line == "Encryption: none"));
    }
    // Some programs write certificates and other text before the key.
    let is_begin = |line: &&str| line.starts_with("-----BEGIN ") && line.ends_with("KEY-----");
    let first = text.lines().find(is_begin).unwrap_or(first);
    let old = text.lines().find_map(|line| line.strip_prefix("DEK-Info: "));
    match first {
        "-----BEGIN OPENSSH PRIVATE KEY-----" => {
            locked(matches!(decode_secret_key(text, None), Err(Error::KeyIsEncrypted)))
        }
        "-----BEGIN ENCRYPTED PRIVATE KEY-----" => Lock::Passphrase,
        "-----BEGIN RSA PRIVATE KEY-----"
            if old.is_some_and(|by| by.starts_with("AES-128-CBC,")) =>
        {
            Lock::Passphrase
        }
        _ if old.is_some() => Lock::Old,
        _ => Lock::Open,
    }
}
