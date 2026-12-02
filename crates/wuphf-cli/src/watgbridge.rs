//! `wuphf-server migrate-watgbridge` (plan 093): import a watgbridge
//! database into a fresh wuphf database, so every topic is kept and replies,
//! edits, deletes and reactions on old messages keep crossing over.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use wuphf_model::RuleId;
use wuphf_settings::WuphfSchema;
use wuphf_storage::{SqliteStorage, TopologyStore};
use wuphf_watgbridge::{
    BridgeRows, ImportPlan, LoginRows, forum_chat_id, pick_target, read_bridge, read_login,
    sources_from_config, translate,
};

#[derive(clap::Args)]
pub(crate) struct MigrateArguments {
    /// The wuphf core's config. Its database must have no conversations yet.
    #[arg(long, default_value = "config.local.toml")]
    config: PathBuf,
    /// watgbridge's config.yaml: where its database and its WhatsApp login
    /// database are, and its Telegram group.
    #[arg(long, value_name = "PATH", required_unless_present = "db")]
    watgbridge_config: Option<PathBuf>,
    /// watgbridge's database as a URL (sqlite://gobot.sqlite.db,
    /// postgres://…, mysql://…), instead of the one its config names.
    #[arg(long, value_name = "URL")]
    db: Option<String>,
    /// watgbridge's WhatsApp login database (whatsmeow's store) as a URL,
    /// instead of the one its config names. Without one, direct chats stay
    /// under their phone numbers until the connector moves them.
    #[arg(long, value_name = "URL")]
    wa_store: Option<String>,
    /// The many-to-one rule the conversations belong to; by default the one
    /// rule from a WhatsApp connector into watgbridge's group.
    #[arg(long, value_name = "ID")]
    rule: Option<String>,
    /// Read and report what would be imported, writing nothing.
    #[arg(long)]
    dry_run: bool,
}

pub(crate) async fn run(arguments: MigrateArguments) -> Result<()> {
    let sources = match &arguments.watgbridge_config {
        Some(path) => Some(sources_from_config(path)?),
        None => None,
    };
    let bridge_url = arguments
        .db
        .clone()
        .or_else(|| sources.as_ref().map(|sources| sources.bridge_url.clone()))
        .ok_or_else(|| anyhow!("name watgbridge's database with --watgbridge-config or --db"))?;
    let login_url = arguments.wa_store.clone().or_else(|| {
        sources
            .as_ref()
            .and_then(|sources| sources.login_url.clone())
    });

    let database_url = crate::backup::database_url(&arguments.config)?;
    let _lock = crate::backup::lock_database(&database_url)?;
    let (storage, settings) = crate::settings::open(&arguments.config, WuphfSchema::new()).await?;
    if storage.has_conversations().await? {
        bail!(
            "{} already bridges chats: import into a fresh wuphf database",
            database_url
        );
    }

    let bridge = read_bridge(&bridge_url).await?;
    let login = match &login_url {
        Some(url) => match read_login(url).await {
            Ok(login) => login,
            Err(error) => {
                eprintln!(
                    "warning: {error}; direct chats stay under their phone numbers \
                     (pass --wa-store to name the login database)"
                );
                LoginRows::default()
            }
        },
        None => {
            eprintln!(
                "warning: no WhatsApp login database: direct chats stay under their phone \
                 numbers (pass --wa-store to name it)"
            );
            LoginRows::default()
        }
    };

    let tg_chat_id = sources
        .as_ref()
        .and_then(|sources| sources.target_chat_id)
        .or_else(|| most_used_group(&bridge))
        .ok_or_else(|| anyhow!("watgbridge's database has no topics to import"))?;
    let forum = forum_chat_id(tg_chat_id).ok_or_else(|| {
        anyhow!("watgbridge's Telegram chat {tg_chat_id} is not a forum supergroup")
    })?;
    let routing = std::sync::Arc::clone(&settings.current().derived.routing);
    let wanted = arguments.rule.clone().map(RuleId);
    let target = pick_target(
        routing.rules(),
        |connector| {
            routing
                .connector(connector)
                .map(|info| info.platform.clone())
        },
        wanted.as_ref(),
        &forum,
    )?;

    let plan = translate(&bridge, &login, &target);
    println!(
        "Importing into rule {} ({} → {}):",
        target.rule_id.0, target.whatsapp.0, target.telegram.0
    );
    print!("{}", plan.report);
    if arguments.dry_run {
        println!("Dry run: nothing written.");
        return Ok(());
    }
    write(&storage, &database_url, &plan).await
}

/// Back the database up, then write the import into it.
async fn write(storage: &SqliteStorage, database_url: &str, plan: &ImportPlan) -> Result<()> {
    let backup = SqliteStorage::database_file(database_url)
        .map(|file| backup_path(&file))
        .transpose()?;
    if let Some(backup) = &backup {
        storage
            .backup_to(backup)
            .await
            .with_context(|| format!("failed to back the database up to {}", backup.display()))?;
        println!("Backed the database up to {}", backup.display());
    }
    if let Err(error) = wuphf_watgbridge::apply(storage, plan).await {
        let restore = backup
            .map(|backup| format!(": put {} back to undo it", backup.display()))
            .unwrap_or_default();
        return Err(anyhow!(error).context(format!("the import stopped partway{restore}")));
    }
    println!(
        "Imported {} topics and {} messages. Start wuphf and link WhatsApp again.",
        plan.report.topics(),
        plan.report.messages
    );
    Ok(())
}

/// A backup file next to `database` that does not exist yet.
fn backup_path(database: &Path) -> Result<PathBuf> {
    let name = database
        .file_name()
        .ok_or_else(|| anyhow!("{} names no file", database.display()))?
        .to_string_lossy()
        .into_owned();
    for attempt in 0.. {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(".{attempt}")
        };
        let path = database.with_file_name(format!("{name}.before-watgbridge{suffix}"));
        if !path.exists() {
            return Ok(path);
        }
    }
    unreachable!("an unbounded range always finds a free name")
}

/// The Telegram group most of watgbridge's topics are in, for a config that
/// does not name it.
fn most_used_group(bridge: &BridgeRows) -> Option<i64> {
    let mut counts: HashMap<i64, usize> = HashMap::new();
    for topic in &bridge.topics {
        *counts.entry(topic.tg_chat_id).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(chat, count)| (*count, *chat))
        .map(|(chat, _)| chat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_watgbridge::TopicRow;

    #[test]
    fn the_group_most_topics_are_in_is_watgbridges() {
        let topic = |chat| TopicRow {
            wa_chat_id: "1@g.us".into(),
            tg_chat_id: chat,
            tg_thread_id: 1,
        };
        let bridge = BridgeRows {
            topics: vec![topic(-1001), topic(-1002), topic(-1002)],
            ..Default::default()
        };
        assert_eq!(most_used_group(&bridge), Some(-1002));
        assert_eq!(most_used_group(&BridgeRows::default()), None);
    }

    #[test]
    fn a_backup_never_overwrites_one_already_there() {
        let dir = std::env::temp_dir().join(format!("wuphf-backup-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let database = dir.join("wuphf.sqlite");
        let first = backup_path(&database).unwrap();
        assert_eq!(first, dir.join("wuphf.sqlite.before-watgbridge"));
        std::fs::write(&first, "").unwrap();
        assert_eq!(
            backup_path(&database).unwrap(),
            dir.join("wuphf.sqlite.before-watgbridge.1")
        );
        std::fs::remove_file(first).unwrap();
    }
}
