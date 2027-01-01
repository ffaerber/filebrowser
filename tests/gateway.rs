//! Running behind a sign-in gateway: sign-in by a trusted header, and share
//! links turned off (issue #1).

use axum::{
    Router,
    body::{Body, Bytes},
    http::{Method, Request, StatusCode, header},
};
use filebrowser::{
    HeaderAuth, Options, api,
    db::{Db, Perms},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
    body: Bytes,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("not JSON: {:?}", self.body))
    }
}

struct Env {
    app: Router,
    root: TempDir,
    _db: TempDir,
}

const USER_HEADER: &str = "x-garrison-user";

fn gateway(perms: Perms) -> Options {
    Options {
        local_login: false,
        header_auth: Some(HeaderAuth {
            header: USER_HEADER.parse().unwrap(),
            perms,
            default_scope: "users/{username}".into(),
        }),
        ..Options::default()
    }
}

impl Env {
    fn new(opts: Options) -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("media")).unwrap();
        std::fs::write(root.path().join("media/film.txt"), "x").unwrap();
        let db = tempfile::tempdir().unwrap();
        let state = filebrowser::make_state(Db::open(&db.path().join("db.json")).unwrap(), root.path(), opts).unwrap();
        Self {
            app: filebrowser::app(state),
            root,
            _db: db,
        }
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        Resp { status, body }
    }

    /// A request as the gateway would forward it for `user`.
    async fn as_user(&self, user: Option<&str>, method: Method, uri: &str, body: Option<Value>) -> Resp {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-requested-with", "fetch");
        if let Some(u) = user {
            b = b.header(USER_HEADER, axum::http::HeaderValue::from_bytes(u.as_bytes()).unwrap());
        }
        let req = match body {
            Some(v) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        };
        self.send(req.unwrap()).await
    }
}

#[tokio::test]
async fn the_header_names_the_user() {
    let env = Env::new(gateway(Perms::read_only()));
    let me = env.as_user(Some("anna"), Method::GET, "/api/me", None).await;
    assert_eq!(me.status, StatusCode::OK);
    let me = me.json();
    assert_eq!(me["username"], "anna");
    assert_eq!(me["source"], "header");
    assert_eq!(me["scope"], "users/anna");
    assert_eq!(
        me["perms"],
        json!({ "admin": false, "write": false, "delete": false, "share": false })
    );

    // The same person next time is the same account.
    let again = env.as_user(Some("anna"), Method::GET, "/api/me", None).await.json();
    assert_eq!(again["id"], me["id"]);

    // Without the header, or with an empty one, nobody is signed in.
    assert_eq!(
        env.as_user(None, Method::GET, "/api/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        env.as_user(Some(" "), Method::GET, "/api/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        env.as_user(None, Method::GET, "/api/files", None).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Read only: no uploads.
    let r = env
        .as_user(Some("anna"), Method::POST, "/api/files/upload?path=a.txt", None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Password sign-in is off, and cookies or tokens are not what counts.
    let r = env
        .send(
            Request::post("/api/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "username": "anna", "password": "whatever-pw" }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let cfg = env.as_user(None, Method::GET, "/api/auth/config", None).await.json();
    assert_eq!(
        (cfg["header"].clone(), cfg["local_login"].clone()),
        (json!(true), json!(false))
    );
}

#[tokio::test]
async fn new_users_get_the_configured_permissions() {
    let perms = Perms {
        admin: false,
        write: true,
        delete: true,
        share: false,
    };
    let env = Env::new(gateway(perms));
    let me = env.as_user(Some("Ben Ö"), Method::GET, "/api/me", None).await.json();
    assert_eq!(
        me["perms"],
        json!({ "admin": false, "write": true, "delete": true, "share": false })
    );
    assert_eq!(me["scope"], "users/Ben__");
    let r = env
        .as_user(Some("Ben Ö"), Method::POST, "/api/files/upload?path=a.txt", None)
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert!(env.root.path().join("users/Ben__/a.txt").exists());
    let r = env
        .as_user(Some("Ben Ö"), Method::DELETE, "/api/files?path=a.txt", None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);

    // Names that differ only in case get their own folders.
    let other = env.as_user(Some("ben ö"), Method::GET, "/api/me", None).await.json();
    assert_ne!(other["id"], me["id"]);
    assert_eq!(other["scope"], "users/ben__-2");
}

#[tokio::test]
async fn changes_still_need_the_csrf_header() {
    let env = Env::new(gateway(Perms::all()));
    let req = Request::post("/api/files/mkdir?path=x")
        .header(USER_HEADER, "admin")
        .body(Body::empty())
        .unwrap();
    assert_eq!(env.send(req).await.status, StatusCode::FORBIDDEN);
    let r = env
        .as_user(Some("admin"), Method::POST, "/api/files/mkdir?path=x", None)
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    // Admins from the header see the whole root.
    assert!(env.root.path().join("x").is_dir());
}

#[tokio::test]
async fn admins_can_adjust_gateway_users() {
    let env = Env::new(gateway(Perms::all()));
    env.as_user(Some("boss"), Method::GET, "/api/me", None).await;
    let carl = env.as_user(Some("carl"), Method::GET, "/api/me", None).await.json();
    let id = carl["id"].as_u64().unwrap();
    let uri = format!("/api/users/{id}");
    let r = env
        .as_user(
            Some("boss"),
            Method::PUT,
            &uri,
            Some(json!({ "scope": "media", "perms": Perms::read_only() })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let carl = env.as_user(Some("carl"), Method::GET, "/api/files", None).await.json();
    assert_eq!(carl["entries"][0]["name"], "film.txt");
    // Name and password belong to the gateway.
    for body in [json!({ "username": "karl" }), json!({ "password": "a-new-password" })] {
        let r = env.as_user(Some("boss"), Method::PUT, &uri, Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    let r = env
        .as_user(
            Some("carl"),
            Method::PUT,
            "/api/me/password",
            Some(json!({ "current": "x", "new": "a-new-password" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn invalid_header_values_are_refused() {
    let env = Env::new(gateway(Perms::read_only()));
    let long = "x".repeat(200);
    let r = env.as_user(Some(&long), Method::GET, "/api/me", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let req = Request::get("/api/me")
        .header(USER_HEADER, axum::http::HeaderValue::from_bytes(b"\xff\xfe").unwrap())
        .body(Body::empty())
        .unwrap();
    assert_eq!(env.send(req).await.status, StatusCode::BAD_REQUEST);
}

#[test]
fn header_sign_in_cannot_be_mixed_with_others() {
    let root = tempfile::tempdir().unwrap();
    let db = tempfile::tempdir().unwrap();
    let mut opts = gateway(Perms::read_only());
    opts.local_login = true;
    let r = filebrowser::make_state(Db::open(&db.path().join("db.json")).unwrap(), root.path(), opts);
    assert!(r.is_err());
    for ok in ["127.0.0.1", "127.1.2.3", "::1"] {
        assert!(
            filebrowser::check_header_auth_address(&ok.parse().unwrap()).is_ok(),
            "{ok}"
        );
    }
    for bad in ["0.0.0.0", "::", "192.168.1.10", "10.0.0.1"] {
        assert!(
            filebrowser::check_header_auth_address(&bad.parse().unwrap()).is_err(),
            "{bad}"
        );
    }
}

/// The real binary refuses to start header sign-in on a reachable address.
#[test]
fn binary_refuses_header_sign_in_on_a_public_address() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_filebrowser"))
            .args([
                "--database",
                dir.path().join("db.json").to_str().unwrap(),
                "serve",
                "--root",
            ])
            .arg(dir.path())
            .args(args)
            .env_clear()
            .output()
            .unwrap()
    };
    let out = run(&["--auth-header", "X-User", "--address", "0.0.0.0", "--port", "0"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("loopback"), "{err}");

    let out = run(&[
        "--auth-header",
        "X-User",
        "--auth-header-perms",
        "write,sudo",
        "--address",
        "127.0.0.1",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown permission"));

    let out = run(&[
        "--auth-header",
        "X-User",
        "--oidc-issuer",
        "https://sso.example.com",
        "--public-url",
        "http://x",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be combined"));
}

#[tokio::test]
async fn share_links_can_be_turned_off() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.txt"), "hello").unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("db.json");

    // A link made while shares were on...
    let id = {
        let state = filebrowser::make_state(Db::open(&db_path).unwrap(), root.path(), Options::default()).unwrap();
        let user = api::users::new_user(&state, "admin", "admin-password", "", Perms::all())
            .await
            .unwrap();
        let token = filebrowser::auth::issue_token(&state, &user).unwrap();
        let app = filebrowser::app(state);
        let req = Request::post("/api/shares")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "path": "a.txt" }).to_string()))
            .unwrap();
        let r = app.oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    // ...is dead once they are off, and no new ones can be made.
    let opts = Options {
        shares: false,
        ..Options::default()
    };
    let state = filebrowser::make_state(Db::open(&db_path).unwrap(), root.path(), opts).unwrap();
    let user = state.db.read(|d| d.user_by_name("admin").cloned()).unwrap();
    let token = filebrowser::auth::issue_token(&state, &user).unwrap();
    let env = Env {
        app: filebrowser::app(state),
        root,
        _db: db_dir,
    };
    for uri in [format!("/api/public/{id}"), format!("/api/public/{id}/download")] {
        let r = env.send(Request::get(&uri).body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
    let req = Request::post("/api/shares")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "path": "a.txt" }).to_string()))
        .unwrap();
    assert_eq!(env.send(req).await.status, StatusCode::FORBIDDEN);
    let cfg = env
        .send(Request::get("/api/auth/config").body(Body::empty()).unwrap())
        .await
        .json();
    assert_eq!(cfg["shares"], false);
}

#[tokio::test]
async fn sharing_can_lead_to_another_page() {
    let page = "https://portal.example.com/share?file={path}";
    let opts = Options {
        shares: false,
        share_page: Some(page.into()),
        ..gateway(Perms::read_only())
    };
    let env = Env::new(opts);
    let cfg = env
        .send(Request::get("/api/auth/config").body(Body::empty()).unwrap())
        .await
        .json();
    assert_eq!(cfg["share_page"], page);
    let plain = Env::new(gateway(Perms::read_only()));
    let cfg = plain
        .send(Request::get("/api/auth/config").body(Body::empty()).unwrap())
        .await
        .json();
    assert_eq!(cfg["share_page"], Value::Null);
}

#[test]
fn a_share_page_is_a_web_address_with_one_path() {
    for good in [
        "https://portal.example.com/share?file={path}",
        "http://localhost:3000/{path}",
    ] {
        filebrowser::check_share_page(good).unwrap_or_else(|e| panic!("{good}: {e}"));
    }
    for bad in [
        "https://portal.example.com/share",
        "https://portal.example.com/{path}/{path}",
        "https://{path}.example.com/",
        "https://portal.example.com:{path}/",
        "javascript:alert('{path}')",
        "data:text/html,{path}",
        "/share?file={path}",
        "portal.example.com/{path}",
    ] {
        assert!(filebrowser::check_share_page(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_share_page_needs_the_built_in_links_off() {
    let root = tempfile::tempdir().unwrap();
    let db = tempfile::tempdir().unwrap();
    let opts = Options {
        share_page: Some("https://portal.example.com/{path}".into()),
        ..Options::default()
    };
    let made = filebrowser::make_state(Db::open(&db.path().join("db.json")).unwrap(), root.path(), opts);
    assert!(made.err().unwrap().to_string().contains("--shares false"));
}
