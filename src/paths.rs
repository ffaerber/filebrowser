//! Resolving user-supplied relative paths safely inside a base directory.

use std::path::{Component, Path, PathBuf};

use crate::error::{AppError, AppResult};

/// Lexically normalise a user-supplied path into a relative path with no
/// `.`/`..`/root components. Fails if `..` would climb above the base.
pub fn clean(rel: &str) -> AppResult<PathBuf> {
    let mut out = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(c) => out.push(c),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(AppError::forbidden());
                }
            }
            Component::Prefix(_) => return Err(AppError::forbidden()),
        }
    }
    Ok(out)
}

/// Join `rel` onto the canonical directory `base` and make sure the result,
/// after following symlinks, stays inside `base`. The target itself does not
/// need to exist (for create operations); its closest existing ancestor is
/// checked instead.
pub fn resolve(base: &Path, rel: &str) -> AppResult<PathBuf> {
    let rel = clean(rel)?;
    if rel.as_os_str().is_empty() {
        // `base.join("")` would append a separator, which breaks file bases.
        return Ok(base.to_path_buf());
    }
    let path = base.join(rel);
    let mut probe = path.as_path();
    loop {
        match probe.canonicalize() {
            Ok(real) => {
                if !real.starts_with(base) {
                    return Err(AppError::forbidden());
                }
                break;
            }
            Err(_) => match probe.parent() {
                Some(p) => probe = p,
                None => return Err(AppError::forbidden()),
            },
        }
    }
    Ok(path)
}

/// Path of `abs` relative to `base`, with `/` separators, for API output.
pub fn to_rel(base: &Path, abs: &Path) -> String {
    let rel = abs.strip_prefix(base).unwrap_or(abs);
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_normalises() {
        assert_eq!(clean("/a/./b/../c").unwrap(), PathBuf::from("a/c"));
        assert_eq!(clean("").unwrap(), PathBuf::new());
        assert_eq!(clean("a/..").unwrap(), PathBuf::new());
        assert!(clean("..").is_err());
        assert!(clean("a/../../etc").is_err());
    }

    #[test]
    fn resolve_blocks_symlink_escape() {
        let outside = tempfile::tempdir().unwrap();
        let base_dir = tempfile::tempdir().unwrap();
        let base = base_dir.path().canonicalize().unwrap();
        std::fs::create_dir(base.join("inner")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), base.join("escape")).unwrap();

        assert_eq!(resolve(&base, "inner").unwrap(), base.join("inner"));
        assert_eq!(resolve(&base, "inner/new.txt").unwrap(), base.join("inner/new.txt"));
        assert!(resolve(&base, "../x").is_err());

        // A file can be a base too (single-file share links).
        std::fs::write(base.join("f.txt"), "x").unwrap();
        let file = base.join("f.txt");
        assert_eq!(resolve(&file, "").unwrap(), file);
        assert_eq!(resolve(&file, "/").unwrap(), file);
        #[cfg(unix)]
        {
            assert!(resolve(&base, "escape").is_err());
            assert!(resolve(&base, "escape/new.txt").is_err());
        }
    }
}
