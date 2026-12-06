//! `Image::exec` end to end: this test binary runs itself as a child, which
//! captures its image, then changes what a later exec must not carry over (a
//! variable set, the working directory, a descriptor without close-on-exec)
//! and execs. The second run reports what it was given.

use std::fs;
use std::os::fd::IntoRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use wuphf_process::Image;

/// Names the child's scratch directory; unset in an ordinary test run.
const PROBE: &str = "WUPHF_PROCESS_PROBE";

/// The child's two runs. Ordinary runs return at once.
#[test]
fn probe_child() {
    let Some(dir) = std::env::var_os(PROBE) else {
        return;
    };
    let dir = Path::new(&dir);
    let first = dir.join("first");
    if !first.exists() {
        let image = Image::capture().unwrap();
        // A descriptor that would survive an exec on its own.
        let marker = dir.join("marker");
        let fd = fs::File::create(&marker).unwrap().into_raw_fd();
        // SAFETY: clears close-on-exec on a descriptor this test owns.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
        }
        fs::write(&first, format!("{}\n{fd}\n", std::process::id())).unwrap();
        // SAFETY: the child runs this one test on one thread.
        unsafe { std::env::set_var("WUPHF_PROCESS_LATE", "set after the capture") };
        let elsewhere = dir.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::env::set_current_dir(&elsewhere).unwrap();
        let error = image.exec();
        fs::write(dir.join("error"), error.to_string()).unwrap();
        std::process::exit(1);
    }
    let recorded = fs::read_to_string(&first).unwrap();
    let mut lines = recorded.lines();
    let pid = lines.next().unwrap();
    let fd = lines.next().unwrap();
    let leaked =
        fs::read_link(format!("/proc/self/fd/{fd}")).is_ok_and(|target| target.ends_with("marker"));
    let argv: Vec<String> = std::env::args().collect();
    let report = [
        format!("pid_same={}", pid == std::process::id().to_string()),
        format!("argv0={}", argv[0]),
        format!("args={}", argv[1..].join(" ")),
        format!(
            "kept={}",
            std::env::var("WUPHF_PROCESS_KEPT").unwrap_or_default()
        ),
        format!("late={}", std::env::var_os("WUPHF_PROCESS_LATE").is_some()),
        format!("cwd={}", std::env::current_dir().unwrap().display()),
        format!("leaked={leaked}"),
    ];
    fs::write(dir.join("report"), report.join("\n")).unwrap();
    std::process::exit(0);
}

#[test]
fn exec_runs_the_binary_again_with_what_it_was_started_with() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let args = ["probe_child", "--exact", "--nocapture", "--test-threads=1"];
    let status = Command::new(std::env::current_exe().unwrap())
        .arg0("probe-argv0")
        .args(args)
        .env(PROBE, &dir)
        .env("WUPHF_PROCESS_KEPT", "from the start")
        .env_remove("WUPHF_PROCESS_LATE")
        .current_dir(&dir)
        .status()
        .unwrap();
    let error = fs::read_to_string(dir.join("error")).unwrap_or_default();
    assert!(status.success(), "child failed: {status} {error}");
    let report = fs::read_to_string(dir.join("report")).unwrap();
    let report: Vec<&str> = report.lines().collect();
    assert_eq!(
        report,
        [
            "pid_same=true",
            "argv0=probe-argv0",
            &format!("args={}", args.join(" ")),
            "kept=from the start",
            "late=false",
            &format!("cwd={}", dir.display()),
            "leaked=false",
        ]
    );
}
