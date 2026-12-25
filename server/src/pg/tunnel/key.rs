//! Reads the files that hold a private key.

use crate::secret::Secret;
use data_encoding::BASE64_MIME;
use pkcs8::{
    EncryptedPrivateKeyInfoRef,
    pkcs5::{EncryptionScheme, pbes2::Kdf},
};
use russh::keys::{PrivateKey, decode_secret_key, pkcs8::decode_pkcs8, ssh_key};

pub(super) const UNREADABLE: &str = "This is not a private key that Rustgres can read.";
const NEEDS_PASSPHRASE: &str = "The private key needs its passphrase.";
const WRONG_PASSPHRASE: &str = "The passphrase does not open the private key.";
const OLD_ENCRYPTION: &str =
    "The private key is encrypted in an old way. Convert it with: ssh-keygen -p -f <file>";
const TOO_COSTLY: &str = "Opening this private key would take too much time or memory. Encrypt it \
                          again with the usual settings.";

/// Some programs write certificates and other text before the key.
const FILE_LIMIT: usize = 64 * 1024;
/// The largest key that `ssh-keygen` makes takes 13 KB: RSA with 16384 bits.
const KEY_LIMIT: usize = 16 * 1024;

// A file says itself how much work its passphrase takes. The usual settings take well below a
// second. In a release build on a desktop computer, each of these limits allows 1 to 7.
const BCRYPT_ROUNDS: u32 = 500;
const PBKDF2_ROUNDS: u32 = 5_000_000;
/// In bytes.
const MEMORY: u64 = 64 * 1024 * 1024;
/// What scrypt takes beside that. The usual settings need 2 KB.
const SCRYPT_REST: u64 = 1024 * 1024;
/// The memory in bytes, times how often it is gone through.
const SCRYPT_WORK: u64 = 16 * MEMORY;
const ARGON2_WORK: u64 = 32 * MEMORY;

const OPENSSH: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
const RSA: &str = "-----BEGIN RSA PRIVATE KEY-----";
const LOCKED: &str = "-----BEGIN ENCRYPTED PRIVATE KEY-----";
const PEM: [&str; 5] =
    [OPENSSH, RSA, LOCKED, "-----BEGIN PRIVATE KEY-----", "-----BEGIN EC PRIVATE KEY-----"];

type Result<T> = std::result::Result<T, &'static str>;

/// Reads a key in the format of OpenSSH, PEM or PuTTY. A passphrase for a key that has none is
/// ignored. This is slow on purpose for some keys, so do not call it in an async thread.
///
/// The library has a different error for each format, and for a wrong passphrase it often reports a
/// damaged file. It also does any amount of work that a file asks for. So this looks at the file
/// first.
pub fn read(key: &Secret, passphrase: Option<&Secret>) -> Result<PrivateKey> {
    let text = key.expose().trim();
    if text.len() > FILE_LIMIT {
        return Err(UNREADABLE);
    }
    let passphrase = passphrase.map(|passphrase| passphrase.expose().as_str());
    if text.starts_with("PuTTY-User-Key-File-") {
        read_putty(text, passphrase)
    } else {
        read_pem(text, passphrase)
    }
}

fn read_pem(text: &str, passphrase: Option<&str>) -> Result<PrivateKey> {
    let mut lines = text.lines();
    let begin = lines.by_ref().find(|line| PEM.contains(line)).ok_or(UNREADABLE)?;
    let body: Vec<&str> = lines.take_while(|line| !line.starts_with("-----END ")).collect();
    let size: usize = body.iter().map(|line| line.len()).sum();
    // With a second beginning, the library would take the key for one of that kind.
    if size > KEY_LIMIT || body.iter().any(|line| line.starts_with("-----BEGIN ")) {
        return Err(UNREADABLE);
    }
    let open = |passphrase| decode_secret_key(&format!("{begin}\n{}", body.join("\n")), passphrase);
    let old = body.iter().find_map(|line| line.strip_prefix("DEK-Info: "));
    match begin {
        OPENSSH => read_openssh(&bytes(&body)?, passphrase),
        LOCKED => read_pkcs8(&bytes(&body)?, passphrase),
        RSA if old.is_some_and(|by| by.starts_with("AES-128-CBC,")) => {
            open(Some(passphrase.ok_or(NEEDS_PASSPHRASE)?)).map_err(|_| WRONG_PASSPHRASE)
        }
        _ if old.is_some() => Err(OLD_ENCRYPTION),
        _ => open(None).map_err(|_| UNREADABLE),
    }
}

fn bytes(body: &[&str]) -> Result<Vec<u8>> {
    BASE64_MIME.decode(body.concat().as_bytes()).map_err(|_| UNREADABLE)
}

fn read_openssh(bytes: &[u8], passphrase: Option<&str>) -> Result<PrivateKey> {
    let key = PrivateKey::from_bytes(bytes).map_err(|_| UNREADABLE)?;
    if !key.is_encrypted() {
        return Ok(key);
    }
    if matches!(key.kdf(), ssh_key::Kdf::Bcrypt { rounds, .. } if *rounds > BCRYPT_ROUNDS) {
        return Err(TOO_COSTLY);
    }
    key.decrypt(passphrase.ok_or(NEEDS_PASSPHRASE)?).map_err(|_| WRONG_PASSPHRASE)
}

fn read_pkcs8(bytes: &[u8], passphrase: Option<&str>) -> Result<PrivateKey> {
    let key = EncryptedPrivateKeyInfoRef::try_from(bytes).map_err(|_| UNREADABLE)?;
    let EncryptionScheme::Pbes2(scheme) = key.encryption_algorithm else {
        return Err(OLD_ENCRYPTION);
    };
    let is_costly = match scheme.kdf {
        Kdf::Pbkdf2(kdf) => kdf.iteration_count > PBKDF2_ROUNDS,
        Kdf::Scrypt(kdf) => {
            let (n, p) = (kdf.cost_parameter, u64::from(kdf.parallelization));
            let block = 128 * u64::from(kdf.block_size);
            // It takes three pieces of memory: `n` blocks, `p` blocks, and one more.
            n.saturating_mul(block) > MEMORY
                || (p + 1) * block > SCRYPT_REST
                || n.saturating_mul(block * p) > SCRYPT_WORK
        }
        _ => true,
    };
    if is_costly {
        return Err(TOO_COSTLY);
    }
    let passphrase = passphrase.ok_or(NEEDS_PASSPHRASE)?;
    decode_pkcs8(bytes, Some(passphrase.as_bytes())).map_err(|_| WRONG_PASSPHRASE)
}

fn read_putty(text: &str, passphrase: Option<&str>) -> Result<PrivateKey> {
    let values = |name: &'static str| {
        let fields = text.lines().filter_map(|line| line.split_once(": "));
        fields.filter(move |(field, _)| *field == name).map(|(_, value)| value)
    };
    // The library takes the last one of each. It refuses whatever is not a number.
    let largest = |name| values(name).filter_map(|value| value.parse().ok()).max().unwrap_or(0);
    if values("Encryption").any(|value| value == "none") {
        return decode_secret_key(text, None).map_err(|_| UNREADABLE);
    }
    let memory = u64::saturating_mul(largest("Argon2-Memory"), 1024);
    if memory > MEMORY || memory.saturating_mul(largest("Argon2-Passes")) > ARGON2_WORK {
        return Err(TOO_COSTLY);
    }
    let passphrase = passphrase.ok_or(NEEDS_PASSPHRASE)?;
    decode_secret_key(text, Some(passphrase)).map_err(|_| WRONG_PASSPHRASE)
}
