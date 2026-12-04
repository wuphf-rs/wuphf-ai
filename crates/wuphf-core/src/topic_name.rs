//! Mirror topic names and icons from the owner's templates (plan 099).
//!
//! Connectors report a chat's name as parts ([`ChatName`]); the core renders
//! the name of its mirror topics with a minijinja template per chat kind
//! (`[topics.names]`), or a `[chats]` block's `topic_name`, and picks their
//! icon the same way (`[topics.icons]`, `topic_icon`). The defaults reproduce
//! the names connectors gave topics before (`[P] Alice`, `[G] Neighbours ›
//! Garden`), so nothing is renamed until the owner changes a template.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use minijinja::{Environment, UndefinedBehavior, Value, context};
use thiserror::Error;
use wuphf_model::{ChatKind, ChatName};

/// The variables a template may use.
pub const VARIABLES: [&str; 10] = [
    "name",
    "saved",
    "push",
    "business",
    "number",
    "username",
    "community",
    "platform",
    "connector",
    "kind",
];

/// minijinja's own functions, which a template may call like variables.
const FUNCTIONS: [&str; 3] = ["range", "dict", "namespace"];

/// One environment for every template: an unknown variable is an error, not
/// an empty string, so a typo never names topics silently wrong.
static TEMPLATES: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut environment = Environment::new();
    environment.set_undefined_behavior(UndefinedBehavior::Strict);
    environment
});

/// The built-in template of a kind: the name its topics had before plan 099.
pub fn default_name(kind: ChatKind) -> &'static str {
    match kind {
        ChatKind::Direct => "[P] {{ name }}",
        ChatKind::Group => "[G] {% if community %}{{ community }} › {% endif %}{{ name }}",
        ChatKind::Channel => "[C] {{ name }}",
        ChatKind::Community => "[G] {{ name }}",
        ChatKind::Status => "📢 Status",
        ChatKind::Calls => "📞 Calls",
    }
}

/// Why a template or an icon cannot be used. `key` names the setting.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum TopicTemplateError {
    #[error("{key}: {reason}")]
    Template { key: String, reason: String },
    #[error("{key}: {icon:?} is not one emoji")]
    Icon { key: String, icon: String },
}

/// The owner's templates and icons per kind (`[topics]`), each checked.
/// A kind without a template takes [`default_name`]; one without an icon has
/// none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopicTemplates {
    names: BTreeMap<ChatKind, String>,
    icons: BTreeMap<ChatKind, String>,
}

impl TopicTemplates {
    /// The templates and icons the owner set, checked. Blank ones are left
    /// out (the default applies).
    pub fn new(
        names: BTreeMap<ChatKind, String>,
        icons: BTreeMap<ChatKind, String>,
    ) -> Result<Self, TopicTemplateError> {
        let names: BTreeMap<_, _> = names
            .into_iter()
            .filter(|(_, template)| !template.trim().is_empty())
            .collect();
        let icons: BTreeMap<_, _> = icons
            .into_iter()
            .map(|(kind, icon)| (kind, icon.trim().to_owned()))
            .filter(|(_, icon)| !icon.is_empty())
            .collect();
        for (kind, template) in &names {
            check_template(&format!("topics.names.{kind}"), template)?;
        }
        for (kind, icon) in &icons {
            check_icon(&format!("topics.icons.{kind}"), icon)?;
        }
        Ok(Self { names, icons })
    }

    /// The template a kind's topics are named with.
    pub fn name(&self, kind: ChatKind) -> &str {
        self.names
            .get(&kind)
            .map_or_else(|| default_name(kind), String::as_str)
    }

    /// The icon a kind's topics get, if any.
    pub fn icon(&self, kind: ChatKind) -> Option<&str> {
        self.icons.get(&kind).map(String::as_str)
    }

    /// Every icon set per kind.
    pub fn icons(&self) -> impl Iterator<Item = (ChatKind, &str)> {
        self.icons.iter().map(|(kind, icon)| (*kind, icon.as_str()))
    }
}

/// Check that `source` parses and uses only [`VARIABLES`], in every branch.
pub fn check_template(key: &str, source: &str) -> Result<(), TopicTemplateError> {
    let failed = |reason: String| TopicTemplateError::Template {
        key: key.to_owned(),
        reason,
    };
    let template = TEMPLATES
        .template_from_str(source)
        .map_err(|error| failed(describe(&error)))?;
    let mut unknown: Vec<String> = template
        .undeclared_variables(false)
        .into_iter()
        .filter(|name| !VARIABLES.contains(&name.as_str()) && !FUNCTIONS.contains(&name.as_str()))
        .collect();
    if !unknown.is_empty() {
        unknown.sort();
        return Err(failed(format!(
            "unknown variable{} {} (known: {})",
            if unknown.len() == 1 { "" } else { "s" },
            unknown
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", "),
            VARIABLES.join(", "),
        )));
    }
    // A filter's arguments only fail when they run: try every kind once.
    for kind in ChatKind::ALL {
        let sample = sample(kind);
        TEMPLATES
            .render_str(source, context(&sample, "whatsapp", "whatsapp-main"))
            .map_err(|error| failed(describe(&error)))?;
    }
    Ok(())
}

/// Check that `icon` is one emoji.
pub fn check_icon(key: &str, icon: &str) -> Result<(), TopicTemplateError> {
    if emojis::get(icon).is_some() {
        return Ok(());
    }
    Err(TopicTemplateError::Icon {
        key: key.to_owned(),
        icon: icon.to_owned(),
    })
}

/// minijinja's message without the template name it was given (`<string>`).
fn describe(error: &minijinja::Error) -> String {
    let mut text = error.kind().to_string();
    if let Some(detail) = error.detail() {
        text = format!("{text}: {detail}");
    }
    if let Some(line) = error.line() {
        text = format!("{text} (line {line})");
    }
    text
}

/// What a template sees: [`VARIABLES`].
fn context(name: &ChatName, platform: &str, connector: &str) -> Value {
    context! {
        name => name.display(),
        saved => name.saved.trim(),
        push => name.push.trim(),
        business => name.business.trim(),
        number => name.number.trim(),
        username => name.username.trim(),
        community => name.community.trim(),
        platform => platform,
        connector => connector,
        kind => name.kind.as_str(),
    }
}

/// A name with every part set, to try a template on.
fn sample(kind: ChatKind) -> ChatName {
    ChatName {
        title: "Family".into(),
        saved: "Alice".into(),
        push: "Al".into(),
        business: "Shop".into(),
        number: "15551234".into(),
        username: "alice".into(),
        community: "Neighbours".into(),
        ..ChatName::new(kind)
    }
}

/// `template` rendered for `name` on `connector` (of `platform`), trimmed.
/// A failed render (a template checked on load never fails) or a blank one
/// takes the kind's default. `None` while nothing names the chat (no part
/// known, for a kind that needs one): its topic keeps the chat id.
pub fn render_title(
    template: &str,
    name: &ChatName,
    platform: &str,
    connector: &str,
) -> Option<String> {
    let fixed = matches!(name.kind, ChatKind::Status | ChatKind::Calls);
    if !fixed && name.display().is_empty() {
        return None;
    }
    let render = |source: &str| {
        TEMPLATES
            .render_str(source, context(name, platform, connector))
            .ok()
            .map(|title| title.trim().to_owned())
            .filter(|title| !title.is_empty())
    };
    render(template).or_else(|| render(default_name(name.kind)))
}

/// `title` cut to `max` UTF-16 code units (0: no limit) at a character
/// boundary, ending in an ellipsis when cut.
pub fn shorten(title: &str, max: u32) -> String {
    let max = max as usize;
    if max == 0 || title.encode_utf16().count() <= max {
        return title.to_owned();
    }
    let mut kept = String::new();
    let mut units = 0;
    for character in title.chars() {
        units += character.len_utf16();
        if units > max - 1 {
            break;
        }
        kept.push(character);
    }
    let mut shortened = kept.trim_end().to_owned();
    shortened.push('…');
    shortened
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(saved: &str, business: &str, push: &str, number: &str) -> ChatName {
        ChatName {
            saved: saved.into(),
            business: business.into(),
            push: push.into(),
            number: number.into(),
            ..ChatName::new(ChatKind::Direct)
        }
    }

    fn default_render(name: &ChatName) -> Option<String> {
        render_title(default_name(name.kind), name, "whatsapp", "whatsapp-main")
    }

    #[test]
    fn the_defaults_name_topics_as_connectors_did() {
        let community = ChatName {
            community: "Neighbours".into(),
            ..ChatName::titled(ChatKind::Group, "Garden")
        };
        let instagram_dm = ChatName {
            username: "bob.ig".into(),
            ..ChatName::titled(ChatKind::Direct, "Bob")
        };
        for (name, expected) in [
            (person("Alice", "", "Al", "1555"), "[P] Alice"),
            (person("", "Shop", "Al", "1555"), "[P] Shop (Business)"),
            (person("", "", "Bob", "1666"), "[P] Bob (1666)"),
            (person("", "", "", "8888"), "[P] 8888"),
            (ChatName::titled(ChatKind::Group, "Family"), "[G] Family"),
            (community, "[G] Neighbours › Garden"),
            (
                ChatName::titled(ChatKind::Channel, "Tech News"),
                "[C] Tech News",
            ),
            (
                ChatName::titled(ChatKind::Community, "Neighbours"),
                "[G] Neighbours",
            ),
            (ChatName::new(ChatKind::Status), "📢 Status"),
            (ChatName::new(ChatKind::Calls), "📞 Calls"),
            (instagram_dm, "[P] Bob"),
            (
                ChatName::titled(ChatKind::Group, "Climbers"),
                "[G] Climbers",
            ),
        ] {
            assert_eq!(default_render(&name).as_deref(), Some(expected), "{name:?}");
        }
        // Nothing known: the topic keeps its chat id.
        assert_eq!(default_render(&ChatName::new(ChatKind::Group)), None);
    }

    #[test]
    fn a_template_sees_every_part_and_the_source() {
        let name = person("", "", "Al", "1555");
        assert_eq!(
            render_title(
                "{{ kind }}:{{ platform }}:{{ connector }} {{ push }}/{{ number }} {{ name }}",
                &name,
                "whatsapp",
                "wa-2",
            )
            .as_deref(),
            Some("direct:whatsapp:wa-2 Al/1555 Al (1555)")
        );
        assert_eq!(
            render_title(
                "{% if platform == 'instagram' %}📸 {% endif %}{{ name | upper }}",
                &ChatName::titled(ChatKind::Group, "Climbers"),
                "instagram",
                "ig",
            )
            .as_deref(),
            Some("📸 CLIMBERS")
        );
    }

    #[test]
    fn a_blank_render_takes_the_kinds_default() {
        assert_eq!(
            render_title(
                "{{ saved }}",
                &person("", "", "Al", "1555"),
                "whatsapp",
                "wa"
            )
            .as_deref(),
            Some("[P] Al (1555)")
        );
        assert_eq!(
            render_title(
                "{{ name }}",
                &ChatName::new(ChatKind::Direct),
                "whatsapp",
                "wa"
            ),
            None
        );
    }

    #[test]
    fn unknown_variables_are_refused_in_every_branch() {
        assert_eq!(check_template("k", "👤 {{ name }}"), Ok(()));
        assert_eq!(check_template("k", "fixed name"), Ok(()));
        assert_eq!(
            check_template("k", "{% for i in range(2) %}{{ i }}{% endfor %}"),
            Ok(())
        );
        let Err(TopicTemplateError::Template { key, reason }) = check_template(
            "topics.names.direct",
            "{% if number %}{{ nmae }}{% endif %}",
        ) else {
            panic!("an unknown variable passed");
        };
        assert_eq!(key, "topics.names.direct");
        assert!(reason.contains("unknown variable `nmae`"), "{reason}");
        let Err(TopicTemplateError::Template { reason, .. }) = check_template("k", "{{ name ")
        else {
            panic!("a syntax error passed");
        };
        assert!(reason.contains("syntax error"), "{reason}");
    }

    #[test]
    fn a_kind_without_a_template_takes_the_default() {
        let templates = TopicTemplates::new(
            BTreeMap::from([
                (ChatKind::Direct, "👤 {{ name }}".to_owned()),
                (ChatKind::Group, "  ".to_owned()),
            ]),
            BTreeMap::from([(ChatKind::Direct, " 👤 ".to_owned())]),
        )
        .unwrap();
        assert_eq!(templates.name(ChatKind::Direct), "👤 {{ name }}");
        assert_eq!(
            templates.name(ChatKind::Group),
            default_name(ChatKind::Group)
        );
        assert_eq!(templates.icon(ChatKind::Direct), Some("👤"));
        assert_eq!(templates.icon(ChatKind::Group), None);
    }

    #[test]
    fn an_icon_is_one_emoji() {
        assert_eq!(check_icon("k", "👥"), Ok(()));
        assert!(check_icon("k", "P").is_err());
        assert!(check_icon("k", "👥👥").is_err());
        assert!(
            TopicTemplates::new(
                BTreeMap::new(),
                BTreeMap::from([(ChatKind::Group, "G".to_owned())])
            )
            .is_err()
        );
    }

    #[test]
    fn long_names_are_cut_at_a_character_with_an_ellipsis() {
        assert_eq!(shorten("Family", 0), "Family");
        assert_eq!(shorten("Family", 6), "Family");
        assert_eq!(shorten("Family", 5), "Fami…");
        assert_eq!(shorten("ab cd", 4), "ab…");
        // 😀 is two UTF-16 code units: never split.
        assert_eq!(shorten("a😀b", 3), "a…");
        assert_eq!(shorten("a😀bc", 4), "a😀…");
        assert_eq!(shorten(&"x".repeat(200), 128).encode_utf16().count(), 128);
    }
}
