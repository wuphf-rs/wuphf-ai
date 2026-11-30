package mediaconv

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
)

// A still video (plan 089) is an image shown for the length of an audio clip:
// how an Instagram photo post with music plays. It is encoded as H.264 and
// AAC in MP4, which Telegram and WhatsApp both play inline.
const (
	// stillMaxEdge bounds the video's longer edge; a photo is not upscaled.
	stillMaxEdge = 1080
	// stillFrameRate is enough for a picture that does not move, and keeps
	// the file small.
	stillFrameRate = "2"
	// stillMaxSeconds caps a clip whose length the caller left open.
	stillMaxSeconds = 90
)

// stillScaleFilter fits the image inside stillMaxEdge without upscaling, both
// edges even as yuv420p requires.
var stillScaleFilter = fmt.Sprintf(
	"scale='min(%d,iw)':'min(%d,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p",
	stillMaxEdge, stillMaxEdge,
)

// StillVideo encodes image (any format ffmpeg reads: JPEG, PNG, WebP) over
// audio, starting startMs into the audio and lasting durationMs (0: to the
// audio's end, at most stillMaxSeconds), as an MP4.
func StillVideo(ctx context.Context, image, audio []byte, startMs, durationMs uint32) ([]byte, error) {
	dir, err := os.MkdirTemp("", "mediaconv-still-*")
	if err != nil {
		return nil, fmt.Errorf("mediaconv: temp dir: %w", err)
	}
	defer os.RemoveAll(dir)

	imagePath := filepath.Join(dir, "image")
	audioPath := filepath.Join(dir, "audio")
	for path, data := range map[string][]byte{imagePath: image, audioPath: audio} {
		if err := os.WriteFile(path, data, 0o600); err != nil {
			return nil, fmt.Errorf("mediaconv: write input: %w", err)
		}
	}
	output := filepath.Join(dir, "out.mp4")
	if _, err := run(ctx, "ffmpeg", stillVideoArgs(imagePath, audioPath, output, startMs, durationMs)...); err != nil {
		return nil, err
	}
	return os.ReadFile(output)
}

// stillVideoArgs is ffmpeg's command line for StillVideo: the image looped
// as the video, the audio from startMs, ending with the audio (-shortest) or
// at the duration.
func stillVideoArgs(image, audio, output string, startMs, durationMs uint32) []string {
	length := strconv.Itoa(stillMaxSeconds)
	if durationMs > 0 {
		length = seconds(min(durationMs, stillMaxSeconds*1000))
	}
	return []string{
		"-hide_banner", "-loglevel", "error", "-y",
		"-loop", "1", "-framerate", stillFrameRate, "-i", image,
		"-ss", seconds(startMs), "-t", length, "-i", audio,
		"-map", "0:v:0", "-map", "1:a:0",
		"-vf", stillScaleFilter,
		"-c:v", "libx264", "-tune", "stillimage", "-preset", "veryfast", "-crf", "23",
		"-c:a", "aac", "-b:a", "128k",
		"-shortest", "-movflags", "+faststart",
		output,
	}
}

// seconds renders milliseconds as ffmpeg's decimal seconds ("12.345").
func seconds(ms uint32) string {
	return fmt.Sprintf("%d.%03d", ms/1000, ms%1000)
}
