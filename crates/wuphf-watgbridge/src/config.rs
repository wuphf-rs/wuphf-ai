//! Finding watgbridge's databases from its `config.yaml`: `database` (sqlite
//! `path`, or the postgres / mysql keys) and `whatsapp.login_database`
//! (`type` and `url`, whatsmeow's store), plus `telegram.target_chat_id`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

/// Where watgbridge keeps its state, as sqlx URLs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    pub bridge_url: String,
    /// `None` when the login database cannot be read this way (then direct
    /// chats stay under their phone numbers).
    pub login_url: Option<String>,
    /// watgbridge's Telegram group.
    pub target_chat_id: Option<i64>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not a watgbridge config: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_yaml::Error,
    },
    #[error("watgbridge's database: {0}")]
    Database(String),
}

#[derive(Default, Deserialize)]
struct WatgbridgeConfig {
    #[serde(default)]
    database: BTreeMap<String, serde_yaml::Value>,
    #[serde(default)]
    whatsapp: WhatsApp,
    #[serde(default)]
    telegram: Telegram,
}

#[derive(Default, Deserialize)]
struct WhatsApp {
    #[serde(default)]
    login_database: LoginDatabase,
}

#[derive(Default, Deserialize)]
struct LoginDatabase {
    #[serde(rename = "type")]
    kind: Option<String>,
    url: Option<String>,
}

#[derive(Default, Deserialize)]
struct Telegram {
    target_chat_id: Option<i64>,
}

/// Read watgbridge's config at `path`. Relative SQLite paths are relative to
/// the config's directory, which is where watgbridge runs from.
pub fn sources_from_config(path: &Path) -> Result<Sources, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_owned(),
        source,
    })?;
    let config: WatgbridgeConfig =
        serde_yaml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })?;
    let dir = path.parent().unwrap_or(Path::new("."));
    Ok(Sources {
        bridge_url: bridge_url(&config.database, dir)?,
        login_url: login_url(&config.whatsapp.login_database, dir),
        target_chat_id: config.telegram.target_chat_id,
    })
}

/// A YAML scalar as text (`port: 5432` is a number in YAML).
fn scalar(value: &serde_yaml::Value) -> Option<String> {
    match value {
        serde_yaml::Value::String(text) => Some(text.clone()),
        serde_yaml::Value::Number(number) => Some(number.to_string()),
        serde_yaml::Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn bridge_url(
    database: &BTreeMap<String, serde_yaml::Value>,
    dir: &Path,
) -> Result<String, ConfigError> {
    let key = |name: &str| database.get(name).and_then(scalar);
    let need = |name: &str| {
        key(name).ok_or_else(|| ConfigError::Database(format!("the {name} key is missing")))
    };
    match key("type").as_deref() {
        // watgbridge's default when the section is absent.
        None | Some("sqlite") => Ok(sqlite_url(
            &dir.join(key("path").unwrap_or_else(|| "gobot.sqlite.db".into())),
        )),
        Some("postgres") => {
            let ssl = if key("ssl").is_some() {
                ""
            } else {
                "?sslmode=disable"
            };
            Ok(format!(
                "postgres://{}:{}@{}:{}/{}{ssl}",
                encode(&need("user")?),
                encode(&need("password")?),
                need("host")?,
                need("port")?,
                encode(&need("dbname")?),
            ))
        }
        Some("mysql") => Ok(format!(
            "mysql://{}:{}@{}:{}/{}",
            encode(&need("user")?),
            encode(&need("password")?),
            need("host")?,
            need("port")?,
            encode(&need("dbname")?),
        )),
        Some(other) => Err(ConfigError::Database(format!(
            "type {other} is not one watgbridge supports"
        ))),
    }
}

/// The login database's URL: a `file:` SQLite URL becomes a path relative to
/// `dir`; a `postgres://` URL is used as it is. Anything else (a key=value
/// DSN) is left to `--wa-store`.
fn login_url(login: &LoginDatabase, dir: &Path) -> Option<String> {
    let url = login
        .url
        .clone()
        .unwrap_or_else(|| "file:wawebstore.db?foreign_keys=on".into());
    match login.kind.as_deref().unwrap_or("sqlite3") {
        "sqlite3" | "sqlite" => {
            let file = url.strip_prefix("file:").unwrap_or(&url);
            let file = file.split('?').next().unwrap_or(file);
            let file = file.strip_prefix("//").unwrap_or(file);
            Some(sqlite_url(&dir.join(file)))
        }
        "postgres" | "pgx"
            if url.starts_with("postgres://") || url.starts_with("postgresql://") =>
        {
            Some(url)
        }
        _ => None,
    }
}

/// A read-only sqlx URL for the SQLite file at `path`.
pub fn sqlite_url(path: &Path) -> String {
    format!("sqlite://{}?mode=ro", path.display())
}

/// Percent-encode a URL userinfo or path part.
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(yaml: &str) -> Result<Sources, ConfigError> {
        let dir = std::env::temp_dir().join(format!(
            "watgbridge-config-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        let found = sources_from_config(&path);
        let dir = dir.display().to_string();
        found.map(|sources| Sources {
            bridge_url: sources.bridge_url.replace(&dir, "DIR"),
            login_url: sources.login_url.map(|url| url.replace(&dir, "DIR")),
            ..sources
        })
    }

    #[test]
    fn the_sample_config_reads_both_sqlite_files_next_to_it() {
        let found = sources(
            "telegram:\n  target_chat_id: -1001234\n\
             whatsapp:\n  login_database:\n    type: sqlite3\n    url: file:wawebstore.db?foreign_keys=on\n\
             database:\n  type: sqlite\n  path: ./gobot.sqlite.db\n",
        )
        .unwrap();
        assert_eq!(found.bridge_url, "sqlite://DIR/./gobot.sqlite.db?mode=ro");
        assert_eq!(
            found.login_url.as_deref(),
            Some("sqlite://DIR/wawebstore.db?mode=ro")
        );
        assert_eq!(found.target_chat_id, Some(-1001234));
    }

    #[test]
    fn postgres_and_mysql_become_urls() {
        let found = sources(
            "database:\n  type: postgres\n  host: localhost\n  user: admin\n  password: p@ss word\n  \
             dbname: gobot\n  port: 5432\n  time_zone: Asia/Kolkata\n\
             whatsapp:\n  login_database:\n    type: postgres\n    url: postgres://u:p@db/wa\n",
        )
        .unwrap();
        assert_eq!(
            found.bridge_url,
            "postgres://admin:p%40ss%20word@localhost:5432/gobot?sslmode=disable"
        );
        assert_eq!(found.login_url.as_deref(), Some("postgres://u:p@db/wa"));
        let found = sources(
            "database:\n  type: mysql\n  host: db\n  user: u\n  password: p\n  dbname: gobot\n  port: 3306\n",
        )
        .unwrap();
        assert_eq!(found.bridge_url, "mysql://u:p@db:3306/gobot");
        // No login database section: watgbridge's default file.
        assert_eq!(
            found.login_url.as_deref(),
            Some("sqlite://DIR/wawebstore.db?mode=ro")
        );
    }

    #[test]
    fn a_missing_key_or_an_unknown_type_is_an_error() {
        assert!(matches!(
            sources("database:\n  type: postgres\n  host: h\n"),
            Err(ConfigError::Database(_))
        ));
        assert!(matches!(
            sources("database:\n  type: oracle\n"),
            Err(ConfigError::Database(_))
        ));
    }
}
