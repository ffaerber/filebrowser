use std::path::PathBuf;

use axum::{
    Json,
    extract::{Path, Query, Request, State},
    http::StatusCode,
    response::Response,
};
use serde::{Deserialize, Serialize};

use super::files::{self, Listing};
use crate::{
    auth::AuthUser,
    db::Share,
    error::{AppError, AppResult},
    paths,
    state::AppState,
    util,
};

#[derive(Serialize)]
pub struct ShareOut {
    pub id: String,
    pub path: String,
    pub owner: String,
    pub created: u64,
    pub expires: Option<u64>,
}

#[derive(Deserialize)]
pub struct CreateReq {
    pub path: String,
    /// Lifetime in hours; omitted or 0 means it never expires.
    pub expires_hours: Option<u64>,
}

pub async fn create(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Json(req): Json<CreateReq>,
) -> AppResult<(StatusCode, Json<ShareOut>)> {
    if !user.perms.share {
        return Err(AppError::forbidden());
    }
    let base = st.user_base(&user)?;
    let abs = paths::resolve(&base, &req.path)?;
    tokio::fs::metadata(&abs).await?;
    let now = util::now();
    let share = Share {
        id: util::random_token(24),
        user_id: user.id,
        path: paths::to_rel(&base, &abs),
        created: now,
        expires: req
            .expires_hours
            .filter(|h| *h > 0)
            .map(|h| now + h.saturating_mul(3600)),
    };
    st.db.write(|d| {
        d.shares.push(share.clone());
        Ok::<_, AppError>(())
    })?;
    let out = ShareOut {
        id: share.id,
        path: share.path,
        owner: user.username,
        created: share.created,
        expires: share.expires,
    };
    Ok((StatusCode::CREATED, Json(out)))
}

pub async fn list(State(st): State<AppState>, AuthUser(user): AuthUser) -> Json<Vec<ShareOut>> {
    let now = util::now();
    Json(st.db.read(|d| {
        d.shares
            .iter()
            .filter(|s| user.perms.admin || s.user_id == user.id)
            .filter(|s| s.expires.is_none_or(|e| e > now))
            .map(|s| ShareOut {
                id: s.id.clone(),
                path: s.path.clone(),
                owner: d.user(s.user_id).map(|u| u.username.clone()).unwrap_or_default(),
                created: s.created,
                expires: s.expires,
            })
            .collect()
    }))
}

pub async fn delete(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    st.db.write(|d| {
        let pos = d
            .shares
            .iter()
            .position(|s| s.id == id && (user.perms.admin || s.user_id == user.id))
            .ok_or_else(AppError::not_found)?;
        d.shares.remove(pos);
        // Opportunistically drop expired links.
        let now = util::now();
        d.shares.retain(|s| s.expires.is_none_or(|e| e > now));
        Ok::<_, AppError>(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Resolve a public share id and a sub-path inside it.
/// Returns (share root, target path).
fn resolve_public(st: &AppState, id: &str, sub: &str) -> AppResult<(PathBuf, PathBuf)> {
    let now = util::now();
    let (share, owner) = st
        .db
        .read(|d| {
            let s = d.shares.iter().find(|s| s.id == id)?;
            let u = d.user(s.user_id)?;
            Some((s.clone(), u.clone()))
        })
        .ok_or_else(AppError::not_found)?;
    if share.expires.is_some_and(|e| e <= now) || !owner.perms.share {
        return Err(AppError::not_found());
    }
    let base = st.user_base(&owner)?;
    let root = paths::resolve(&base, &share.path)?.canonicalize()?;
    let target = paths::resolve(&root, sub)?;
    Ok((root, target))
}

#[derive(Deserialize)]
pub struct PublicQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub inline: bool,
}

pub async fn public_get(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PublicQuery>,
) -> AppResult<Json<Listing>> {
    let (root, target) = resolve_public(&st, &id, &q.path)?;
    let mut l = files::listing(&root, &target).await?;
    if target == root {
        // The root of a share is shown by its own name, at path "".
        l.info.path = String::new();
    }
    Ok(Json(l))
}

pub async fn public_download(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PublicQuery>,
    req: Request,
) -> AppResult<Response> {
    let (_, target) = resolve_public(&st, &id, &q.path)?;
    files::serve_path(&target, q.inline, req).await
}
