//! A way to Postgres that a test can hold up.

use super::TestDb;
use rustgres::pg::connect::ConnConfig;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

#[derive(Clone, Copy, Default)]
struct State {
    made: usize,
    /// Nothing passes on the connections that were made before this one, and nobody is told.
    held: usize,
}

pub struct Way {
    pub config: ConnConfig,
    state: watch::Sender<State>,
}

impl Way {
    pub async fn to(db: &TestDb) -> Way {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = ConnConfig { host: "127.0.0.1".into(), port, ..db.config.clone() };
        let (state, server) =
            (watch::Sender::<State>::default(), (db.config.host.clone(), db.config.port));
        let here = state.clone();
        tokio::spawn(async move {
            loop {
                let (near, _) = listener.accept().await.unwrap();
                let mut number = 0;
                here.send_modify(|state| {
                    number = state.made;
                    state.made += 1;
                });
                let far = TcpStream::connect(server.clone()).await.unwrap();
                let ((from_near, to_near), (from_far, to_far)) =
                    (near.into_split(), far.into_split());
                tokio::spawn(pass_on(from_near, to_far, number, here.subscribe()));
                tokio::spawn(pass_on(from_far, to_near, number, here.subscribe()));
            }
        });
        Way { config, state }
    }

    /// Holds up the connections that were made so far. New ones work.
    pub fn hold(&self) {
        self.state.send_modify(|state| state.held = state.made);
    }

    /// Also holds up the next connection.
    pub fn hold_next(&self) {
        self.state.send_modify(|state| state.held = state.made + 1);
    }

    pub fn release(&self) {
        self.state.send_modify(|state| state.held = 0);
    }
}

async fn pass_on(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    number: usize,
    mut state: watch::Receiver<State>,
) {
    let mut bytes = [0; 4096];
    while let Ok(count @ 1..) = from.read(&mut bytes).await {
        if state.wait_for(|state| number >= state.held).await.is_err()
            || to.write_all(&bytes[..count]).await.is_err()
        {
            return;
        }
    }
}
