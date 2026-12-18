//! OpenID Connect sign-in against a mock identity provider that behaves like
//! Keycloak: discovery, JWKS, and a token endpoint enforcing PKCE and the
//! client secret, issuing RS256-signed tokens with client roles.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Form, Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use filebrowser::{
    Options, api,
    db::{Db, Perms},
    oidc::OidcConfig,
    state::AppState,
};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tower::ServiceExt;

const CLIENT: &str = "filebrowser";
const SECRET: &str = "s3cret";
const PUBLIC_URL: &str = "http://files.test";
const REALM_PATH: &str = "/realms/test";

/// Changes a test makes to a grant or to the state cookie it sends back.
type Tamper = Box<dyn FnOnce(&mut Grant, &mut String)>;

/// What the mock provider puts into the tokens for one authorization code.
#[derive(Clone)]
struct Grant {
    nonce: String,
    challenge: String,
    sub: String,
    username: String,
    roles: Vec<String>,
    audience: String,
    sign_with_other_key: bool,
    extra: Value,
}

#[derive(Clone, Default)]
struct Mock {
    issuer: Arc<Mutex<String>>,
    grants: Arc<Mutex<HashMap<String, Grant>>>,
}

fn moduli() -> Value {
    serde_json::from_str(include_str!("fixtures/rsa-moduli.json")).unwrap()
}

async fn discovery(State(m): State<Mock>) -> Json<Value> {
    let iss = m.issuer.lock().unwrap().clone();
    Json(json!({
        "issuer": iss,
        "authorization_endpoint": format!("{iss}/protocol/openid-connect/auth"),
        "token_endpoint": format!("{iss}/protocol/openid-connect/token"),
        "jwks_uri": format!("{iss}/protocol/openid-connect/certs"),
        "end_session_endpoint": format!("{iss}/protocol/openid-connect/logout"),
    }))
}

async fn jwks() -> Json<Value> {
    // Like Keycloak, also publish an encryption key that must be ignored.
    let m = moduli();
    Json(json!({ "keys": [
        { "kid": "enc", "kty": "RSA", "alg": "RSA-OAEP", "use": "enc", "n": m["other"], "e": "AQAB" },
        { "kid": "k1", "kty": "RSA", "alg": "RS256", "use": "sig", "n": m["signing"], "e": "AQAB" },
    ]}))
}

fn sign(claims: &Value, other_key: bool) -> String {
    let pem = if other_key {
        include_str!("fixtures/other.pem")
    } else {
        include_str!("fixtures/signing.pem")
    };
    let mut h = Header::new(Algorithm::RS256);
    h.kid = Some("k1".into());
    jsonwebtoken::encode(&h, claims, &EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap()).unwrap()
}

async fn token(State(m): State<Mock>, Form(f): Form<HashMap<String, String>>) -> Response {
    let bad = |code: StatusCode, err: &str| (code, Json(json!({ "error": err }))).into_response();
    if f.get("client_id").map(String::as_str) != Some(CLIENT)
        || f.get("client_secret").map(String::as_str) != Some(SECRET)
    {
        return bad(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    if f.get("redirect_uri").map(String::as_str) != Some(&format!("{PUBLIC_URL}/api/auth/oidc/callback")) {
        return bad(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    let Some(g) = f.get("code").and_then(|c| m.grants.lock().unwrap().remove(c)) else {
        return bad(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let verifier = f.get("code_verifier").cloned().unwrap_or_default();
    if URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) != g.challenge {
        return bad(StatusCode::BAD_REQUEST, "invalid_grant: PKCE verification failed");
    }
    let iss = m.issuer.lock().unwrap().clone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut id = json!({
        "iss": iss, "sub": g.sub, "aud": g.audience, "azp": CLIENT, "exp": now + 300, "iat": now,
        "nonce": g.nonce, "preferred_username": g.username,
    });
    for (k, v) in g.extra.as_object().into_iter().flatten() {
        id[k] = v.clone();
    }
    let access = json!({
        "iss": iss, "sub": g.sub, "aud": "account", "azp": CLIENT, "exp": now + 300, "iat": now,
        "realm_access": { "roles": ["offline_access", "admin"] },
        "resource_access": { CLIENT: { "roles": g.roles }, "account": { "roles": ["admin"] } },
    });
    Json(json!({
        "access_token": sign(&access, g.sign_with_other_key),
        "id_token": sign(&id, g.sign_with_other_key),
        "token_type": "Bearer",
        "expires_in": 300,
    }))
    .into_response()
}

async fn start_mock() -> (Mock, String) {
    let mock = Mock::default();
    let realm = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/protocol/openid-connect/certs", get(jwks))
        .route("/protocol/openid-connect/token", post(token))
        .with_state(mock.clone());
    let app = Router::new().nest(REALM_PATH, realm);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}{REALM_PATH}", listener.local_addr().unwrap());
    *mock.issuer.lock().unwrap() = issuer.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (mock, issuer)
}

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("not JSON: {:?}", self.body))
    }
    fn location(&self) -> &str {
        self.headers
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap())
            .unwrap_or("")
    }
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers.get_all(header::SET_COOKIE).iter().find_map(|v| {
            let v = v.to_str().ok()?;
            let value = v.strip_prefix(&format!("{name}="))?.split(';').next()?;
            (!value.is_empty()).then(|| value.to_owned())
        })
    }
}

struct Env {
    app: Router,
    state: AppState,
    mock: Mock,
    root: TempDir,
    _db: TempDir,
}

fn config(issuer: &str, default_scope: &str) -> OidcConfig {
    OidcConfig {
        issuer: issuer.to_owned(),
        discovery_url: None,
        client_id: CLIENT.into(),
        client_secret: Some(SECRET.into()),
        public_url: PUBLIC_URL.into(),
        name: "Keycloak".into(),
        scope_claim: "filebrowser_scope".into(),
        default_scope: default_scope.into(),
    }
}

impl Env {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(tweak: impl FnOnce(&mut Options)) -> Self {
        let (mock, issuer) = start_mock().await;
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("shared")).unwrap();
        std::fs::write(root.path().join("shared/hello.txt"), "hi").unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        let db = Db::open(&db_dir.path().join("db.json")).unwrap();
        let mut opts = Options {
            local_login: false,
            oidc: Some(config(&issuer, "")),
            ..Options::default()
        };
        tweak(&mut opts);
        let state = filebrowser::make_state(db, root.path(), opts).unwrap();
        Self {
            app: filebrowser::app(state.clone()),
            state,
            mock,
            root,
            _db: db_dir,
        }
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        Resp { status, headers, body }
    }

    async fn get(&self, uri: &str, token: Option<&str>) -> Resp {
        let mut b = Request::get(uri);
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(b.body(Body::empty()).unwrap()).await
    }

    async fn json(&self, method: Method, uri: &str, token: &str, body: Value) -> Resp {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.send(req).await
    }

    /// Start sign-in, let the mock provider approve it with `grant`, and
    /// return the callback response. `tamper` may change the grant or the
    /// state cookie sent back.
    async fn sign_in_with(&self, username: &str, roles: &[&str], tamper: impl FnOnce(&mut Grant, &mut String)) -> Resp {
        let start = self.get("/api/auth/oidc/login", None).await;
        assert_eq!(start.status, StatusCode::SEE_OTHER);
        let url = reqwest::Url::parse(start.location()).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert!(url.path().ends_with("/protocol/openid-connect/auth"));
        assert_eq!(q["client_id"], CLIENT);
        assert_eq!(q["redirect_uri"], format!("{PUBLIC_URL}/api/auth/oidc/callback"));
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["response_type"], "code");
        assert!(q["scope"].split(' ').any(|s| s == "openid"));
        let mut state_cookie = start.cookie("fb_oidc_state").expect("state cookie");
        assert_eq!(state_cookie, q["state"]);

        let mut grant = Grant {
            nonce: q["nonce"].clone(),
            challenge: q["code_challenge"].clone(),
            sub: format!("sub-{username}"),
            username: username.into(),
            roles: roles.iter().map(|r| r.to_string()).collect(),
            audience: CLIENT.into(),
            sign_with_other_key: false,
            extra: json!({}),
        };
        tamper(&mut grant, &mut state_cookie);
        let code = format!("code-{}", filebrowser::util::random_token(8));
        self.mock.grants.lock().unwrap().insert(code.clone(), grant);

        let req = Request::get(format!("/api/auth/oidc/callback?code={code}&state={}", q["state"]))
            .header(header::COOKIE, format!("fb_oidc_state={state_cookie}"))
            .body(Body::empty())
            .unwrap();
        self.send(req).await
    }

    async fn sign_in(&self, username: &str, roles: &[&str]) -> String {
        let r = self.sign_in_with(username, roles, |_, _| {}).await;
        assert_eq!(
            (r.status, r.location()),
            (StatusCode::SEE_OTHER, "/"),
            "sign-in failed: {}",
            r.location()
        );
        assert!(r.cookie("fb_id_token").is_some());
        r.cookie("fb_token").expect("session cookie")
    }
}

fn assert_rejected(r: &Resp, needle: &str) {
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(r.location().starts_with("/?login_error="), "{}", r.location());
    let msg: String = reqwest::Url::parse(&format!("http://x{}", r.location()))
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "login_error")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    assert!(msg.contains(needle), "{msg:?} should mention {needle:?}");
    assert!(r.cookie("fb_token").is_none(), "no session on failure");
}

#[tokio::test]
async fn config_advertises_provider() {
    let env = Env::new().await;
    let c = env.get("/api/auth/config", None).await.json();
    assert_eq!(c["local_login"], false);
    assert_eq!(c["oidc"]["name"], "Keycloak");
    let issuer = env.mock.issuer.lock().unwrap().clone();
    let base = issuer.trim_end_matches(REALM_PATH);
    assert_eq!(c["oidc"]["admin_url"], format!("{base}/admin/test/console/"));
    assert_eq!(c["oidc"]["account_url"], format!("{issuer}/account"));
}

#[tokio::test]
async fn sign_in_maps_client_roles_to_permissions() {
    let env = Env::new().await;
    let token = env.sign_in("alice", &["write", "share"]).await;
    let me = env.get("/api/me", Some(&token)).await.json();
    assert_eq!(me["username"], "alice");
    assert_eq!(me["source"], "oidc");
    // Realm roles and other clients' roles (both "admin" in the mock) must not count.
    assert_eq!(
        me["perms"],
        json!({ "admin": false, "write": true, "delete": false, "share": true })
    );

    let r = env.get("/api/files?path=shared", Some(&token)).await;
    assert_eq!(r.status, StatusCode::OK);

    let reader = env.sign_in("bob", &["user"]).await;
    let me = env.get("/api/me", Some(&reader)).await.json();
    assert_eq!(me["perms"], serde_json::to_value(Perms::read_only()).unwrap());

    let admin = env.sign_in("carol", &["admin"]).await;
    let users = env.get("/api/users", Some(&admin)).await.json();
    let names: Vec<_> = users
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["username"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["alice", "bob", "carol"]);
}

#[tokio::test]
async fn returning_user_is_reused_and_role_changes_end_old_sessions() {
    let env = Env::new().await;
    let first = env.sign_in("alice", &["user"]).await;
    let id = env.get("/api/me", Some(&first)).await.json()["id"].clone();

    // Same roles: same user, old session still valid.
    let second = env.sign_in("alice", &["user"]).await;
    assert_eq!(env.get("/api/me", Some(&second)).await.json()["id"], id);
    assert_eq!(env.get("/api/me", Some(&first)).await.status, StatusCode::OK);

    // Granted more rights in Keycloak: takes effect, older sessions end.
    let third = env.sign_in("alice", &["admin"]).await;
    let me = env.get("/api/me", Some(&third)).await.json();
    assert_eq!((me["id"].clone(), me["perms"]["admin"].clone()), (id, json!(true)));
    assert_eq!(env.get("/api/me", Some(&first)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(env.state.db.read(|d| d.users.len()), 1);
}

#[tokio::test]
async fn users_without_a_role_are_turned_away() {
    let env = Env::new().await;
    assert_rejected(&env.sign_in_with("mallory", &[], |_, _| {}).await, "no access");
    assert_rejected(
        &env.sign_in_with("mallory", &["offline_access"], |_, _| {}).await,
        "no access",
    );
    assert!(env.state.db.read(|d| d.users.is_empty()));
}

#[tokio::test]
async fn forged_or_misdirected_tokens_are_rejected() {
    let env = Env::new().await;
    let cases: Vec<(&str, Tamper)> = vec![
        ("wrong nonce", Box::new(|g, _| g.nonce = "replayed".into())),
        ("wrong audience", Box::new(|g, _| g.audience = "other-client".into())),
        ("signed by another key", Box::new(|g, _| g.sign_with_other_key = true)),
        ("PKCE challenge mismatch", Box::new(|g, _| g.challenge = "x".into())),
    ];
    for (what, tamper) in cases {
        let r = env.sign_in_with("mallory", &["admin"], tamper).await;
        assert_rejected(&r, "Sign-in failed");
        eprintln!("rejected: {what}");
    }
    assert!(env.state.db.read(|d| d.users.is_empty()));
}

#[tokio::test]
async fn callback_must_come_from_the_browser_that_started_it() {
    let env = Env::new().await;
    let r = env
        .sign_in_with("alice", &["admin"], |_, cookie| *cookie = "someone-elses-state".into())
        .await;
    assert_rejected(&r, "could not be verified");

    // A replayed callback (state already used) fails too.
    let r = env.get("/api/auth/oidc/callback?code=x&state=y", None).await;
    assert_rejected(&r, "could not be verified");

    let r = env
        .get(
            "/api/auth/oidc/callback?error=access_denied&error_description=User%20cancelled",
            None,
        )
        .await;
    assert_rejected(&r, "User cancelled");
}

#[tokio::test]
async fn folder_comes_from_claim_or_template() {
    let env = Env::with(|o| o.oidc.as_mut().unwrap().default_scope = "home/{username}".into()).await;
    let alice = env.sign_in("alice", &["write"]).await;
    let me = env.get("/api/me", Some(&alice)).await.json();
    assert_eq!(me["scope"], "home/alice");
    let r = env
        .send(
            Request::post("/api/files/upload?path=a.txt")
                .header(header::AUTHORIZATION, format!("Bearer {alice}"))
                .body(Body::from("mine"))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert!(env.root.path().join("home/alice/a.txt").exists());

    let r = env
        .sign_in_with("bob", &["user"], |g, _| {
            g.extra = json!({ "filebrowser_scope": "shared" })
        })
        .await;
    let bob = r.cookie("fb_token").unwrap();
    let l = env.get("/api/files", Some(&bob)).await.json();
    assert_eq!(l["entries"][0]["name"], "hello.txt");

    let r = env
        .sign_in_with("eve", &["user"], |g, _| {
            g.extra = json!({ "filebrowser_scope": "../outside" })
        })
        .await;
    assert_rejected(&r, "Sign-in failed");
}

#[tokio::test]
async fn local_accounts_are_locked_when_only_oidc_is_enabled() {
    let env = Env::new().await;
    let r = env
        .send(
            Request::post("/api/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "username": "x", "password": "y" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let admin = env.sign_in("carol", &["admin"]).await;
    let r = env
        .json(
            Method::POST,
            "/api/users",
            &admin,
            json!({ "username": "new", "password": "password123", "perms": Perms::read_only() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let alice = env.sign_in("alice", &["user"]).await;
    let alice_id = env.get("/api/me", Some(&alice)).await.json()["id"].as_u64().unwrap();
    let r = env
        .json(
            Method::PUT,
            &format!("/api/users/{alice_id}"),
            &admin,
            json!({ "perms": Perms::all() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "roles are managed in Keycloak");

    let r = env
        .json(
            Method::PUT,
            "/api/me/password",
            &alice,
            json!({ "current": "", "new": "whatever123" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Admins can still remove a user's local record and sessions.
    let r = env
        .send(
            Request::delete(format!("/api/users/{alice_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(env.get("/api/me", Some(&alice)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn oidc_identity_cannot_take_over_a_local_account() {
    let env = Env::with(|o| o.local_login = true).await;
    api::users::new_user(&env.state, "alice", "local-password", "", Perms::all())
        .await
        .unwrap();

    let sso = env.sign_in("alice", &["user"]).await;
    let me = env.get("/api/me", Some(&sso)).await.json();
    assert_eq!(
        (me["source"].as_str(), me["perms"]["admin"].as_bool()),
        (Some("oidc"), Some(false))
    );

    let r = env
        .send(
            Request::post("/api/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "username": "alice", "password": "local-password" }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["user"]["source"], "local");
    assert_ne!(r.json()["user"]["id"], me["id"]);
}

#[tokio::test]
async fn logout_also_ends_the_provider_session() {
    let env = Env::new().await;
    let r = env.sign_in_with("alice", &["user"], |_, _| {}).await;
    let (token, id_token) = (r.cookie("fb_token").unwrap(), r.cookie("fb_id_token").unwrap());
    let r = env
        .send(
            Request::post("/api/logout")
                .header(header::COOKIE, format!("fb_token={token}; fb_id_token={id_token}"))
                .header("x-requested-with", "filebrowser")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let url = reqwest::Url::parse(r.json()["redirect"].as_str().unwrap()).unwrap();
    assert!(url.path().ends_with("/protocol/openid-connect/logout"));
    let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["id_token_hint"], id_token);
    assert_eq!(q["post_logout_redirect_uri"], format!("{PUBLIC_URL}/"));
    assert_eq!(q["client_id"], CLIENT);
}

#[tokio::test]
async fn unreachable_provider_gives_a_friendly_error() {
    let root = tempfile::tempdir().unwrap();
    let dbd = tempfile::tempdir().unwrap();
    let opts = Options {
        local_login: false,
        oidc: Some(config("http://127.0.0.1:1/realms/x", "")),
        ..Options::default()
    };
    let state = filebrowser::make_state(Db::open(&dbd.path().join("db.json")).unwrap(), root.path(), opts).unwrap();
    let resp = filebrowser::app(state)
        .oneshot(Request::get("/api/auth/oidc/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let loc = resp.headers()[header::LOCATION].to_str().unwrap();
    assert!(loc.contains("login_error=Keycloak+is+not+reachable"), "{loc}");
}

/// GHSA-6759-996p-gpj6, GHSA-j7jh-37pf-mf8h, GHSA-576v-w77m-gr84,
/// GHSA-7rc3-g7h6-22m7: personal folders are never shared between accounts
/// (names differing in case or punctuation, renamed or recycled names), and
/// only administrators get the whole root by default.
#[tokio::test]
async fn personal_folders_are_unique_and_stable() {
    let env = Env::with(|o| o.oidc.as_mut().unwrap().default_scope = "home/{username}".into()).await;
    let env = &env;
    let scope = |token: String| async move { env.get("/api/me", Some(&token)).await.json()["scope"].clone() };

    assert_eq!(scope(env.sign_in("Alice", &["write"]).await).await, "home/Alice");
    assert_eq!(scope(env.sign_in("alice", &["write"]).await).await, "home/alice-2");
    assert_eq!(scope(env.sign_in("a b", &["user"]).await).await, "home/a_b");
    assert_eq!(scope(env.sign_in("a_b", &["user"]).await).await, "home/a_b-2");

    // Alice is renamed in the identity provider: she keeps her folder...
    let r = env
        .sign_in_with("x", &["write"], |g, _| {
            g.sub = "sub-Alice".into();
            g.username = "alice.smith".into();
        })
        .await;
    assert_eq!(scope(r.cookie("fb_token").unwrap()).await, "home/Alice");
    // ...and a new account that takes the old name does not get it.
    let r = env
        .sign_in_with("x", &["write"], |g, _| {
            g.sub = "sub-newcomer".into();
            g.username = "Alice".into();
        })
        .await;
    assert_eq!(scope(r.cookie("fb_token").unwrap()).await, "home/Alice-3");

    assert_eq!(scope(env.sign_in("root", &["admin"]).await).await, "");
}
