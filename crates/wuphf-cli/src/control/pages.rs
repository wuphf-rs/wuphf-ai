//! The panel's update and restart pages, and the panel commands behind
//! `/update` and `/restart` (plan 102). Only owners reach them: the settings
//! service checks every viewer.
//!
//! | Panel args | Does |
//! |---|---|
//! | `update` | opens the update page: installed vs newest, ⬆️ Install |
//! | `update!` | installs at once |
//! | `restart [part]` | restarts every part, or the ones matching |

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use botconf_panel::{
    ActOutcome, CommandAnswer, DataAction, DataActionKind, DataChoice, DataInput, DataPage,
    DataSource, DataViewer, Text,
};
use wuphf_runtime::lifecycle::Target;
use wuphf_runtime::owner_send::now_ms;
use wuphf_update::PlanOptions;

use super::{CORE, Control, releases};
use crate::update::describe;

/// The update page's route, and the command word.
pub(crate) const UPDATE: &str = "update";
/// The restart page's route, and the command word.
pub(crate) const RESTART: &str = "restart";

const INSTALL: &str = "install";
const ALL: &str = "all";
const ONE: &str = "one";

type Page<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;
type Maybe<'a, T> = Pin<Box<dyn Future<Output = Option<T>> + Send + 'a>>;

/// Whether `route` is one of these pages'.
pub(crate) fn is_control_route(route: &str) -> bool {
    route == UPDATE || route == RESTART
}

/// The pages over a [`Control`].
pub(crate) struct ControlPages {
    control: Arc<Control>,
}

impl ControlPages {
    pub(crate) fn new(control: Arc<Control>) -> Self {
        Self { control }
    }

    async fn update_page(&self) -> DataPage {
        let page = |body: String, actions: Vec<DataAction>| DataPage {
            title: "⬆️ Updates".into(),
            body: Text::plain(body),
            actions,
            back: Some(String::new()),
            ..DataPage::default()
        };
        let updater = match self.control.updater() {
            Ok(updater) => updater,
            Err(reason) => return page(reason, Vec::new()),
        };
        let plan = match updater.plan(&PlanOptions::default()).await {
            Ok(plan) => plan,
            Err(error) => return page(format!("Could not check for updates: {error}"), Vec::new()),
        };
        let mut body = describe(&plan, updater.installer().install_dir());
        let mut actions = Vec::new();
        if plan.has_updates() {
            body.push_str("\nEvery part restarts after the install.");
            actions.push(DataAction {
                id: INSTALL.into(),
                label: format!("⬆️ Install {}", releases(&plan)),
                kind: DataActionKind::Confirm {
                    prompt: format!("Install {} and restart every part?", releases(&plan)),
                },
            });
        }
        page(body, actions)
    }

    fn restart_page(&self) -> DataPage {
        let now = now_ms();
        let attendees = self.control.lifecycle().attendees();
        let mut body = format!("core · {}\n", self.control.version());
        for attendee in &attendees {
            body.push_str(&format!(
                "{} · {} {} · up {}\n",
                attendee.part,
                attendee.binary,
                attendee.version,
                uptime(now - attendee.since_ms)
            ));
        }
        body.push_str("\nA part not listed does not take restarts from the core (older than 0.6): restart it by hand.");
        let mut options = vec![DataChoice {
            id: CORE.into(),
            label: "core".into(),
        }];
        options.extend(attendees.iter().map(|attendee| DataChoice {
            id: attendee.part.clone(),
            label: format!("{} ({})", attendee.part, attendee.binary),
        }));
        DataPage {
            title: "🔄 Restart".into(),
            body: Text::plain(body),
            actions: vec![
                DataAction {
                    id: ALL.into(),
                    label: "🔄 Restart everything".into(),
                    kind: DataActionKind::Confirm {
                        prompt: "Restart every part and the core?".into(),
                    },
                },
                DataAction {
                    id: ONE.into(),
                    label: "🔄 Restart one…".into(),
                    kind: DataActionKind::Choose {
                        prompt: "Which part?".into(),
                        options,
                    },
                },
            ],
            back: Some(String::new()),
            ..DataPage::default()
        }
    }
}

/// `3 h`, `12 min`, `40 s`.
fn uptime(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86400),
    }
}

fn message(text: String) -> ActOutcome {
    ActOutcome::Message(Text::plain(text))
}

impl DataSource for ControlPages {
    fn page<'a>(&'a self, _viewer: &'a DataViewer, route: &'a str) -> Page<'a, DataPage> {
        Box::pin(async move {
            match route {
                UPDATE => Ok(self.update_page().await),
                RESTART => Ok(self.restart_page()),
                _ => Err("no such page".into()),
            }
        })
    }

    fn act<'a>(
        &'a self,
        _viewer: &'a DataViewer,
        route: &'a str,
        action: &'a str,
        input: Option<DataInput>,
    ) -> Page<'a, ActOutcome> {
        Box::pin(async move {
            let done = match (route, action, input) {
                (UPDATE, INSTALL, _) => self.control.update_now().await,
                (RESTART, ALL, _) => self.control.restart(Target::All),
                (RESTART, ONE, Some(DataInput::Choice(part))) => {
                    self.control.restart(Target::Part(part))
                }
                _ => return Err("this action is not offered here".into()),
            };
            done.map(message)
        })
    }

    fn command<'a>(
        &'a self,
        _viewer: &'a DataViewer,
        args: &'a str,
    ) -> Maybe<'a, Result<CommandAnswer, String>> {
        Box::pin(async move {
            let (word, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            let reply = match word.to_lowercase().as_str() {
                UPDATE => return Some(Ok(CommandAnswer::Open(UPDATE.into()))),
                "update!" => self.control.update_now().await,
                "restart" | "restart!" => self.control.restart(Target::parse(rest)),
                _ => return None,
            };
            Some(reply.map(|text| CommandAnswer::Message(Text::plain(text))))
        })
    }
}
