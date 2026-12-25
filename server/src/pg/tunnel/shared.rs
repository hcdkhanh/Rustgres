//! One SSH connection for everybody who uses the same saved connection.

use super::{SshServer, Tunnel, TunnelFail};
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared, WeakShared},
};
use std::{
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

type Attempt = BoxFuture<'static, Result<Arc<Tunnel>, TunnelFail>>;

/// The tunnel of a saved connection. It opens when somebody needs it, and again after it was lost.
/// Its users keep it open, not this.
pub struct SharedTunnel {
    server: SshServer,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    open: Weak<Tunnel>,
    /// Exists while somebody waits for it, so an attempt that nobody waits for any more ends.
    attempt: Option<WeakShared<Attempt>>,
}

impl SharedTunnel {
    pub fn new(server: SshServer) -> SharedTunnel {
        SharedTunnel { server, state: Arc::default() }
    }

    /// Everybody who asks while a login is on its way gets the result of that one. Servers limit
    /// how often one may try.
    pub async fn get(&self) -> Result<Arc<Tunnel>, TunnelFail> {
        let attempt = {
            let mut state = lock(&self.state);
            if let Some(tunnel) = state.open.upgrade().filter(|tunnel| tunnel.is_usable()) {
                return Ok(tunnel);
            }
            // One that has failed is over, even if somebody has not picked up the result yet.
            let running = state.attempt.as_ref().and_then(WeakShared::upgrade);
            running.filter(|attempt| attempt.peek().is_none()).unwrap_or_else(|| {
                let attempt = self.attempt();
                state.attempt = attempt.downgrade();
                attempt
            })
        };
        attempt.await
    }

    fn attempt(&self) -> Shared<Attempt> {
        let (server, state) = (self.server.clone(), self.state.clone());
        let work = async move {
            let tunnel = Tunnel::open(&server).await?;
            lock(&state).open = Arc::downgrade(&tunnel);
            Ok(tunnel)
        };
        work.boxed().shared()
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Two are the same when they lead to the same server in the same way.
impl PartialEq for SharedTunnel {
    fn eq(&self, other: &Self) -> bool {
        self.server == other.server
    }
}

impl Eq for SharedTunnel {}

impl fmt::Debug for SharedTunnel {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_tuple("SharedTunnel").field(&self.server).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pg::tunnel::{KEY_KINDS, LOGIN_TIMEOUT, Login, NO_ANSWER, Proof},
        secret::Secret,
    };
    use russh::{
        Channel, Error,
        keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
        server::{self, Auth, ChannelOpenHandle, Session},
    };
    use std::time::Duration;
    use tokio::{
        io,
        time::{sleep, timeout},
    };

    /// Lets everybody in, and never says what became of a channel.
    struct Deaf(Vec<ChannelOpenHandle>);

    impl server::Handler for Deaf {
        type Error = Error;

        async fn auth_none(&mut self, _: &str) -> Result<Auth, Error> {
            Ok(Auth::Accept)
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            _: Channel<server::Msg>,
            _: &str,
            _: u32,
            _: &str,
            _: u32,
            reply: ChannelOpenHandle,
            _: &mut Session,
        ) -> Result<(), Error> {
            self.0.push(reply);
            Ok(())
        }
    }

    /// The other tests are in `server/tests`. This one would take three minutes there, but here the
    /// clock jumps ahead whenever everybody waits.
    #[tokio::test(start_paused = true)]
    async fn a_tunnel_without_answers_is_replaced_and_ends() {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        let server = SshServer {
            host: "nowhere.invalid".into(),
            port: 22,
            user: "ana".into(),
            login: Login::Password("secret".into()),
            approved: Some(key.public_key().clone()),
        };
        let mut config = server::Config::default();
        config.keys = vec![key];
        let (near, far) = io::duplex(64 * 1024);
        let serving = server::run_stream(Arc::new(config), far, Deaf(Vec::new()));
        let (serving, handle) = tokio::join!(serving, server.greet(near, KEY_KINDS.to_vec()));
        let Ok(handle) = handle else { panic!("the server was not accepted") };
        let password = Secret::from("secret");
        let tunnel = Tunnel::log_in(&server, handle, Proof::Password(&password)).await.unwrap();

        assert!(timeout(LOGIN_TIMEOUT, tunnel.stream("db", 5432)).await.is_err());
        let shared = SharedTunnel::new(server);
        lock(&shared.state).open = Arc::downgrade(&tunnel);
        assert!(shared.get().await.is_ok(), "the server may only be slow");
        sleep(NO_ANSWER).await;
        // It tries to open another one, but nobody is at this address.
        assert!(shared.get().await.is_err());
        assert!(!tunnel.is_closed(), "other channels still work");
        drop(tunnel);
        let ended = timeout(Duration::from_secs(1), serving.unwrap()).await;
        assert!(ended.is_ok(), "nobody uses it any more");
    }
}
