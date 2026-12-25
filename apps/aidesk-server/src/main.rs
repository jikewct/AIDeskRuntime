use std::{io::Read, net::SocketAddr, path::PathBuf};

use aidesk_server::{AppState, connect, migrate, router};
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "AIDesk account service")]
struct Cli {
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    #[arg(conflicts_with = "database_url_file")]
    database_url: Option<String>,
    #[arg(long, env = "DATABASE_URL_FILE", conflicts_with = "database_url")]
    database_url_file: Option<PathBuf>,
    #[arg(long, env = "AIDESK_BIND", default_value = "127.0.0.1:8080")]
    bind: SocketAddr,
    #[arg(long, env = "AIDESK_SESSION_TTL_SECONDS", default_value_t = 86400)]
    session_ttl_seconds: u32,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run migrations and start the HTTP server (the default).
    Serve,
    /// Apply database migrations and exit.
    Migrate,
    /// Create a new administrator. Existing users are never promoted implicitly.
    CreateAdmin {
        #[arg(long)]
        username: String,
        /// Read one password from stdin, avoiding command-line arguments.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Initialize deployment credentials, or verify an identical existing admin.
    BootstrapAdmin {
        #[arg(long)]
        username: String,
        #[arg(long)]
        password_file: PathBuf,
    },
}

fn admin_password(from_stdin: bool) -> Result<String> {
    if !from_stdin {
        return rpassword::prompt_password("Administrator password: ")
            .context("read administrator password");
    }
    let mut password = String::new();
    std::io::stdin().take(1024).read_to_string(&mut password)?;
    ensure!(password.len() < 1024, "password input too long");
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    ensure!(
        !password.contains(['\n', '\r']),
        "provide one password line"
    );
    Ok(password)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let database_url = match (cli.database_url, cli.database_url_file) {
        (Some(url), None) => url,
        (None, Some(path)) => read_secret(path)?,
        _ => anyhow::bail!("set DATABASE_URL or DATABASE_URL_FILE"),
    };
    let pool = connect(&database_url).await?;
    migrate(&pool).await?;
    match cli.command.unwrap_or(Command::Serve) {
        Command::Migrate => tracing::info!("database migrations applied"),
        Command::CreateAdmin {
            username,
            password_stdin,
        } => {
            let password = admin_password(password_stdin)?;
            let state = AppState::new(pool.clone(), cli.session_ttl_seconds).await?;
            let user = state.create_admin(username, password).await?;
            println!("Created administrator {} (id {})", user.username, user.id);
        }
        Command::BootstrapAdmin {
            username,
            password_file,
        } => {
            let state = AppState::new(pool.clone(), cli.session_ttl_seconds).await?;
            let user = state
                .bootstrap_admin(username, read_secret(password_file)?)
                .await?;
            println!("Administrator {} is ready (id {})", user.username, user.id);
        }
        Command::Serve => {
            let state = AppState::new(pool.clone(), cli.session_ttl_seconds).await?;
            let listener = tokio::net::TcpListener::bind(cli.bind)
                .await
                .context("bind HTTP listener")?;
            tracing::info!(address = %listener.local_addr()?, "AIDesk account service listening");
            axum::serve(listener, router(state))
                .with_graceful_shutdown(shutdown_signal())
                .await?;
        }
    }
    pool.close().await;
    Ok(())
}

fn read_secret(path: PathBuf) -> Result<String> {
    let mut value = String::new();
    std::fs::File::open(path)
        .context("open configured secret file")?
        .take(8193)
        .read_to_string(&mut value)
        .context("read configured secret file")?;
    ensure!(value.len() <= 8192, "secret file exceeds size limit");
    let value = value.trim_end_matches(['\r', '\n']).to_owned();
    ensure!(
        !value.is_empty() && !value.contains(['\r', '\n']),
        "secret file must contain one nonempty line"
    );
    Ok(value)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! { _ = ctrl_c => {}, _ = terminate.recv() => {} }
    }
    #[cfg(not(unix))]
    ctrl_c.await;
}
