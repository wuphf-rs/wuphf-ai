package mediaconv

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestStillVideoArgsCutTheClip(t *testing.T) {
	t.Parallel()
	args := stillVideoArgs("img", "aud", "out.mp4", 12_345, 15_000)
	if !slices.Contains(args, "12.345") || !slices.Contains(args, "15.000") {
		t.Fatalf("args %q do not start at 12.345 s for 15 s", args)
	}
	// An open length is capped.
	args = stillVideoArgs("img", "aud", "out.mp4", 0, 0)
	if at := slices.Index(args, "-t"); at < 0 || args[at+1] != "90" {
		t.Fatalf("args %q do not cap an open clip at 90 s", args)
	}
}

// TestStillVideoEncodesAPlayableMP4 makes an image and a tone with ffmpeg,
// then checks the still video is H.264 and AAC of the clip's length.
func TestStillVideoEncodesAPlayableMP4(t *testing.T) {
	requireTool(t, "ffmpeg")
	requireTool(t, "ffprobe")
	dir := t.TempDir()
	image, audio := filepath.Join(dir, "in.png"), filepath.Join(dir, "in.m4a")
	for _, args := range [][]string{
		{"-f", "lavfi", "-i", "color=c=red:s=101x51", "-frames:v", "1", image},
		{"-f", "lavfi", "-i", "sine=frequency=440:duration=5", "-c:a", "aac", audio},
	} {
		if out, err := exec.Command("ffmpeg", append([]string{"-hide_banner", "-loglevel", "error", "-y"}, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("make test input: %v: %s", err, out)
		}
	}
	imageBytes, _ := os.ReadFile(image)
	audioBytes, _ := os.ReadFile(audio)

	video, err := StillVideo(context.Background(), imageBytes, audioBytes, 1_000, 2_000)
	if err != nil {
		t.Fatal(err)
	}
	output := filepath.Join(dir, "out.mp4")
	if err := os.WriteFile(output, video, 0o600); err != nil {
		t.Fatal(err)
	}
	probe, err := exec.Command("ffprobe", "-v", "error",
		"-show_entries", "stream=codec_name:format=duration", "-of", "default=nw=1:nk=1", output).Output()
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Fields(string(probe))
	if !slices.Contains(lines, "h264") || !slices.Contains(lines, "aac") {
		t.Fatalf("streams %q, want h264 and aac", lines)
	}
	duration := lines[len(lines)-1]
	if !strings.HasPrefix(duration, "2.") && !strings.HasPrefix(duration, "1.9") {
		t.Fatalf("duration %s, want about 2 s", duration)
	}
}
