use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::collections::BTreeMap;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tonic::transport::Server;
use tonic::transport::server::TcpIncoming;
use wuphf_core::{Core, ThreadFactsBook};
use wuphf_functions::{FunctionHub, GrpcFunctionService, GrpcProviderService};
use wuphf_proto::connector as pb;
use wuphf_proto::connector::connector_transport_server::ConnectorTransportServer;
use wuphf_proto::connector::function_transport_client::FunctionTransportClient;
use wuphf_proto::connector::function_transport_server::FunctionTransportServer;
use wuphf_proto::connector::health_transport_server::HealthTransportServer;
use wuphf_proto::connector::lifecycle_transport_server::LifecycleTransportServer;
use wuphf_proto::connector::media_transport_server::MediaTransportServer;
use wuphf_proto::connector::observer_transport_server::ObserverTransportServer;
use wuphf_proto::connector::plugin_transport_server::PluginTransportServer;
use wuphf_proto::connector::provider_transport_server::ProviderTransportServer;
use wuphf_runtime::{
    Runtime,
    auth::{ConnectorTokens, any_token_auth},
    connector::ConnectorHub,
    connector_settings::ConnectorSettings,
    data_pages::{DataPages, Section},
    grpc::GrpcConnectorService,
    health::{GrpcHealthService, HealthMonitor, Wiring},
    health_pages::{HEALTH_ENTRY, HealthPages},
    lifecycle::{GrpcLifecycleService, Lifecycle},
    live_sessions::LiveSessions,
    live_sessions::tool_from_wire,
    media::{GrpcMediaService, spawn_media_sweeps},
    observer_service::{GrpcObserverService, bearer_auth},
    owner_send::OwnerMessageSender,
    plugin_settings::{GrpcPluginService, PluginSettings},
    post_pages::{PostPages, is_post_route},
    settings_auth::settings_server,
    startups::{Started, StartupNotices},
    topic_preview,
};
use wuphf_settings::{LiveRouting, WuphfSchema};

mod backup;
mod control;
mod health;
mod news;
mod settings;
mod setup;
mod update;
mod watgbridge;

#[derive(Parser)]
#[command(
    name = "wuphf-server",
    version,
    about = "Run the wuphf messaging replication runtime"
)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Serve {
        #[arg(long, default_value = "config/example.toml")]
        config: PathBuf,
    },
    /// The open health problems (plan 079): read from the database, so it
    /// works while the core is down, or checked again by a running core with
    /// --run (WUPHF_OBSERVER_TOKEN). Exits 1 while a problem not ignored is
    /// open.
    Health {
        #[arg(long, default_value = "config/example.toml")]
        config: PathBuf,
        /// Ask the running core to probe and check now.
        #[arg(long)]
        run: bool,
        /// Ignore this problem (by key) until it passes once; a running core
        /// resumes what it paused at its next check, within a minute.
        #[arg(long, value_name = "KEY", conflicts_with = "unignore")]
        ignore: Option<String>,
        /// Stop ignoring this problem.
        #[arg(long, value_name = "KEY")]
        unignore: Option<String>,
        #[arg(long, default_value = "http://127.0.0.1:50051")]
        address: String,
    },
    /// Inspect the remote functions registered with a running core.
    Functions {
        #[command(subcommand)]
        command: FunctionsCommand,
    },
    /// View or change the runtime settings. Edits the database directly, so it
    /// works while the core is down.
    Settings {
        #[arg(long, default_value = "config/example.toml")]
        config: PathBuf,
        /// Store a change without asking first, even one that renames mirror
        /// topics (`set --yes <key> <value>`).
        #[arg(long, short = 'y', global = true)]
        yes: bool,
        #[command(subcommand)]
        action: settings::SettingsSubcommand,
    },
    /// Edit the config file and the env file its options name (tokens can be
    /// generated) on a setup screen, every option with its description.
    /// Works while the core is down.
    Setup {
        #[arg(long, default_value = "config.local.toml")]
        config: PathBuf,
        #[arg(long, default_value = ".env.local")]
        env_file: PathBuf,
    },
    /// Back up the settings as one TOML file: the config file with every
    /// stored override applied, and every connector's stored settings.
    /// Without --with-secrets it names the token variables but holds no
    /// values. Works while the core is down.
    Export {
        #[arg(long, default_value = "config.local.toml")]
        config: PathBuf,
        /// Where the token variables' values come from (--with-secrets).
        #[arg(long, default_value = ".env.local")]
        env_file: PathBuf,
        /// Write the backup here (readable by its owner only) instead of
        /// printing it.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Include the values of the variables the options name.
        #[arg(long)]
        with_secrets: bool,
    },
    /// Restore a backup: the config file (the previous one kept as .bak), the
    /// env file's variables when the backup has them, and every stored
    /// override. Checked as the core would load it first; refused while a
    /// core runs.
    Import {
        /// The backup, as `export` writes it.
        file: PathBuf,
        #[arg(long, default_value = "config.local.toml")]
        config: PathBuf,
        #[arg(long, default_value = ".env.local")]
        env_file: PathBuf,
    },
    /// Update every installed wuphf binary (and those of the [updates]
    /// sources) to its newest release, checked against the release's signed
    /// checksums, then restart the units that run them. Run it as the user
    /// that owns the binaries (root, for /usr/local/bin).
    Update(update::UpdateArguments),
    /// Import a watgbridge database into a fresh wuphf database (plan 093):
    /// its topics become conversations (kept, not opened again) and its
    /// message pairs messages, so replies, edits and deletes of old messages
    /// keep working. Backs the database up first; refused while a core runs
    /// or when the database already bridges chats.
    MigrateWatgbridge(watgbridge::MigrateArguments),
}

#[derive(Subcommand)]
enum FunctionsCommand {
    /// List functions with their provider, load and counters. Reads the
    /// invoke token from WUPHF_INVOKE_TOKEN when set.
    List {
        #[arg(long, default_value = "http://127.0.0.1:50051")]
        address: String,
    },
}

fn main() -> Result<()> {
    // Before anything reads a config or env file, or the runtime starts its
    // threads: `/restart` re-execs the core with exactly this (plan 102).
    let image = wuphf_process::Image::capture();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the async runtime")?
        .block_on(run(image))
}

async fn run(image: std::io::Result<wuphf_process::Image>) -> Result<()> {
    let command = Arguments::parse().command;
    // The setup screen is the terminal: a log line would draw over it.
    if !matches!(command, Command::Setup { .. }) {
        init_logging();
    }
    match command {
        Command::Serve { config } => serve(config, image).await,
        Command::Health {
            config,
            run,
            ignore,
            unignore,
            address,
        } => {
            let toggle = match (ignore, unignore) {
                (Some(key), _) => Some((key, true)),
                (None, Some(key)) => Some((key, false)),
                (None, None) => None,
            };
            if health::run(&config, run, toggle, address).await? {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Functions {
            command: FunctionsCommand::List { address },
        } => list_functions(address).await,
        Command::Settings {
            config,
            yes,
            action,
        } => settings::run(&config, action, yes).await,
        Command::Setup { config, env_file } => setup::run(config, env_file),
        Command::Export {
            config,
            env_file,
            output,
            with_secrets,
        } => {
            let backup = backup::export_offline(&config, &env_file, with_secrets).await?;
            backup::write_backup(output.as_ref(), &backup)?;
            if let Some(output) = &output {
                eprintln!("wrote {}", output.display());
            }
            Ok(())
        }
        Command::Import {
            file,
            config,
            env_file,
        } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("failed to read {}", file.display()))?;
            let imported = backup::import_offline(&config, &env_file, &text).await?;
            println!("{}", backup::imported_summary(&config, &imported));
            Ok(())
        }
        Command::Update(arguments) => update::run(arguments).await,
        Command::MigrateWatgbridge(arguments) => watgbridge::run(arguments).await,
    }
}

/// Tells the owner through the notice targets, logging a failure.
fn owner_announce<S>(sender: OwnerMessageSender<S>) -> control::Announce
where
    S: wuphf_storage::Storage + Send + Sync + 'static,
{
    Arc::new(move |text: String| {
        let sender = sender.clone();
        Box::pin(async move {
            if let Err(error) = sender.announce(&text).await {
                tracing::warn!(%error, text, "could not tell the owner");
            }
        })
    })
}

/// Install the global tracing subscriber. Verbosity is controlled with the
/// standard `RUST_LOG` filter (e.g. `RUST_LOG=wuphf_runtime=debug,info`),
/// defaulting to `info` for everything.
fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

async fn serve(path: PathBuf, image: std::io::Result<wuphf_process::Image>) -> Result<()> {
    let image = image
        .inspect_err(|error| {
            tracing::warn!(%error, "could not record how the core was started; /restart and /update cannot restart it");
        })
        .ok();
    // Held while the core runs, so an offline import never writes under it.
    let _database_lock = backup::lock_database(&backup::database_url(&path)?)
        .context("lock the core's database (is another core, or an import, using it?)")?;
    // What each connector reports about its threads (plan 099): recorded at
    // registration, read by the core (topic names' length and icons) and the
    // settings (which icons may be set).
    let thread_facts = Arc::new(ThreadFactsBook::default());
    let (storage, settings) = settings::open(
        &path,
        WuphfSchema::new().with_thread_facts(Arc::clone(&thread_facts)),
    )
    .await?;
    // Connectors declaring their own settings get a section in the store
    // (stored declarations were restored by `open`).
    let connector_settings = Arc::new(ConnectorSettings::new(
        Arc::clone(&settings),
        storage.clone(),
    ));
    // Plugins (wuphf-misc) declare theirs through the plugin service.
    let plugin_settings = Arc::new(PluginSettings::new(Arc::clone(&settings), storage.clone()));
    let snapshot = settings.current();
    let configuration = &snapshot.config;
    let derived = &snapshot.derived;
    let connectors = derived.connectors.clone();
    let connector_tokens = Arc::new(ConnectorTokens::new(derived.connector_tokens.clone()));

    // Media retention (plan 096) gives purged space back to the OS, which an
    // existing database only allows after a one-time VACUUM.
    if !storage.incremental_vacuum_enabled().await? {
        tracing::info!(
            "converting the database to incremental auto-vacuum (a one-time VACUUM; \
             it needs free disk space the size of the database)"
        );
        storage
            .enable_incremental_vacuum()
            .await
            .context("convert the database to incremental auto-vacuum")?;
        tracing::info!("the database now gives freed space back to the OS");
    }
    let media_service = GrpcMediaService::new(Arc::clone(&storage), configuration.max_media_bytes);
    let observer_token = configuration
        .observer_token
        .as_ref()
        .map(|token| token.expose().to_owned());
    // For the services behind the observer token that refuse everything when
    // it is unset (plugins, health).
    let observer_token_value = observer_token.clone();
    // Settings go through the core's settings service: connectors acting for
    // their owners, and the observer token as the owner.
    // The live connector sessions: the commands they declare, offered on their
    // sections in the settings panel, and the health probes (plan 079).
    let sessions = Arc::new(LiveSessions::default());
    let core = Arc::new(
        Core::new(
            Arc::clone(&storage),
            LiveRouting::new(Arc::clone(&settings)),
        )
        .with_thread_facts(Arc::clone(&thread_facts)),
    );
    // Plan 099: the panel previews a change that renames topics.
    let previewer = topic_preview::previewer(Arc::clone(&core), Arc::clone(&settings));
    let (runtime, channels, observer) = Runtime::channelled(core, 128);
    // New releases are told to the owner through the notice targets.
    update::spawn_check(&configuration.updates, &path, runtime.owner_sender());
    // Plan 097: what changed in this release, once, then the developer's
    // notices, polled.
    let notes_task = news::spawn_release_notes(
        Arc::clone(&storage),
        runtime.owner_sender(),
        configuration.notices.release_notes,
    );
    let notices_task = news::spawn_developer_notices(
        Arc::clone(&storage),
        runtime.owner_sender(),
        Arc::clone(&settings),
    );
    // So are the core's start and each connector or provider connecting,
    // while notices.startups is on.
    let startup_settings = Arc::clone(&settings);
    let (startups, startup_task) = StartupNotices::spawn(runtime.owner_sender(), move || {
        startup_settings.current().config.notices.startups
    });
    // Plugins declare their settings with the observer token, which the
    // settings service treats as the owner; with none set, nothing is
    // accepted (as settings access is refused).
    let plugin_service = PluginTransportServer::with_interceptor(
        GrpcPluginService::new(plugin_settings),
        any_token_auth(
            observer_token
                .iter()
                .filter(|token| !token.is_empty())
                .cloned()
                .collect(),
        ),
    );
    let observer_service = ObserverTransportServer::with_interceptor(
        GrpcObserverService::new(observer).with_sender(runtime.owner_sender()),
        bearer_auth(observer_token),
    );
    if configuration.observer_token.is_none() {
        tracing::warn!("observer service has no token set; bind it to a local address only");
        tracing::warn!(
            "settings service: no observer token set; only connectors acting for their owners can change settings"
        );
    }
    let functions = Arc::clone(&derived.functions);
    if functions.invoke_token().is_none() {
        tracing::warn!("function service has no invoke token set; bind it to a local address only");
    }
    // Media is used by every connector and by providers (mediaconv converts
    // stickers through it), so any of their tokens is accepted.
    let media_tokens = connector_tokens
        .tokens()
        .chain(functions.provider_tokens())
        .map(str::to_owned)
        .collect();
    let (function_hub, function_handle) = FunctionHub::new(Arc::clone(&functions));
    let provider_startups = startups.clone();
    let function_hub = function_hub.with_on_register(move |provider| {
        provider_startups.report(Started::Provider(provider.to_owned()));
    });
    // The health checks (plan 079): what the stored problems pause is held
    // before anything is routed.
    let health = HealthMonitor::new(
        Arc::clone(&storage),
        Arc::clone(&sessions),
        runtime.owner_sender(),
        Arc::clone(&settings),
        Some(Arc::new(FunctionWiring(function_handle.clone()))),
    );
    health
        .restore()
        .await
        .context("restore the health pauses")?;
    // The settings panel shows the health checks on its Health page, and a
    // topic that takes posts opens on its post pages (plan 084).
    // Plan 102: every running part attends the lifecycle stream; `/restart`
    // and `/update` (the panel's update and restart pages) go through it.
    let lifecycle = Lifecycle::default();
    let control = Arc::new(control::Control::new(
        image,
        env!("CARGO_PKG_VERSION"),
        lifecycle.clone(),
        update::updater(&configuration.updates).map(Arc::new),
        configuration.updates.state_dir.clone(),
        owner_announce(runtime.owner_sender()),
    ));
    control.report_previous();
    let pages = DataPages::new(Arc::new(HealthPages::new(Arc::clone(&health))))
        .with(Section::new(
            is_post_route,
            Arc::new(PostPages::new(runtime.owner_sender())),
        ))
        .with(
            Section::new(
                control::is_control_route,
                Arc::new(control::ControlPages::new(Arc::clone(&control))),
            )
            .with_entry("⬆️ Updates", "update")
            .with_entry("🔄 Restart", "restart"),
        )
        .shared();
    // Any token of a part that talks to the core: connectors, providers and
    // plugins (the observer token).
    let lifecycle_tokens = connector_tokens
        .tokens()
        .chain(functions.provider_tokens())
        .map(str::to_owned)
        .chain(
            observer_token_value
                .iter()
                .filter(|token| !token.is_empty())
                .cloned(),
        )
        .collect();
    let settings_service = settings_server(
        Arc::clone(&settings),
        Arc::clone(&storage),
        Arc::clone(&connector_tokens),
        observer_token_value.clone(),
        Arc::clone(&sessions),
        Some((HEALTH_ENTRY, pages)),
        Some(previewer),
    );
    let health_service = HealthTransportServer::with_interceptor(
        GrpcHealthService::new(Arc::clone(&health)),
        any_token_auth(
            observer_token_value
                .iter()
                .filter(|token| !token.is_empty())
                .cloned()
                .collect(),
        ),
    );
    let (hub, handle) = ConnectorHub::new(channels, connectors);
    let hub = hub.with_startup_notices(startups.clone());
    // Story copies expire 24 hours after the story was posted (plan 084),
    // when the owner turns stories.expire_copies on.
    let story_sender = runtime.owner_sender();
    let runtime_task = tokio::spawn(runtime.run());
    let health_task = health.spawn();
    let story_task = story_sender.spawn_story_expiry(std::time::Duration::from_secs(10 * 60));
    // Channel posts' reaction counts (plan 085): due polls are looked for
    // every minute; each chat is polled every channels.counts_poll_minutes.
    let reaction_task = story_sender
        .spawn_reaction_polls(Arc::clone(&sessions), std::time::Duration::from_secs(60));
    // Topic renames (`/resync`, plan 091; template changes, plan 099) and
    // the connectors' chat-name lookups: one of each every 3 s.
    let resync_task =
        story_sender.spawn_title_resyncs(Arc::clone(&sessions), wuphf_core::RENAME_EVERY);
    // Topic names follow the templates (reconciled now and on every settings
    // change) and each connector is asked, when it connects, for the names
    // of chats mirrored before plan 099.
    let names_task = story_sender.spawn_topic_names(Arc::clone(&sessions), Arc::clone(&settings));
    // Media retention (plan 096): orphans and the media `media_retention` no
    // longer keeps, swept every 15 minutes.
    let media_task = spawn_media_sweeps(
        Arc::clone(story_sender.core()),
        Duration::from_secs(configuration.orphan_media_retention_seconds),
        Duration::from_secs(15 * 60),
    );
    let hub_task = tokio::spawn(hub.run());
    let function_task = tokio::spawn(function_hub.run());
    // Bound before the core says it started, so a taken port fails the start
    // instead of announcing it.
    let incoming = TcpIncoming::new(configuration.listen, false, None)
        .map_err(|error| anyhow::anyhow!(error))
        .with_context(|| format!("listen on {}", configuration.listen))?;
    tracing::info!(listen = %configuration.listen, "wuphf connector gRPC server listening");
    startups.report(Started::Core {
        version: env!("CARGO_PKG_VERSION").to_owned(),
    });
    let server = Server::builder()
        // Server-wide: also lets the core notice dead connector connections.
        .http2_keepalive_interval(Some(functions.keepalive_interval()))
        .http2_keepalive_timeout(Some(functions.keepalive_timeout()))
        .add_service(ConnectorTransportServer::new(
            GrpcConnectorService::new(handle, connector_tokens)
                .with_settings(connector_settings)
                .with_commands(sessions)
                .with_thread_facts(thread_facts),
        ))
        .add_service(MediaTransportServer::with_interceptor(
            media_service,
            any_token_auth(media_tokens),
        ))
        .add_service(LifecycleTransportServer::with_interceptor(
            GrpcLifecycleService::new(lifecycle),
            any_token_auth(lifecycle_tokens),
        ))
        .add_service(observer_service)
        .add_service(plugin_service)
        .add_service(health_service)
        // No interceptor: the service's authorizer checks the token itself,
        // since it must know which connector presented it.
        .add_service(settings_service)
        .add_service(FunctionTransportServer::with_interceptor(
            GrpcFunctionService::new(function_handle.clone(), Arc::clone(&functions)),
            bearer_auth(functions.invoke_token().map(str::to_owned)),
        ))
        .add_service(ProviderTransportServer::new(GrpcProviderService::new(
            function_handle,
            Arc::clone(&functions),
        )))
        .serve_with_incoming(incoming);
    tokio::select! {
        result = server => result?,
        result = runtime_task => result??,
    }
    hub_task.abort();
    health_task.abort();
    story_task.abort();
    reaction_task.abort();
    resync_task.abort();
    names_task.abort();
    media_task.abort();
    notes_task.abort();
    notices_task.abort();
    function_task.abort();
    startup_task.abort();
    Ok(())
}

/// Print every function a running core knows of, one line each.
async fn list_functions(address: String) -> Result<()> {
    let mut client = FunctionTransportClient::connect(address.clone())
        .await
        .with_context(|| format!("failed to connect to {address}"))?;
    let mut request = tonic::Request::new(pb::ListFunctionsRequest {});
    // The token comes from the environment, never a flag, so it stays out of `ps`.
    if let Ok(token) = std::env::var("WUPHF_INVOKE_TOKEN") {
        request.metadata_mut().insert(
            "authorization",
            format!("Bearer {token}")
                .parse()
                .context("WUPHF_INVOKE_TOKEN is not a valid header value")?,
        );
    }
    let functions = client
        .list_functions(request)
        .await
        .context("ListFunctions failed")?
        .into_inner()
        .functions;
    if functions.is_empty() {
        println!("no functions registered, queued or called yet");
    }
    for status in functions {
        let function = status.function.unwrap_or_default();
        let provider = if status.provider_id.is_empty() {
            "-"
        } else {
            &status.provider_id
        };
        println!(
            "{}@{}  provider={provider}  in_flight={}/{}  queued={}  completed={}  failed={}  abandoned={}",
            function.name,
            function.major,
            status.in_flight,
            status.max_concurrency,
            status.queued,
            status.completed,
            status.failed,
            status.abandoned,
        );
    }
    Ok(())
}

/// The functions hub as the health checks read it: the providers' tools and
/// the functions no connected provider has offered for as long as a
/// connector may be away.
struct FunctionWiring(wuphf_functions::FunctionHubHandle);

impl Wiring for FunctionWiring {
    fn provider_tools(&self) -> BTreeMap<String, Vec<wuphf_model::ToolStatus>> {
        self.0
            .provider_tools()
            .into_iter()
            .map(|(provider, tools)| (provider, tools.into_iter().map(tool_from_wire).collect()))
            .collect()
    }

    fn unavailable_functions(&self) -> Vec<String> {
        let grace = u64::try_from(wuphf_health::OFFLINE_AFTER_MS).unwrap_or_default();
        self.0.unavailable_functions(Duration::from_millis(grace))
    }
}
