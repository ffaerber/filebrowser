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
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Inner {
    /// Canonical directory a user is confined to. Created if missing.
    pub fn user_base(&self, user: &User) -> AppResult<PathBuf> {
        let dir = self.root.join(paths::clean(&user.scope)?);
        std::fs::create_dir_all(&dir)?;
        let real = dir.canonicalize()?;
        if !real.starts_with(&self.root) {
            return Err(crate::error::AppError::forbidden());
        }
        Ok(real)
    }
}
