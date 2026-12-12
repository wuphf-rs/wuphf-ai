//! `wuphf-nvim`: started by the Neovim plugin (`jobstart(cmd, { rpc = true })`),
//! never by hand. stdout is the RPC channel, so logs go to stderr only.

use clap::Parser;
use wuphf_nvim::{Backoff, run};
use wuphf_observer_client::{ClientConfig, ObserverClient};

#[derive(Parser)]
#[command(
    version,
    about = "Neovim sidecar for the wuphf observer service (started by the plugin)"
)]
struct Arguments {
    /// Observer gRPC endpoint of the running core (e.g. through an SSH tunnel).
    #[arg(long, default_value = "http://127.0.0.1:50051")]
    server: String,
    /// The core's observer token. Read from the environment only, so it never
    /// shows in the process list.
    #[arg(skip = std::env::var("WUPHF_OBSERVER_TOKEN").ok())]
    token: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments = Arguments::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("WUPHF_NVIM_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();

    let client = ObserverClient::connect_lazy(ClientConfig {
        endpoint: arguments.server,
        token: arguments.token,
        client_name: "wuphf-nvim".into(),
    })?;
    run(
        tokio::io::stdin(),
        tokio::io::stdout(),
        client,
        Backoff::default(),
    )
    .await
}
