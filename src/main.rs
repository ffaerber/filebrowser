use std::{
    io::{BufRead, IsTerminal, Write},
    net::SocketAddr,
    path::PathBuf,
};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use filebrowser::{
    Options, api, auth,
    db::{Db, Perms},
    error,
    oidc::OidcConfig,
    state::AppState,
    util,
};

#[derive(Parser)]
#[command(version, about = "A self-hosted web file browser")]
struct Cli {
    /// Database file holding users, share links and the signing secret.
    #[arg(short, long, env = "FB_DATABASE", default_value = "filebrowser.json", global = true)]
    database: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,

    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Subcommand)]
enum Command {
    /// Run the web server (the default).
    Serve(ServeArgs),
    /// Manage users.
    #[command(subcommand)]
    Users(UserCmd),
    /// Exit successfully if a local server answers its health endpoint.
    /// Used as the container HEALTHCHECK, since the image has no shell or curl.
    Healthcheck {
        #[arg(short, long, env = "FB_PORT", default_value_t = 8080)]
        port: u16,
    },
}

#[derive(Args, Clone)]
struct ServeArgs {
    /// Directory to serve.
    #[arg(short, long, env = "FB_ROOT", default_value = ".")]
    root: PathBuf,
    /// Address to listen on.
    #[arg(short, long, env = "FB_ADDRESS", default_value = "127.0.0.1")]
    address: String,
    /// Port to listen on.
    #[arg(short, long, env = "FB_PORT", default_value_t = 8080)]
    port: u16,
    /// Login session lifetime in hours.
    #[arg(long, env = "FB_SESSION_HOURS", default_value_t = 24)]
    session_hours: u64,
    /// Mark the session cookie Secure (set this when served over HTTPS).
    #[arg(long, env = "FB_SECURE_COOKIE")]
    secure_cookie: bool,
    /// Allow username/password sign-in [default: true, or false when OIDC is configured].
    #[arg(long, env = "FB_LOCAL_LOGIN")]
    local_login: Option<bool>,

    #[command(flatten)]
    oidc: OidcArgs,
}

/// Sign-in through an OpenID Connect provider such as Keycloak. Enabled by
/// setting an issuer.
#[derive(Args, Clone)]
#[command(next_help_heading = "OpenID Connect (Keycloak)")]
struct OidcArgs {
    /// Issuer URL as it appears in tokens, e.g. https://sso.example.com/realms/home.
    #[arg(long, env = "FB_OIDC_ISSUER")]
    oidc_issuer: Option<String>,
    /// Fetch the provider's metadata from this base URL instead of the issuer,
    /// e.g. an internal hostname like http://keycloak:8080/realms/home.
    #[arg(long, env = "FB_OIDC_DISCOVERY_URL")]
    oidc_discovery_url: Option<String>,
    /// Client ID registered at the provider.
    #[arg(long, env = "FB_OIDC_CLIENT_ID", default_value = "filebrowser")]
    oidc_client_id: String,
    /// Client secret (for a confidential client).
    #[arg(long, env = "FB_OIDC_CLIENT_SECRET", hide_env_values = true)]
    oidc_client_secret: Option<String>,
    /// External URL of this app, e.g. https://files.example.com. The redirect
    /// URI registered at the provider is <public-url>/api/auth/oidc/callback.
    #[arg(long, env = "FB_PUBLIC_URL")]
    public_url: Option<String>,
    /// Name shown on the sign-in button.
    #[arg(long, env = "FB_OIDC_NAME", default_value = "Keycloak")]
    oidc_name: String,
    /// Token claim that sets a user's folder, if present.
    #[arg(long, env = "FB_OIDC_SCOPE_CLAIM", default_value = "filebrowser_scope")]
    oidc_scope_claim: String,
    /// Folder for non-admin users without that claim; {username} gives each
    /// user their own. Use "/" to give everyone the whole served root.
    #[arg(long, env = "FB_OIDC_DEFAULT_SCOPE", default_value = "users/{username}")]
    oidc_default_scope: String,
}

/// Treat empty strings (common in compose files) as unset.
fn non_empty(v: &Option<String>) -> Option<String> {
    v.as_ref().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

impl ServeArgs {
    fn options(&self) -> Result<Options> {
        let o = &self.oidc;
        let oidc = match non_empty(&o.oidc_issuer) {
            None => None,
            Some(issuer) => Some(OidcConfig {
                issuer,
                discovery_url: non_empty(&o.oidc_discovery_url),
                client_id: o.oidc_client_id.clone(),
                client_secret: non_empty(&o.oidc_client_secret),
                public_url: non_empty(&o.public_url).context("--public-url is required when OIDC is enabled")?,
                name: o.oidc_name.clone(),
                scope_claim: o.oidc_scope_claim.clone(),
                default_scope: non_empty(&Some(o.oidc_default_scope.clone()))
                    .unwrap_or_else(|| "users/{username}".into()),
            }),
        };
        let local_login = self.local_login.unwrap_or(oidc.is_none());
        if !local_login && oidc.is_none() {
            bail!("password sign-in is disabled and no OIDC issuer is configured: nobody could sign in");
        }
        Ok(Options {
            session_hours: self.session_hours,
            secure_cookie: self.secure_cookie,
            local_login,
            oidc,
        })
    }
}

#[derive(Subcommand)]
enum UserCmd {
    /// List users.
    List,
    /// Add a user. The password is read from stdin.
    Add {
        username: String,
        /// Directory relative to the served root the user is confined to.
        #[arg(long, default_value = "")]
        scope: String,
        /// Grant all permissions including user management.
        #[arg(long)]
        admin: bool,
        /// Only allow browsing and downloading.
        #[arg(long, conflicts_with = "admin")]
        read_only: bool,
    },
    /// Remove a user.
    Remove { username: String },
    /// Set a user's password. The password is read from stdin.
    Passwd { username: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_ansi(std::io::stdout().is_terminal())
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tower_http=warn".into()),
        )
        .init();

    let cli = Cli::parse();
    if let Some(Command::Healthcheck { port }) = cli.command {
        return healthcheck(port);
    }
    let db = Db::open(&cli.database)?;
    match cli.command {
        None => serve(db, cli.serve).await,
        Some(Command::Serve(args)) => serve(db, args).await,
        Some(Command::Users(cmd)) => users(db, cmd).await,
        Some(Command::Healthcheck { .. }) => unreachable!(),
    }
}

fn make_state(db: Db, args: &ServeArgs) -> Result<AppState> {
    filebrowser::make_state(db, &args.root, args.options()?)
}

async fn serve(db: Db, args: ServeArgs) -> Result<()> {
    let state = make_state(db, &args)?;

    if let Some(o) = &state.oidc {
        tracing::info!(
            "sign-in via {} ({}); redirect URI {}",
            o.cfg.name,
            o.cfg.issuer,
            o.redirect_uri()
        );
    }
    if !state.local_login {
        tracing::info!("password sign-in is disabled");
    } else if state.db.read(|d| !d.users.iter().any(|u| u.oidc_sub.is_none())) {
        let password = util::random_token(16);
        api::users::new_user(&state, "admin", &password, "", Perms::all())
            .await
            .map_err(|e| anyhow::anyhow!(e.message))?;
        tracing::warn!("created initial user 'admin' with password: {password}");
        tracing::warn!("change it after logging in");
    }

    let app = filebrowser::app(state.clone());

    let addr: SocketAddr = format!("{}:{}", args.address, args.port)
        .parse()
        .or_else(|_| format!("[{}]:{}", args.address, args.port).parse())
        .context("invalid listen address")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    tracing::info!("serving {} on http://{}", state.root.display(), listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn healthcheck(port: u16) -> Result<()> {
    use std::{io::Read, net::TcpStream, time::Duration};

    let timeout = Duration::from_secs(3);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout).with_context(|| format!("connecting to {addr}"))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(b"GET /api/health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp)?;
    let status = resp.lines().next().unwrap_or_default();
    if status.split_whitespace().nth(1) == Some("200") {
        Ok(())
    } else {
        anyhow::bail!("unhealthy: {status:?}")
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

fn read_password() -> Result<String> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprint!("Password: ");
        std::io::stderr().flush()?;
    }
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

async fn users(db: Db, cmd: UserCmd) -> Result<()> {
    // The CLI only touches the database; the root is irrelevant here.
    let state = filebrowser::make_state(db, std::path::Path::new("."), Options::default())?;
    let err = |e: error::AppError| anyhow::anyhow!(e.message);
    match cmd {
        UserCmd::List => {
            println!("{:<5} {:<24} {:<6} {:<24} perms", "id", "username", "source", "scope");
            state.db.read(|d| {
                for u in &d.users {
                    let p = &u.perms;
                    let flags: Vec<&str> = [
                        (p.admin, "admin"),
                        (p.write, "write"),
                        (p.delete, "delete"),
                        (p.share, "share"),
                    ]
                    .into_iter()
                    .filter_map(|(on, n)| on.then_some(n))
                    .collect();
                    let source = if u.oidc_sub.is_some() { "oidc" } else { "local" };
                    println!(
                        "{:<5} {:<24} {:<6} {:<24} {}",
                        u.id,
                        u.username,
                        source,
                        format!("/{}", u.scope),
                        flags.join(",")
                    );
                }
            });
        }
        UserCmd::Add {
            username,
            scope,
            admin,
            read_only,
        } => {
            let perms = if admin {
                Perms::all()
            } else if read_only {
                Perms::read_only()
            } else {
                Perms {
                    admin: false,
                    ..Perms::all()
                }
            };
            let pw = read_password()?;
            let u = api::users::new_user(&state, &username, &pw, &scope, perms)
                .await
                .map_err(err)?;
            println!("created user {} (id {})", u.username, u.id);
        }
        UserCmd::Remove { username } => {
            state.db.write(|d| {
                let id = d
                    .users
                    .iter()
                    .find(|u| u.username == username)
                    .map(|u| u.id)
                    .ok_or_else(|| anyhow::anyhow!("no such user"))?;
                d.users.retain(|u| u.id != id);
                d.shares.retain(|s| s.user_id != id);
                Ok::<_, anyhow::Error>(())
            })?;
            println!("removed {username}");
        }
        UserCmd::Passwd { username } => {
            let pw = read_password()?;
            auth::check_new_password(&pw).map_err(err)?;
            let hash = auth::hash_password(&pw)?;
            state.db.write(|d| {
                let u = d
                    .users
                    .iter_mut()
                    .find(|u| u.username == username && u.oidc_sub.is_none())
                    .ok_or_else(|| anyhow::anyhow!("no such local user"))?;
                u.password_hash = hash;
                u.session_epoch += 1;
                Ok::<_, anyhow::Error>(())
            })?;
            println!("password updated for {username}");
        }
    }
    Ok(())
}
