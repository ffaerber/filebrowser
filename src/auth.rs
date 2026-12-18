use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    extract::FromRequestParts,
    http::{Method, header, request::Parts},
};
use axum_extra::extract::CookieJar;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::{
    db::User,
    error::{AppError, AppResult},
    state::AppState,
    util,
};

pub const COOKIE: &str = "fb_token";
/// Header required on state-changing requests authenticated by cookie (CSRF guard).
pub const CSRF_HEADER: &str = "x-requested-with";
/// Longer passwords are refused before hashing, so a huge one cannot be used
/// to burn CPU time.
pub const MAX_PASSWORD_BYTES: usize = 1024;

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(pw.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("hashing password: {e}"))
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default().verify_password(pw.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

pub fn check_new_password(pw: &str) -> AppResult<()> {
    if pw.chars().count() < 8 {
        return Err(AppError::bad_request("password must be at least 8 characters"));
    }
    if pw.len() > MAX_PASSWORD_BYTES {
        return Err(AppError::bad_request("password is too long"));
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: u64,
    /// Session epoch of the user at issue time.
    ep: u64,
    exp: u64,
    /// Token id, so a single session can be ended on sign-out.
    jti: String,
}

pub fn issue_token(state: &AppState, user: &User) -> AppResult<String> {
    let secret = state.db.read(|d| d.secret.clone());
    let claims = Claims {
        sub: user.id,
        ep: user.session_epoch,
        exp: util::now() + state.token_ttl_secs,
        jti: util::random_token(16),
    };
    jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()).map_err(AppError::internal)?,
    )
    .map_err(AppError::internal)
}

fn decode(state: &AppState, token: &str) -> Option<Claims> {
    let secret = state.db.read(|d| d.secret.clone());
    let mut v = Validation::new(Algorithm::HS256);
    v.leeway = 0;
    jsonwebtoken::decode::<Claims>(token, &DecodingKey::from_secret(secret.as_bytes()).ok()?, &v)
        .ok()
        .map(|d| d.claims)
}

fn user_from_token(state: &AppState, token: &str) -> Option<User> {
    let c = decode(state, token)?;
    state.db.read(|d| {
        if d.revoked.iter().any(|r| r.jti == c.jti) {
            return None;
        }
        d.user(c.sub).filter(|u| u.session_epoch == c.ep).cloned()
    })
}

/// End one session for good: its token stops working even if it was copied.
pub fn revoke(state: &AppState, token: &str) -> AppResult<()> {
    let Some(c) = decode(state, token) else {
        return Ok(()); // invalid or expired already
    };
    let now = util::now();
    state.db.write(|d| {
        d.revoked.retain(|r| r.exp > now);
        if !d.revoked.iter().any(|r| r.jti == c.jti) {
            d.revoked.push(crate::db::Revoked { jti: c.jti, exp: c.exp });
        }
        Ok::<_, AppError>(())
    })
}

/// The authenticated user of a request.
pub struct AuthUser(pub User);

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        if let Some(h) = &state.header_auth {
            return header_user(parts, state, h).map(AuthUser);
        }
        let bearer = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_owned);

        let token = match bearer {
            Some(t) => t,
            None => {
                let jar = CookieJar::from_headers(&parts.headers);
                let t = jar
                    .get(COOKIE)
                    .map(|c| c.value().to_owned())
                    .ok_or_else(AppError::unauthorized)?;
                // Browsers never attach custom headers to cross-site form posts,
                // so requiring one blocks CSRF on cookie-authenticated mutations.
                let safe = matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS);
                if !safe && !parts.headers.contains_key(CSRF_HEADER) {
                    return Err(AppError::forbidden());
                }
                t
            }
        };
        user_from_token(state, &token)
            .map(AuthUser)
            .ok_or_else(AppError::unauthorized)
    }
}

/// The user named by the trusted header, created on first sight.
fn header_user(parts: &Parts, state: &AppState, h: &crate::HeaderAuth) -> Result<User, AppError> {
    let raw = parts.headers.get(&h.header).ok_or_else(AppError::unauthorized)?;
    let name = std::str::from_utf8(raw.as_bytes())
        .map_err(|_| AppError::bad_request("the user header is not valid UTF-8"))?
        .trim();
    if name.is_empty() {
        return Err(AppError::unauthorized());
    }
    if name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(AppError::bad_request("invalid user name in the user header"));
    }
    // The gateway's own session cookie travels with cross-site requests, so
    // changes still need the header a plain form or link cannot set.
    let safe = matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS);
    if !safe && !parts.headers.contains_key(CSRF_HEADER) {
        return Err(AppError::forbidden());
    }
    let find = |d: &crate::db::Data| d.users.iter().find(|u| u.header_user && u.username == name).cloned();
    if let Some(u) = state.db.read(find) {
        return Ok(u);
    }
    state.db.write(|d| {
        if let Some(u) = find(d) {
            return Ok(u); // created by a concurrent request
        }
        let scope = if h.perms.admin {
            String::new()
        } else {
            let template = crate::paths::clean(&util::scope_from_template(&h.default_scope, name))?
                .to_string_lossy()
                .replace('\\', "/");
            if h.default_scope.contains("{username}") {
                d.unique_home(&template, |_| false)
            } else {
                template
            }
        };
        let user = User {
            id: d.next_user_id,
            username: name.to_owned(),
            password_hash: String::new(),
            scope,
            perms: h.perms.clone(),
            session_epoch: 0,
            oidc_sub: None,
            oidc_home: None,
            header_user: true,
        };
        d.next_user_id += 1;
        d.users.push(user.clone());
        tracing::info!("created user {name:?} from the {} header", h.header);
        Ok::<_, AppError>(user)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip() {
        let h = hash_password("correct horse").unwrap();
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not a hash"));
    }
}
