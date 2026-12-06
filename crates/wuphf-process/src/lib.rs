//! This process as it was started, and replacing it with a fresh run of its
//! binary (plan 102: `/restart` and `/update`).
//!
//! [`Image::capture`] runs first thing in `main`, before a config or env file
//! is read. [`Image::exec`] then starts the binary at the same path again, in
//! the same process (same PID, so systemd, Docker and a shell see no exit),
//! with exactly what the first run was given:
//!
//! - the executable's path as it was at start: after an update renamed a new
//!   binary over it, the path names the new one (`/proc/self/exe` would name
//!   the deleted old file);
//! - argv, argv[0] included;
//! - the environment as captured, not as the process holds it by then;
//! - the working directory;
//! - the standard streams (the journal's socket, a terminal).
//!
//! Every other descriptor is closed across the exec, so a lock held now (a
//! session's `flock`) does not stop the next run from taking it. Rust's exec
//! also empties the signal mask and restores `SIGPIPE`, and the kernel resets
//! every handler.

use std::ffi::OsString;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What this process was started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    executable: PathBuf,
    argv: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    cwd: PathBuf,
}

impl Image {
    /// This process as it is now: call it first thing in `main`.
    pub fn capture() -> io::Result<Self> {
        Ok(Self {
            executable: std::env::current_exe()?,
            argv: std::env::args_os().collect(),
            env: std::env::vars_os().collect(),
            cwd: std::env::current_dir()?,
        })
    }

    /// The binary's path, as it was at start.
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// The binary's file name (`wuphf-server`).
    pub fn binary(&self) -> String {
        self.executable
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Replaces this process with a fresh run of the binary. It returns only
    /// when that failed, and the process keeps running; by then descriptors
    /// are marked close-on-exec (harmless while it runs) and the working
    /// directory is the captured one again.
    pub fn exec(&self) -> io::Error {
        if let Err(error) = close_on_exec_from(3) {
            return error;
        }
        let mut command = Command::new(&self.executable);
        if let Some((argv0, args)) = self.argv.split_first() {
            command.arg0(argv0).args(args);
        }
        command
            .env_clear()
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .current_dir(&self.cwd);
        command.exec()
    }
}

/// Marks every descriptor from `first` up close-on-exec. Rust and Go open
/// theirs that way already; this catches one a C library opened without it.
fn close_on_exec_from(first: libc::c_int) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: close_range only changes descriptor flags.
        let marked = unsafe {
            libc::syscall(
                libc::SYS_close_range,
                first as libc::c_uint,
                libc::c_uint::MAX,
                libc::CLOSE_RANGE_CLOEXEC as libc::c_uint,
            )
        };
        if marked == 0 {
            return Ok(());
        }
        // Kernels before 5.11 lack CLOSE_RANGE_CLOEXEC: mark each one.
    }
    let listing = if Path::new("/proc/self/fd").is_dir() {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    // Collected first, so the listing's own descriptor is closed by the time
    // they are marked (it then fails with EBADF, ignored).
    let open: Vec<libc::c_int> = std::fs::read_dir(listing)?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd >= first)
        .collect();
    for fd in open {
        // SAFETY: fcntl on a descriptor number only reads and sets its flags.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_is_this_process() {
        let image = Image::capture().unwrap();
        assert_eq!(image.executable(), std::env::current_exe().unwrap());
        assert_eq!(image.argv, std::env::args_os().collect::<Vec<_>>());
        assert_eq!(image.cwd, std::env::current_dir().unwrap());
        assert!(!image.binary().is_empty());
    }

    #[test]
    fn a_missing_binary_fails_and_leaves_the_process_running() {
        let mut image = Image::capture().unwrap();
        image.executable = PathBuf::from("/nonexistent/wuphf-gone");
        let error = image.exec();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
