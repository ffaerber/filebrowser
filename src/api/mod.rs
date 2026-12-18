pub mod files;
pub mod oidc;
pub mod session;
pub mod shares;
pub mod users;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{delete, get, post, put},
};

use crate::state::AppState;

const MAX_JSON_BODY: usize = 64 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/login", post(session::login).layer(DefaultBodyLimit::max(16 * 1024)))
        .route("/auth/config", get(oidc::config))
        .route("/auth/oidc/login", get(oidc::login))
        .route("/auth/oidc/callback", get(oidc::callback))
        .route("/logout", post(session::logout))
        .route("/me", get(session::me))
        .route("/me/password", put(session::change_password))
        .route("/files", get(files::get).delete(files::delete))
        .route("/files/download", get(files::download))
        .route("/files/archive", get(files::archive))
        .route("/files/content", get(files::read_content).put(files::write_content))
        .route("/files/upload", post(files::upload).layer(DefaultBodyLimit::disable()))
        .route("/files/mkdir", post(files::mkdir))
        .route("/files/move", post(files::move_or_copy))
        .route("/files/search", get(files::search))
        .route("/users", get(users::list).post(users::create))
        .route("/users/{id}", put(users::update).delete(users::delete))
        .route("/shares", get(shares::list).post(shares::create))
        .route("/shares/{id}", delete(shares::delete))
        .route("/public/{id}", get(shares::public_get))
        .route("/public/{id}/download", get(shares::public_download))
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY))
}
