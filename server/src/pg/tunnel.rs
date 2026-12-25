//! Reaches Postgres through an SSH server.

pub mod key;

use super::event::{FailKind, PgFail};
use crate::secret::Secret;
use russh::{
    AlgorithmKind, Error, MethodKind, MethodSet, SshId,
    client::{self, AuthResult, Config, Handle, KeyboardInteractiveAuthResponse},
    kex,
    keys::{
        Algorithm, EcdsaCurve, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey,
        PublicKeyOrCertificate,
    },
};
use std::{
    borrow::Cow,
    io::ErrorKind,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpStream, lookup_host},
    time::timeout,
};

/// For the way from the first contact to the login.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the SSH server may be silent before it is asked for a sign of life.
const SILENCE: Duration = Duration::from_secs(15);
/// How many signs of life may be missing.
const MISSING: usize = 3;
/// What a channel receives before its reader takes any of it. A tab that nobody reads costs about
/// twice this much memory. More would make one tab faster on a slow line, and slower on a fast one.
const WINDOW: u32 = 512 * 1024;

const KEY_EXCHANGES: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::ECDH_SHA2_NISTP256,
    kex::ECDH_SHA2_NISTP384,
    kex::ECDH_SHA2_NISTP521,
    kex::DH_GEX_SHA256,
    kex::DH_G16_SHA512,
    kex::DH_G18_SHA512,
    kex::DH_G14_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

/// The kinds of keys that a server may have. RSA signs with SHA-2 only.
const KEY_KINDS: [Algorithm; 6] = [
    Algorithm::Ed25519,
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
    Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
    Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
];

/// How to log in to an SSH server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshServer {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub login: Login,
    /// The key that the user has confirmed. Without one, every login ends before it begins.
    pub approved: Option<PublicKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    Password(Secret),
    Key { key: Secret, passphrase: Option<Secret> },
}

#[derive(Debug, Clone)]
pub enum TunnelFail {
    /// The server's key is not the approved one. The message is for those who cannot ask the user.
    UnknownKey {
        key: Box<PublicKey>,
        message: String,
    },
    Failed(PgFail),
}

impl From<PgFail> for TunnelFail {
    fn from(fail: PgFail) -> Self {
        TunnelFail::Failed(fail)
    }
}

impl From<TunnelFail> for PgFail {
    fn from(fail: TunnelFail) -> Self {
        match fail {
            TunnelFail::UnknownKey { message, .. } => failed(message),
            TunnelFail::Failed(fail) => fail,
        }
    }
}

fn failed(message: impl Into<String>) -> PgFail {
    PgFail::new(FailKind::Connection, message)
}

impl SshServer {
    fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    async fn dial(&self) -> Result<TcpStream, PgFail> {
        let found = lookup_host((self.host.as_str(), self.port)).await;
        let addresses: Vec<_> = found
            .map_err(|_| failed(format!("The SSH server {} was not found.", self.host)))?
            .collect();
        let stream = TcpStream::connect(&*addresses).await.map_err(|e| {
            let kind = match e.kind() {
                ErrorKind::ConnectionRefused => FailKind::Refused,
                _ => FailKind::Connection,
            };
            PgFail::new(kind, format!("Nothing answers at {}.", self.address()))
        })?;
        // Statements are small, and somebody waits for them. If it fails, they are only slower.
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    /// The kinds of keys to ask for. The approved one only, so that an update of either side, which
    /// may prefer another kind, does not look like a change.
    fn key_kinds(&self) -> Vec<Algorithm> {
        let is_rsa = |kind: &Algorithm| matches!(kind, Algorithm::Rsa { .. });
        let approved = self.approved.as_ref().map(PublicKey::algorithm);
        let wanted = |kind: &Algorithm| match &approved {
            Some(approved) => approved == kind || is_rsa(approved) && is_rsa(kind),
            None => true,
        };
        KEY_KINDS.into_iter().filter(wanted).collect()
    }

    /// Checks who the server is. Nothing about the user has been sent when this returns.
    async fn greet(
        &self,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        key_kinds: Vec<Algorithm>,
    ) -> Result<Handle<KeyCheck>, Greeting> {
        let mut config = Config::default();
        config.client_id = SshId::Standard(Cow::Borrowed("SSH-2.0-Rustgres"));
        config.window_size = WINDOW;
        config.keepalive_interval = Some(SILENCE);
        config.keepalive_max = MISSING;
        // No sign of life is asked for while a write is stuck, as in an import on a dead line. This
        // ends it, and also an attempt that was given up while the keys were exchanged.
        config.inactivity_timeout = Some(SILENCE * (MISSING as u32 + 1));
        config.preferred.kex = Cow::Borrowed(KEY_EXCHANGES);
        config.preferred.key = Cow::Owned(key_kinds);
        let shown = Arc::new(OnceLock::new());
        let check = KeyCheck { approved: self.approved.clone(), shown: shown.clone() };
        client::connect_stream(Arc::new(config), stream, check).await.map_err(|e| match e {
            Error::UnknownKey if let Some(key) = shown.get() => {
                Greeting::UnknownKey(key.clone().into())
            }
            Error::NoCommonAlgo { kind, .. } => Greeting::NothingInCommon(kind),
            _ => Greeting::Ended,
        })
    }
}

/// Why nobody could log in yet.
enum Greeting {
    UnknownKey(Box<PublicKey>),
    NothingInCommon(AlgorithmKind),
    Ended,
}

/// Compares the server's key with the approved one. Everything that a server may ask of its client
/// is refused by default, such as to open a channel.
struct KeyCheck {
    approved: Option<PublicKey>,
    shown: Arc<OnceLock<PublicKey>>,
}

impl client::Handler for KeyCheck {
    type Error = Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else { return Ok(false) };
        let _ = self.shown.set(key.clone());
        // The comment of a key means nothing.
        Ok(self.approved.as_ref().is_some_and(|approved| approved.key_data() == key.key_data()))
    }
}

/// An open SSH connection. It closes when the last user is gone.
pub struct Tunnel {
    handle: Handle<KeyCheck>,
    /// For messages.
    address: String,
}

impl Tunnel {
    pub async fn open(server: &SshServer) -> Result<Arc<Tunnel>, TunnelFail> {
        // Before anything is sent, so that a wrong passphrase does not count as a failed login.
        let proof = match &server.login {
            Login::Password(password) => Proof::Password(password),
            Login::Key { key, passphrase } => {
                let (key, passphrase) = (key.clone(), passphrase.clone());
                let read = move || key::read(&key, passphrase.as_ref());
                let read = tokio::task::spawn_blocking(read).await;
                let key = read.map_err(|_| failed(key::UNREADABLE))?.map_err(failed)?;
                Proof::Key(Arc::new(key))
            }
        };
        let work = async {
            let handle = Tunnel::greet(server).await?;
            Ok(Tunnel::log_in(server, handle, proof).await?)
        };
        timeout(LOGIN_TIMEOUT, work).await.unwrap_or_else(|_| {
            let address = server.address();
            Err(failed(format!("{address} did not answer in 10 seconds.")).into())
        })
    }

    async fn greet(server: &SshServer) -> Result<Handle<KeyCheck>, TunnelFail> {
        let address = server.address();
        let mut greeted = server.greet(server.dial().await?, server.key_kinds()).await;
        if server.approved.is_some()
            && let Err(Greeting::NothingInCommon(AlgorithmKind::Key)) = greeted
        {
            // The server no longer has the approved key. Ask which one it has instead.
            greeted = server.greet(server.dial().await?, KEY_KINDS.to_vec()).await;
        }
        greeted.map_err(|e| match e {
            Greeting::UnknownKey(key) => {
                let how = match server.approved {
                    Some(_) => "has changed",
                    None => "is not approved",
                };
                let message = format!("The key of {address} {how}. No login was sent.");
                TunnelFail::UnknownKey { key, message }
            }
            Greeting::NothingInCommon(_) => {
                failed("The SSH server only offers methods that are no longer safe.").into()
            }
            Greeting::Ended => {
                failed(format!("{address} closed the connection. Is it an SSH server?")).into()
            }
        })
    }

    async fn log_in(
        server: &SshServer,
        mut handle: Handle<KeyCheck>,
        proof: Proof<'_>,
    ) -> Result<Arc<Tunnel>, PgFail> {
        let result = match proof {
            Proof::Password(password) => with_password(&mut handle, &server.user, password).await,
            Proof::Key(key) => with_key(&mut handle, &server.user, key).await,
        };
        let tunnel = Tunnel { handle, address: server.address() };
        match result {
            Ok(Answer::Welcome) => Ok(Arc::new(tunnel)),
            Ok(Answer::MoreWanted) => Err(failed(
                "The SSH server asks for more than a key or a password. Rustgres does not support \
                 that.",
            )),
            Ok(Answer::OldSignature) => {
                Err(failed("The SSH server only offers methods that are no longer safe."))
            }
            // When the connection ends, the library reports a refused login without any methods.
            Ok(Answer::Refused(methods)) if !methods.is_empty() || !tunnel.is_closed() => {
                Err(refused(&server.user, &methods))
            }
            Ok(Answer::Refused(_)) | Err(_) => Err(tunnel.lost()),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    fn lost(&self) -> PgFail {
        failed(format!("The SSH connection to {} was lost.", self.address))
    }
}

/// What is ready to be sent.
enum Proof<'a> {
    Password(&'a Secret),
    Key(Arc<PrivateKey>),
}

/// What the server said to a login.
enum Answer {
    Welcome,
    /// It accepts these ways instead.
    Refused(MethodSet),
    /// It asks for a code, or for a second way to log in.
    MoreWanted,
    /// It takes RSA keys only with SHA-1.
    OldSignature,
}

impl From<AuthResult> for Answer {
    fn from(result: AuthResult) -> Self {
        match result {
            AuthResult::Success => Answer::Welcome,
            AuthResult::Failure { partial_success: true, .. } => Answer::MoreWanted,
            AuthResult::Failure { remaining_methods, .. } => Answer::Refused(remaining_methods),
        }
    }
}

fn refused(user: &str, methods: &MethodSet) -> PgFail {
    let mut accepted = Vec::new();
    for method in methods.iter() {
        let name = match method {
            MethodKind::PublicKey => "key",
            // Most servers ask only for the password this way.
            MethodKind::Password | MethodKind::KeyboardInteractive => "password",
            _ => continue,
        };
        if !accepted.contains(&name) {
            accepted.push(name);
        }
    }
    let mut message = format!("The SSH server refused the login of {user}.");
    if !accepted.is_empty() {
        message += &format!(" It accepts: {}.", accepted.join(", "));
    }
    failed(message)
}

async fn with_key(
    handle: &mut Handle<KeyCheck>,
    user: &str,
    key: Arc<PrivateKey>,
) -> Result<Answer, Error> {
    let mut hash = None;
    if key.algorithm().is_rsa() {
        // A server that does not say what it accepts gets SHA-256, which is the most common.
        hash = handle.best_supported_rsa_hash().await?.unwrap_or(Some(HashAlg::Sha256));
        if hash.is_none() {
            return Ok(Answer::OldSignature);
        }
    }
    let key = PrivateKeyWithHashAlg::new(key, hash);
    Ok(handle.authenticate_publickey(user, key).await?.into())
}

/// Sends the password once. A second way to send it would count as a second failed login.
async fn with_password(
    handle: &mut Handle<KeyCheck>,
    user: &str,
    password: &Secret,
) -> Result<Answer, Error> {
    let methods = match handle.authenticate_none(user).await?.into() {
        Answer::Refused(methods) => methods,
        other => return Ok(other),
    };
    if methods.contains(&MethodKind::Password) {
        return Ok(handle.authenticate_password(user, password.expose()).await?.into());
    }
    if !methods.contains(&MethodKind::KeyboardInteractive) {
        return Ok(Answer::Refused(methods));
    }
    let mut reply = handle.authenticate_keyboard_interactive_start(user, None).await?;
    let mut answered = false;
    loop {
        let prompts = match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(Answer::Welcome),
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success } => {
                return Ok(AuthResult::Failure { remaining_methods, partial_success }.into());
            }
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => prompts,
        };
        let answers = match &*prompts {
            [] => Vec::new(),
            // What is typed for a password is hidden.
            [question] if !question.echo && !answered => {
                answered = true;
                vec![password.expose().clone()]
            }
            _ => return Ok(Answer::MoreWanted),
        };
        reply = handle.authenticate_keyboard_interactive_respond(answers).await?;
    }
}
