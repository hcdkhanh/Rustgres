//! SSH servers for the tests: the way to the one in `compose.test.yaml`, and one that does odd
//! things which that one cannot be told to do.

use russh::{
    Channel, ChannelOpenFailure, Error, MethodKind, MethodSet, Preferred,
    keys::{PublicKey, load_secret_key},
    server::{self, Auth, ChannelOpenHandle, Config, Msg, Response, Session, VerifiedPublicKey},
};
use rustgres::pg::tunnel::{Login, SshServer};
use std::{
    borrow::Cow,
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
};

/// The password of the user `ana`.
pub const PASSWORD: &str = "ssh-word";

/// A file that the test server made when it started.
pub fn file(name: &str) -> String {
    fs::read_to_string(format!("/keys/{name}")).unwrap()
}

pub fn public_key(name: &str) -> PublicKey {
    PublicKey::from_openssh(&file(name)).unwrap()
}

/// The login with a private key that has no passphrase.
pub fn key() -> Login {
    Login::Key { key: file("ed25519-openssh.plain").into(), passphrase: None }
}

pub fn password(text: &str) -> Login {
    Login::Password(text.into())
}

/// The server of `compose.test.yaml`, with its key approved.
pub fn ssh(port: u16, login: Login) -> SshServer {
    SshServer {
        host: "ssh".into(),
        port,
        user: "ana".into(),
        login,
        approved: Some(public_key("host-a-ed25519.pub")),
    }
}

/// How an odd server behaves. By default it lets everybody in and forwards every channel.
#[derive(Clone)]
pub struct Odd {
    /// The file with its private key.
    pub key: &'static str,
    pub preferred: Preferred,
    /// The ways to log in that it names. None means that nobody has to.
    pub methods: Vec<MethodKind>,
    /// What it asks, and whether the answer is shown while it is typed.
    pub questions: &'static [(&'static str, bool)],
    pub login: Reaction,
    /// Whether it says anything when a channel is opened.
    pub answers_openings: bool,
    /// Tries to open a channel to the client after the login.
    pub opens_channel: bool,
    /// What each channel after the first waits before it forwards anything.
    pub later: Duration,
}

/// What the odd server does with a login that has a password, a key or answers.
#[derive(Clone, Copy, PartialEq)]
pub enum Reaction {
    Accept,
    Refuse,
    /// Accepts it, and wants a second one.
    WantMore,
    HangUp,
}

impl Default for Odd {
    fn default() -> Self {
        Odd {
            key: "ed25519-openssh.plain",
            preferred: Preferred::default(),
            methods: Vec::new(),
            questions: &[],
            login: Reaction::Accept,
            answers_openings: true,
            opens_channel: false,
            later: Duration::ZERO,
        }
    }
}

/// An odd server that runs.
pub struct Running {
    pub port: u16,
    key: String,
    heard: Arc<Mutex<Vec<String>>>,
}

impl Running {
    /// The way to this server, with its key approved.
    pub fn server(&self, login: Login) -> SshServer {
        let approved = Some(public_key(&self.key));
        SshServer { host: "127.0.0.1".into(), port: self.port, approved, ..ssh(0, login) }
    }

    /// Everything that it was told, in order.
    pub fn heard(&self) -> Vec<String> {
        self.heard.lock().unwrap().clone()
    }
}

impl Odd {
    pub async fn start(self) -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::<Mutex<Vec<String>>>::default();
        let running = Running { port, key: format!("{}.pub", self.key), heard: heard.clone() };
        let mut config = Config::default();
        config.keys = vec![load_secret_key(format!("/keys/{}", self.key), None).unwrap()];
        config.preferred = self.preferred.clone();
        config.auth_rejection_time = Duration::ZERO;
        config.methods = MethodSet::from(self.methods.as_slice());
        let config = Arc::new(config);
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                heard.lock().unwrap().push("connected".into());
                let visit = Visit { odd: self.clone(), heard: heard.clone(), channels: 0 };
                let config = config.clone();
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, stream, visit).await {
                        let _ = session.await;
                    }
                });
            }
        });
        running
    }
}

struct Visit {
    odd: Odd,
    heard: Arc<Mutex<Vec<String>>>,
    channels: usize,
}

impl Visit {
    fn hear(&self, what: String) {
        self.heard.lock().unwrap().push(what);
    }

    fn react(&self) -> Result<Auth, Error> {
        match self.odd.login {
            Reaction::Accept => Ok(Auth::Accept),
            Reaction::Refuse => Ok(Auth::reject()),
            Reaction::WantMore => Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: true,
            }),
            Reaction::HangUp => Err(Error::Disconnect),
        }
    }
}

impl server::Handler for Visit {
    type Error = Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Error> {
        self.hear(format!("user {user}"));
        Ok(if self.odd.methods.is_empty() { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Error> {
        self.hear(format!("password {password}"));
        self.react()
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Error> {
        self.hear(format!("key of {user}: {}", key.algorithm));
        self.react()
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _: &str,
        _: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Error> {
        let Some(answers) = response else {
            let ask = |&(text, shown): &(&'static str, bool)| (Cow::Borrowed(text), shown);
            return Ok(Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts: self.odd.questions.iter().map(ask).collect(),
            });
        };
        let answers = answers.map(|answer| String::from_utf8(answer.to_vec()).unwrap());
        self.hear(format!("answers {:?}", answers.collect::<Vec<_>>()));
        self.react()
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Error> {
        if self.odd.opens_channel {
            let (handle, heard) = (session.handle(), self.heard.clone());
            tokio::spawn(async move {
                let opened = handle.channel_open_forwarded_tcpip("127.0.0.1", 80, "127.0.0.1", 81);
                let how = if opened.await.is_ok() { "accepted" } else { "refused" };
                heard.lock().unwrap().push(format!("the client {how} a channel"));
            });
        }
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Error> {
        self.hear(format!("open {host}:{port}"));
        if !self.odd.answers_openings {
            tokio::spawn(async move {
                std::future::pending::<()>().await;
                drop((channel, reply));
            });
            return Ok(());
        }
        let wait = if self.channels > 0 { self.odd.later } else { Duration::ZERO };
        self.channels += 1;
        let to = (host.to_owned(), port as u16);
        tokio::spawn(async move {
            let Ok(mut to) = TcpStream::connect(to).await else {
                return reply.reject(ChannelOpenFailure::ConnectFailed).await;
            };
            reply.accept().await;
            tokio::time::sleep(wait).await;
            let _ = copy_bidirectional(&mut channel.into_stream(), &mut to).await;
        });
        Ok(())
    }
}
