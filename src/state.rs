use std::{path::PathBuf, sync::Arc};

use crate::{
    db::{Db, User},
    error::AppResult,
    paths,
};

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

pub struct Inner {
    pub db: Db,
    /// Canonical server root directory.
    pub root: PathBuf,
    pub token_ttl_secs: u64,
    pub secure_cookie: bool,
    /// Whether username/password sign-in is allowed.
    pub local_login: bool,
    pub oidc: Option<Arc<crate::oidc::Oidc>>,
    pub header_auth: Option<crate::HeaderAuth>,
    /// Public share links are allowed.
    pub shares: bool,
    /// A page elsewhere that makes links, with `{path}` for the file.
    pub share_page: Option<String>,
    /// Limits concurrent password hashing, which is deliberately expensive.
    pub hashing: tokio::sync::Semaphore,
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Inner {
    /// Canonical directory a user is confined to. Created if missing.
    /// The user's folder if it exists, without creating it.
    pub fn existing_user_base(&self, user: &User) -> Option<PathBuf> {
        let real = paths::resolve(&self.root, &user.scope).ok()?.canonicalize().ok()?;
        real.starts_with(&self.root).then_some(real)
    }

    pub fn user_base(&self, user: &User) -> AppResult<PathBuf> {
        // Check before creating anything, so a symlink on the way cannot make
        // us create folders outside the root.
        let dir = paths::resolve(&self.root, &user.scope)?;
        std::fs::create_dir_all(&dir)?;
        let real = dir.canonicalize()?;
        if !real.starts_with(&self.root) {
            return Err(crate::error::AppError::forbidden());
        }
        Ok(real)
    }
}
