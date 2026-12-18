use axum::{Json, extract::State, http::StatusCode};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use serde::{Deserialize, Serialize};

use crate::{
    auth::{self, AuthUser},
    db::{Perms, User},
    error::{AppError, AppResult},
    state::AppState,
};

#[derive(Serialize)]
pub struct PublicUser {
    pub id: u64,
    pub username: String,
    pub scope: String,
    pub perms: Perms,
    /// "local" (password) or "oidc" (managed by the identity provider).
    pub source: &'static str,
}

impl From<&User> for PublicUser {
    fn from(u: &User) -> Self {
        Self {
            id: u.id,
            username: u.username.clone(),
            scope: u.scope.clone(),
            perms: u.perms.clone(),
            source: if u.oidc_sub.is_some() { "oidc" } else { "local" },
        }
    }
}

#[derive(Deserialize)]
pub struct LoginReq {
    pub username: String,
    pub password: String,
}

#[derive(Serialize)]
pub struct LoginResp {
    pub token: String,
    pub user: PublicUser,
}

/// A valid hash to verify against for unknown users, so response time does
/// not reveal whether a username exists.
static DUMMY_HASH: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| auth::hash_password("dummy-password").unwrap_or_default());

pub async fn login(
    State(st): State<AppState>,
    jar: CookieJar,
    Json(req): Json<LoginReq>,
) -> AppResult<(CookieJar, Json<LoginResp>)> {
    if !st.local_login {
        return Err(AppError::new(StatusCode::FORBIDDEN, "password sign-in is disabled"));
    }
    if req.password.len() > auth::MAX_PASSWORD_BYTES || req.username.len() > 256 {
        return Err(AppError::new(StatusCode::UNAUTHORIZED, "invalid username or password"));
    }
    let user = st.db.read(|d| d.user_by_name(&req.username).cloned());
    let hash = user
        .as_ref()
        .map(|u| u.password_hash.clone())
        .unwrap_or_else(|| DUMMY_HASH.clone());
    let permit = st.hashing.acquire().await.map_err(AppError::internal)?;
    let ok = tokio::task::spawn_blocking(move || auth::verify_password(&req.password, &hash)).await?;
    drop(permit);
    let user = match (ok, user) {
        (true, Some(u)) => u,
        _ => {
            tracing::warn!("failed login for {:?}", req.username);
            return Err(AppError::new(StatusCode::UNAUTHORIZED, "invalid username or password"));
        }
    };
    let token = auth::issue_token(&st, &user)?;
    Ok((
        jar.add(session_cookie(&st, auth::COOKIE, token.clone(), "/")),
        Json(LoginResp {
            token,
            user: (&user).into(),
        }),
    ))
}

/// An HttpOnly, SameSite=Strict cookie lasting as long as a session.
pub fn session_cookie(st: &AppState, name: &'static str, value: String, path: &'static str) -> Cookie<'static> {
    Cookie::build((name, value))
        .path(path)
        .http_only(true)
        .secure(st.secure_cookie)
        .same_site(SameSite::Strict)
        .max_age(time::Duration::seconds(st.token_ttl_secs as i64))
        .build()
}

#[derive(Serialize)]
pub struct LogoutResp {
    /// Where to send the browser to also sign out of the identity provider.
    pub redirect: Option<String>,
}

pub async fn logout(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: axum::http::HeaderMap,
) -> AppResult<(CookieJar, Json<LogoutResp>)> {
    // A cross-site page must not be able to sign people out.
    if jar.get(auth::COOKIE).is_some() && !headers.contains_key(auth::CSRF_HEADER) {
        return Err(AppError::forbidden());
    }
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    for token in [jar.get(auth::COOKIE).map(|c| c.value()), bearer].into_iter().flatten() {
        auth::revoke(&st, token)?;
    }
    let redirect = match (&st.oidc, jar.get(super::oidc::ID_TOKEN_COOKIE)) {
        (Some(o), Some(id_token)) => o.logout_url(Some(id_token.value())).await,
        _ => None,
    };
    let jar = jar
        .remove(Cookie::build(auth::COOKIE).path("/"))
        .remove(Cookie::build(super::oidc::ID_TOKEN_COOKIE).path("/api"));
    Ok((jar, Json(LogoutResp { redirect })))
}

pub async fn me(AuthUser(user): AuthUser) -> Json<PublicUser> {
    Json((&user).into())
}

#[derive(Deserialize)]
pub struct ChangePasswordReq {
    pub current: String,
    pub new: String,
}

pub async fn change_password(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Json(req): Json<ChangePasswordReq>,
) -> AppResult<StatusCode> {
    if user.oidc_sub.is_some() {
        return Err(AppError::bad_request(
            "your password is managed by the identity provider",
        ));
    }
    auth::check_new_password(&req.new)?;
    let hash = user.password_hash.clone();
    let current = req.current;
    if current.len() > auth::MAX_PASSWORD_BYTES {
        return Err(AppError::bad_request("current password is wrong"));
    }
    let _permit = st.hashing.acquire().await.map_err(AppError::internal)?;
    if !tokio::task::spawn_blocking(move || auth::verify_password(&current, &hash)).await? {
        return Err(AppError::bad_request("current password is wrong"));
    }
    let new_hash = tokio::task::spawn_blocking(move || auth::hash_password(&req.new)).await??;
    st.db.write(|d| {
        let u = d
            .users
            .iter_mut()
            .find(|u| u.id == user.id)
            .ok_or_else(AppError::not_found)?;
        u.password_hash = new_hash;
        u.session_epoch += 1;
        Ok::<_, AppError>(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}
