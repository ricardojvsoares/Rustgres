pub mod config;
pub mod error;
pub mod http;
pub mod import;
pub mod pg;
pub mod secret;
pub mod sql;
pub mod store;

use std::{sync::Arc, time::Duration};

/// How long an import may wait for its next part.
const IMPORT_IDLE: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<config::Config>,
    pub store: Arc<store::Store>,
    pub sessions: Arc<pg::registry::Registry>,
    pub catalogs: Arc<pg::catalog::Catalogs>,
    pub imports: Arc<pg::imports::Imports>,
    pub tunnels: Arc<pg::tunnel::Tunnels>,
    pub auth: Arc<http::auth::Auth>,
}

impl AppState {
    /// Must be called inside a Tokio runtime.
    pub fn new(config: config::Config, store: store::Store) -> AppState {
        AppState {
            auth: Arc::new(http::auth::Auth::new(&config, store.cipher())),
            sessions: Arc::new(pg::registry::Registry::new(Default::default())),
            catalogs: Arc::new(pg::catalog::Catalogs::new()),
            imports: Arc::new(pg::imports::Imports::new(IMPORT_IDLE)),
            tunnels: Arc::default(),
            config: Arc::new(config),
            store: Arc::new(store),
        }
    }

    /// Uses the store on a thread that may block.
    pub async fn with_store<T: Send + 'static>(
        &self,
        work: impl FnOnce(&store::Store) -> Result<T, error::ApiError> + Send + 'static,
    ) -> Result<T, error::ApiError> {
        let store = self.store.clone();
        let result = tokio::task::spawn_blocking(move || work(&store)).await;
        result.map_err(|e| error::ApiError::internal(e.to_string()))?
    }
}
