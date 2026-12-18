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
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: u64,
    /// Session epoch of the user at issue time.
    ep: u64,
    exp: u64,
}

pub fn issue_token(state: &AppState, user: &User) -> AppResult<String> {
    let secret = state.db.read(|d| d.secret.clone());
    let claims = Claims {
        sub: user.id,
        ep: user.session_epoch,
        exp: util::now() + state.token_ttl_secs,
    };
    jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()).map_err(AppError::internal)?,
    )
    .map_err(AppError::internal)
}

fn user_from_token(state: &AppState, token: &str) -> Option<User> {
    let secret = state.db.read(|d| d.secret.clone());
    let data = jsonwebtoken::decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()).ok()?,
        &Validation::new(Algorithm::HS256),
    )
    .ok()?;
    let c = data.claims;
    state
        .db
        .read(|d| d.user(c.sub).filter(|u| u.session_epoch == c.ep).cloned())
}

/// The authenticated user of a request.
pub struct AuthUser(pub User);

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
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
