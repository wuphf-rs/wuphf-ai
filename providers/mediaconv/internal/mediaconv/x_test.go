package mediaconv

import (
	"bytes"
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestGIFArgsBuildAPaletteAndLoop(t *testing.T) {
	args := strings.Join(gifArgs("in.mp4", "out.gif", gifStep{edge: 480, fps: 15}), " ")
	for _, want := range []string{"fps=15", "min(480,iw)", "palettegen", "paletteuse", "-loop 0", "-an"} {
		if !strings.Contains(args, want) {
			t.Errorf("gif args %q lack %q", args, want)
		}
	}
	if !slices.Contains(m4aArgs("in.ogg", "out.m4a"), "aac") {
		t.Error("m4a args must encode AAC")
	}
}

// renderInput renders a test input with ffmpeg's lavfi sources.
func renderInput(t *testing.T, name string, args ...string) []byte {
	t.Helper()
	path := filepath.Join(t.TempDir(), name)
	full := append([]string{"-hide_banner", "-loglevel", "error", "-y"}, append(args, path)...)
	if out, err := exec.Command("ffmpeg", full...).CombinedOutput(); err != nil {
		t.Skipf("cannot make the test input (%v): %s", err, out)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func probeCodecs(t *testing.T, data []byte, ext string) []string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "out"+ext)
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	out, err := exec.Command("ffprobe", "-v", "error", "-show_entries", "stream=codec_name", "-of", "default=nw=1:nk=1", path).Output()
	if err != nil {
		t.Fatal(err)
	}
	return strings.Fields(string(out))
}

func TestToM4AMakesAAC(t *testing.T) {
	requireTool(t, "ffmpeg")
	requireTool(t, "ffprobe")
	ogg := renderInput(t, "voice.ogg", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-c:a", "libopus")
	m4a, err := ToM4A(context.Background(), ogg, ".ogg")
	if err != nil {
		t.Fatal(err)
	}
	if codecs := probeCodecs(t, m4a, ".m4a"); !slices.Equal(codecs, []string{"aac"}) {
		t.Fatalf("codecs %v, want only aac", codecs)
	}
}

func TestToGIFMakesALoopingGIFWithinXsLimit(t *testing.T) {
	requireTool(t, "ffmpeg")
	mp4 := renderInput(t, "anim.mp4", "-f", "lavfi", "-i", "testsrc=size=640x360:rate=25:duration=2", "-pix_fmt", "yuv420p")
	gif, err := ToGIF(context.Background(), mp4, ".mp4")
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.HasPrefix(gif, []byte("GIF89a")) {
		t.Fatalf("not a GIF: % x", gif[:min(6, len(gif))])
	}
	// NETSCAPE2.0 is the application extension that makes a GIF loop.
	if !bytes.Contains(gif, []byte("NETSCAPE2.0")) || len(gif) > XMaxGIFBytes {
		t.Fatalf("GIF of %d bytes does not loop or is too large", len(gif))
	}
}
