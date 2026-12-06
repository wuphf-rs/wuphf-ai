package process

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
)

// probe names the child's scratch directory; unset in an ordinary run.
const probe = "WUPHF_PROCESS_PROBE"

// TestProbeChild is the child's two runs: the first captures its image,
// changes what an exec must not carry over (a variable set, the working
// directory, a descriptor without close-on-exec) and execs; the second
// reports what it was given. Ordinary runs return at once.
func TestProbeChild(t *testing.T) {
	dir := os.Getenv(probe)
	if dir == "" {
		return
	}
	first := filepath.Join(dir, "first")
	if _, err := os.Stat(first); err != nil {
		image, err := Capture()
		if err != nil {
			t.Fatal(err)
		}
		// syscall.Open does not add O_CLOEXEC, so this one would survive.
		fd, err := syscall.Open(filepath.Join(dir, "marker"), syscall.O_CREAT|syscall.O_WRONLY, 0o600)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(first, fmt.Appendf(nil, "%d\n%d\n", os.Getpid(), fd), 0o600); err != nil {
			t.Fatal(err)
		}
		t.Setenv("WUPHF_PROCESS_LATE", "set after the capture")
		elsewhere := filepath.Join(dir, "elsewhere")
		if err := os.Mkdir(elsewhere, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.Chdir(elsewhere); err != nil {
			t.Fatal(err)
		}
		err = image.Exec()
		_ = os.WriteFile(filepath.Join(dir, "error"), []byte(err.Error()), 0o600)
		os.Exit(1)
	}
	recorded, err := os.ReadFile(first)
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Split(strings.TrimSpace(string(recorded)), "\n")
	target, _ := os.Readlink("/proc/self/fd/" + lines[1])
	cwd, _ := os.Getwd()
	_, late := os.LookupEnv("WUPHF_PROCESS_LATE")
	report := []string{
		"pid_same=" + strconv.FormatBool(lines[0] == strconv.Itoa(os.Getpid())),
		"argv0=" + os.Args[0],
		"args=" + strings.Join(os.Args[1:], " "),
		"kept=" + os.Getenv("WUPHF_PROCESS_KEPT"),
		"late=" + strconv.FormatBool(late),
		"cwd=" + cwd,
		"leaked=" + strconv.FormatBool(strings.HasSuffix(target, "marker")),
	}
	if err := os.WriteFile(filepath.Join(dir, "report"), []byte(strings.Join(report, "\n")), 0o600); err != nil {
		t.Fatal(err)
	}
	os.Exit(0)
}

func TestExecRunsTheBinaryAgainWithWhatItWasStartedWith(t *testing.T) {
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	args := []string{"-test.run=^TestProbeChild$", "-test.count=1"}
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	cmd := &exec.Cmd{
		Path: self,
		Args: append([]string{"probe-argv0"}, args...),
		Dir:  dir,
		Env: append(withoutLate(os.Environ()),
			probe+"="+dir,
			"WUPHF_PROCESS_KEPT=from the start"),
	}
	if out, err := cmd.CombinedOutput(); err != nil {
		failure, _ := os.ReadFile(filepath.Join(dir, "error"))
		t.Fatalf("child failed: %v %s\n%s", err, failure, out)
	}
	report, err := os.ReadFile(filepath.Join(dir, "report"))
	if err != nil {
		t.Fatal(err)
	}
	want := strings.Join([]string{
		"pid_same=true",
		"argv0=probe-argv0",
		"args=" + strings.Join(args, " "),
		"kept=from the start",
		"late=false",
		"cwd=" + dir,
		"leaked=false",
	}, "\n")
	if string(report) != want {
		t.Fatalf("report:\n%s\nwant:\n%s", report, want)
	}
}

func TestAMissingBinaryFailsAndLeavesTheProcessRunning(t *testing.T) {
	image, err := Capture()
	if err != nil {
		t.Fatal(err)
	}
	image.executable = "/nonexistent/wuphf-gone"
	if err := image.Exec(); err == nil || !os.IsNotExist(err) {
		t.Fatalf("Exec = %v, want not found", err)
	}
	if image.Binary() != "wuphf-gone" {
		t.Fatalf("Binary = %q", image.Binary())
	}
}

func withoutLate(env []string) []string {
	kept := env[:0:0]
	for _, entry := range env {
		if !strings.HasPrefix(entry, "WUPHF_PROCESS_LATE=") {
			kept = append(kept, entry)
		}
	}
	return kept
}
