//! Keeps the reflector registry honest: probes its nodes and pull requests.

#![forbid(unsafe_code)]

mod github;
mod icmp;
mod irtt;
mod probe;
mod prober;
mod store;

use anyhow::{Context, bail};
use clap::Parser;
use github::{Auth, GitHub};
use jsonwebtoken::EncodingKey;
use prober::Prober;
use reflector_core::node::Node;
use std::{path::PathBuf, time::Duration};
use store::Store;
use tokio::{
    signal::unix::{SignalKind, signal},
    time::{MissedTickBehavior, interval},
};

const POLL_EVERY: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(version, about)]
enum Command {
    /// Probe node files from here, the way a pull request would be. ICMP needs root.
    Check {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Poll GitHub for pull requests and keep registry.json current.
    Run(#[command(flatten)] Box<Run>),
}

#[derive(clap::Args)]
struct Run {
    /// Do one round, print instead of posting, and keep registry.json in the
    /// current directory. GITHUB_TOKEN is optional and raises the rate limit.
    #[arg(long)]
    dry_run: bool,
    #[arg(long, env, default_value = "Lochnair/reflectors")]
    registry_repo: String,
    /// GitHub logins that may change any node.
    #[arg(long, env, value_delimiter = ',', default_value = "Lochnair")]
    maintainers: Vec<String>,
    #[command(flatten)]
    credentials: Credentials,
}

#[derive(clap::Args)]
struct Credentials {
    #[arg(long, env, hide_env_values = true)]
    github_token: Option<String>,
    #[arg(long, env)]
    github_app_id: Option<u64>,
    /// PEM text. \n is accepted for line breaks, which env files can't hold.
    #[arg(long, env, hide_env_values = true)]
    github_app_private_key: Option<String>,
    /// The storage zone's regional host, such as storage.bunnycdn.com.
    #[arg(long, env, default_value = "storage.bunnycdn.com")]
    bunny_storage_host: String,
    #[arg(long, env)]
    bunny_storage_zone: Option<String>,
    #[arg(long, env, hide_env_values = true)]
    bunny_storage_key: Option<String>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    match Command::parse() {
        Command::Check { files } => check(&files).await,
        Command::Run(options) => run(*options).await,
    }
}

async fn run(options: Run) -> anyhow::Result<()> {
    let credentials = options.credentials;
    let (auth, store) = if options.dry_run {
        let token = credentials.github_token;
        (Auth::DryRun { token }, Store::File("registry.json".into()))
    } else {
        let key = credentials
            .github_app_private_key
            .context("GITHUB_APP_PRIVATE_KEY isn't set")?
            .replace("\\n", "\n");
        let auth = Auth::App {
            id: credentials
                .github_app_id
                .context("GITHUB_APP_ID isn't set")?,
            key: EncodingKey::from_rsa_pem(key.as_bytes())
                .context("reading GITHUB_APP_PRIVATE_KEY")?,
        };
        let zone = credentials
            .bunny_storage_zone
            .context("BUNNY_STORAGE_ZONE isn't set")?;
        let key = credentials
            .bunny_storage_key
            .context("BUNNY_STORAGE_KEY isn't set")?;
        (
            auth,
            Store::bunny(&credentials.bunny_storage_host, &zone, key)?,
        )
    };
    let maintainers = options
        .maintainers
        .iter()
        .map(|login| login.to_lowercase())
        .collect();
    let github = GitHub::new(options.registry_repo, auth)?;
    let mut prober = Prober::new(github, store, maintainers);
    if options.dry_run {
        prober.tick().await;
        return Ok(());
    }

    let mut ticks = interval(POLL_EVERY);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // As a container's first process, unhandled signals would be ignored.
    let mut terminated = signal(SignalKind::terminate())?;
    let mut interrupted = signal(SignalKind::interrupt())?;
    let work = async {
        loop {
            ticks.tick().await;
            prober.tick().await;
        }
    };
    tokio::select! {
        () = work => {}
        _ = terminated.recv() => {}
        _ = interrupted.recv() => {}
    }
    Ok(())
}

async fn check(files: &[PathBuf]) -> anyhow::Result<()> {
    let mut targets = Vec::new();
    for file in files {
        let name = file.display();
        let text = std::fs::read_to_string(file).with_context(|| format!("reading {name}"))?;
        let node = Node::parse(&text).map_err(|problems| anyhow::anyhow!("{name}: {problems}"))?;
        targets.extend(node.endpoints);
    }
    let outcomes = probe::probe_all(&targets.iter().collect::<Vec<_>>()).await;
    let mut failed = 0;
    for (target, outcome) in targets.iter().zip(outcomes) {
        match outcome {
            Some(outcome) => {
                failed += usize::from(!outcome.ok);
                let verdict = if outcome.ok { "ok  " } else { "FAIL" };
                let rtt = outcome
                    .rtt_ms
                    .map(|ms| format!("{ms} ms, "))
                    .unwrap_or_default();
                println!("{verdict} {target}: {rtt}{}", outcome.detail);
            }
            None => println!("skip {target}"),
        }
    }
    if failed > 0 {
        bail!("{failed} endpoints failed");
    }
    Ok(())
}
