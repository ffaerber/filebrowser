//! A self-hosted web file browser. The binary in `main.rs` is a thin CLI
//! around [`app`]; integration tests drive the same router.

pub mod api;
mod assets;
pub mod auth;
pub mod db;
pub mod error;
pub mod oidc;
pub mod paths;
pub mod state;
pub mod util;

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result, bail};
use axum::Router;
use tower_http::trace::TraceLayer;

use crate::{
    db::Db,
    state::{AppState, Inner},
};

/// Server settings besides the served root.
#[derive(Clone, Debug)]
pub struct Options {
    pub session_hours: u64,
    pub secure_cookie: bool,
    /// Allow username/password sign-in.
    pub local_login: bool,
    pub oidc: Option<oidc::OidcConfig>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            session_hours: 24,
            secure_cookie: false,
            local_login: true,
            oidc: None,
        }
    }
}

/// Build the shared state serving `root`.
pub fn make_state(db: Db, root: &Path, opts: Options) -> Result<AppState> {
    let root = root
        .canonicalize()
        .with_context(|| format!("root directory {}", root.display()))?;
    if !root.is_dir() {
        bail!("{} is not a directory", root.display());
    }
    let state = AppState(Arc::new(Inner {
        db,
        root,
        token_ttl_secs: opts.session_hours.max(1) * 3600,
        secure_cookie: opts.secure_cookie,
        local_login: opts.local_login,
        oidc: opts.oidc.map(oidc::Oidc::new).transpose()?.map(Arc::new),
        hashing: tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get()).min(8)),
    }));
    api::shares::migrate(&state)?;
    Ok(state)
}

/// The complete HTTP application: JSON API under `/api`, web UI elsewhere.
pub fn app(state: AppState) -> Router {
    Router::new()
        .nest("/api", api::router())
        .fallback(assets::serve)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
