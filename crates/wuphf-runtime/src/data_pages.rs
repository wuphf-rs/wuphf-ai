//! The core's data pages in the settings panel: the Health page at the root,
//! and sections that own their routes (the post pages, plan 084; the update
//! and restart pages, plan 102). A section can add an entry to the root page,
//! open the panel on one of its pages, and take panel commands
//! (`/<panel> update`, which the Telegram connector also offers as
//! `/update`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use botconf_panel::{
    ActOutcome, CommandAnswer, Context, DataInput, DataItem, DataPage, DataSource, DataViewer,
};

type Page<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;
type Maybe<'a, T> = Pin<Box<dyn Future<Output = Option<T>> + Send + 'a>>;

/// The root route: the Health page.
const ROOT: &str = "";

/// Pages that own a set of routes.
pub struct Section {
    owns: fn(&str) -> bool,
    source: Arc<dyn DataSource>,
    entry: Option<DataItem>,
}

impl Section {
    /// `source` serves every route `owns` accepts.
    pub fn new(owns: fn(&str) -> bool, source: Arc<dyn DataSource>) -> Self {
        Self {
            owns,
            source,
            entry: None,
        }
    }

    /// A button on the root page opening `route`.
    pub fn with_entry(mut self, label: impl Into<String>, route: impl Into<String>) -> Self {
        self.entry = Some(DataItem {
            label: label.into(),
            route: route.into(),
        });
        self
    }
}

/// The root's pages and the sections'.
pub struct DataPages {
    root: Arc<dyn DataSource>,
    sections: Vec<Section>,
}

impl DataPages {
    /// `root` serves every route no section owns, the root among them.
    pub fn new(root: Arc<dyn DataSource>) -> Self {
        Self {
            root,
            sections: Vec::new(),
        }
    }

    pub fn with(mut self, section: Section) -> Self {
        self.sections.push(section);
        self
    }

    /// The pages as the settings server takes a data source.
    pub fn shared(self) -> Arc<dyn DataSource> {
        Arc::new(self)
    }

    fn source(&self, route: &str) -> &Arc<dyn DataSource> {
        self.sections
            .iter()
            .find(|section| route != ROOT && (section.owns)(route))
            .map_or(&self.root, |section| &section.source)
    }
}

impl DataSource for DataPages {
    fn page<'a>(&'a self, viewer: &'a DataViewer, route: &'a str) -> Page<'a, DataPage> {
        Box::pin(async move {
            let mut page = self.source(route).page(viewer, route).await?;
            if route == ROOT {
                page.items.extend(
                    self.sections
                        .iter()
                        .filter_map(|section| section.entry.clone()),
                );
            }
            Ok(page)
        })
    }

    fn act<'a>(
        &'a self,
        viewer: &'a DataViewer,
        route: &'a str,
        action: &'a str,
        input: Option<DataInput>,
    ) -> Page<'a, ActOutcome> {
        self.source(route).act(viewer, route, action, input)
    }

    fn open<'a>(&'a self, viewer: &'a DataViewer, context: &'a Context) -> Maybe<'a, String> {
        Box::pin(async move {
            for section in &self.sections {
                if let Some(route) = section.source.open(viewer, context).await {
                    return Some(route);
                }
            }
            None
        })
    }

    fn command<'a>(
        &'a self,
        viewer: &'a DataViewer,
        args: &'a str,
    ) -> Maybe<'a, Result<CommandAnswer, String>> {
        Box::pin(async move {
            for section in &self.sections {
                if let Some(answer) = section.source.command(viewer, args).await {
                    return Some(answer);
                }
            }
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use botconf_panel::Text;

    /// A page titled after its source and route; takes the command `name`.
    struct Named(&'static str);

    impl DataSource for Named {
        fn page<'a>(&'a self, _viewer: &'a DataViewer, route: &'a str) -> Page<'a, DataPage> {
            Box::pin(async move {
                Ok(DataPage {
                    title: format!("{}:{route}", self.0),
                    items: vec![DataItem {
                        label: "own".into(),
                        route: "own".into(),
                    }],
                    ..DataPage::default()
                })
            })
        }

        fn act<'a>(
            &'a self,
            _viewer: &'a DataViewer,
            route: &'a str,
            action: &'a str,
            _input: Option<DataInput>,
        ) -> Page<'a, ActOutcome> {
            Box::pin(async move {
                Ok(ActOutcome::Message(Text::plain(format!(
                    "{}:{route}:{action}",
                    self.0
                ))))
            })
        }

        fn command<'a>(
            &'a self,
            _viewer: &'a DataViewer,
            args: &'a str,
        ) -> Maybe<'a, Result<CommandAnswer, String>> {
            Box::pin(async move {
                (args == self.0).then(|| Ok(CommandAnswer::Open(format!("{}/page", self.0))))
            })
        }
    }

    fn pages() -> DataPages {
        DataPages::new(Arc::new(Named("health")))
            .with(Section::new(
                |route| route.starts_with("post/"),
                Arc::new(Named("posts")),
            ))
            .with(
                Section::new(
                    |route| route.starts_with("update"),
                    Arc::new(Named("update")),
                )
                .with_entry("⬆️ Updates", "update"),
            )
    }

    #[tokio::test]
    async fn each_route_goes_to_the_section_that_owns_it() {
        let pages = pages();
        let viewer = DataViewer::default();
        for (route, title) in [
            ("post/1", "posts:post/1"),
            ("update", "update:update"),
            ("problem/x", "health:problem/x"),
        ] {
            assert_eq!(pages.page(&viewer, route).await.unwrap().title, title);
        }
        let ran = pages.act(&viewer, "update", "install", None).await.unwrap();
        assert_eq!(
            ran,
            ActOutcome::Message(Text::plain("update:update:install"))
        );
    }

    #[tokio::test]
    async fn the_root_page_lists_the_sections_entries() {
        let root = pages().page(&DataViewer::default(), "").await.unwrap();
        assert_eq!(root.title, "health:");
        let labels: Vec<&str> = root.items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["own", "⬆️ Updates"]);
    }

    #[tokio::test]
    async fn a_command_goes_to_the_section_that_takes_it() {
        let pages = pages();
        let viewer = DataViewer::default();
        assert_eq!(
            pages.command(&viewer, "update").await,
            Some(Ok(CommandAnswer::Open("update/page".into())))
        );
        assert_eq!(pages.command(&viewer, "nothing").await, None);
    }
}
