use std::sync::Mutex;

use botconf_panel::{CommandAnswer, DataSource, DataViewer};
use tokio_stream::StreamExt;
use wuphf_proto::connector as pb;
use wuphf_proto::connector::lifecycle_transport_server::LifecycleTransport;
use wuphf_runtime::lifecycle::{Attendance, GrpcLifecycleService};

use super::*;

/// What the owner was told.
type Told = Arc<Mutex<Vec<String>>>;

struct Fixture {
    control: Arc<Control>,
    service: GrpcLifecycleService,
    told: Told,
    /// Each exec: whether `restart.json` was written by then.
    execs: Arc<Mutex<Vec<bool>>>,
    state: tempfile::TempDir,
}

fn fixture_with(image: Option<Image>) -> Fixture {
    let state = tempfile::tempdir().unwrap();
    let lifecycle = Lifecycle::default();
    let told: Told = Arc::default();
    let announced = Arc::clone(&told);
    let announce: Announce = Arc::new(move |text| {
        announced.lock().unwrap().push(text);
        Box::pin(async {})
    });
    let execs: Arc<Mutex<Vec<bool>>> = Arc::default();
    let seen = Arc::clone(&execs);
    let pending = state.path().join(PENDING_FILE);
    let exec: Exec = Arc::new(move |_image| {
        seen.lock().unwrap().push(pending.exists());
        io::Error::other("exec refused in tests")
    });
    let control = Control::new(
        image,
        "0.6.0",
        lifecycle.clone(),
        Err("Updates are off in tests.".into()),
        state.path().to_owned(),
        announce,
    )
    .with_exec(
        exec,
        Timing {
            grace: Duration::ZERO,
            back_within: Duration::from_millis(300),
        },
    );
    Fixture {
        control: Arc::new(control),
        service: GrpcLifecycleService::new(lifecycle),
        told,
        execs,
        state,
    }
}

fn fixture() -> Fixture {
    fixture_with(Some(Image::capture().unwrap()))
}

async fn attend(
    service: &GrpcLifecycleService,
    binary: &str,
    part: &str,
    version: &str,
) -> Attendance {
    service
        .attend(tonic::Request::new(pb::AttendRequest {
            binary: binary.into(),
            version: version.into(),
            part: part.into(),
        }))
        .await
        .unwrap()
        .into_inner()
}

/// The owner's messages once there are `count`.
async fn told(told: &Told, count: usize) -> Vec<String> {
    for _ in 0..200 {
        if told.lock().unwrap().len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    told.lock().unwrap().clone()
}

async fn is_restart(stream: &mut Attendance) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(5), stream.next()).await,
        Ok(Some(Ok(pb::LifecycleSignal {
            body: Some(pb::lifecycle_signal::Body::Restart(_))
        })))
    )
}

#[tokio::test]
async fn a_restarted_part_is_reported_once_it_is_back() {
    let f = fixture();
    let mut telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    let _misc = attend(&f.service, "wuphf-misc", "misc", "0.6.0").await;

    let reply = f.control.restart(Target::parse("telegram")).unwrap();
    assert_eq!(
        reply,
        "🔄 Restarting telegram-main. You get a message once it is back."
    );
    assert!(is_restart(&mut telegram).await);
    drop(telegram);
    let _again = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;

    assert_eq!(
        told(&f.told, 1).await,
        ["🔄 Restarted.\n✅ Back: telegram-main 0.6.0."]
    );
    assert!(f.execs.lock().unwrap().is_empty(), "the core stays");
}

#[tokio::test]
async fn a_part_that_does_not_come_back_is_named() {
    let f = fixture();
    let _telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    f.control.restart(Target::parse("telegram")).unwrap();
    let told = told(&f.told, 1).await;
    assert_eq!(told.len(), 1);
    assert!(
        told[0].contains("⚠️ Not back within 0 s: telegram-main (wuphf-telegram)."),
        "{}",
        told[0]
    );
}

#[tokio::test]
async fn the_core_records_what_it_expects_before_it_execs() {
    let f = fixture();
    let mut misc = attend(&f.service, "wuphf-misc", "misc", "0.6.0").await;
    let reply = f.control.restart(Target::All).unwrap();
    assert_eq!(
        reply,
        "🔄 Restarting misc and the core. You get a message once they are back."
    );
    assert!(is_restart(&mut misc).await);
    let told = told(&f.told, 1).await;
    // The exec was refused here: the core says so and stays.
    assert_eq!(f.execs.lock().unwrap().as_slice(), [true]);
    assert!(told[0].starts_with("⚠️ The core could not restart (exec refused in tests)"));
    assert!(!f.state.path().join(PENDING_FILE).exists());
}

#[tokio::test]
async fn the_next_core_reports_the_restart_the_last_one_recorded() {
    let f = fixture();
    Pending {
        kind: Kind::Restart,
        requested_ms: now_ms(),
        after_seat: None,
        core: Some(Expected {
            part: CORE.into(),
            binary: "wuphf-server".into(),
            version: None,
        }),
        parts: vec![Expected {
            part: "misc".into(),
            binary: "wuphf-misc".into(),
            version: None,
        }],
    }
    .save(f.state.path())
    .unwrap();
    f.control.report_previous();
    assert!(!f.state.path().join(PENDING_FILE).exists());
    let _misc = attend(&f.service, "wuphf-misc", "misc", "0.6.0").await;
    assert_eq!(
        told(&f.told, 1).await,
        ["🔄 Restarted.\n✅ Back: core 0.6.0, misc 0.6.0."]
    );
}

#[tokio::test]
async fn an_update_names_what_is_still_on_an_older_version() {
    let f = fixture();
    Pending {
        kind: Kind::Update,
        requested_ms: now_ms(),
        after_seat: None,
        core: Some(Expected {
            part: CORE.into(),
            binary: "wuphf-server".into(),
            version: Some("0.7.0".into()),
        }),
        parts: vec![
            Expected {
                part: "misc".into(),
                binary: "wuphf-misc".into(),
                version: Some("0.7.0".into()),
            },
            Expected {
                part: "mine".into(),
                binary: "my-tool".into(),
                version: None,
            },
        ],
    }
    .save(f.state.path())
    .unwrap();
    let _misc = attend(&f.service, "wuphf-misc", "misc", "0.6.0").await;
    let _mine = attend(&f.service, "my-tool", "mine", "1.2.0").await;
    f.control.report_previous();
    assert_eq!(
        told(&f.told, 1).await,
        [
            "⬆️ Updated.\n✅ Back: mine 1.2.0.\n⚠️ Still on an older version: core (0.6.0), misc (0.6.0)."
        ]
    );
}

#[tokio::test]
async fn an_old_record_is_not_reported() {
    let f = fixture();
    Pending {
        kind: Kind::Restart,
        requested_ms: now_ms() - PENDING_TTL_MS - 1,
        after_seat: None,
        core: None,
        parts: Vec::new(),
    }
    .save(f.state.path())
    .unwrap();
    f.control.report_previous();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(f.told.lock().unwrap().is_empty());
    assert!(!f.state.path().join(PENDING_FILE).exists());
}

#[tokio::test]
async fn a_target_that_matches_nothing_says_what_runs() {
    let f = fixture();
    let _telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    assert_eq!(
        f.control.restart(Target::parse("instagram")),
        Err("No running part matches that. Running: core, telegram-main.".into())
    );
}

#[tokio::test]
async fn one_restart_at_a_time() {
    let f = fixture();
    let _telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    f.control.restart(Target::parse("telegram")).unwrap();
    assert_eq!(
        f.control.restart(Target::All),
        Err("A restart or update is already under way.".into())
    );
    told(&f.told, 1).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(f.control.restart(Target::parse("telegram")).is_ok());
}

#[tokio::test]
async fn a_core_that_did_not_record_its_start_restarts_only_parts() {
    let f = fixture_with(None);
    let _telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    assert!(
        f.control
            .restart(Target::All)
            .unwrap_err()
            .starts_with("The core cannot restart itself")
    );
    assert!(f.control.restart(Target::parse("telegram")).is_ok());
}

#[test]
fn binaries_in_the_store_or_a_read_only_folder_are_not_updated_here() {
    assert!(
        unwritable(Path::new("/nix/store/abc-wuphf/bin"))
            .unwrap()
            .contains("flake")
    );
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(unwritable(dir.path()), None);
    assert!(
        unwritable(&dir.path().join("missing"))
            .unwrap()
            .contains("cannot write its binaries")
    );
}

#[tokio::test]
async fn the_commands_open_the_update_page_and_restart() {
    let f = fixture();
    let _telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    let pages = ControlPages::new(Arc::clone(&f.control));
    let viewer = DataViewer::default();
    assert_eq!(
        pages.command(&viewer, "update").await,
        Some(Ok(CommandAnswer::Open("update".into())))
    );
    assert_eq!(
        pages.command(&viewer, "update!").await,
        Some(Err("Updates are off in tests.".into()))
    );
    assert!(matches!(
        pages.command(&viewer, "restart telegram").await,
        Some(Ok(CommandAnswer::Message(_)))
    ));
    assert_eq!(pages.command(&viewer, "status").await, None);
}

#[tokio::test]
async fn the_pages_show_what_runs_and_why_updates_are_off() {
    let f = fixture();
    let _telegram = attend(&f.service, "wuphf-telegram", "telegram-main", "0.6.0").await;
    let pages = ControlPages::new(Arc::clone(&f.control));
    let viewer = DataViewer::default();

    let update = pages.page(&viewer, "update").await.unwrap();
    assert_eq!(update.body.to_plain(), "Updates are off in tests.");
    assert!(update.actions.is_empty());

    let restart = pages.page(&viewer, "restart").await.unwrap();
    let body = restart.body.to_plain();
    assert!(
        body.starts_with("core · 0.6.0\ntelegram-main · wuphf-telegram 0.6.0 · up "),
        "{body}"
    );
    let ids: Vec<&str> = restart
        .actions
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    assert_eq!(ids, ["all", "one"]);
    let botconf_panel::DataActionKind::Choose { options, .. } = &restart.actions[1].kind else {
        panic!("a choice of parts");
    };
    let choices: Vec<&str> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(choices, ["core", "telegram-main"]);
}

#[test]
fn the_record_leaves_out_the_seat_which_a_new_core_does_not_share() {
    let state = tempfile::tempdir().unwrap();
    let pending = Pending {
        kind: Kind::Update,
        requested_ms: 7,
        after_seat: Some(3),
        core: None,
        parts: vec![Expected {
            part: "misc".into(),
            binary: "wuphf-misc".into(),
            version: Some("0.7.0".into()),
        }],
    };
    pending.save(state.path()).unwrap();
    let read: Pending =
        serde_json::from_slice(&std::fs::read(state.path().join(PENDING_FILE)).unwrap()).unwrap();
    assert_eq!(
        read,
        Pending {
            after_seat: None,
            ..pending
        }
    );
}
