//! Regression tests for the kinds of problems reported against the original
//! File Browser (https://github.com/filebrowser/filebrowser/security/advisories).
//! Each test names the advisory class it guards against.

#![cfg(unix)]

use std::{
    io::{Cursor, Read},
    os::unix::fs::symlink,
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{Method, Request, StatusCode, header},
};
use filebrowser::{
    api,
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

struct T {
    app: Router,
    root: TempDir,
    outside: TempDir,
    _db: TempDir,
    admin: String,
}

const PW: &str = "admin-password";

impl T {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("docs/sub")).unwrap();
        std::fs::write(root.path().join("docs/a.txt"), "hello").unwrap();
        std::fs::write(root.path().join("docs/sub/b.txt"), "deep").unwrap();
        let db = Db::open(&db_dir.path().join("db.json")).unwrap();
        let state = filebrowser::make_state(db, root.path(), filebrowser::Options::default()).unwrap();
        api::users::new_user(&state, "admin", PW, "", Perms::all())
            .await
            .unwrap();
        let mut t = Self {
            app: filebrowser::app(state),
            root,
            outside,
            _db: db_dir,
            admin: String::new(),
        };
        t.admin = t.login("admin", PW).await;
        t
    }

    fn p(&self, rel: &str) -> std::path::PathBuf {
        self.root.path().join(rel)
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let resp = tokio::time::timeout(Duration::from_secs(10), self.app.clone().oneshot(req))
            .await
            .expect("request hung")
            .unwrap();
        let status = resp.status();
        let body = tokio::time::timeout(
            Duration::from_secs(10),
            axum::body::to_bytes(resp.into_body(), usize::MAX),
        )
        .await
        .expect("response body hung")
        .unwrap();
        Resp { status, body }
    }

    async fn call(&self, method: Method, uri: &str, token: &str, body: impl Into<Body>) -> Resp {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.into())
            .unwrap();
        self.send(req).await
    }

    async fn json(&self, method: Method, uri: &str, token: &str, body: Value) -> Resp {
        self.call(method, uri, token, body.to_string()).await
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
        assert_eq!(r.status, StatusCode::OK);
        r.json()["token"].as_str().unwrap().to_owned()
    }

    async fn add_user(&self, name: &str, scope: &str, perms: Value) -> String {
        let r = self
            .json(
                Method::POST,
                "/api/users",
                &self.admin,
                json!({ "username": name, "password": "user-password", "scope": scope, "perms": perms }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
        self.login(name, "user-password").await
    }

    async fn share(&self, token: &str, path: &str) -> String {
        let r = self
            .json(Method::POST, "/api/shares", token, json!({ "path": path }))
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
        r.json()["id"].as_str().unwrap().to_owned()
    }

    async fn public(&self, id: &str, path: &str) -> Resp {
        self.send(
            Request::get(format!("/api/public/{id}/download?path={path}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }
}

const ALL: fn() -> Value = || json!({ "admin": false, "write": true, "delete": true, "share": true });

/// GHSA-7xwp-2cpp-p8r7: a token must stop working after sign-out.
#[tokio::test]
async fn sign_out_ends_the_session_token() {
    let t = T::new().await;
    let token = t.login("admin", PW).await;
    assert_eq!(t.call(Method::GET, "/api/me", &token, "").await.status, StatusCode::OK);
    assert_eq!(
        t.call(Method::POST, "/api/logout", &token, "").await.status,
        StatusCode::OK
    );
    assert_eq!(
        t.call(Method::GET, "/api/me", &token, "").await.status,
        StatusCode::UNAUTHORIZED
    );
    // Other sessions are not affected.
    assert_eq!(
        t.call(Method::GET, "/api/me", &t.admin, "").await.status,
        StatusCode::OK
    );

    // Cookie sign-out needs the CSRF header, so other sites cannot trigger it.
    let req = Request::post("/api/logout")
        .header(header::COOKIE, format!("fb_token={}", t.admin))
        .body(Body::empty())
        .unwrap();
    assert_eq!(t.send(req).await.status, StatusCode::FORBIDDEN);
}

/// GHSA-v7vv-5wj2-gfcj: changing a password ends existing sessions.
#[tokio::test]
async fn password_change_ends_sessions() {
    let t = T::new().await;
    let other = t.login("admin", PW).await;
    let r = t
        .json(
            Method::PUT,
            "/api/me/password",
            &t.admin,
            json!({ "current": PW, "new": "brand-new-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        t.call(Method::GET, "/api/me", &other, "").await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// GHSA-w5fm-68j4-fpc4: huge passwords are refused before hashing.
#[tokio::test]
async fn login_refuses_huge_inputs() {
    let t = T::new().await;
    let started = std::time::Instant::now();
    let r = t.login_resp("admin", &"x".repeat(4096)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(started.elapsed() < Duration::from_millis(500));
    let r = t.login_resp("admin", &"x".repeat(100_000)).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// GHSA-8wc8-hf36-mjh9: a dangling symlink must not let writes land outside.
#[tokio::test]
async fn dangling_symlinks_cannot_be_written_through() {
    let t = T::new().await;
    let target = t.outside.path().join("planted.txt");
    symlink(&target, t.p("docs/evil")).unwrap();
    symlink(t.outside.path().join("newdir"), t.p("docs/evil-dir")).unwrap();

    for (method, uri) in [
        (Method::POST, "/api/files/upload?path=docs/evil&overwrite=true"),
        (Method::PUT, "/api/files/content?path=docs/evil"),
        (Method::POST, "/api/files/upload?path=docs/evil-dir/x.txt"),
        (Method::POST, "/api/files/mkdir?path=docs/evil-dir/x"),
    ] {
        let r = t.call(method, uri, &t.admin, "pwned").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
    assert!(!target.exists());
    assert!(!t.outside.path().join("newdir").exists());

    // The link itself can be removed, and only the link.
    let r = t.call(Method::DELETE, "/api/files?path=docs/evil", &t.admin, "").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(t.p("docs/evil").symlink_metadata().is_err());
}

/// GHSA-239w-m3h6-ch8v, GHSA-m9f5/fmm7: symlinks to the outside are neither
/// followed for reading nor for deleting, and reveal nothing about the target.
#[tokio::test]
async fn symlinks_to_the_outside_stay_closed() {
    let t = T::new().await;
    std::fs::write(t.outside.path().join("secret.txt"), "x".repeat(1234)).unwrap();
    std::fs::create_dir(t.outside.path().join("dir")).unwrap();
    std::fs::write(t.outside.path().join("dir/keep.txt"), "keep").unwrap();
    symlink(t.outside.path().join("secret.txt"), t.p("docs/secret")).unwrap();
    symlink(t.outside.path().join("dir"), t.p("docs/dir")).unwrap();

    let r = t
        .call(Method::GET, "/api/files/download?path=docs/secret", &t.admin, "")
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let l = t.call(Method::GET, "/api/files?path=docs", &t.admin, "").await.json();
    let e = l["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "secret")
        .unwrap();
    assert_ne!(e["size"], 1234, "size of a file outside the scope leaked");

    let r = t.call(Method::DELETE, "/api/files?path=docs/dir", &t.admin, "").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(t.outside.path().join("dir/keep.txt").exists());
}

/// GHSA-83xp-526h-j3ww, GHSA-gxjx-7m74-hcq8: backslashes in file names must
/// not become path separators in zip downloads.
#[tokio::test]
async fn zip_entries_cannot_escape_on_windows() {
    let t = T::new().await;
    std::fs::write(t.p("docs/..\\..\\evil.bat"), "x").unwrap();
    let r = t.call(Method::GET, "/api/files/download?path=docs", &t.admin, "").await;
    assert_eq!(r.status, StatusCode::OK);
    let mut zip = zip::ZipArchive::new(Cursor::new(r.body.to_vec())).unwrap();
    let names: Vec<String> = (0..zip.len())
        .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.contains('\\')), "{names:?}");
    assert!(names.contains(&"docs/.._.._evil.bat".to_owned()), "{names:?}");
    let mut s = String::new();
    zip.by_name("docs/a.txt").unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s, "hello");
}

/// GHSA-8q5j-8wcr-8v2v: named pipes must not hang downloads.
#[tokio::test]
async fn named_pipes_do_not_hang_downloads() {
    let t = T::new().await;
    let ok = std::process::Command::new("mkfifo").arg(t.p("docs/pipe")).status();
    if !ok.is_ok_and(|s| s.success()) {
        eprintln!("mkfifo unavailable, skipping");
        return;
    }
    let r = t
        .call(Method::GET, "/api/files/download?path=docs/pipe", &t.admin, "")
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = t
        .call(Method::GET, "/api/files/content?path=docs/pipe", &t.admin, "")
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = t.call(Method::GET, "/api/files/download?path=docs", &t.admin, "").await;
    assert_eq!(r.status, StatusCode::OK);
    let r = t
        .call(
            Method::GET,
            "/api/files/archive?paths=%5B%22docs%2Fpipe%22%5D",
            &t.admin,
            "",
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

/// Copying a folder into itself through a symlinked alias would recurse
/// until the disk is full.
#[tokio::test]
async fn copy_into_itself_through_an_alias_is_refused() {
    let t = T::new().await;
    symlink(t.p("docs"), t.p("alias")).unwrap();
    let r = t
        .json(
            Method::POST,
            "/api/files/move",
            &t.admin,
            json!({ "from": "docs", "to": "alias/copy", "copy": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(!t.p("docs/copy").exists());
}

/// GHSA-r6pg-pg54-rcr5, GHSA-pp88-jhwj-5qh5: deleting a shared file ends
/// its links, even when someone else deletes it, so a new file with the same
/// name is not exposed.
#[tokio::test]
async fn deleting_a_shared_file_ends_its_links() {
    let t = T::new().await;
    let bob = t.add_user("bob", "docs", ALL()).await;
    let id = t.share(&bob, "a.txt").await;
    assert_eq!(t.public(&id, "").await.status, StatusCode::OK);
    // The admin deletes it, with a trailing slash for good measure.
    let r = t
        .call(Method::DELETE, "/api/files?path=docs/a.txt/", &t.admin, "")
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    std::fs::write(t.p("docs/a.txt"), "new private content").unwrap();
    assert_eq!(t.public(&id, "").await.status, StatusCode::NOT_FOUND);

    // Same for a folder containing a shared file.
    let id = t.share(&bob, "sub/b.txt").await;
    t.call(Method::DELETE, "/api/files?path=docs/sub", &t.admin, "").await;
    std::fs::create_dir(t.p("docs/sub")).unwrap();
    std::fs::write(t.p("docs/sub/b.txt"), "new").unwrap();
    assert_eq!(t.public(&id, "").await.status, StatusCode::NOT_FOUND);
}

/// GHSA-m8v4-4w34-rrvf: renaming a shared file moves its link with it; a
/// new file at the old name is not exposed.
#[tokio::test]
async fn renaming_a_shared_file_moves_its_links() {
    let t = T::new().await;
    let id = t.share(&t.admin, "docs/sub").await;
    let r = t
        .json(
            Method::POST,
            "/api/files/move",
            &t.admin,
            json!({ "from": "docs/sub", "to": "docs/moved" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    std::fs::create_dir(t.p("docs/sub")).unwrap();
    std::fs::write(t.p("docs/sub/b.txt"), "new private content").unwrap();
    let r = t.public(&id, "b.txt").await;
    assert_eq!((r.status, &r.body[..]), (StatusCode::OK, &b"deep"[..]));
    let shares = t.call(Method::GET, "/api/shares", &t.admin, "").await.json();
    assert_eq!(shares[0]["path"], "docs/moved");

    // Replacing a shared file by moving another one over it ends the link.
    let id = t.share(&t.admin, "docs/a.txt").await;
    std::fs::write(t.p("docs/other.txt"), "other").unwrap();
    let r = t
        .json(
            Method::POST,
            "/api/files/move",
            &t.admin,
            json!({ "from": "docs/other.txt", "to": "docs/a.txt", "overwrite": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(t.public(&id, "").await.status, StatusCode::NOT_FOUND);
}

/// GHSA-j9jx-hp4c-ghhh, GHSA-v9w4-gm2x-6rvf: links keep pointing at the same
/// files when the owner's folder changes, die when that leaves the folder, and
/// die when the right to share is taken away.
#[tokio::test]
async fn share_links_do_not_follow_scope_changes() {
    let t = T::new().await;
    std::fs::create_dir(t.p("sub")).unwrap();
    std::fs::write(t.p("sub/b.txt"), "top-level secret").unwrap();
    let bob = t.add_user("bob", "docs", ALL()).await;
    let id = t.share(&bob, "sub").await;
    let users = t.call(Method::GET, "/api/users", &t.admin, "").await.json();
    let bob_id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "bob")
        .unwrap()["id"]
        .clone();

    let uri = format!("/api/users/{bob_id}");
    let update = |body: Value| t.json(Method::PUT, &uri, &t.admin, body);
    assert_eq!(update(json!({ "scope": "" })).await.status, StatusCode::OK);
    let r = t.public(&id, "b.txt").await;
    assert_eq!(
        (r.status, &r.body[..]),
        (StatusCode::OK, &b"deep"[..]),
        "link was retargeted"
    );

    assert_eq!(update(json!({ "scope": "elsewhere" })).await.status, StatusCode::OK);
    assert_eq!(t.public(&id, "b.txt").await.status, StatusCode::NOT_FOUND);

    assert_eq!(update(json!({ "scope": "docs" })).await.status, StatusCode::OK);
    assert_eq!(t.public(&id, "b.txt").await.status, StatusCode::OK);
    let perms = json!({ "admin": false, "write": true, "delete": true, "share": false });
    assert_eq!(update(json!({ "perms": perms })).await.status, StatusCode::OK);
    assert_eq!(t.public(&id, "b.txt").await.status, StatusCode::NOT_FOUND);
}

/// GHSA-3q2p-72cj-682c, GHSA-mr74-928f-rw69, GHSA-6cqf-cfhv-659g,
/// GHSA-5ww9-jg6q-38r7: no links to missing paths, no climbing out of a link,
/// and nobody deletes another user's link.
#[tokio::test]
async fn share_links_are_contained() {
    let t = T::new().await;
    let r = t
        .json(
            Method::POST,
            "/api/shares",
            &t.admin,
            json!({ "path": "docs/not-yet.txt" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let id = t.share(&t.admin, "docs/sub").await;
    for p in ["..%2Fa.txt", "%2F..%2Fa.txt", "..%5Ca.txt", "%2F%2F..%2F..%2Fa.txt"] {
        assert_ne!(t.public(&id, p).await.status, StatusCode::OK, "{p}");
    }
    let bob = t.add_user("bob", "", ALL()).await;
    let r = t.call(Method::DELETE, &format!("/api/shares/{id}"), &bob, "").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(t.public(&id, "b.txt").await.status, StatusCode::OK);
}

/// GHSA-576v-w77m-gr84, GHSA-7rc3-g7h6-22m7: names differing only in case
/// are one name.
#[tokio::test]
async fn usernames_are_unique_ignoring_case() {
    let t = T::new().await;
    let r = t
        .json(
            Method::POST,
            "/api/users",
            &t.admin,
            json!({ "username": "Admin", "password": "user-password", "scope": "x", "perms": ALL() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

/// A user's folder is checked before it is created, so a symlink on the way
/// cannot make the server create folders outside the root.
#[tokio::test]
async fn user_folders_are_not_created_outside_the_root() {
    let t = T::new().await;
    symlink(t.outside.path(), t.p("link")).unwrap();
    let r = t
        .json(
            Method::POST,
            "/api/users",
            &t.admin,
            json!({ "username": "eve", "password": "user-password", "scope": "link/home", "perms": ALL() }),
        )
        .await;
    if r.status == StatusCode::CREATED {
        let eve = t.login("eve", "user-password").await;
        let r = t.call(Method::GET, "/api/files", &eve, "").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    assert!(!t.outside.path().join("home").exists());
}

/// GHSA-4mh3-h929-w968, GHSA-9f3r-2vgw-m8xp: odd paths cannot reach outside
/// a user's folder, as source or destination.
#[tokio::test]
async fn odd_paths_stay_inside_the_scope() {
    let t = T::new().await;
    std::fs::write(t.p("top.txt"), "top").unwrap();
    let bob = t.add_user("bob", "docs", ALL()).await;
    for p in [
        "..%2Ftop.txt",
        "%2F%2F..%2Ftop.txt",
        "sub%2F..%2F..%2Ftop.txt",
        "%2F..%2F..%2Ftop.txt",
    ] {
        let r = t
            .call(Method::GET, &format!("/api/files/download?path={p}"), &bob, "")
            .await;
        assert_ne!(r.status, StatusCode::OK, "{p}");
    }
    for (from, to) in [
        ("a.txt", "../stolen.txt"),
        ("../top.txt", "mine.txt"),
        ("a.txt", "//../x.txt"),
    ] {
        let r = t
            .json(
                Method::POST,
                "/api/files/move",
                &bob,
                json!({ "from": from, "to": to, "copy": true }),
            )
            .await;
        assert_ne!(r.status, StatusCode::NO_CONTENT, "{from} -> {to}");
    }
    assert!(!t.p("stolen.txt").exists() && !t.p("x.txt").exists());
}

/// GHSA-4wx8-5gm2-2j97, GHSA-5vpr-4fgw-f69h: user files never run as part of
/// the app, even HTML or SVG opened inline.
#[tokio::test]
async fn user_content_is_sandboxed() {
    let t = T::new().await;
    std::fs::write(t.p("docs/x.html"), "<script>alert(1)</script>").unwrap();
    std::fs::write(
        t.p("docs/x.svg"),
        "<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>",
    )
    .unwrap();
    for f in ["x.html", "x.svg"] {
        let req = Request::get(format!("/api/files/download?path=docs/{f}&inline=true"))
            .header(header::AUTHORIZATION, format!("Bearer {}", t.admin))
            .body(Body::empty())
            .unwrap();
        let resp = t.app.clone().oneshot(req).await.unwrap();
        let csp = resp.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.starts_with("sandbox;"), "{f}: {csp}");
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}
