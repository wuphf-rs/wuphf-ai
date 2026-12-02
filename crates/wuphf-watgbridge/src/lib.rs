//! Import a watgbridge database into a fresh wuphf database (plan 093).
//!
//! watgbridge (`akshettrj/watgbridge`, the topic-based schema since 2023-01)
//! keeps a WhatsApp chat ↔ Telegram topic table and a WhatsApp message ↔
//! Telegram message table. Importing them as conversations and messages
//! keeps every topic, and keeps replies, edits, deletes and reactions on
//! messages bridged before the switch working.
//!
//! - [`config`] finds watgbridge's two databases from its `config.yaml`;
//! - [`source`] reads the rows (SQLite, Postgres or MySQL);
//! - [`target`] picks the wuphf rule the conversations belong to;
//! - [`translate`] turns the rows into wuphf model objects, with no I/O;
//! - [`apply`] writes them through the `Storage` traits only.

pub mod apply;
pub mod config;
pub mod source;
pub mod target;
pub mod translate;

pub use apply::apply;
pub use config::{ConfigError, Sources, sources_from_config, sqlite_url};
pub use source::{
    BridgeRows, ContactRow, LidRow, LoginRows, PairRow, SourceError, TopicRow, read_bridge,
    read_login,
};
pub use target::{ImportTarget, TargetError, forum_chat_id, pick_target};
pub use translate::{ImportPlan, Report, Skip, translate};
