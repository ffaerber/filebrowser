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
    /// Trust a header set by a sign-in gateway in front to name the user.
    pub header_auth: Option<HeaderAuth>,
    /// Allow public share links.
    pub shares: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            session_hours: 24,
            secure_cookie: false,
            local_login: true,
            oidc: None,
            header_auth: None,
            shares: true,
        }
    }
}

/// Sign-in by a trusted header: a gateway in front signs people in and names
/// them in `header`. Only safe when nothing else can reach this server.
#[derive(Clone, Debug)]
pub struct HeaderAuth {
    pub header: axum::http::HeaderName,
    /// Permissions for users the first time they are seen.
    pub perms: db::Perms,
    /// Folder for new non-admin users; `{username}` gives each their own.
    pub default_scope: String,
}

/// Header sign-in lets whoever can reach the port act as anyone, so it is
/// only allowed on a loopback address.
pub fn check_header_auth_address(address: &std::net::IpAddr) -> Result<()> {
    if !address.is_loopback() {
        bail!(
            "--auth-header needs --address to be a loopback address (127.0.0.1 or ::1), not {address}: \
             anyone who can reach the port could sign in as any user"
        );
    }
    Ok(())
}

/// Build the shared state serving `root`.
pub fn make_state(db: Db, root: &Path, opts: Options) -> Result<AppState> {
    let root = root
        .canonicalize()
        .with_context(|| format!("root directory {}", root.display()))?;
    if !root.is_dir() {
        bail!("{} is not a directory", root.display());
    }
    if opts.header_auth.is_some() && (opts.local_login || opts.oidc.is_some()) {
        bail!("--auth-header cannot be combined with password sign-in or OIDC");
    }
    let state = AppState(Arc::new(Inner {
        db,
        root,
        token_ttl_secs: opts.session_hours.max(1) * 3600,
        secure_cookie: opts.secure_cookie,
        local_login: opts.local_login,
        oidc: opts.oidc.map(oidc::Oidc::new).transpose()?.map(Arc::new),
        header_auth: opts.header_auth,
        shares: opts.shares,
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
