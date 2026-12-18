# filebrowser

A self-hosted web file browser written in Rust: a single binary that serves a
directory through a web UI, with user accounts and public share links.

It is a from-scratch alternative to
[filebrowser/filebrowser](https://github.com/filebrowser/filebrowser).

## Features

- Browse, sort and search folders.
- Upload files and whole folders, by button or drag and drop, with progress.
  Uploads stream to disk, so there is no size limit.
- Preview images, video, audio and PDFs; view and edit text files.
- Create, rename, move, copy and delete files and folders.
- Download a file, a folder, or a selection as a streamed zip.
- Share links for a file or folder, optionally expiring. No login is needed to open them.
- Users with per-user root folders and permissions: admin, write, delete, share.
- Single sign-on with Keycloak or another OpenID Connect provider, with
  permissions taken from the provider's roles.
- The web UI is embedded in the binary. There are no runtime dependencies.

## Quick start

```sh
cargo build --release
./target/release/filebrowser --root /path/to/files
```

Open <http://127.0.0.1:8080>. On first start an `admin` user is created and
its random password is printed to the log. Change it from the user menu.

## Options

| Flag | Env | Default | |
|---|---|---|---|
| `-r, --root` | `FB_ROOT` | `.` | Directory to serve |
| `-a, --address` | `FB_ADDRESS` | `127.0.0.1` | Listen address |
| `-p, --port` | `FB_PORT` | `8080` | Listen port |
| `-d, --database` | `FB_DATABASE` | `filebrowser.json` | Users, share links and signing key |
| `--session-hours` | `FB_SESSION_HOURS` | `24` | Login lifetime |
| `--secure-cookie` | `FB_SECURE_COOKIE` | off | Set when served over HTTPS |
| `--local-login` | `FB_LOCAL_LOGIN` | on, off with OIDC | Allow username and password sign-in |

The OpenID Connect options are listed under
[Single sign-on with Keycloak](#single-sign-on-with-keycloak).

Log verbosity follows `RUST_LOG`, for example `RUST_LOG=debug`.

## Managing users from the command line

Passwords are read from stdin.

```sh
filebrowser users list
filebrowser users add alice --scope alice          # write, delete, share
filebrowser users add guest --scope public --read-only
filebrowser users add root --admin
filebrowser users passwd alice
filebrowser users remove guest
```

A user's scope is a folder relative to `--root`. It is created if missing.

## Docker

Images are published to GitHub Container Registry by CI:

```sh
docker run -p 8080:8080 -v /path/to/files:/srv -v fb-data:/data ghcr.io/ffaerber/filebrowser:latest
```

Or build it yourself with `docker build -t filebrowser .`.

## Single sign-on with Keycloak

When an OIDC issuer is set, the sign-in page offers "Sign in with Keycloak"
and password sign-in is switched off. Keycloak then decides who gets in and
what they may do. File Browser keeps a local record of each person after
their first sign-in, for share links and the users overview.

### Quick start with the bundled Keycloak

`docker-compose.yml` runs File Browser, Keycloak and PostgreSQL for Keycloak.
On first start Keycloak imports `keycloak/realm-filebrowser.json`, which sets
up the realm, client, roles and groups, plus two starter users: `alice`, an
admin, and `bob`, read only.

```sh
cp .env.example .env      # then replace every change-me
mkdir -p files data
docker compose up -d --build
```

Open <http://localhost:8080> and sign in as `alice` with the password from
`.env`. The Keycloak admin console is at <http://localhost:8081>, as user
`admin` with `KC_ADMIN_PASSWORD`.

Create the two folders first. Otherwise Docker creates them owned by root and
the app cannot write to them.

### Roles

Permissions come from roles on the `filebrowser` client:

| Role | Grants |
|---|---|
| `user` | Sign in, browse and download |
| `write` | Upload, create, edit, rename, move and copy |
| `delete` | Delete |
| `share` | Create public share links |
| `admin` | Everything, plus the users and shares overview |

A person needs at least one of these roles to sign in. The bundled realm has
groups that bundle them: `filebrowser-admins`, `filebrowser-editors` and
`filebrowser-viewers`. To give someone access, add them to a group in the
Keycloak admin console.

Roles are read at sign-in. If someone's roles change, the change applies at
their next sign-in, and their older sessions end. Removing a role does not end
a session that is already open. Keep `FB_SESSION_HOURS` short; the compose
file sets 8.

### Folders

By default everyone sees the whole served folder. To give each person their
own folder, set `FB_OIDC_DEFAULT_SCOPE=users/{username}`. A
`filebrowser_scope` claim in the token overrides this for a user. In Keycloak
that is a user attribute plus a "User Attribute" mapper on the client.

### Using an existing Keycloak

1. Create a confidential OpenID Connect client named `filebrowser` with the
   standard flow enabled.
2. Set its valid redirect URI to `<public-url>/api/auth/oidc/callback` and its
   valid post-logout redirect URI to `<public-url>/`.
3. Add the client roles from the table above and assign them.
4. Start File Browser with:

```sh
filebrowser --root /srv \
  --public-url https://files.example.com \
  --oidc-issuer https://sso.example.com/realms/home \
  --oidc-client-secret "$SECRET"
```

| Flag | Env | Default | |
|---|---|---|---|
| `--oidc-issuer` | `FB_OIDC_ISSUER` | | Issuer URL; setting it turns on single sign-on |
| `--public-url` | `FB_PUBLIC_URL` | | This app's external URL, required with OIDC |
| `--oidc-client-id` | `FB_OIDC_CLIENT_ID` | `filebrowser` | |
| `--oidc-client-secret` | `FB_OIDC_CLIENT_SECRET` | | |
| `--oidc-discovery-url` | `FB_OIDC_DISCOVERY_URL` | the issuer | Fetch metadata from an internal URL instead |
| `--oidc-name` | `FB_OIDC_NAME` | `Keycloak` | Sign-in button label |
| `--oidc-default-scope` | `FB_OIDC_DEFAULT_SCOPE` | empty | Folder per user; `{username}` is replaced |
| `--oidc-scope-claim` | `FB_OIDC_SCOPE_CLAIM` | `filebrowser_scope` | Claim that overrides the folder |

Use the discovery URL when the server reaches Keycloak by a different address
than browsers do, as in the compose file. Other OIDC providers work too if
they put the roles in a top-level `roles` claim.

To keep a password account as a fallback, pass `--local-login true`. Accounts
from Keycloak never match local accounts, even with the same username.

## Security notes

- Every path is normalised and checked against the user's folder after
  resolving symlinks. Symlinks that point outside it cannot be followed, and
  they are left out of zips and copies.
- Single sign-on uses the authorization code flow with PKCE, a state cookie
  bound to the browser and a nonce. ID tokens are checked for signature,
  issuer, audience and expiry against the provider's published keys.
- Passwords are hashed with Argon2id. Sessions are HS256 JWTs in an
  `HttpOnly`, `SameSite=Strict` cookie. Changing a password ends all of that
  user's sessions.
- State-changing requests made with the cookie must carry an
  `X-Requested-With` header, which blocks cross-site request forgery.
  API clients can send `Authorization: Bearer <token>` instead; the token is
  returned by `POST /api/login`.
- Downloaded files are served with a sandboxing Content-Security-Policy, so an
  uploaded HTML or SVG file cannot run script with the app's privileges.
- There is no TLS and no login rate limiting built in. Put it behind a
  reverse proxy such as Caddy or nginx for public deployments, and pass
  `--secure-cookie`.

## API

All endpoints are under `/api` and take paths as a `path` query parameter,
relative to the user's folder.

| Method | Endpoint | |
|---|---|---|
| GET | `/health` | Returns `ok`, no login needed |
| POST | `/login`, `/logout` | Sign in or out; logout may return a provider `redirect` |
| GET | `/auth/config` | Which sign-in methods are on |
| GET | `/auth/oidc/login`, `/auth/oidc/callback` | Browser single sign-on flow |
| GET | `/me` | Current user |
| PUT | `/me/password` | `{current, new}` |
| GET | `/files?path=` | File info, plus `entries` for a folder |
| DELETE | `/files?path=` | Delete |
| GET | `/files/download?path=[&inline=true]` | File, or folder as zip |
| GET | `/files/archive?paths=["a","b"]` | Several items as one zip |
| GET, PUT | `/files/content?path=` | Read or write a text file |
| POST | `/files/upload?path=[&overwrite=true]` | Raw request body becomes the file |
| POST | `/files/mkdir?path=` | Create a folder |
| POST | `/files/move` | `{from, to, copy?, overwrite?}` |
| GET | `/files/search?path=&q=` | Name search, up to 500 hits |
| GET, POST | `/shares` | List or create `{path, expires_hours?}` |
| DELETE | `/shares/{id}` | Revoke |
| GET | `/public/{id}?path=` | Unauthenticated share listing |
| GET | `/public/{id}/download?path=` | Unauthenticated share download |
| GET, POST | `/users` | Admin only |
| PUT, DELETE | `/users/{id}` | Admin only |

## Development

```sh
cargo test                                   # unit and API integration tests
cargo clippy --all-targets -- -D warnings
docker build -t filebrowser:dev . && scripts/docker-smoke-test.sh filebrowser:dev
```

The integration tests in `tests/api.rs` drive the real router in-process,
covering auth, CSRF, path escapes, file operations, zips, users and shares.
`tests/oidc.rs` runs single sign-on against a mock provider, including forged,
misdirected and replayed sign-ins.
The smoke test starts a built image and checks it end to end.

The frontend is plain HTML, CSS and JavaScript in `frontend/`, with no build
step. It is embedded into the binary at compile time.

## CI

`.github/workflows/ci.yml` runs on pushes, pull requests and `v*` tags:

1. Checks formatting, runs clippy and runs the tests.
2. Builds the Docker image and runs the smoke test against it.
3. Except on pull requests, pushes the image to `ghcr.io/<owner>/<repo>`
   using the workflow's own `GITHUB_TOKEN`.

The image is built for `linux/amd64` only.
