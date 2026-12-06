// Package process holds this process as it was started and replaces it with
// a fresh run of its binary (plan 102: /restart and /update).
//
// Capture runs first thing in main, before a config or env file is read.
// Exec then starts the binary at the same path again, in the same process
// (same PID, so systemd, Docker and a shell see no exit), with exactly what
// the first run was given:
//
//   - the executable's path as it was at start: after an update renamed a
//     new binary over it, the path names the new one;
//   - argv, argv[0] included;
//   - the environment as captured, not as the process holds it by then;
//   - the working directory;
//   - the standard streams (the journal's socket, a terminal).
//
// Every other descriptor is closed across the exec, so a lock held now does
// not stop the next run from taking it. The kernel resets every signal
// handler.
package process

import (
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"syscall"
)

// Image is what this process was started with.
type Image struct {
	executable string
	argv       []string
	env        []string
	cwd        string
}

// Capture is this process as it is now: call it first thing in main.
func Capture() (*Image, error) {
	executable, err := os.Executable()
	if err != nil {
		return nil, err
	}
	cwd, err := os.Getwd()
	if err != nil {
		return nil, err
	}
	return &Image{
		executable: executable,
		argv:       slices.Clone(os.Args),
		env:        os.Environ(),
		cwd:        cwd,
	}, nil
}

// Executable is the binary's path, as it was at start.
func (i *Image) Executable() string { return i.executable }

// Binary is the binary's file name ("wuphf-telegram").
func (i *Image) Binary() string { return filepath.Base(i.executable) }

// Exec replaces this process with a fresh run of the binary. It returns only
// when that failed, and the process keeps running; by then descriptors are
// marked close-on-exec (harmless while it runs) and the working directory is
// the captured one again.
func (i *Image) Exec() error {
	if err := closeOnExecFrom(3); err != nil {
		return err
	}
	if err := os.Chdir(i.cwd); err != nil {
		return err
	}
	return syscall.Exec(i.executable, i.argv, i.env)
}

// sysCloseRange is close_range(2): 436 on every architecture wuphf ships
// (the generic syscall table and x86_64 agree); syscall has no name for it.
const sysCloseRange = 436

// closeRangeCloexec is CLOSE_RANGE_CLOEXEC.
const closeRangeCloexec = 1 << 2

// closeOnExecFrom marks every descriptor from first up close-on-exec. Go
// opens its own that way already; this catches one a C library or a raw
// syscall opened without it.
func closeOnExecFrom(first int) error {
	if _, _, errno := syscall.Syscall(sysCloseRange, uintptr(first), uintptr(^uint32(0)), closeRangeCloexec); errno == 0 {
		return nil
	}
	// Kernels before 5.11 lack CLOSE_RANGE_CLOEXEC: mark each one. Read
	// first, so the listing's own descriptor is closed by the time they are
	// marked.
	entries, err := os.ReadDir("/proc/self/fd")
	if err != nil {
		return err
	}
	for _, entry := range entries {
		fd, err := strconv.Atoi(entry.Name())
		if err != nil || fd < first {
			continue
		}
		syscall.CloseOnExec(fd)
	}
	return nil
}
