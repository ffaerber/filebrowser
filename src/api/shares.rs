use std::path::{Path as FsPath, PathBuf};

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
    if !st.shares || !user.perms.share {
        return Err(AppError::forbidden());
    }
    let base = st.user_base(&user)?;
    let abs = paths::resolve(&base, &req.path)?;
    tokio::fs::metadata(&abs).await?;
    let real = abs.canonicalize()?;
    let now = util::now();
    let share = Share {
        id: util::random_token(24),
        user_id: user.id,
        path: paths::to_rel(&base, &abs),
        target: paths::to_rel(&st.root, &real),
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
    // With share links off, links made before stop working too.
    if !st.shares {
        return Err(AppError::not_found());
    }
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
    // The link names a fixed place on disk. If that place is no longer inside
    // the owner's folder (their scope changed), the link is dead.
    let root = paths::resolve(&st.root, &share.target)?.canonicalize()?;
    if !root.starts_with(&base) {
        return Err(AppError::not_found());
    }
    let target = paths::resolve(&root, sub)?;
    Ok((root, target))
}

/// Keep share links in step with the files they point to: after `removed`
/// (a real path) was deleted or replaced, links to it or anything inside it
/// are removed; after it was moved to `moved_to`, they follow it.
/// Applies to every user's links, not only those of whoever made the change.
pub fn forget_path(st: &AppState, removed: &FsPath, moved_to: Option<&FsPath>) -> AppResult<()> {
    let bases: Vec<(u64, Option<PathBuf>)> = st
        .db
        .read(|d| d.users.iter().map(|u| (u.id, st.existing_user_base(u))).collect());
    let base_of = |id: u64| bases.iter().find(|(u, _)| *u == id).and_then(|(_, b)| b.clone());
    let affected = st
        .db
        .read(|d| d.shares.iter().any(|s| st.root.join(&s.target).starts_with(removed)));
    if !affected {
        return Ok(());
    }
    st.db.write(|d| {
        d.shares.retain_mut(|s| {
            let real = st.root.join(&s.target);
            let Ok(rest) = real.strip_prefix(removed) else {
                return true;
            };
            let (Some(to), Some(base)) = (moved_to, base_of(s.user_id)) else {
                return false;
            };
            let new = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            if !new.starts_with(&base) || !new.starts_with(&st.root) {
                return false;
            }
            s.target = paths::to_rel(&st.root, &new);
            s.path = paths::to_rel(&base, &new);
            true
        });
        Ok::<_, AppError>(())
    })
}

/// Give links made before `target` existed their real location, resolved
/// through the owner's current scope (what those links used to do).
pub fn migrate(st: &AppState) -> anyhow::Result<()> {
    let todo: Vec<(String, u64, String)> = st.db.read(|d| {
        d.shares
            .iter()
            .filter(|s| s.target.is_empty())
            .map(|s| (s.id.clone(), s.user_id, s.path.clone()))
            .collect()
    });
    if todo.is_empty() {
        return Ok(());
    }
    let mut found = Vec::new();
    for (id, user_id, path) in todo {
        let owner = st.db.read(|d| d.user(user_id).cloned());
        let real = owner
            .and_then(|u| st.user_base(&u).ok())
            .and_then(|base| paths::resolve(&base, &path).ok())
            .and_then(|p| p.canonicalize().ok());
        found.push((id, real.map(|r| paths::to_rel(&st.root, &r))));
    }
    st.db.write(|d| {
        d.shares.retain_mut(|s| match found.iter().find(|(id, _)| *id == s.id) {
            Some((_, Some(t))) => {
                s.target = t.clone();
                true
            }
            Some((_, None)) => false,
            None => true,
        });
        Ok::<_, anyhow::Error>(())
    })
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
