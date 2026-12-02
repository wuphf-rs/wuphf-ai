//! Reading watgbridge's rows. One set of queries serves SQLite, Postgres and
//! MySQL through sqlx's Any driver; only the columns the import needs are
//! read, so the optional ones watgbridge added over time never matter.

use sqlx::any::{AnyPoolOptions, install_default_drivers};
use sqlx::{AnyPool, Row};
use thiserror::Error;

/// A `chat_thread_pairs` row: a WhatsApp chat and its Telegram topic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopicRow {
    pub wa_chat_id: String,
    pub tg_chat_id: i64,
    pub tg_thread_id: i64,
}

/// A `msg_id_pairs` row: a WhatsApp message and its Telegram copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairRow {
    pub wa_msg_id: String,
    pub participant_id: String,
    pub wa_chat_id: String,
    pub tg_chat_id: i64,
    pub tg_thread_id: i64,
    pub tg_msg_id: i64,
}

/// A `contact_names` row: a person's names, keyed by user part and server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContactRow {
    pub user: String,
    pub server: String,
    pub first_name: Option<String>,
    pub full_name: Option<String>,
    pub push_name: Option<String>,
    pub business_name: Option<String>,
}

/// A `whatsmeow_lid_map` row: a phone number's LID, both as user parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LidRow {
    pub lid: String,
    pub pn: String,
}

/// What the import reads from watgbridge's bridge database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeRows {
    pub topics: Vec<TopicRow>,
    pub pairs: Vec<PairRow>,
    pub contacts: Vec<ContactRow>,
}

/// What the import reads from watgbridge's WhatsApp login database
/// (whatsmeow's store).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginRows {
    pub lids: Vec<LidRow>,
    /// The account's own users (phone number and LID): its messages carry no
    /// author name.
    pub own_users: Vec<String>,
}

#[derive(Debug, Error)]
pub enum SourceError {
    #[error("could not open {what}: {source}")]
    Connect {
        what: &'static str,
        #[source]
        source: sqlx::Error,
    },
    #[error(
        "this watgbridge database has no topic columns (msg_id_pairs.tg_thread_id): \
         it predates topics (January 2023) and cannot be imported"
    )]
    PreTopicSchema,
    #[error("could not read {table}: {source}")]
    Query {
        table: &'static str,
        #[source]
        source: sqlx::Error,
    },
}

async fn connect(url: &str, what: &'static str) -> Result<AnyPool, SourceError> {
    install_default_drivers();
    AnyPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .map_err(|source| SourceError::Connect { what, source })
}

fn query_error(table: &'static str) -> impl FnOnce(sqlx::Error) -> SourceError {
    move |source| SourceError::Query { table, source }
}

/// Read the bridge database at `url` (a sqlx URL: `sqlite://…?mode=ro`,
/// `postgres://…`, `mysql://…`).
pub async fn read_bridge(url: &str) -> Result<BridgeRows, SourceError> {
    let pool = connect(url, "the watgbridge database").await?;
    // A database from before topics has no thread column at all.
    if sqlx::query("SELECT tg_thread_id FROM msg_id_pairs WHERE 1 = 0")
        .fetch_all(&pool)
        .await
        .is_err()
    {
        return Err(SourceError::PreTopicSchema);
    }
    let topics = sqlx::query("SELECT id, tg_chat_id, tg_thread_id FROM chat_thread_pairs")
        .fetch_all(&pool)
        .await
        .map_err(query_error("chat_thread_pairs"))?
        .into_iter()
        .map(|row| {
            Ok(TopicRow {
                wa_chat_id: row.try_get("id")?,
                tg_chat_id: row.try_get("tg_chat_id")?,
                tg_thread_id: row.try_get("tg_thread_id")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(query_error("chat_thread_pairs"))?;
    let pairs = sqlx::query(
        "SELECT id, participant_id, wa_chat_id, tg_chat_id, tg_thread_id, tg_msg_id \
         FROM msg_id_pairs",
    )
    .fetch_all(&pool)
    .await
    .map_err(query_error("msg_id_pairs"))?
    .into_iter()
    .map(|row| {
        Ok(PairRow {
            wa_msg_id: row.try_get("id")?,
            participant_id: row
                .try_get::<Option<String>, _>("participant_id")?
                .unwrap_or_default(),
            wa_chat_id: row
                .try_get::<Option<String>, _>("wa_chat_id")?
                .unwrap_or_default(),
            tg_chat_id: row.try_get::<Option<i64>, _>("tg_chat_id")?.unwrap_or(0),
            tg_thread_id: row.try_get::<Option<i64>, _>("tg_thread_id")?.unwrap_or(0),
            tg_msg_id: row.try_get::<Option<i64>, _>("tg_msg_id")?.unwrap_or(0),
        })
    })
    .collect::<Result<_, sqlx::Error>>()
    .map_err(query_error("msg_id_pairs"))?;
    // Names only label imported messages: a database without the table
    // imports without them.
    let contacts = match sqlx::query(
        "SELECT id, server, first_name, full_name, push_name, business_name FROM contact_names",
    )
    .fetch_all(&pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .map(|row| {
                Ok(ContactRow {
                    user: row.try_get("id")?,
                    server: row
                        .try_get::<Option<String>, _>("server")?
                        .unwrap_or_default(),
                    first_name: row.try_get("first_name")?,
                    full_name: row.try_get("full_name")?,
                    push_name: row.try_get("push_name")?,
                    business_name: row.try_get("business_name")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(query_error("contact_names"))?,
        Err(_) => Vec::new(),
    };
    pool.close().await;
    Ok(BridgeRows {
        topics,
        pairs,
        contacts,
    })
}

/// Read whatsmeow's LID map and the account's own ids from the login
/// database at `url`.
pub async fn read_login(url: &str) -> Result<LoginRows, SourceError> {
    let pool = connect(url, "the WhatsApp login database").await?;
    let lids = sqlx::query("SELECT lid, pn FROM whatsmeow_lid_map")
        .fetch_all(&pool)
        .await
        .map_err(query_error("whatsmeow_lid_map"))?
        .into_iter()
        .map(|row| {
            Ok(LidRow {
                lid: row.try_get("lid")?,
                pn: row.try_get("pn")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(query_error("whatsmeow_lid_map"))?;
    let mut own_users = Vec::new();
    // An older store has no lid column: the phone number alone then.
    let devices = match sqlx::query("SELECT jid, lid FROM whatsmeow_device")
        .fetch_all(&pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => sqlx::query("SELECT jid, NULL AS lid FROM whatsmeow_device")
            .fetch_all(&pool)
            .await
            .unwrap_or_default(),
    };
    for row in devices {
        for column in ["jid", "lid"] {
            if let Ok(Some(jid)) = row.try_get::<Option<String>, _>(column) {
                let user = user_part(&jid);
                if !user.is_empty() && !own_users.contains(&user) {
                    own_users.push(user);
                }
            }
        }
    }
    pool.close().await;
    Ok(LoginRows { lids, own_users })
}

/// A JID's user part, without its device or server (`1555:3@s.whatsapp.net`
/// is `1555`).
pub(crate) fn user_part(jid: &str) -> String {
    jid.split(['@', ':']).next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A SQLite database in watgbridge's GORM schema (`database/types.go`),
    /// with a few rows, and a whatsmeow login store.
    async fn fixture() -> (String, String) {
        let dir = std::env::temp_dir();
        let stamp = std::process::id().to_string()
            + &std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                .to_string();
        let bridge = format!(
            "sqlite://{}?mode=rwc",
            dir.join(format!("watgbridge-{stamp}.db")).display()
        );
        let login = format!(
            "sqlite://{}?mode=rwc",
            dir.join(format!("wawebstore-{stamp}.db")).display()
        );
        install_default_drivers();
        let pool = AnyPool::connect(&bridge).await.unwrap();
        for statement in [
            "CREATE TABLE msg_id_pairs (id text, participant_id text, wa_chat_id text, \
             tg_chat_id integer, tg_thread_id integer, tg_msg_id integer, mark_read numeric, \
             auto_reacted numeric, PRIMARY KEY (id))",
            "CREATE TABLE chat_thread_pairs (id text, tg_chat_id integer, tg_thread_id integer, \
             PRIMARY KEY (id))",
            "CREATE TABLE contact_names (id text, first_name text, full_name text, \
             push_name text, business_name text, server text, PRIMARY KEY (id))",
            "INSERT INTO chat_thread_pairs VALUES ('1555@s.whatsapp.net', -1001234, 7)",
            "INSERT INTO msg_id_pairs VALUES ('wa-1', '77@lid', '77@lid', -1001234, 7, 70, \
             NULL, 0)",
            "INSERT INTO contact_names VALUES ('1555', 'Bob', 'Bob Smith', '', '', \
             's.whatsapp.net')",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        pool.close().await;
        let pool = AnyPool::connect(&login).await.unwrap();
        for statement in [
            "CREATE TABLE whatsmeow_lid_map (lid TEXT PRIMARY KEY, pn TEXT UNIQUE NOT NULL)",
            "CREATE TABLE whatsmeow_device (jid TEXT PRIMARY KEY, lid TEXT)",
            "INSERT INTO whatsmeow_lid_map VALUES ('77', '1555')",
            "INSERT INTO whatsmeow_device VALUES ('1999:12@s.whatsapp.net', '88:12@lid')",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        pool.close().await;
        (bridge, login)
    }

    #[tokio::test]
    async fn reads_watgbridge_and_whatsmeow_tables() {
        let (bridge, login) = fixture().await;
        let rows = read_bridge(&bridge).await.unwrap();
        assert_eq!(
            rows.topics,
            [TopicRow {
                wa_chat_id: "1555@s.whatsapp.net".into(),
                tg_chat_id: -1001234,
                tg_thread_id: 7,
            }]
        );
        assert_eq!(rows.pairs[0].tg_msg_id, 70);
        assert_eq!(rows.pairs[0].participant_id, "77@lid");
        assert_eq!(rows.contacts[0].full_name.as_deref(), Some("Bob Smith"));

        let login = read_login(&login).await.unwrap();
        assert_eq!(
            login.lids,
            [LidRow {
                lid: "77".into(),
                pn: "1555".into(),
            }]
        );
        assert_eq!(login.own_users, ["1999", "88"]);
    }

    #[tokio::test]
    async fn a_database_from_before_topics_is_refused() {
        let path = std::env::temp_dir().join(format!(
            "watgbridge-old-{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        install_default_drivers();
        let pool = AnyPool::connect(&url).await.unwrap();
        sqlx::query(
            "CREATE TABLE msg_id_pairs (id text, participant text, tg_chat_id integer, \
             tg_msg_id integer)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        assert!(matches!(
            read_bridge(&url).await,
            Err(SourceError::PreTopicSchema)
        ));
    }
}
