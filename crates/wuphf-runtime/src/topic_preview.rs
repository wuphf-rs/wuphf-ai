//! The preview of a settings change that renames topics (plan 099). A change
//! to `[topics]` or to a `[chats]` block can rename every mirror topic it
//! touches, one every few seconds. Before it is stored, the settings panel
//! and `wuphf settings set` show how many topics it would rename, with a few
//! of them, and ask to confirm. A change that renames none is stored at once.

use std::sync::Arc;

use botconf_panel::Previewer;
use serde_json::Value;
use tracing::warn;
use wuphf_core::Core;
use wuphf_settings::SettingsStore;
use wuphf_storage::Storage;

/// The settings whose changes can rename topics: the templates and icons,
/// and the chat settings (`topic_name`, `topic_icon`).
const TOPIC_SECTIONS: [&str; 2] = ["topics", "chats"];

/// Whether a change to `key` can rename topics.
pub fn renames_topics(key: &str) -> bool {
    TOPIC_SECTIONS.iter().any(|section| {
        key.strip_prefix(section)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// What storing `value` at `key` would do to the topics, as
/// [`Core::preview_topic_renames`] tells it. `None` when it renames none,
/// when the store would refuse the value (its error comes when it is set),
/// or when `key` cannot rename topics.
pub async fn describe<S: Storage>(
    core: &Core<S>,
    settings: &SettingsStore,
    key: &str,
    value: Value,
) -> Option<String> {
    if !renames_topics(key) {
        return None;
    }
    let candidate = settings.candidate(key, value).await.ok()?;
    match core.preview_topic_renames(&candidate.derived.routing).await {
        Ok(text) => text,
        Err(error) => {
            // The change is then stored without a preview, as before plan 099.
            warn!(%error, key, "could not preview the topics a settings change renames");
            None
        }
    }
}

/// The settings panel's preview hook (see `botconf_panel::Panel::preview`).
pub fn previewer<S: Storage + 'static>(
    core: Arc<Core<S>>,
    settings: Arc<SettingsStore>,
) -> Previewer {
    Arc::new(move |call| {
        let core = Arc::clone(&core);
        let settings = Arc::clone(&settings);
        Box::pin(async move { describe(&core, &settings, &call.key, call.value).await })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_topic_and_chat_settings_can_rename_topics() {
        for key in [
            "topics",
            "topics.names.group",
            "topics.icons.direct",
            "chats",
            "chats.family",
            "chats.whatsapp:1@s.whatsapp.net",
        ] {
            assert!(renames_topics(key), "{key}");
        }
        for key in ["topicsx", "chat_state", "chatsy.family", "notify", ""] {
            assert!(!renames_topics(key), "{key}");
        }
    }
}
