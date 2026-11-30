package mediaconv

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// makeInput renders a test input with ffmpeg into dir/name.
func makeInput(t *testing.T, dir, name string, args ...string) []byte {
	t.Helper()
	path := filepath.Join(dir, name)
	full := append([]string{"-hide_banner", "-loglevel", "error", "-y"}, args...)
	if out, err := exec.Command("ffmpeg", append(full, path)...).CombinedOutput(); err != nil {
		t.Fatalf("make %s: %v: %s", name, err, out)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

// probe reports a WebP's or JPEG's width, height and frame count as ffprobe
// and ImageMagick see them.
func probeSize(t *testing.T, data []byte, ext string) string {
	t.Helper()
	tool, err := imageMagickTool()
	if err != nil {
		t.Skip(err)
	}
	path := filepath.Join(t.TempDir(), "probe"+ext)
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	identify := []string{"identify", "-format", "%wx%h\n", path}
	if tool == "convert" {
		identify = identify[1:]
		tool = "identify"
	} else {
		tool = "magick"
	}
	out, err := exec.Command(tool, identify...).Output()
	if err != nil {
		t.Fatalf("identify: %v", err)
	}
	return strings.TrimSpace(string(out))
}

func TestAStaticStickerIsSquaredIntoThePack(t *testing.T) {
	requireTool(t, "ffmpeg")
	dir := t.TempDir()
	// A Telegram static sticker: a WebP 512 wide, less tall.
	src := makeInput(t, dir, "in.webp", "-f", "lavfi", "-i", "color=c=red@0.5:s=512x300,format=rgba", "-frames:v", "1", "-c:v", "libwebp")
	webp, animated, err := PackSticker(context.Background(), src, ".webp")
	if err != nil {
		t.Fatal(err)
	}
	if animated || len(webp) > packStaticMaxBytes {
		t.Fatalf("animated = %v, %d bytes", animated, len(webp))
	}
	if size := probeSize(t, webp, ".webp"); size != "512x512" {
		t.Fatalf("size = %q, want 512x512", size)
	}
}

func TestAVideoStickerBecomesAnAnimatedSquareWebP(t *testing.T) {
	requireTool(t, "ffmpeg")
	dir := t.TempDir()
	// A Telegram video sticker: VP9 with alpha, 2 s.
	src := makeInput(t, dir, "in.webm", "-f", "lavfi", "-i", "testsrc=s=512x400:d=2:r=30,format=yuva420p",
		"-c:v", "libvpx-vp9", "-b:v", "300k")
	webp, animated, err := PackSticker(context.Background(), src, ".webm")
	if err != nil {
		t.Fatal(err)
	}
	if !animated || len(webp) > packAnimatedMaxBytes {
		t.Fatalf("animated = %v, %d bytes", animated, len(webp))
	}
	frames := strings.Split(probeSize(t, webp, ".webp"), "\n")
	if len(frames) < 2 || frames[0] != "512x512" {
		t.Fatalf("frames = %q, want several of 512x512", frames)
	}

	cover, err := PackCover(context.Background(), webp)
	if err != nil {
		t.Fatal(err)
	}
	if size := probeSize(t, cover, ".webp"); size != "96x96" {
		t.Fatalf("cover = %q, want one 96x96 frame", size)
	}
	thumbnail, err := PackThumbnail(context.Background(), webp)
	if err != nil {
		t.Fatal(err)
	}
	if size := probeSize(t, thumbnail, ".jpg"); size != "252x252" {
		t.Fatalf("thumbnail = %q, want 252x252", size)
	}
	if len(thumbnail) < 3 || thumbnail[0] != 0xFF || thumbnail[1] != 0xD8 {
		t.Fatal("the thumbnail is not a JPEG")
	}
}

func TestPackArgsStepDown(t *testing.T) {
	t.Parallel()
	args := strings.Join(packArgs("in.webm", "out.webp", ".webm", true, packAnimatedSteps[len(packAnimatedSteps)-1]), " ")
	for _, want := range []string{"-c:v libvpx-vp9 -i in.webm", "fps=10", "-quality 10", "libwebp_anim"} {
		if !strings.Contains(args, want) {
			t.Fatalf("args %q lack %q", args, want)
		}
	}
	if args := strings.Join(packArgs("in.png", "out.webp", ".png", false, packStaticSteps[0]), " "); strings.Contains(args, "libvpx") || !strings.Contains(args, "-frames:v 1") {
		t.Fatalf("static args %q", args)
	}
}
