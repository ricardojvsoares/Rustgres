//! One SSH connection for everybody who uses the same saved connection.

use super::{SshServer, Tunnel, TunnelFail, failed};
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared, WeakShared},
};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};
use tokio::sync::watch;

type Attempt = BoxFuture<'static, Result<Arc<Tunnel>, TunnelFail>>;

/// The tunnel of a saved connection. It opens when somebody needs it, and again after it was lost.
/// Its users keep it open, not this.
pub struct SharedTunnel {
    server: SshServer,
    state: Arc<Mutex<State>>,
    /// Whether nobody may get it any more. Only changed while `state` is locked.
    ended: watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    /// Only the last one gets new users. There are others while something still uses a tunnel whose
    /// server no longer answers.
    opened: Vec<Weak<Tunnel>>,
    /// Exists while somebody waits for it, so an attempt that nobody waits for any more ends.
    attempt: Option<WeakShared<Attempt>>,
}

impl SharedTunnel {
    pub fn new(server: SshServer) -> SharedTunnel {
        SharedTunnel { server, state: Arc::default(), ended: watch::Sender::new(false) }
    }

    pub fn server(&self) -> &SshServer {
        &self.server
    }

    /// Everybody who asks while a login is on its way gets the result of that one. Servers limit
    /// how often one may try.
    pub async fn get(&self) -> Result<Arc<Tunnel>, TunnelFail> {
        let attempt = {
            let mut state = lock(&self.state);
            if *self.ended.borrow() {
                return Err(deleted());
            }
            let last = state.opened.last().and_then(Weak::upgrade);
            if let Some(tunnel) = last.filter(|tunnel| tunnel.is_usable()) {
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
        let mut ended = self.ended.subscribe();
        let work = async move {
            let tunnel = tokio::select! {
                tunnel = Tunnel::open(&server) => tunnel?,
                _ = ended.wait_for(|ended| *ended) => return Err(deleted()),
            };
            let mut state = lock(&state);
            if *ended.borrow() {
                return Err(deleted());
            }
            state.opened.retain(|tunnel| tunnel.strong_count() > 0);
            state.opened.push(Arc::downgrade(&tunnel));
            Ok(tunnel)
        };
        work.boxed().shared()
    }

    /// Never opens again, and gets no new users. Returns what is still open.
    fn retire(&self) -> Vec<Weak<Tunnel>> {
        let state = lock(&self.state);
        self.ended.send_replace(true);
        state.opened.clone()
    }
}

fn deleted() -> TunnelFail {
    failed("The connection was deleted.").into()
}

/// The tunnels of the saved connections, by the connection's id. It keeps none alive. Usually there
/// is one for each connection, and more only while something still uses earlier settings.
#[derive(Default)]
pub struct Tunnels {
    entries: Mutex<HashMap<String, Vec<Weak<SharedTunnel>>>>,
}

impl Tunnels {
    /// Returns the connection's tunnel to this server, so that everybody shares it. Nobody may
    /// delete the connection meanwhile, or `retire` could miss it.
    pub fn of(&self, connection: &str, server: SshServer) -> Arc<SharedTunnel> {
        let mut entries = lock(&self.entries);
        entries.retain(|_, tunnels| {
            tunnels.retain(|tunnel| tunnel.strong_count() > 0);
            !tunnels.is_empty()
        });
        let tunnels = entries.entry(connection.to_owned()).or_default();
        let known = tunnels.iter().filter_map(Weak::upgrade).find(|known| known.server == server);
        known.unwrap_or_else(|| {
            let tunnel = Arc::new(SharedTunnel::new(server));
            tunnels.push(Arc::downgrade(&tunnel));
            tunnel
        })
    }

    /// Keeps everybody new out of the tunnels of a connection that was deleted, even a request that
    /// has read the settings before. Whatever uses them already goes on, because stopping it takes
    /// them too.
    pub fn retire(&self, connection: &str) -> Retired {
        let tunnels = lock(&self.entries).remove(connection).unwrap_or_default();
        let tunnels = tunnels.iter().filter_map(Weak::upgrade);
        Retired(tunnels.flat_map(|tunnel| tunnel.retire()).collect())
    }
}

/// The tunnels that only their last users have. It keeps none open.
pub struct Retired(Vec<Weak<Tunnel>>);

impl Retired {
    /// Closes them for everybody who still uses them.
    pub fn end(self) {
        self.0.iter().filter_map(Weak::upgrade).for_each(|tunnel| tunnel.end());
    }
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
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
        pg::{
            event::PgFail,
            tunnel::{Hop, KEY_KINDS, LOGIN_TIMEOUT, Login, NO_ANSWER, Proof},
        },
        secret::Secret,
    };
    use russh::{
        Channel, ChannelId, Error,
        keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
        server::{self, Auth, ChannelOpenHandle, Session},
    };
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::{
        io::{self, AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::Notify,
        time::{Instant, sleep, timeout},
    };

    /// The network between a tunnel and its server, in memory.
    #[derive(Default)]
    struct Line {
        silent: Notify,
        /// How many bytes the server got in its channels.
        arrived: AtomicUsize,
    }

    /// Lets everybody in.
    struct Server {
        manner: Manner,
        line: Arc<Line>,
        asked: Vec<ChannelOpenHandle>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Manner {
        /// It never says what became of a channel.
        Mute,
        /// It opens every channel, and says nothing in it.
        Quiet,
        /// It says something in each channel now and then, and does not listen.
        Talking,
    }

    impl server::Handler for Server {
        type Error = Error;

        async fn auth_none(&mut self, _: &str) -> Result<Auth, Error> {
            Ok(Auth::Accept)
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            channel: Channel<server::Msg>,
            _: &str,
            _: u32,
            _: &str,
            _: u32,
            reply: ChannelOpenHandle,
            _: &mut Session,
        ) -> Result<(), Error> {
            match self.manner {
                Manner::Mute => self.asked.push(reply),
                Manner::Quiet => reply.accept().await,
                Manner::Talking => {
                    reply.accept().await;
                    tokio::spawn(async move {
                        while channel.data(&b"x"[..]).await.is_ok() {
                            sleep(Duration::from_secs(5)).await;
                        }
                    });
                }
            }
            Ok(())
        }

        async fn data(&mut self, _: ChannelId, data: &[u8], _: &mut Session) -> Result<(), Error> {
            self.line.arrived.fetch_add(data.len(), Ordering::Relaxed);
            Ok(())
        }
    }

    /// A tunnel in memory. After the notice, nothing arrives any more on either side, but the
    /// server learns when Rustgres closes the connection. What a talking server says still arrives.
    async fn tunnel(
        manner: Manner,
        line: Arc<Line>,
    ) -> (SshServer, Arc<Tunnel>, impl Future<Output = Result<(), Error>>) {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        let password = Secret::from(format!("{:x}", getrandom::u64().unwrap()));
        let server = SshServer {
            host: "nowhere.invalid".into(),
            port: 22,
            user: "ana".into(),
            login: Login::Password(password.clone()),
            approved: Some(key.public_key().clone()),
            through: None,
        };
        let mut config = server::Config::default();
        config.keys = vec![key];
        config.inactivity_timeout = None;
        let (near, mut here) = io::duplex(64 * 1024);
        let (mut there, far) = io::duplex(64 * 1024);
        let handler = Server { manner, line: line.clone(), asked: Vec::new() };
        tokio::spawn(async move {
            if manner == Manner::Talking {
                let (mut from_near, mut to_near) = io::split(here);
                let (mut from_far, mut to_far) = io::split(there);
                let said = async {
                    tokio::select! {
                        _ = io::copy(&mut from_near, &mut to_far) => {}
                        _ = line.silent.notified() => {}
                    }
                    io::copy(&mut from_near, &mut io::sink()).await
                };
                tokio::select! {
                    _ = said => {}
                    _ = io::copy(&mut from_far, &mut to_near) => {}
                }
                return;
            }
            tokio::select! {
                _ = io::copy_bidirectional(&mut here, &mut there) => {}
                _ = line.silent.notified() => {}
            }
            // This says whether the other end is still there.
            while here.write(&[]).await.is_ok() {
                sleep(Duration::from_millis(100)).await;
            }
        });
        let serving = server::run_stream(Arc::new(config), far, handler);
        let (serving, handle) = tokio::join!(serving, server.greet(near, KEY_KINDS.to_vec()));
        let Ok((handle, cut)) = handle else { panic!("the server was not accepted") };
        let hop = Hop { server: &server, jump: None, before: None };
        let tunnel = hop.log_in(handle, cut, Proof::Password(&password)).await.unwrap();
        (server, tunnel, serving.unwrap())
    }

    fn nowhere() -> SshServer {
        SshServer {
            host: "nowhere.invalid".into(),
            port: 22,
            user: "ana".into(),
            login: Login::Password("secret".into()),
            approved: None,
            through: None,
        }
    }

    #[test]
    fn a_connection_has_one_tunnel_to_each_server() {
        let tunnels = Tunnels::default();
        let first = tunnels.of("a", nowhere());
        assert!(Arc::ptr_eq(&first, &tunnels.of("a", nowhere())));
        assert!(!Arc::ptr_eq(&first, &tunnels.of("b", nowhere())));
        let other = SshServer { login: Login::Password("new".into()), ..nowhere() };
        let changed = tunnels.of("a", other);
        assert!(!Arc::ptr_eq(&first, &changed));

        // The secrets leave the memory with the last user.
        let weak = Arc::downgrade(&first);
        drop(first);
        assert!(weak.upgrade().is_none());
        drop(changed);
        tunnels.of("c", nowhere());
        assert!(!lock(&tunnels.entries).contains_key("a"), "nothing piles up");
    }

    #[tokio::test(start_paused = true)]
    async fn the_tunnels_of_a_deleted_connection_serve_until_they_end() {
        let (server, tunnel, serving) = tunnel(Manner::Quiet, Arc::default()).await;
        let tunnels = Tunnels::default();
        let shared = tunnels.of("a", server.clone());
        lock(&shared.state).opened.push(Arc::downgrade(&tunnel));
        // One that was opened after the first server had stopped answering.
        let (_, second, serving_second) = self::tunnel(Manner::Quiet, Arc::default()).await;
        lock(&shared.state).opened.push(Arc::downgrade(&second));
        let other = tunnels.of("b", server);
        let retired = tunnels.retire("a");
        let fail = PgFail::from(shared.get().await.err().unwrap());
        assert_eq!(fail.message, "The connection was deleted.");
        // Whoever has it can still open a channel, such as for a request to stop.
        let mut stream = tunnel.stream("db", 5432).await.unwrap();
        retired.end();
        for serving in [serving.boxed_local(), serving_second.boxed_local()] {
            assert!(timeout(Duration::from_secs(1), serving).await.is_ok(), "it is still open");
        }
        // Its users still exist, but nothing works any more.
        assert!(stream.write_all(b"x").await.is_err() || stream.flush().await.is_err());
        assert!(tunnel.is_closed());
        let fail = PgFail::from(other.get().await.err().unwrap());
        assert_eq!(fail.message, "The SSH server nowhere.invalid was not found.");
    }

    #[tokio::test]
    async fn a_login_on_its_way_ends_with_its_connection() {
        // It takes the call and says nothing.
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = silent.local_addr().unwrap().port();
        let tunnels = Tunnels::default();
        let shared = tunnels.of("a", SshServer { host: "127.0.0.1".into(), port, ..nowhere() });
        let start = Instant::now();
        let (result, mut call) = tokio::join!(shared.get(), async {
            let (call, _) = silent.accept().await.unwrap();
            tunnels.retire("a");
            call
        });
        assert_eq!(PgFail::from(result.err().unwrap()).message, "The connection was deleted.");
        let mut heard = Vec::new();
        // The line closes too.
        let _ = call.read_to_end(&mut heard).await;
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    // The other tests are in `server/tests`. These would take minutes there, but here the clock
    // jumps ahead whenever everybody waits.

    #[tokio::test(start_paused = true)]
    async fn a_tunnel_without_answers_is_replaced_and_ends() {
        let (server, tunnel, serving) = tunnel(Manner::Mute, Arc::default()).await;
        assert!(timeout(LOGIN_TIMEOUT, tunnel.stream("db", 5432)).await.is_err());
        let shared = SharedTunnel::new(server);
        lock(&shared.state).opened.push(Arc::downgrade(&tunnel));
        assert!(shared.get().await.is_ok(), "the server may only be slow");
        sleep(NO_ANSWER).await;
        // It tries to open another one, but nobody is at this address.
        assert!(shared.get().await.is_err());
        assert!(!tunnel.is_closed(), "other channels still work");
        drop(tunnel);
        let ended = timeout(Duration::from_secs(1), serving).await;
        assert!(ended.is_ok(), "nobody uses it any more");
    }

    /// Whoever leaves does not wait until the last of it is on its way.
    #[tokio::test(start_paused = true)]
    async fn what_was_written_last_arrives() {
        let line = Arc::<Line>::default();
        let (_, tunnel, serving) = tunnel(Manner::Quiet, line.clone()).await;
        let mut stream = tunnel.stream("db", 5432).await.unwrap();
        // More than is on the line at once.
        stream.write_all(&[1; 1 << 20]).await.unwrap();
        assert!(line.arrived.load(Ordering::Relaxed) < 1 << 20, "too little for this test");
        stream.shutdown().await.unwrap();
        drop((stream, tunnel));
        assert!(timeout(Duration::from_secs(1), serving).await.is_ok(), "it is still open");
        assert_eq!(line.arrived.load(Ordering::Relaxed), 1 << 20);
    }

    /// The library sends nothing else until the keys are exchanged, not even a goodbye.
    #[tokio::test(start_paused = true)]
    async fn an_unfinished_exchange_of_keys_does_not_keep_a_tunnel_open() {
        let line = Arc::<Line>::default();
        let (_, tunnel, serving) = tunnel(Manner::Quiet, line.clone()).await;
        line.silent.notify_one();
        tunnel.handle.rekey_soon().await.unwrap();
        sleep(Duration::from_secs(1)).await;
        assert!(!tunnel.is_closed());
        drop(tunnel);
        assert!(timeout(Duration::from_secs(10), serving).await.is_ok(), "it is still open");
    }

    /// The library takes a server for alive as long as anything arrives.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_talks_but_never_answers_is_cut() {
        for is_in_use in [false, true] {
            let line = Arc::<Line>::default();
            let (_, tunnel, serving) = tunnel(Manner::Talking, line.clone()).await;
            let (mut from, mut to) = io::split(tunnel.stream("db", 5432).await.unwrap());
            // Like `tokio-postgres`, which reads in the same task. The library does not wake one
            // that only writes.
            let user = tokio::spawn(async move {
                let mut nowhere = io::sink();
                tokio::select! {
                    _ = io::copy(&mut from, &mut nowhere) => {}
                    _ = to.write_all(&[0; 1 << 24]) => {}
                }
            });
            // As long as the server answers, a channel that takes nothing does not matter.
            sleep(Duration::from_secs(3600)).await;
            assert!(tunnel.is_usable() && !user.is_finished());

            line.silent.notify_one();
            tunnel.handle.rekey_soon().await.unwrap();
            let tunnel = is_in_use.then_some(tunnel);
            let ended = timeout(Duration::from_secs(300), serving).await;
            assert!(ended.is_ok(), "it is still open, in use: {is_in_use}");
            assert!(timeout(Duration::from_secs(1), user).await.is_ok());
            assert!(tunnel.is_none_or(|tunnel| tunnel.is_closed()));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_tunnel_stays_and_a_silent_one_ends() {
        for is_writing in [false, true] {
            let line = Arc::<Line>::default();
            let (_, tunnel, _serving) = tunnel(Manner::Quiet, line.clone()).await;
            let mut stream = tunnel.stream("db", 5432).await.unwrap();
            sleep(Duration::from_secs(600)).await;
            assert!(tunnel.is_usable(), "nobody used it, but the server is there");

            line.silent.notify_one();
            let start = Instant::now();
            if is_writing {
                // More than the line takes, so that the tunnel is stuck in the middle of a write.
                let _ = timeout(Duration::from_secs(1), stream.write_all(&[0; 1 << 20])).await;
            }
            let ended = async {
                while !tunnel.is_closed() {
                    sleep(Duration::from_secs(1)).await;
                }
            };
            timeout(Duration::from_secs(100), ended).await.expect("the loss is not noticed");
            let seconds = start.elapsed().as_secs();
            assert!((40..80).contains(&seconds), "it took {seconds} seconds");
        }
    }
}
