//! Browser endpoints for signing in through the OIDC provider.

use axum::{
    Json,
    extract::{Query, State},
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use serde::{Deserialize, Serialize};

use super::session::session_cookie;
use crate::{
    auth,
    db::{Perms, User},
    error::{AppError, AppResult},
    oidc::{self, Identity},
    paths,
    state::AppState,
};

/// Binds an in-flight sign-in to the browser that started it.
const STATE_COOKIE: &str = "fb_oidc_state";
/// The provider's ID token, kept for signing out of the provider.
pub const ID_TOKEN_COOKIE: &str = "fb_id_token";
const CALLBACK_PATH: &str = "/api/auth/oidc";

#[derive(Serialize)]
pub struct AuthConfig {
    pub local_login: bool,
    pub oidc: Option<OidcInfo>,
}

#[derive(Serialize)]
pub struct OidcInfo {
    pub name: String,
    pub account_url: Option<String>,
    pub admin_url: Option<String>,
}

/// What the sign-in page should offer. Public.
pub async fn config(State(st): State<AppState>) -> Json<AuthConfig> {
    Json(AuthConfig {
        local_login: st.local_login,
        oidc: st.oidc.as_ref().map(|o| OidcInfo {
            name: o.cfg.name.clone(),
            account_url: o.account_url(),
            admin_url: o.admin_console_url(),
        }),
    })
}

/// Send the browser back to the app with a message for the sign-in page.
fn fail(jar: CookieJar, message: &str) -> Response {
    let mut url = reqwest::Url::parse("http://x/").expect("static URL");
    url.query_pairs_mut().append_pair("login_error", message);
    let target = format!("/?{}", url.query().unwrap_or_default());
    (
        jar.remove(Cookie::build(STATE_COOKIE).path(CALLBACK_PATH)),
        Redirect::to(&target),
    )
        .into_response()
}

pub async fn login(State(st): State<AppState>, jar: CookieJar) -> Response {
    let Some(o) = st.oidc.clone() else {
        return AppError::not_found().into_response();
    };
    match o.begin().await {
        Ok((state, url)) => {
            // Lax, not Strict: it must come back on the provider's redirect.
            let cookie = Cookie::build((STATE_COOKIE, state))
                .path(CALLBACK_PATH)
                .http_only(true)
                .secure(st.secure_cookie)
                .same_site(SameSite::Lax)
                .max_age(time::Duration::minutes(10))
                .build();
            (jar.add(cookie), Redirect::to(&url)).into_response()
        }
        Err(e) => {
            tracing::error!("starting OIDC sign-in: {e:#}");
            fail(
                jar,
                &format!("{} is not reachable right now. Please try again later.", o.cfg.name),
            )
        }
    }
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

pub async fn callback(State(st): State<AppState>, jar: CookieJar, Query(q): Query<CallbackQuery>) -> Response {
    let Some(o) = st.oidc.clone() else {
        return AppError::not_found().into_response();
    };
    if let Some(err) = q.error {
        tracing::warn!("OIDC provider returned an error: {err} {:?}", q.error_description);
        return fail(jar, &q.error_description.unwrap_or(err));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return fail(jar, "The sign-in response was incomplete. Please try again.");
    };
    if jar.get(STATE_COOKIE).map(|c| c.value()) != Some(state.as_str()) {
        tracing::warn!("OIDC callback state does not match this browser");
        return fail(jar, "The sign-in could not be verified. Please try again.");
    }
    let identity = match o.finish(&state, &code).await {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!("OIDC sign-in failed: {e:#}");
            return fail(jar, "Sign-in failed. Please try again.");
        }
    };
    let Some(perms) = oidc::perms_from_roles(&identity.roles) else {
        tracing::warn!("{:?} signed in but has no File Browser role", identity.username);
        return fail(
            jar,
            "Your account has no access to File Browser. Ask an administrator to grant you a role.",
        );
    };
    let result = upsert_user(&st, &o, &identity, perms).and_then(|u| auth::issue_token(&st, &u).map(|t| (u, t)));
    let (user, token) = match result {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("signing in {:?}: {}", identity.username, e.message);
            return fail(jar, &format!("Sign-in failed: {}", e.message));
        }
    };
    tracing::info!("{:?} signed in via {}", user.username, o.cfg.name);
    let jar = jar
        .remove(Cookie::build(STATE_COOKIE).path(CALLBACK_PATH))
        .add(session_cookie(&st, auth::COOKIE, token, "/"))
        .add(session_cookie(&st, ID_TOKEN_COOKIE, identity.id_token, "/api"));
    (jar, Redirect::to("/")).into_response()
}

fn clean_scope(scope: &str) -> AppResult<String> {
    Ok(paths::clean(scope)?.to_string_lossy().replace('\\', "/"))
}

/// Create or refresh the local record of a provider identity. Permissions and
/// folder always follow the provider; if they changed, older sessions end.
///
/// The folder is the token's scope claim if it has one; otherwise the whole
/// root for administrators, and for everyone else the default scope. When that
/// is a per-user template, each user's folder is chosen once and kept, and
/// never shared with another account, even one whose name differs only in
/// case or punctuation.
fn upsert_user(st: &AppState, o: &crate::oidc::Oidc, id: &Identity, perms: Perms) -> AppResult<User> {
    let claim = id.scope.as_deref().map(clean_scope).transpose()?;
    let template = clean_scope(&o.scope_for(&Identity {
        scope: None,
        ..id.clone()
    }))?;
    let personal = o.personal_folders();
    st.db.write(|d| {
        let existing_home = d.user_by_sub(&id.sub).and_then(|u| u.oidc_home.clone());
        let mut home = None;
        let scope = if let Some(c) = claim {
            c
        } else if perms.admin {
            String::new()
        } else if personal {
            let h = existing_home.unwrap_or_else(|| {
                let taken = |c: &str| {
                    let c = c.to_lowercase();
                    d.users.iter().any(|u| {
                        u.oidc_sub.as_deref() != Some(id.sub.as_str())
                            && (u.scope.to_lowercase() == c
                                || u.oidc_home.as_deref().map(str::to_lowercase) == Some(c.clone()))
                    })
                };
                let mut candidate = template.clone();
                let mut n = 2;
                while taken(&candidate) {
                    candidate = format!("{template}-{n}");
                    n += 1;
                }
                candidate
            });
            home = Some(h.clone());
            h
        } else {
            template
        };
        if let Some(u) = d
            .users
            .iter_mut()
            .find(|u| u.oidc_sub.as_deref() == Some(id.sub.as_str()))
        {
            if u.perms != perms || u.scope != scope {
                u.session_epoch += 1;
            }
            u.username = id.username.clone();
            u.perms = perms;
            u.scope = scope;
            if home.is_some() {
                u.oidc_home = home;
            }
            return Ok(u.clone());
        }
        let user = User {
            id: d.next_user_id,
            username: id.username.clone(),
            password_hash: String::new(),
            scope,
            perms,
            session_epoch: 0,
            oidc_sub: Some(id.sub.clone()),
            oidc_home: home,
        };
        d.next_user_id += 1;
        d.users.push(user.clone());
        Ok::<_, AppError>(user)
    })
}
