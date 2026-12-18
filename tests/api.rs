//! End-to-end tests of the HTTP API, run in-process against the real router.

use std::io::{Cursor, Read};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use filebrowser::{
    api,
    db::{Db, Perms},
    state::AppState,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("not JSON: {:?}", self.body))
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

struct TestApp {
    app: Router,
    state: AppState,
    root: TempDir,
    _db_dir: TempDir,
}

const ADMIN_PW: &str = "admin-password";

impl TestApp {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("docs/sub")).unwrap();
        std::fs::write(root.path().join("docs/a.txt"), "hello").unwrap();
        std::fs::write(root.path().join("docs/sub/b.md"), "# deep").unwrap();
        let db = Db::open(&db_dir.path().join("db.json")).unwrap();
        let state = filebrowser::make_state(db, root.path(), filebrowser::Options::default()).unwrap();
        api::users::new_user(&state, "admin", ADMIN_PW, "", Perms::all())
            .await
            .unwrap();
        Self {
            app: filebrowser::app(state.clone()),
            state,
            root,
            _db_dir: db_dir,
        }
    }

    fn path(&self, rel: &str) -> std::path::PathBuf {
        self.root.path().join(rel)
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        Resp { status, headers, body }
    }

    /// A request authenticated with a bearer token.
    async fn call(&self, method: Method, uri: &str, token: &str, body: impl Into<Body>) -> Resp {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(body.into())
            .unwrap();
        self.send(req).await
    }

    async fn call_json(&self, method: Method, uri: &str, token: &str, body: Value) -> Resp {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.send(req).await
    }

    async fn login_resp(&self, user: &str, pw: &str) -> Resp {
        let req = Request::post("/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "username": user, "password": pw }).to_string()))
            .unwrap();
        self.send(req).await
    }

    async fn login(&self, user: &str, pw: &str) -> String {
        let r = self.login_resp(user, pw).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["token"].as_str().unwrap().to_owned()
    }

    async fn admin(&self) -> String {
        self.login("admin", ADMIN_PW).await
    }

    async fn make_user(&self, name: &str, scope: &str, perms: Perms) -> String {
        api::users::new_user(&self.state, name, "user-password", scope, perms)
            .await
            .unwrap();
        self.login(name, "user-password").await
    }
}

fn names(listing: &Value) -> Vec<String> {
    listing["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_owned())
        .collect()
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).expect("valid zip");
    let mut out: Vec<String> = (0..z.len())
        .map(|i| z.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn health_and_auth_required() {
    let t = TestApp::new().await;
    let r = t.send(Request::get("/api/health").body(Body::empty()).unwrap()).await;
    assert_eq!((r.status, r.text().as_str()), (StatusCode::OK, "ok"));

    let r = t.send(Request::get("/api/files").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = t.call(Method::GET, "/api/files", "garbage", Body::empty()).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn login_sets_hardened_cookie() {
    let t = TestApp::new().await;
    assert_eq!(t.login_resp("admin", "wrong").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(t.login_resp("nobody", "wrong").await.status, StatusCode::UNAUTHORIZED);

    let r = t.login_resp("admin", ADMIN_PW).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["user"]["username"], "admin");
    let cookie = r.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("fb_token="), "{cookie}");
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Strict"), "{cookie}");
}

#[tokio::test]
async fn cookie_mutations_require_csrf_header() {
    let t = TestApp::new().await;
    let token = t.admin().await;
    let cookie = format!("fb_token={token}");

    let get = Request::get("/api/files")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(t.send(get).await.status, StatusCode::OK);

    let no_header = Request::post("/api/files/mkdir?path=x")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(t.send(no_header).await.status, StatusCode::FORBIDDEN);
    assert!(!t.path("x").exists());

    let with_header = Request::post("/api/files/mkdir?path=x")
        .header(header::COOKIE, &cookie)
        .header("x-requested-with", "filebrowser")
        .body(Body::empty())
        .unwrap();
    assert_eq!(t.send(with_header).await.status, StatusCode::CREATED);
    assert!(t.path("x").is_dir());
}

#[tokio::test]
async fn paths_cannot_escape_root() {
    let t = TestApp::new().await;
    let token = t.admin().await;
    for uri in [
        "/api/files?path=..",
        "/api/files?path=../..",
        "/api/files?path=docs/../../etc",
        "/api/files/download?path=../etc/passwd",
    ] {
        assert_eq!(
            t.call(Method::GET, uri, &token, Body::empty()).await.status,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
    }
    let r = t
        .call(Method::POST, "/api/files/upload?path=../evil.txt", &token, "x")
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(outside.path(), t.path("escape")).unwrap();
        for uri in [
            "/api/files?path=escape",
            "/api/files/download?path=escape/secret.txt",
            "/api/files/content?path=escape/secret.txt",
        ] {
            assert_eq!(
                t.call(Method::GET, uri, &token, Body::empty()).await.status,
                StatusCode::FORBIDDEN,
                "{uri}"
            );
        }
        let r = t
            .call(Method::POST, "/api/files/upload?path=escape/new.txt", &token, "x")
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert!(!outside.path().join("new.txt").exists());
    }
}

#[tokio::test]
async fn listing_and_search() {
    let t = TestApp::new().await;
    let token = t.admin().await;

    let r = t.call(Method::GET, "/api/files?path=docs", &token, Body::empty()).await;
    assert_eq!(r.status, StatusCode::OK);
    let l = r.json();
    assert_eq!(l["is_dir"], true);
    assert_eq!(names(&l), ["sub", "a.txt"], "folders first");
    assert_eq!(l["entries"][1]["size"], 5);
    assert_eq!(l["entries"][1]["mime"], "text/plain");

    let r = t
        .call(Method::GET, "/api/files?path=docs/a.txt", &token, Body::empty())
        .await;
    assert_eq!(r.json()["is_dir"], false);
    assert!(r.json().get("entries").is_none());

    let r = t
        .call(Method::GET, "/api/files?path=missing", &token, Body::empty())
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = t
        .call(Method::GET, "/api/files/search?q=B.MD", &token, Body::empty())
        .await;
    let hits = r.json();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["path"], "docs/sub/b.md");
}

#[tokio::test]
async fn upload_edit_and_download() {
    let t = TestApp::new().await;
    let token = t.admin().await;

    let r = t
        .call(Method::POST, "/api/files/upload?path=new/deep/u.txt", &token, "v1")
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(std::fs::read_to_string(t.path("new/deep/u.txt")).unwrap(), "v1");

    let r = t
        .call(Method::POST, "/api/files/upload?path=new/deep/u.txt", &token, "v2")
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = t
        .call(
            Method::POST,
            "/api/files/upload?path=new/deep/u.txt&overwrite=true",
            &token,
            "v2",
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(std::fs::read_to_string(t.path("new/deep/u.txt")).unwrap(), "v2");

    // Uploads stream past the JSON body limit.
    let big = vec![7u8; 70 * 1024 * 1024];
    let r = t
        .call(Method::POST, "/api/files/upload?path=big.bin", &token, big.clone())
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(std::fs::metadata(t.path("big.bin")).unwrap().len(), big.len() as u64);
    let leftovers: Vec<_> = std::fs::read_dir(t.root.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".fb-upload"))
        .collect();
    assert!(leftovers.is_empty(), "temp files left behind");

    let r = t
        .call(Method::PUT, "/api/files/content?path=docs/a.txt", &token, "edited")
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = t
        .call(Method::GET, "/api/files/content?path=docs/a.txt", &token, Body::empty())
        .await;
    assert_eq!(r.text(), "edited");

    std::fs::write(t.path("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
    let r = t
        .call(Method::GET, "/api/files/content?path=bin.dat", &token, Body::empty())
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = t
        .call(
            Method::GET,
            "/api/files/download?path=docs/a.txt",
            &token,
            Body::empty(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.text(), "edited");
    let cd = r.headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(cd.starts_with("attachment;"), "{cd}");
    let csp = r.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.starts_with("sandbox"), "{csp}");

    let req = Request::get("/api/files/download?path=docs/a.txt&inline=true")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::RANGE, "bytes=0-2")
        .body(Body::empty())
        .unwrap();
    let r = t.send(req).await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.text(), "edi");
    assert!(
        r.headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("inline;")
    );
}

#[tokio::test]
async fn zip_downloads() {
    let t = TestApp::new().await;
    let token = t.admin().await;

    let r = t
        .call(Method::GET, "/api/files/download?path=docs", &token, Body::empty())
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "application/zip");
    assert_eq!(
        zip_names(&r.body),
        ["docs/", "docs/a.txt", "docs/sub/", "docs/sub/b.md"]
    );

    let mut z = zip::ZipArchive::new(Cursor::new(r.body.to_vec())).unwrap();
    let mut s = String::new();
    z.by_name("docs/sub/b.md").unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s, "# deep");

    let paths = serde_json::to_string(&["docs/a.txt", "docs/sub"]).unwrap();
    let uri = format!("/api/files/archive?paths={}", urlencode(&paths));
    let r = t.call(Method::GET, &uri, &token, Body::empty()).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(zip_names(&r.body), ["a.txt", "sub/", "sub/b.md"]);

    let uri = format!("/api/files/archive?paths={}", urlencode(r#"["../x"]"#));
    assert_eq!(
        t.call(Method::GET, &uri, &token, Body::empty()).await.status,
        StatusCode::FORBIDDEN
    );
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn mkdir_move_copy_delete() {
    let t = TestApp::new().await;
    let token = t.admin().await;
    let mv = |from: &str, to: &str, copy: bool, overwrite: bool| json!({ "from": from, "to": to, "copy": copy, "overwrite": overwrite });

    assert_eq!(
        t.call(Method::POST, "/api/files/mkdir?path=dest", &token, Body::empty())
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(
        t.call(Method::POST, "/api/files/mkdir?path=dest", &token, Body::empty())
            .await
            .status,
        StatusCode::CONFLICT
    );

    let r = t
        .call_json(
            Method::POST,
            "/api/files/move",
            &token,
            mv("docs", "dest/docs", true, false),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(t.path("docs/sub/b.md").exists() && t.path("dest/docs/sub/b.md").exists());

    let r = t
        .call_json(
            Method::POST,
            "/api/files/move",
            &token,
            mv("docs/a.txt", "docs/renamed.txt", false, false),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(!t.path("docs/a.txt").exists() && t.path("docs/renamed.txt").exists());

    let r = t
        .call_json(
            Method::POST,
            "/api/files/move",
            &token,
            mv("docs/renamed.txt", "dest/docs/a.txt", false, false),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = t
        .call_json(
            Method::POST,
            "/api/files/move",
            &token,
            mv("docs/renamed.txt", "dest/docs/a.txt", false, true),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);

    for (from, to) in [("docs", "docs/sub/x"), ("docs", "docs"), ("docs/sub", "docs")] {
        let r = t
            .call_json(Method::POST, "/api/files/move", &token, mv(from, to, false, true))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{from} -> {to}");
    }
    assert!(
        t.path("docs/sub/b.md").exists(),
        "refused moves must not delete anything"
    );

    assert_eq!(
        t.call(Method::DELETE, "/api/files?path=dest", &token, Body::empty())
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert!(!t.path("dest").exists());
    assert_eq!(
        t.call(Method::DELETE, "/api/files?path=", &token, Body::empty())
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert!(t.root.path().exists());
}

#[tokio::test]
async fn scoped_user_and_permissions() {
    let t = TestApp::new().await;
    let bob = t.make_user("bob", "docs", Perms::read_only()).await;

    let r = t.call(Method::GET, "/api/files", &bob, Body::empty()).await;
    assert_eq!(names(&r.json()), ["sub", "a.txt"], "bob's root is docs/");
    let r = t
        .call(Method::GET, "/api/files/content?path=a.txt", &bob, Body::empty())
        .await;
    assert_eq!(r.text(), "hello");
    assert_eq!(
        t.call(Method::GET, "/api/files?path=..", &bob, Body::empty())
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    for (method, uri) in [
        (Method::POST, "/api/files/mkdir?path=x"),
        (Method::POST, "/api/files/upload?path=x.txt"),
        (Method::PUT, "/api/files/content?path=a.txt"),
        (Method::DELETE, "/api/files?path=a.txt"),
        (Method::GET, "/api/users"),
    ] {
        assert_eq!(
            t.call(method.clone(), uri, &bob, "x").await.status,
            StatusCode::FORBIDDEN,
            "{method} {uri}"
        );
    }
    let r = t
        .call_json(Method::POST, "/api/shares", &bob, json!({ "path": "a.txt" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read_to_string(t.path("docs/a.txt")).unwrap(), "hello");

    let carol = t
        .make_user(
            "carol",
            "carol",
            Perms {
                admin: false,
                write: true,
                delete: false,
                share: false,
            },
        )
        .await;
    assert_eq!(
        t.call(Method::POST, "/api/files/upload?path=c.txt", &carol, "c")
            .await
            .status,
        StatusCode::CREATED
    );
    assert!(t.path("carol").is_dir(), "scope is created on demand");
    assert!(t.path("carol/c.txt").exists());
    assert_eq!(
        t.call(Method::DELETE, "/api/files?path=c.txt", &carol, Body::empty())
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn user_admin_and_password_change() {
    let t = TestApp::new().await;
    let admin = t.admin().await;

    let r = t
        .call_json(
            Method::POST,
            "/api/users",
            &admin,
            json!({ "username": "dave", "password": "short", "perms": Perms::read_only() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "password too short");

    let r = t
        .call_json(
            Method::POST,
            "/api/users",
            &admin,
            json!({ "username": "dave", "password": "dave-password", "scope": "../x", "perms": Perms::read_only() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "scope may not escape the root");

    let r = t
        .call_json(
            Method::POST,
            "/api/users",
            &admin,
            json!({ "username": "dave", "password": "dave-password", "perms": Perms::read_only() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let id = r.json()["id"].as_u64().unwrap();
    assert!(r.json().get("password_hash").is_none(), "hash must never be returned");

    let r = t.call(Method::GET, "/api/users", &admin, Body::empty()).await;
    assert_eq!(r.json().as_array().unwrap().len(), 2);
    assert!(!r.text().contains("argon2"));

    // Password change by the user ends their existing sessions.
    let dave = t.login("dave", "dave-password").await;
    let r = t
        .call_json(
            Method::PUT,
            "/api/me/password",
            &dave,
            json!({ "current": "nope", "new": "new-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = t
        .call_json(
            Method::PUT,
            "/api/me/password",
            &dave,
            json!({ "current": "dave-password", "new": "new-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        t.call(Method::GET, "/api/me", &dave, Body::empty()).await.status,
        StatusCode::UNAUTHORIZED
    );
    let dave = t.login("dave", "new-password").await;
    assert_eq!(
        t.call(Method::GET, "/api/me", &dave, Body::empty()).await.status,
        StatusCode::OK
    );

    // Deleting a user revokes their sessions too.
    assert_eq!(
        t.call(Method::DELETE, &format!("/api/users/{id}"), &admin, Body::empty())
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        t.call(Method::GET, "/api/me", &dave, Body::empty()).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Admins cannot lock themselves out.
    let me = t.call(Method::GET, "/api/me", &admin, Body::empty()).await.json();
    let my_id = me["id"].as_u64().unwrap();
    assert_eq!(
        t.call(Method::DELETE, &format!("/api/users/{my_id}"), &admin, Body::empty())
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    let r = t
        .call_json(
            Method::PUT,
            &format!("/api/users/{my_id}"),
            &admin,
            json!({ "perms": Perms::read_only() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn public_shares() {
    let t = TestApp::new().await;
    let admin = t.admin().await;

    let r = t
        .call_json(
            Method::POST,
            "/api/shares",
            &admin,
            json!({ "path": "docs", "expires_hours": 2 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let share = r.json();
    let id = share["id"].as_str().unwrap().to_owned();
    assert!(share["expires"].as_u64().is_some());

    let anon = |uri: String| Request::get(uri).body(Body::empty()).unwrap();
    let r = t.send(anon(format!("/api/public/{id}"))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["name"], "docs");
    assert_eq!(names(&r.json()), ["sub", "a.txt"]);

    let r = t.send(anon(format!("/api/public/{id}/download?path=sub/b.md"))).await;
    assert_eq!((r.status, r.text().as_str()), (StatusCode::OK, "# deep"));

    let r = t.send(anon(format!("/api/public/{id}/download"))).await;
    assert_eq!(
        zip_names(&r.body),
        ["docs/", "docs/a.txt", "docs/sub/", "docs/sub/b.md"]
    );

    let r = t.send(anon(format!("/api/public/{id}?path=../"))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "cannot leave the shared folder");
    assert_eq!(
        t.send(anon("/api/public/nope".into())).await.status,
        StatusCode::NOT_FOUND
    );

    let r = t.call(Method::GET, "/api/shares", &admin, Body::empty()).await;
    assert_eq!(r.json().as_array().unwrap().len(), 1);

    assert_eq!(
        t.call(Method::DELETE, &format!("/api/shares/{id}"), &admin, Body::empty())
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        t.send(anon(format!("/api/public/{id}"))).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn shares_die_with_owner_permission() {
    let t = TestApp::new().await;
    let admin = t.admin().await;
    let eve = t
        .make_user(
            "eve",
            "",
            Perms {
                admin: false,
                write: false,
                delete: false,
                share: true,
            },
        )
        .await;
    let id = t
        .call_json(Method::POST, "/api/shares", &eve, json!({ "path": "docs/a.txt" }))
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let get = || Request::get(format!("/api/public/{id}")).body(Body::empty()).unwrap();
    let r = t.send(get()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        (r.json()["name"].as_str(), r.json()["is_dir"].as_bool()),
        (Some("a.txt"), Some(false))
    );
    let dl = Request::get(format!("/api/public/{id}/download"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(t.send(dl).await.text(), "hello");

    let eve_id = t.call(Method::GET, "/api/me", &eve, Body::empty()).await.json()["id"]
        .as_u64()
        .unwrap();
    let r = t
        .call_json(
            Method::PUT,
            &format!("/api/users/{eve_id}"),
            &admin,
            json!({ "perms": Perms::read_only() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(t.send(get()).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn web_ui_is_served() {
    let t = TestApp::new().await;
    for uri in ["/", "/share/abc123"] {
        let r = t.send(Request::get(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(r.text().contains("/app.js"), "{uri}");
        assert!(r.headers.contains_key(header::CONTENT_SECURITY_POLICY));
    }
    for js in [
        "/app.js",
        "/rtf.js",
        "/player.js",
        "/vendor/marked.umd.js",
        "/vendor/purify.min.js",
    ] {
        let r = t.send(Request::get(js).body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK, "{js}");
        assert_eq!(r.headers[header::CONTENT_TYPE], "text/javascript", "{js}");
    }

    let r = t
        .send(Request::get("/api/does-not-exist").body(Body::empty()).unwrap())
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
