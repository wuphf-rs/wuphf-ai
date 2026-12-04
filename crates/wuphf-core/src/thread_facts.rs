//! What each connector reported about its threads when it registered (plan
//! 099): the longest title it takes and the icons it may use. The runtime
//! records them; the core shortens topic names with them, and the settings
//! refuse an icon no connector may use. In memory: a connector reports them
//! each time it connects.

use std::collections::{BTreeSet, HashMap};
use std::sync::RwLock;

use wuphf_model::{ConnectorId, ThreadFacts};

/// Every registered connector's [`ThreadFacts`], shared by the runtime, the
/// core and the settings.
#[derive(Debug, Default)]
pub struct ThreadFactsBook {
    facts: RwLock<HashMap<ConnectorId, ThreadFacts>>,
}

impl ThreadFactsBook {
    /// Record what `connector` reported, replacing what it reported before.
    pub fn record(&self, connector: ConnectorId, facts: ThreadFacts) {
        self.facts.write().unwrap().insert(connector, facts);
    }

    /// The longest thread title `connector` takes, in UTF-16 code units; 0
    /// (no limit) when it reported none.
    pub fn max_title(&self, connector: &ConnectorId) -> u32 {
        self.facts
            .read()
            .unwrap()
            .get(connector)
            .map_or(0, |facts| facts.max_title)
    }

    /// Every icon some connector may use, sorted; empty when none reported
    /// any (none connected yet, or none has icons).
    pub fn icons(&self) -> BTreeSet<String> {
        self.facts
            .read()
            .unwrap()
            .values()
            .flat_map(|facts| facts.icons.iter().cloned())
            .collect()
    }

    /// Whether `icon` may be set: some connector may use it, or no
    /// connector reported icons yet (it is checked when one does).
    pub fn allows(&self, icon: &str) -> bool {
        let icons = self.icons();
        icons.is_empty() || icons.contains(icon)
    }

    /// Whether `connector` may use `icon`; true when it reported no icons
    /// (it then decides itself).
    pub fn connector_allows(&self, connector: &ConnectorId, icon: &str) -> bool {
        self.facts
            .read()
            .unwrap()
            .get(connector)
            .is_none_or(|facts| facts.icons.is_empty() || facts.icons.iter().any(|it| it == icon))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_checked_once_a_connector_reports_them() {
        let book = ThreadFactsBook::default();
        let telegram = ConnectorId("telegram".into());
        assert!(book.allows("🦄"));
        assert_eq!(book.max_title(&telegram), 0);

        book.record(
            telegram.clone(),
            ThreadFacts {
                max_title: 128,
                icons: vec!["👥".into(), "📰".into()],
            },
        );
        assert!(book.allows("👥"));
        assert!(!book.allows("🦄"));
        assert!(book.connector_allows(&telegram, "📰"));
        assert!(!book.connector_allows(&telegram, "🦄"));
        assert!(book.connector_allows(&ConnectorId("other".into()), "🦄"));
        assert_eq!(book.max_title(&telegram), 128);
        assert_eq!(book.icons().into_iter().collect::<Vec<_>>(), ["👥", "📰"]);
    }
}
