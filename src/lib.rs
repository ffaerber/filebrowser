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
    /// A page elsewhere that makes links, in place of ours: its address, with
    /// `{path}` for the file. Needs `shares` off.
    pub share_page: Option<String>,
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
            share_page: None,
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

/// Check the address of a page that makes links: a web address with one
/// `{path}`, after the host.
pub fn check_share_page(page: &str) -> Result<()> {
    if page.matches("{path}").count() != 1 {
        bail!("--share-page needs {{path}} once, where the file's path goes");
    }
    let url = reqwest::Url::parse(&page.replace("{path}", "x")).context("--share-page is not a web address")?;
    let host = url.host_str().unwrap_or_default();
    if !matches!(url.scheme(), "http" | "https") || host.is_empty() {
        bail!("--share-page must be an http or https address");
    }
    let other = reqwest::Url::parse(&page.replace("{path}", "y")).context("--share-page is not a web address")?;
    if other.origin() != url.origin() {
        bail!("--share-page cannot have {{path}} in its host");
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
    if let Some(page) = &opts.share_page {
        check_share_page(page)?;
        if opts.shares {
            bail!("--share-page takes the place of the built-in share links: it needs --shares false");
        }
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
        share_page: opts.share_page,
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
