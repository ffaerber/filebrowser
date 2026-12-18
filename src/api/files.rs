use std::path::{Path, PathBuf};

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::{
    auth::AuthUser,
    error::{AppError, AppResult},
    paths,
    state::AppState,
    util,
};

/// Text files larger than this are not opened in the editor.
const MAX_EDIT_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SEARCH_RESULTS: usize = 500;

#[derive(Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    pub path: String,
}

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: u64,
    pub mime: String,
}

#[derive(Serialize)]
pub struct Listing {
    #[serde(flatten)]
    pub info: Entry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<Vec<Entry>>,
}

pub fn mime_of(path: &Path) -> String {
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned()
}

pub async fn entry_for(base: &Path, abs: &Path) -> AppResult<Entry> {
    let lmeta = tokio::fs::symlink_metadata(abs).await?;
    let is_symlink = lmeta.file_type().is_symlink();
    // Follow symlinks for size/type only when they stay inside the base, so
    // nothing is revealed about files elsewhere.
    let inside = is_symlink
        && tokio::fs::canonicalize(abs)
            .await
            .is_ok_and(|real| real.starts_with(base));
    let meta = if inside {
        tokio::fs::metadata(abs).await.unwrap_or(lmeta)
    } else {
        lmeta
    };
    let name = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Entry {
        mime: if meta.is_dir() { String::new() } else { mime_of(abs) },
        name,
        path: paths::to_rel(base, abs),
        is_dir: meta.is_dir(),
        is_symlink,
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified: util::unix_secs(meta.modified()),
    })
}

/// Info about `abs`, plus its children when it is a directory.
pub async fn listing(base: &Path, abs: &Path) -> AppResult<Listing> {
    let info = entry_for(base, abs).await?;
    let entries = if info.is_dir {
        let mut out = Vec::new();
        let mut rd = tokio::fs::read_dir(abs).await?;
        while let Some(e) = rd.next_entry().await? {
            if let Ok(entry) = entry_for(base, &e.path()).await {
                out.push(entry);
            }
        }
        out.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Some(out)
    } else {
        None
    };
    Ok(Listing { info, entries })
}

fn base_and_path(state: &AppState, user: &crate::db::User, rel: &str) -> AppResult<(PathBuf, PathBuf)> {
    let base = state.user_base(user)?;
    let abs = paths::resolve(&base, rel)?;
    Ok((base, abs))
}

pub async fn get(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<PathQuery>,
) -> AppResult<Json<Listing>> {
    let (base, abs) = base_and_path(&st, &user, &q.path)?;
    Ok(Json(listing(&base, &abs).await?))
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub inline: bool,
}

pub async fn download(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<DownloadQuery>,
    req: Request,
) -> AppResult<Response> {
    let (_, abs) = base_and_path(&st, &user, &q.path)?;
    serve_path(&abs, q.inline, req).await
}

/// Serve a file (with Range/ETag support) or a directory as a streamed zip.
pub async fn serve_path(abs: &Path, inline: bool, req: Request) -> AppResult<Response> {
    let meta = tokio::fs::metadata(abs).await?;
    let name = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "files".into());
    if meta.is_dir() {
        return zip_response(vec![abs.to_path_buf()], &format!("{name}.zip"));
    }
    if !meta.is_file() {
        // Named pipes, sockets and devices would block or never end.
        return Err(AppError::bad_request("not a regular file"));
    }

    let mime = mime_of(abs);
    let mut resp = ServeFile::new_with_mime(abs, &mime.parse().unwrap_or(mime_guess::mime::APPLICATION_OCTET_STREAM))
        .oneshot(req)
        .await
        .map_err(AppError::internal)?
        .map(Body::new);
    let h = resp.headers_mut();
    let kind = if inline { "inline" } else { "attachment" };
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&util::content_disposition(kind, &name)).map_err(AppError::internal)?,
    );
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // User content is served from our origin: never let it run scripts with
    // our privileges. PDFs are exempt so the browser's viewer can render them.
    let csp = if mime == "application/pdf" {
        "default-src 'none'; frame-ancestors 'self'"
    } else {
        "sandbox; default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'self'"
    };
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp));
    Ok(resp)
}

/// Stream a zip archive of `roots` (files or folders, each stored under its own
/// name) without buffering it in memory or on disk.
fn zip_paths(roots: Vec<PathBuf>) -> Body {
    use std::collections::HashSet;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    let (writer, reader) = tokio::io::duplex(256 * 1024);
    tokio::task::spawn_blocking(move || {
        let bridge = tokio_util::io::SyncIoBridge::new(writer);
        let mut zip = ZipWriter::new_stream(bridge);
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(true);
        let result = (|| -> anyhow::Result<()> {
            let mut used = HashSet::new();
            for root in &roots {
                let base_name = root
                    .file_name()
                    .map(|n| paths::zip_name(&n.to_string_lossy()))
                    .unwrap_or_else(|| "files".into());
                // Items picked from search results can share a name.
                let mut top = base_name.clone();
                let mut n = 2;
                while !used.insert(top.clone()) {
                    top = format!("{base_name} ({n})");
                    n += 1;
                }
                let ft = std::fs::symlink_metadata(root)?.file_type();
                if ft.is_file() {
                    zip.start_file(top, opts)?;
                    std::io::copy(&mut std::fs::File::open(root)?, &mut zip)?;
                    continue;
                }
                if !ft.is_dir() {
                    continue;
                }
                zip.add_directory(format!("{top}/"), opts)?;
                let mut stack = vec![root.clone()];
                while let Some(d) = stack.pop() {
                    let mut children: Vec<_> = std::fs::read_dir(&d)?.filter_map(Result::ok).collect();
                    children.sort_by_key(|e| e.file_name());
                    for e in children {
                        let ft = e.file_type()?;
                        let path = e.path();
                        let rel = format!("{top}/{}", paths::zip_name(&paths::to_rel(root, &path)));
                        // Symlinks are skipped: they could point outside the user's scope.
                        if ft.is_dir() {
                            zip.add_directory(format!("{rel}/"), opts)?;
                            stack.push(path);
                        } else if ft.is_file() {
                            let mut f = std::fs::File::open(&path)?;
                            zip.start_file(rel, opts)?;
                            std::io::copy(&mut f, &mut zip)?;
                        }
                    }
                }
            }
            zip.finish()?;
            Ok(())
        })();
        if let Err(e) = result {
            // Dropping the writer ends the stream; the client sees a truncated zip.
            tracing::warn!("creating zip failed: {e}");
        }
    });
    Body::from_stream(tokio_util::io::ReaderStream::new(reader))
}

fn zip_response(roots: Vec<PathBuf>, name: &str) -> AppResult<Response> {
    let mut resp = zip_paths(roots).into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&util::content_disposition("attachment", name)).map_err(AppError::internal)?,
    );
    Ok(resp)
}

#[derive(Deserialize)]
pub struct ArchiveQuery {
    /// JSON array of paths.
    pub paths: String,
}

/// Download several files/folders as one zip.
pub async fn archive(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<ArchiveQuery>,
) -> AppResult<Response> {
    let rels: Vec<String> =
        serde_json::from_str(&q.paths).map_err(|_| AppError::bad_request("paths must be a JSON array"))?;
    if rels.is_empty() {
        return Err(AppError::bad_request("nothing selected"));
    }
    let base = st.user_base(&user)?;
    let mut roots = Vec::with_capacity(rels.len());
    for r in &rels {
        let abs = paths::resolve(&base, r)?;
        tokio::fs::symlink_metadata(&abs).await?;
        roots.push(abs);
    }
    zip_response(roots, "download.zip")
}

fn require(cond: bool) -> AppResult<()> {
    if cond { Ok(()) } else { Err(AppError::forbidden()) }
}

pub async fn read_content(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<PathQuery>,
) -> AppResult<Response> {
    let (_, abs) = base_and_path(&st, &user, &q.path)?;
    let meta = tokio::fs::metadata(&abs).await?;
    if meta.is_dir() {
        return Err(AppError::bad_request("is a directory"));
    }
    if !meta.is_file() {
        return Err(AppError::bad_request("not a regular file"));
    }
    if meta.len() > MAX_EDIT_BYTES {
        return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "file too large to edit"));
    }
    let bytes = tokio::fs::read(&abs).await?;
    let text = String::from_utf8(bytes).map_err(|_| AppError::bad_request("file is not valid UTF-8 text"))?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response())
}

pub async fn write_content(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<PathQuery>,
    body: Bytes,
) -> AppResult<StatusCode> {
    require(user.perms.write)?;
    let (_, abs) = base_and_path(&st, &user, &q.path)?;
    if tokio::fs::metadata(&abs).await.map(|m| m.is_dir()).unwrap_or(false) {
        return Err(AppError::bad_request("is a directory"));
    }
    atomic_write(&abs, futures_util::stream::iter([Ok::<_, std::io::Error>(body)])).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct UploadQuery {
    pub path: String,
    #[serde(default)]
    pub overwrite: bool,
}

/// Upload the raw request body to `path`. Parent directories are created.
pub async fn upload(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> AppResult<StatusCode> {
    require(user.perms.write)?;
    let (base, abs) = base_and_path(&st, &user, &q.path)?;
    if abs == base {
        return Err(AppError::bad_request("invalid path"));
    }
    match tokio::fs::symlink_metadata(&abs).await {
        Ok(m) if m.is_dir() => return Err(AppError::conflict("a folder with that name exists")),
        Ok(_) if !q.overwrite => return Err(AppError::conflict("file already exists")),
        _ => {}
    }
    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
        // Re-check now that intermediate directories exist.
        paths::resolve(&base, &q.path)?;
    }
    let stream = body.into_data_stream().map_err(std::io::Error::other);
    atomic_write(&abs, stream).await?;
    Ok(StatusCode::CREATED)
}

/// Write a stream to a temp file next to `dest`, then rename it into place.
async fn atomic_write<S>(dest: &Path, mut stream: S) -> AppResult<()>
where
    S: futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Unpin,
{
    let parent = dest.parent().ok_or_else(|| AppError::bad_request("invalid path"))?;
    let tmp = parent.join(format!(".fb-upload-{}", util::random_token(12)));
    let result = async {
        let mut f = tokio::fs::File::create(&tmp).await?;
        while let Some(chunk) = stream.try_next().await? {
            f.write_all(&chunk).await?;
        }
        f.sync_all().await?;
        drop(f);
        tokio::fs::rename(&tmp, dest).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    Ok(result?)
}

pub async fn mkdir(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<PathQuery>,
) -> AppResult<StatusCode> {
    require(user.perms.write)?;
    let (_, abs) = base_and_path(&st, &user, &q.path)?;
    tokio::fs::create_dir(&abs).await?;
    Ok(StatusCode::CREATED)
}

pub async fn delete(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<PathQuery>,
) -> AppResult<StatusCode> {
    require(user.perms.delete)?;
    let base = st.user_base(&user)?;
    // The entry itself: deleting a symlink removes the link, not its target.
    let abs = paths::resolve_entry(&base, &q.path)?;
    if abs == base {
        return Err(AppError::bad_request("cannot delete the root folder"));
    }
    let real = paths::real_entry(&abs);
    let meta = tokio::fs::symlink_metadata(&abs).await?;
    if meta.is_dir() {
        tokio::fs::remove_dir_all(&abs).await?;
    } else {
        tokio::fs::remove_file(&abs).await?;
    }
    super::shares::forget_path(&st, &real, None)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct MoveReq {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub copy: bool,
    #[serde(default)]
    pub overwrite: bool,
}

/// Rename, move or copy a file or folder.
pub async fn move_or_copy(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Json(r): Json<MoveReq>,
) -> AppResult<StatusCode> {
    require(user.perms.write)?;
    let base = st.user_base(&user)?;
    // A copy follows the source (it copies the content); a move or rename
    // only moves the entry itself.
    let src = if r.copy {
        paths::resolve(&base, &r.from)?
    } else {
        paths::resolve_entry(&base, &r.from)?
    };
    let dst = paths::resolve(&base, &r.to)?;
    if src == base || dst == base {
        return Err(AppError::bad_request("cannot move the root folder"));
    }
    // Compare real locations: through a symlinked folder, `a` and `link/a`
    // can be the same place.
    let (real_src, real_dst) = if r.copy {
        (src.canonicalize()?, paths::real_entry(&dst))
    } else {
        (paths::real_entry(&src), paths::real_entry(&dst))
    };
    if real_dst.starts_with(&real_src) {
        return Err(AppError::bad_request("cannot move a folder into itself"));
    }
    if real_src.starts_with(&real_dst) {
        return Err(AppError::bad_request("cannot replace a folder containing the source"));
    }
    tokio::fs::symlink_metadata(&src).await?;
    if tokio::fs::symlink_metadata(&dst).await.is_ok() {
        if !r.overwrite {
            return Err(AppError::conflict("destination already exists"));
        }
        require(user.perms.delete)?;
        let m = tokio::fs::symlink_metadata(&dst).await?;
        if m.is_dir() {
            tokio::fs::remove_dir_all(&dst).await?
        } else {
            tokio::fs::remove_file(&dst).await?
        }
        // What was there is gone; links to it must not show the new content.
        super::shares::forget_path(&st, &real_dst, None)?;
    }
    if let Some(p) = dst.parent() {
        tokio::fs::create_dir_all(p).await?;
    }
    if r.copy {
        tokio::task::spawn_blocking(move || copy_recursive(&src, &dst)).await??;
    } else {
        tokio::fs::rename(&src, &dst).await?;
        // Share links follow the renamed file.
        super::shares::forget_path(&st, &real_src, Some(&paths::real_entry(&dst)))?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    let ft = std::fs::symlink_metadata(src)?.file_type();
    if ft.is_dir() {
        std::fs::create_dir(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_recursive(&e.path(), &dst.join(e.file_name()))?;
        }
    } else if ft.is_file() {
        std::fs::copy(src, dst)?;
    }
    // Symlinks are not copied: their targets may lie outside the scope.
    Ok(())
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub path: String,
    pub q: String,
}

pub async fn search(
    State(st): State<AppState>,
    AuthUser(user): AuthUser,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Vec<Entry>>> {
    let (base, start) = base_and_path(&st, &user, &q.path)?;
    let needle = q.q.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(Json(vec![]));
    }
    let hits = tokio::task::spawn_blocking(move || {
        let mut hits = Vec::new();
        let mut stack = vec![start];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                if e.file_name().to_string_lossy().to_lowercase().contains(&needle) {
                    hits.push(e.path());
                    if hits.len() >= MAX_SEARCH_RESULTS {
                        return hits;
                    }
                }
                if ft.is_dir() {
                    stack.push(e.path());
                }
            }
        }
        hits
    })
    .await?;
    let mut out = Vec::with_capacity(hits.len());
    for h in hits {
        if let Ok(e) = entry_for(&base, &h).await {
            out.push(e);
        }
    }
    Ok(Json(out))
}
