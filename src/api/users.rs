use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;

use super::session::PublicUser;
use crate::{
    auth::{self, AuthUser},
    db::{Perms, User},
    error::{AppError, AppResult},
    paths,
    state::AppState,
};

fn require_admin(u: &User) -> AppResult<()> {
    if u.perms.admin {
        Ok(())
    } else {
        Err(AppError::forbidden())
    }
}

fn normalise_scope(scope: &str) -> AppResult<String> {
    Ok(paths::clean(scope)?.to_string_lossy().replace('\\', "/"))
}

pub async fn list(State(st): State<AppState>, AuthUser(me): AuthUser) -> AppResult<Json<Vec<PublicUser>>> {
    require_admin(&me)?;
    Ok(Json(st.db.read(|d| d.users.iter().map(PublicUser::from).collect())))
}

#[derive(Deserialize)]
pub struct CreateReq {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub scope: String,
    pub perms: Perms,
}

pub async fn create(
    State(st): State<AppState>,
    AuthUser(me): AuthUser,
    Json(req): Json<CreateReq>,
) -> AppResult<(StatusCode, Json<PublicUser>)> {
    require_admin(&me)?;
    if !st.local_login {
        return Err(AppError::bad_request(
            "password sign-in is disabled; add users in the identity provider",
        ));
    }
    let user = new_user(&st, &req.username, &req.password, &req.scope, req.perms).await?;
    Ok((StatusCode::CREATED, Json((&user).into())))
}

/// Shared by the API and the CLI.
pub async fn new_user(st: &AppState, username: &str, password: &str, scope: &str, perms: Perms) -> AppResult<User> {
    let username = username.trim().to_owned();
    if username.is_empty() || username.len() > 64 {
        return Err(AppError::bad_request("username must be 1-64 characters"));
    }
    auth::check_new_password(password)?;
    let scope = normalise_scope(scope)?;
    let pw = password.to_owned();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&pw)).await??;
    st.db.write(|d| {
        // Names differing only in case are refused too: they are easily
        // mistaken for each other, and so are folders named after them.
        if d.local_name_taken(&username) {
            return Err(AppError::conflict("username already taken"));
        }
        let user = User {
            id: d.next_user_id,
            username,
            password_hash: hash,
            scope,
            perms,
            session_epoch: 0,
            oidc_sub: None,
            oidc_home: None,
            header_user: false,
        };
        d.next_user_id += 1;
        d.users.push(user.clone());
        Ok(user)
    })
}

#[derive(Deserialize)]
pub struct UpdateReq {
    pub username: Option<String>,
    pub password: Option<String>,
    pub scope: Option<String>,
    pub perms: Option<Perms>,
}

pub async fn update(
    State(st): State<AppState>,
    AuthUser(me): AuthUser,
    Path(id): Path<u64>,
    Json(req): Json<UpdateReq>,
) -> AppResult<Json<PublicUser>> {
    require_admin(&me)?;
    let source = st
        .db
        .read(|d| d.user(id).map(|u| u.source()))
        .ok_or_else(AppError::not_found)?;
    if source == "oidc" {
        return Err(AppError::bad_request(
            "this user is managed by the identity provider; change their roles there",
        ));
    }
    if source == "header" && (req.username.is_some() || req.password.as_deref().is_some_and(|p| !p.is_empty())) {
        return Err(AppError::bad_request(
            "this user signs in through the gateway; only folder and permissions can be changed",
        ));
    }
    if id == me.id && req.perms.as_ref().is_some_and(|p| !p.admin) {
        return Err(AppError::bad_request("you cannot remove your own admin rights"));
    }
    let hash = match req.password.filter(|p| !p.is_empty()) {
        Some(pw) => {
            auth::check_new_password(&pw)?;
            Some(tokio::task::spawn_blocking(move || auth::hash_password(&pw)).await??)
        }
        None => None,
    };
    let scope = req.scope.as_deref().map(normalise_scope).transpose()?;
    let user = st.db.write(|d| {
        if let Some(name) = &req.username {
            let name = name.trim();
            if name.is_empty() || name.len() > 64 {
                return Err(AppError::bad_request("username must be 1-64 characters"));
            }
            if d.users.iter().any(|u| u.username == name && u.id != id) {
                return Err(AppError::conflict("username already taken"));
            }
        }
        let u = d
            .users
            .iter_mut()
            .find(|u| u.id == id)
            .ok_or_else(AppError::not_found)?;
        if let Some(name) = req.username {
            u.username = name.trim().to_owned();
        }
        if let Some(h) = hash {
            u.password_hash = h;
            u.session_epoch += 1;
        }
        if let Some(s) = scope {
            u.scope = s;
        }
        if let Some(p) = req.perms {
            u.perms = p;
        }
        Ok(u.clone())
    })?;
    Ok(Json((&user).into()))
}

pub async fn delete(State(st): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<u64>) -> AppResult<StatusCode> {
    require_admin(&me)?;
    if id == me.id {
        return Err(AppError::bad_request("you cannot delete yourself"));
    }
    st.db.write(|d| {
        let before = d.users.len();
        d.users.retain(|u| u.id != id);
        if d.users.len() == before {
            return Err(AppError::not_found());
        }
        d.shares.retain(|s| s.user_id != id);
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}
