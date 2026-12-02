//! Which wuphf rule the imported conversations belong to: a many-to-one rule
//! from a WhatsApp connector into watgbridge's Telegram forum.

use thiserror::Error;
use wuphf_model::{ConnectorId, Platform, Rule, RuleId, RuleKind};

/// Where the import puts what it reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportTarget {
    pub rule_id: RuleId,
    pub whatsapp: ConnectorId,
    pub telegram: ConnectorId,
    pub telegram_platform: Platform,
    /// The forum's wuphf chat id (`telegram:channel:<n>`).
    pub forum_chat_id: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TargetError {
    #[error(
        "no rule mirrors a WhatsApp connector into {forum}: add a many-to-one rule with \
         destination = \"<telegram connector>:{forum}\""
    )]
    NoRule { forum: String },
    #[error("several rules mirror a WhatsApp connector into {forum}: pick one with --rule ({})", .rules.join(", "))]
    SeveralRules { forum: String, rules: Vec<String> },
    #[error("rule {rule} is not a many-to-one rule from a WhatsApp connector into {forum}")]
    NotThatRule { rule: String, forum: String },
    #[error("no rule is named {0}")]
    UnknownRule(String),
}

/// watgbridge's Telegram chat id (`-100<n>`, a supergroup) as wuphf names it
/// (`telegram:channel:<n>`); `None` for a chat that is not a supergroup, which
/// cannot have topics.
pub fn forum_chat_id(tg_chat_id: i64) -> Option<String> {
    let channel = tg_chat_id.to_string();
    let channel = channel.strip_prefix("-100")?;
    (!channel.is_empty() && channel.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("telegram:channel:{channel}"))
}

/// The rule to import into: `wanted` when given (it must fit), else the one
/// rule that fits. `platform` names each connector's platform.
pub fn pick_target(
    rules: &[Rule],
    platform: impl Fn(&ConnectorId) -> Option<Platform>,
    wanted: Option<&RuleId>,
    forum_chat_id: &str,
) -> Result<ImportTarget, TargetError> {
    let fits = |rule: &Rule| -> Option<ImportTarget> {
        let RuleKind::ManyToOne {
            source_connector,
            destination_connector,
            destination_chat,
            ..
        } = &rule.flow
        else {
            return None;
        };
        let telegram_platform = platform(destination_connector)?;
        (platform(source_connector)? == Platform::WhatsApp
            && telegram_platform == Platform::Telegram
            && destination_chat.chat_id == forum_chat_id)
            .then(|| ImportTarget {
                rule_id: rule.id.clone(),
                whatsapp: source_connector.clone(),
                telegram: destination_connector.clone(),
                telegram_platform,
                forum_chat_id: forum_chat_id.to_owned(),
            })
    };
    if let Some(wanted) = wanted {
        let rule = rules
            .iter()
            .find(|rule| rule.id == *wanted)
            .ok_or_else(|| TargetError::UnknownRule(wanted.0.clone()))?;
        return fits(rule).ok_or_else(|| TargetError::NotThatRule {
            rule: wanted.0.clone(),
            forum: forum_chat_id.to_owned(),
        });
    }
    let mut fitting: Vec<ImportTarget> = rules.iter().filter_map(fits).collect();
    match fitting.len() {
        0 => Err(TargetError::NoRule {
            forum: forum_chat_id.to_owned(),
        }),
        1 => Ok(fitting.remove(0)),
        _ => Err(TargetError::SeveralRules {
            forum: forum_chat_id.to_owned(),
            rules: fitting.into_iter().map(|target| target.rule_id.0).collect(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_model::{ChatAddress, ChatFilter};

    const FORUM: &str = "telegram:channel:1234";

    fn rule(id: &str, source: &str, forum: &str) -> Rule {
        Rule {
            id: RuleId(id.into()),
            flow: RuleKind::ManyToOne {
                source_connector: ConnectorId(source.into()),
                source_chats_filter: ChatFilter::All,
                destination_connector: ConnectorId("telegram-main".into()),
                destination_chat: ChatAddress::new(forum, None),
            },
        }
    }

    fn platform(connector: &ConnectorId) -> Option<Platform> {
        match connector.0.as_str() {
            "telegram-main" => Some(Platform::Telegram),
            "instagram-main" => Some(Platform::Instagram),
            _ => Some(Platform::WhatsApp),
        }
    }

    #[test]
    fn a_supergroup_id_becomes_its_channel_id() {
        assert_eq!(forum_chat_id(-1001234).as_deref(), Some(FORUM));
        assert_eq!(forum_chat_id(-1234), None);
        assert_eq!(forum_chat_id(1234), None);
    }

    #[test]
    fn the_one_fitting_rule_is_picked() {
        let rules = [
            rule("ig", "instagram-main", FORUM),
            rule("other-forum", "whatsapp-main", "telegram:channel:9"),
            rule("wa", "whatsapp-main", FORUM),
        ];
        let target = pick_target(&rules, platform, None, FORUM).unwrap();
        assert_eq!(target.rule_id, RuleId("wa".into()));
        assert_eq!(target.whatsapp, ConnectorId("whatsapp-main".into()));
        assert_eq!(target.telegram, ConnectorId("telegram-main".into()));
    }

    #[test]
    fn none_or_several_fitting_rules_ask_for_one() {
        assert!(matches!(
            pick_target(
                &[rule("ig", "instagram-main", FORUM)],
                platform,
                None,
                FORUM
            ),
            Err(TargetError::NoRule { .. })
        ));
        let rules = [
            rule("a", "whatsapp-main", FORUM),
            rule("b", "whatsapp-rust", FORUM),
        ];
        assert!(matches!(
            pick_target(&rules, platform, None, FORUM),
            Err(TargetError::SeveralRules { rules, .. }) if rules == ["a", "b"]
        ));
        let picked = pick_target(&rules, platform, Some(&RuleId("b".into())), FORUM).unwrap();
        assert_eq!(picked.whatsapp, ConnectorId("whatsapp-rust".into()));
    }

    #[test]
    fn a_named_rule_must_fit() {
        let rules = [rule("ig", "instagram-main", FORUM)];
        assert_eq!(
            pick_target(&rules, platform, Some(&RuleId("ig".into())), FORUM),
            Err(TargetError::NotThatRule {
                rule: "ig".into(),
                forum: FORUM.into(),
            })
        );
        assert_eq!(
            pick_target(&rules, platform, Some(&RuleId("nope".into())), FORUM),
            Err(TargetError::UnknownRule("nope".into()))
        );
    }
}
