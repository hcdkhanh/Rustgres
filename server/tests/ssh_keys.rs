//! Reading private keys, as `ssh-keygen`, `openssl` and `puttygen` write them.

use rustgres::{pg::tunnel::key::read, secret::Secret};
use std::fs;

const UNREADABLE: &str = "This is not a private key that Rustgres can read.";
const NEEDS_PASSPHRASE: &str = "The private key needs its passphrase.";
const WRONG_PASSPHRASE: &str = "The passphrase does not open the private key.";
const OLD_ENCRYPTION: &str = "The private key is encrypted in an old way. Convert it with \
                              `ssh-keygen -p -f <file>`.";

fn file(name: &str) -> String {
    fs::read_to_string(format!("/keys/{name}")).unwrap()
}

/// The names of all files with this ending that can be read.
fn files(ending: &str) -> Vec<String> {
    let names =
        fs::read_dir("/keys").unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
    let names = names.filter(|name| name.ends_with(ending) && name != "dsa.plain" && !is_old(name));
    names.collect()
}

/// Whether the encryption is one that cannot be read.
fn is_old(name: &str) -> bool {
    name.ends_with("-sec1.locked") || name == "rsa-aes256.locked"
}

/// Reads a key, and says what went wrong.
fn try_read(text: &str, passphrase: Option<&str>) -> Result<(), &'static str> {
    read(&Secret::from(text), passphrase.map(Secret::from).as_ref()).map(drop)
}

#[test]
fn a_key_without_a_passphrase() {
    let names = files(".plain");
    // Five kinds in OpenSSH's format and two of PuTTY, and nine PEM files.
    assert_eq!(names.len(), 5 * 3 + 9, "{names:?}");
    for name in names {
        let text = file(&name);
        assert_eq!(try_read(&text, None), Ok(()), "{name}");
        assert_eq!(try_read(&text, Some("needless")), Ok(()), "{name}");
        let pasted = format!("\r\n  {}\r\n\r\n", text.replace('\n', "\r\n"));
        assert_eq!(try_read(&pasted, None), Ok(()), "{name} with other line ends");
    }
}

#[test]
fn a_key_with_a_passphrase() {
    let names = files(".locked");
    assert_eq!(names.len(), 5 * 3 + 6, "{names:?}");
    std::thread::scope(|scope| {
        for name in &names {
            scope.spawn(move || {
                let text = file(name);
                assert_eq!(try_read(&text, Some("right")), Ok(()), "{name}");
                assert_eq!(try_read(&text, None), Err(NEEDS_PASSPHRASE), "{name}");
                assert_eq!(try_read(&text, Some("wrong")), Err(WRONG_PASSPHRASE), "{name}");
                assert_eq!(try_read(&text, Some("")), Err(WRONG_PASSPHRASE), "{name}");
                let pasted = text.replace('\n', "\r\n");
                assert_eq!(try_read(&pasted, Some("right")), Ok(()), "{name}");
            });
        }
    });
}

/// These files have no real check of the passphrase. What a wrong one makes of them must not be
/// taken for a key.
#[test]
fn many_wrong_passphrases() {
    for name in ["rsa-pkcs1.locked", "ecdsa256-pkcs8.locked"] {
        let text = file(name);
        for i in 0..300 {
            assert_eq!(try_read(&text, Some(&i.to_string())), Err(WRONG_PASSPHRASE), "{name}");
        }
    }
}

#[test]
fn an_old_encryption_names_the_way_out() {
    let names = ["ecdsa256-sec1.locked", "ecdsa384-sec1.locked", "ecdsa521-sec1.locked"];
    for name in names.into_iter().chain(["rsa-aes256.locked"]) {
        for passphrase in [None, Some("right"), Some("wrong")] {
            assert_eq!(try_read(&file(name), passphrase), Err(OLD_ENCRYPTION), "{name}");
        }
    }
}

#[test]
fn what_is_not_a_key_that_can_be_used() {
    let plain = file("ed25519-openssh.plain");
    let half = &plain[..plain.len() / 2];
    let public = file("ed25519-openssh.plain.pub");
    let certificate = file("pg/ca.crt");
    for text in ["", "hello", half, &public, &certificate, &file("dsa.plain")] {
        for passphrase in [None, Some("right")] {
            assert_eq!(try_read(text, passphrase), Err(UNREADABLE), "{text}");
        }
    }
}
