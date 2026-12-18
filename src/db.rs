//! A tiny JSON-file database holding users, share links and the signing secret.
//!
//! Every mutation is applied to a copy, written atomically (temp file + rename),
//! and only then committed in memory, so memory and disk never disagree.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::RwLock,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Perms {
    /// Can manage users and see all shares.
    pub admin: bool,
    /// Can upload, create, edit, rename, move and copy.
    pub write: bool,
    /// Can delete files and folders.
    pub delete: bool,
    /// Can create public share links.
    pub share: bool,
}

impl Perms {
    pub fn all() -> Self {
        Self {
            admin: true,
            write: true,
            delete: true,
            share: true,
        }
    }
    pub fn read_only() -> Self {
        Self {
            admin: false,
            write: false,
            delete: false,
            share: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: u64,
    pub username: String,
    pub password_hash: String,
    /// Directory relative to the server root that this user is confined to.
    pub scope: String,
    pub perms: Perms,
    /// Bumped on password change; invalidates previously issued tokens.
    #[serde(default)]
    pub session_epoch: u64,
    /// Subject of the OIDC identity this user signs in with. Such users have
    /// no password and are managed by the identity provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_sub: Option<String>,
    /// Personal folder given to an OIDC user the first time they needed one.
    /// Kept for good, so a renamed or recycled username never moves a user
    /// into someone else's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_home: Option<String>,
    /// Signed in by a trusted header set by a sign-in gateway in front
    /// (`--auth-header`). Such users have no password.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub header_user: bool,
}

impl User {
    /// A password user, managed here.
    pub fn is_local(&self) -> bool {
        self.oidc_sub.is_none() && !self.header_user
    }
    /// Where the account comes from: `local`, `oidc` or `header`.
    pub fn source(&self) -> &'static str {
        if self.oidc_sub.is_some() {
            "oidc"
        } else if self.header_user {
            "header"
        } else {
            "local"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    pub user_id: u64,
    /// Path relative to the owning user's scope, for display.
    pub path: String,
    /// Real location of the shared entry, relative to the server root. Links
    /// resolve this, so changing the owner's scope never retargets them.
    #[serde(default)]
    pub target: String,
    pub created: u64,
    pub expires: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Data {
    pub secret: String,
    pub next_user_id: u64,
    pub users: Vec<User>,
    pub shares: Vec<Share>,
    /// Session tokens ended by signing out, kept until they expire.
    #[serde(default)]
    pub revoked: Vec<Revoked>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revoked {
    pub jti: String,
    pub exp: u64,
}

impl Data {
    pub fn user(&self, id: u64) -> Option<&User> {
        self.users.iter().find(|u| u.id == id)
    }
    /// A local (password) user by name. OIDC users are not matched, so an
    /// identity-provider account can never be used to claim a local one.
    pub fn user_by_name(&self, name: &str) -> Option<&User> {
        self.users.iter().find(|u| u.username == name && u.is_local())
    }
    /// A local user whose name differs from `name` only in letter case.
    pub fn local_name_taken(&self, name: &str) -> bool {
        let lower = name.to_lowercase();
        self.users
            .iter()
            .any(|u| u.is_local() && u.username.to_lowercase() == lower)
    }
    /// `candidate`, or `candidate-2`, `-3`... so that no other account's
    /// folder has the same name, ignoring case (case-insensitive disks).
    /// `is_self` identifies the account the folder is for.
    pub fn unique_home(&self, candidate: &str, is_self: impl Fn(&User) -> bool) -> String {
        let taken = |c: &str| {
            let c = c.to_lowercase();
            self.users.iter().any(|u| {
                !is_self(u)
                    && (u.scope.to_lowercase() == c || u.oidc_home.as_deref().map(str::to_lowercase) == Some(c.clone()))
            })
        };
        let mut out = candidate.to_owned();
        let mut n = 2;
        while taken(&out) {
            out = format!("{candidate}-{n}");
            n += 1;
        }
        out
    }
    pub fn user_by_sub(&self, sub: &str) -> Option<&User> {
        self.users.iter().find(|u| u.oidc_sub.as_deref() == Some(sub))
    }
}

pub struct Db {
    path: PathBuf,
    data: RwLock<Data>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let data = if path.exists() {
            let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            serde_json::from_slice(&raw).with_context(|| format!("parsing {}", path.display()))?
        } else {
            Data {
                secret: crate::util::random_token(48),
                next_user_id: 1,
                ..Default::default()
            }
        };
        let db = Self {
            path: path.to_path_buf(),
            data: RwLock::new(data),
        };
        if !path.exists() {
            db.save(&db.data.read().unwrap())?;
        }
        Ok(db)
    }

    pub fn read<R>(&self, f: impl FnOnce(&Data) -> R) -> R {
        f(&self.data.read().unwrap())
    }

    /// Apply `f` to a copy of the data; persist and commit only if `f` succeeds.
    pub fn write<R, E>(&self, f: impl FnOnce(&mut Data) -> Result<R, E>) -> Result<R, E>
    where
        E: From<anyhow::Error>,
    {
        let mut guard = self.data.write().unwrap();
        let mut copy = guard.clone();
        let r = f(&mut copy)?;
        self.save(&copy)?;
        *guard = copy;
        Ok(r)
    }

    fn save(&self, data: &Data) -> Result<()> {
        let json = serde_json::to_vec_pretty(data)?;
        let dir = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            ".{}.tmp",
            self.path.file_name().and_then(|n| n.to_str()).unwrap_or("db")
        ));
        {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}
