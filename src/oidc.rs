//! Sign-in through an OpenID Connect provider such as Keycloak, using the
//! authorization code flow with PKCE. The provider is the source of truth for
//! who may sign in and with which permissions; see [`perms_from_roles`].

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, jwk::Jwk};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::{db::Perms, util};

/// Client roles (in Keycloak: roles of the client named by `client_id`).
pub const ROLE_USER: &str = "user";
pub const ROLE_WRITE: &str = "write";
pub const ROLE_DELETE: &str = "delete";
pub const ROLE_SHARE: &str = "share";
pub const ROLE_ADMIN: &str = "admin";

const PROVIDER_TTL: Duration = Duration::from_secs(3600);
const PENDING_TTL: Duration = Duration::from_secs(600);
const MAX_PENDING: usize = 10_000;

#[derive(Clone, Debug)]
pub struct OidcConfig {
    /// Issuer URL exactly as it appears in tokens, e.g.
    /// `https://sso.example.com/realms/home`.
    pub issuer: String,
    /// Where this server fetches the discovery document from, when that
    /// differs from the issuer (for example an internal Docker hostname).
    pub discovery_url: Option<String>,
    pub client_id: String,
    pub client_secret: Option<String>,
    /// This app's external base URL, used to build the redirect URI.
    pub public_url: String,
    /// Shown on the sign-in button.
    pub name: String,
    /// Optional token claim holding the user's folder.
    pub scope_claim: String,
    /// Folder for users without that claim. `{username}` is substituted.
    pub default_scope: String,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    end_session_endpoint: Option<String>,
}

struct Provider {
    meta: Discovery,
    /// Signing keys with their key ids.
    keys: Vec<(Option<String>, Jwk)>,
    fetched: Instant,
}

struct Pending {
    nonce: String,
    verifier: String,
    created: Instant,
}

/// Who signed in, from verified tokens.
#[derive(Debug, Clone)]
pub struct Identity {
    pub sub: String,
    pub username: String,
    pub roles: HashSet<String>,
    pub scope: Option<String>,
    pub id_token: String,
}

pub struct Oidc {
    pub cfg: OidcConfig,
    http: reqwest::Client,
    provider: RwLock<Option<Arc<Provider>>>,
    pending: Mutex<HashMap<String, Pending>>,
}

impl Oidc {
    pub fn new(mut cfg: OidcConfig) -> Result<Self> {
        cfg.issuer = cfg.issuer.trim_end_matches('/').to_owned();
        cfg.public_url = cfg.public_url.trim_end_matches('/').to_owned();
        reqwest::Url::parse(&cfg.issuer).context("invalid OIDC issuer URL")?;
        reqwest::Url::parse(&cfg.public_url).context("invalid public URL")?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            cfg,
            http,
            provider: RwLock::new(None),
            pending: Mutex::new(HashMap::new()),
        })
    }

    pub fn redirect_uri(&self) -> String {
        format!("{}/api/auth/oidc/callback", self.cfg.public_url)
    }

    /// Keycloak's admin console for the realm, when the issuer looks like Keycloak.
    pub fn admin_console_url(&self) -> Option<String> {
        let (base, realm) = self.cfg.issuer.rsplit_once("/realms/")?;
        Some(format!("{base}/admin/{realm}/console/"))
    }

    /// Keycloak's self-service account page (password, sessions, 2FA).
    pub fn account_url(&self) -> Option<String> {
        self.cfg
            .issuer
            .contains("/realms/")
            .then(|| format!("{}/account", self.cfg.issuer))
    }

    /// Discovery document and signing keys, cached. Fetched lazily so the
    /// provider may start after this server.
    async fn provider(&self, refresh: bool) -> Result<Arc<Provider>> {
        if !refresh
            && let Some(p) = &*self.provider.read().await
            && p.fetched.elapsed() < PROVIDER_TTL
        {
            return Ok(p.clone());
        }
        let base = self
            .cfg
            .discovery_url
            .as_deref()
            .unwrap_or(&self.cfg.issuer)
            .trim_end_matches('/');
        let url = format!("{base}/.well-known/openid-configuration");
        let meta: Discovery = self
            .http
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("fetching {url}"))?
            .json()
            .await
            .with_context(|| format!("parsing {url}"))?;
        if meta.issuer.trim_end_matches('/') != self.cfg.issuer {
            bail!(
                "issuer mismatch: provider reports {:?} but {:?} is configured",
                meta.issuer,
                self.cfg.issuer
            );
        }
        let jwks: Value = self
            .http
            .get(&meta.jwks_uri)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("fetching {}", meta.jwks_uri))?
            .json()
            .await?;
        // Parse keys one by one: providers also publish encryption keys,
        // which are skipped, and one odd key must not break sign-in.
        let keys: Vec<_> = jwks["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|k| k.get("use").and_then(Value::as_str) != Some("enc"))
            .filter_map(|k| {
                let jwk = serde_json::from_value::<Jwk>(k.clone()).ok()?;
                Some((k.get("kid").and_then(Value::as_str).map(str::to_owned), jwk))
            })
            .collect();
        if keys.is_empty() {
            bail!("provider publishes no usable signing keys");
        }
        let p = Arc::new(Provider {
            meta,
            keys,
            fetched: Instant::now(),
        });
        *self.provider.write().await = Some(p.clone());
        Ok(p)
    }

    /// Start a sign-in. Returns the `state` value (to bind to the browser in
    /// a cookie) and the provider URL to redirect to.
    pub async fn begin(&self) -> Result<(String, String)> {
        let p = self.provider(false).await?;
        let state = util::random_token(32);
        let nonce = util::random_token(32);
        let verifier = util::random_token(64);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        {
            let mut pending = self.pending.lock().unwrap();
            pending.retain(|_, v| v.created.elapsed() < PENDING_TTL);
            if pending.len() >= MAX_PENDING {
                bail!("too many sign-ins in progress");
            }
            pending.insert(
                state.clone(),
                Pending {
                    nonce: nonce.clone(),
                    verifier,
                    created: Instant::now(),
                },
            );
        }
        let url = reqwest::Url::parse_with_params(
            &p.meta.authorization_endpoint,
            &[
                ("response_type", "code"),
                ("client_id", self.cfg.client_id.as_str()),
                ("redirect_uri", self.redirect_uri().as_str()),
                ("scope", "openid profile email"),
                ("state", state.as_str()),
                ("nonce", nonce.as_str()),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
            ],
        )?;
        Ok((state, url.into()))
    }

    /// Complete a sign-in: redeem the code and verify the returned tokens.
    pub async fn finish(&self, state: &str, code: &str) -> Result<Identity> {
        let pending = self
            .pending
            .lock()
            .unwrap()
            .remove(state)
            .filter(|p| p.created.elapsed() < PENDING_TTL)
            .ok_or_else(|| anyhow!("unknown or expired sign-in state"))?;
        let p = self.provider(false).await?;
        let redirect_uri = self.redirect_uri();
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri.as_str()),
            ("client_id", self.cfg.client_id.as_str()),
            ("code_verifier", pending.verifier.as_str()),
        ];
        if let Some(secret) = &self.cfg.client_secret {
            form.push(("client_secret", secret.as_str()));
        }
        let resp = self.http.post(&p.meta.token_endpoint).form(&form).send().await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("token endpoint returned {status}: {body}");
        }
        #[derive(Deserialize)]
        struct Tokens {
            id_token: String,
            access_token: Option<String>,
        }
        let tokens: Tokens = resp.json().await.context("parsing token response")?;

        let id = self
            .verify(&tokens.id_token, true)
            .await
            .context("verifying ID token")?;
        if id.get("nonce").and_then(Value::as_str) != Some(pending.nonce.as_str()) {
            bail!("ID token nonce mismatch");
        }
        if let Some(azp) = id.get("azp").and_then(Value::as_str)
            && azp != self.cfg.client_id
        {
            bail!("ID token was issued to {azp:?}");
        }
        // Keycloak puts roles in the access token by default. It came straight
        // from the token endpoint, but verify it anyway if it is a JWT.
        let access = match &tokens.access_token {
            Some(t) => self.verify(t, false).await.ok(),
            None => None,
        };

        let mut roles = HashSet::new();
        for claims in std::iter::once(&id).chain(access.as_ref()) {
            roles.extend(roles_in(claims, &self.cfg.client_id));
        }
        let sub = id
            .get("sub")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("ID token has no subject"))?
            .to_owned();
        let username = ["preferred_username", "email"]
            .iter()
            .find_map(|c| id.get(*c).and_then(Value::as_str).filter(|s| !s.is_empty()))
            .unwrap_or(&sub)
            .to_owned();
        let scope = std::iter::once(&id)
            .chain(access.as_ref())
            .find_map(|c| c.get(&self.cfg.scope_claim).and_then(Value::as_str))
            .map(str::to_owned);
        Ok(Identity {
            sub,
            username,
            roles,
            scope,
            id_token: tokens.id_token,
        })
    }

    /// Verify a token's signature, issuer and expiry (and audience for ID tokens).
    async fn verify(&self, token: &str, check_audience: bool) -> Result<Value> {
        use Algorithm::*;
        let header = jsonwebtoken::decode_header(token)?;
        if !matches!(
            header.alg,
            RS256 | RS384 | RS512 | PS256 | PS384 | PS512 | ES256 | ES384 | EdDSA
        ) {
            bail!("unsupported token algorithm {:?}", header.alg);
        }
        let find = |p: &Provider| {
            p.keys
                .iter()
                .find(|(kid, _)| header.kid.is_none() || kid.as_deref() == header.kid.as_deref())
                .map(|(_, jwk)| jwk.clone())
        };
        let provider = self.provider(false).await?;
        let jwk = match find(&provider) {
            Some(jwk) => jwk,
            // The provider may have rotated its keys.
            None => find(&*self.provider(true).await?).ok_or_else(|| anyhow!("token signed with an unknown key"))?,
        };
        let key = DecodingKey::from_jwk(&jwk)?;
        let mut v = Validation::new(header.alg);
        v.leeway = 60;
        v.set_issuer(&[&self.cfg.issuer]);
        v.set_required_spec_claims(&["exp", "iss", "sub"]);
        if check_audience {
            v.set_audience(&[&self.cfg.client_id]);
        } else {
            v.validate_aud = false;
        }
        Ok(jsonwebtoken::decode::<Value>(token, &key, &v)?.claims)
    }

    /// Where to send the browser to also end the provider session.
    pub async fn logout_url(&self, id_token: Option<&str>) -> Option<String> {
        let p = self.provider(false).await.ok()?;
        let end = p.meta.end_session_endpoint.as_ref()?;
        let after = format!("{}/", self.cfg.public_url);
        let mut params = vec![
            ("client_id", self.cfg.client_id.as_str()),
            ("post_logout_redirect_uri", after.as_str()),
        ];
        if let Some(t) = id_token {
            params.push(("id_token_hint", t));
        }
        reqwest::Url::parse_with_params(end, &params).ok().map(Into::into)
    }

    /// The folder a user is confined to, from their token or the default.
    /// Whether the default scope gives each user a folder of their own.
    pub fn personal_folders(&self) -> bool {
        self.cfg.default_scope.contains("{username}")
    }

    pub fn scope_for(&self, id: &Identity) -> String {
        if let Some(s) = &id.scope {
            return s.clone();
        }
        let safe: String = id
            .username
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "._@-".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let safe = if safe.chars().all(|c| c == '.') {
            "_".to_owned()
        } else {
            safe
        };
        self.cfg.default_scope.replace("{username}", &safe)
    }
}

/// Roles from Keycloak's `resource_access.<client>.roles`, or a generic
/// top-level `roles` claim used by other providers.
fn roles_in(claims: &Value, client_id: &str) -> Vec<String> {
    let arrays = [&claims["resource_access"][client_id]["roles"], &claims["roles"]];
    arrays
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Map provider roles to permissions. `None` means no access at all.
pub fn perms_from_roles(roles: &HashSet<String>) -> Option<Perms> {
    let has = |r: &str| roles.contains(r);
    if has(ROLE_ADMIN) {
        return Some(Perms::all());
    }
    if ![ROLE_USER, ROLE_WRITE, ROLE_DELETE, ROLE_SHARE].iter().any(|r| has(r)) {
        return None;
    }
    Some(Perms {
        admin: false,
        write: has(ROLE_WRITE),
        delete: has(ROLE_DELETE),
        share: has(ROLE_SHARE),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn set(roles: &[&str]) -> HashSet<String> {
        roles.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn role_mapping() {
        assert_eq!(perms_from_roles(&set(&[])), None);
        assert_eq!(perms_from_roles(&set(&["offline_access"])), None);
        assert_eq!(perms_from_roles(&set(&["user"])), Some(Perms::read_only()));
        assert_eq!(perms_from_roles(&set(&["admin"])), Some(Perms::all()));
        let p = perms_from_roles(&set(&["write", "share"])).unwrap();
        assert!(p.write && p.share && !p.delete && !p.admin);
    }

    #[test]
    fn roles_are_read_from_keycloak_and_generic_claims() {
        let claims = json!({
            "resource_access": { "filebrowser": { "roles": ["write"] }, "other": { "roles": ["admin"] } },
            "realm_access": { "roles": ["admin"] },
            "roles": ["share"],
        });
        let mut r = roles_in(&claims, "filebrowser");
        r.sort();
        assert_eq!(r, ["share", "write"], "only this client's roles count");
    }

    #[test]
    fn scope_template_sanitises_username() {
        let o = Oidc::new(OidcConfig {
            issuer: "http://kc/realms/r".into(),
            discovery_url: None,
            client_id: "filebrowser".into(),
            client_secret: None,
            public_url: "http://app".into(),
            name: "Keycloak".into(),
            scope_claim: "filebrowser_scope".into(),
            default_scope: "users/{username}".into(),
        })
        .unwrap();
        let id = |username: &str, scope: Option<&str>| Identity {
            sub: "s".into(),
            username: username.into(),
            roles: HashSet::new(),
            scope: scope.map(Into::into),
            id_token: String::new(),
        };
        assert_eq!(o.scope_for(&id("alice@example.com", None)), "users/alice@example.com");
        assert_eq!(o.scope_for(&id("../../etc", None)), "users/.._.._etc");
        assert_eq!(o.scope_for(&id("..", None)), "users/_");
        assert_eq!(o.scope_for(&id("bob", Some("shared/team"))), "shared/team");
        assert_eq!(o.admin_console_url().unwrap(), "http://kc/admin/r/console/");
        assert_eq!(o.account_url().unwrap(), "http://kc/realms/r/account");
    }
}
