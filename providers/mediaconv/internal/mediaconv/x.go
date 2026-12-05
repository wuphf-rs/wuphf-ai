package mediaconv

// Conversions for X (plan 100): X takes a voice note only as AAC in an M4A,
// and a GIF only as a real GIF, while WhatsApp and Telegram voice notes are
// OGG/Opus and a Telegram "GIF" is an MP4.

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
)

// XMaxGIFBytes is the largest GIF X takes.
const XMaxGIFBytes = 15 * 1024 * 1024

// gifStep is one attempt at a GIF: its longest edge and frame rate.
type gifStep struct {
	edge int
	fps  int
}

// gifSteps are tried in order until the GIF fits XMaxGIFBytes.
var gifSteps = []gifStep{{480, 15}, {360, 12}, {240, 10}}

// ToM4A transcodes audio (any format ffmpeg reads: OGG/Opus, MP3, …) to AAC
// in an M4A, as X takes voice notes. srcExt is the source's extension.
func ToM4A(ctx context.Context, src []byte, srcExt string) ([]byte, error) {
	return transcode(ctx, src, srcExt, "out.m4a", func(input, output string) []string {
		return m4aArgs(input, output)
	})
}

func m4aArgs(input, output string) []string {
	return []string{
		"-hide_banner", "-loglevel", "error", "-y",
		"-i", input,
		"-vn", "-c:a", "aac", "-b:a", "64k",
		"-movflags", "+faststart",
		output,
	}
}

// ToGIF transcodes a video (a Telegram MP4 "GIF", a WebM) to a looping GIF
// within XMaxGIFBytes, stepping the size and frame rate down until it fits.
func ToGIF(ctx context.Context, src []byte, srcExt string) ([]byte, error) {
	var last []byte
	for _, step := range gifSteps {
		gif, err := transcode(ctx, src, srcExt, "out.gif", func(input, output string) []string {
			return gifArgs(input, output, step)
		})
		if err != nil {
			return nil, err
		}
		if len(gif) <= XMaxGIFBytes {
			return gif, nil
		}
		last = gif
	}
	return nil, fmt.Errorf("mediaconv: the GIF is %d bytes at its smallest, over X's %d", len(last), XMaxGIFBytes)
}

// gifArgs builds the palette from the video itself (palettegen/paletteuse),
// which keeps colours far better than ffmpeg's default GIF palette.
func gifArgs(input, output string, step gifStep) []string {
	filter := fmt.Sprintf(
		"fps=%d,scale='min(%d,iw)':'min(%d,ih)':force_original_aspect_ratio=decrease:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse",
		step.fps, step.edge, step.edge,
	)
	return []string{
		"-hide_banner", "-loglevel", "error", "-y",
		"-i", input,
		"-an", "-vf", filter, "-loop", strconv.Itoa(0),
		output,
	}
}

// transcode writes src to a temp file, runs ffmpeg with args(input, output)
// and returns the output's bytes.
func transcode(ctx context.Context, src []byte, srcExt, outName string, args func(input, output string) []string) ([]byte, error) {
	dir, err := os.MkdirTemp("", "mediaconv-x-*")
	if err != nil {
		return nil, fmt.Errorf("mediaconv: temp dir: %w", err)
	}
	defer os.RemoveAll(dir)
	if srcExt == "" {
		srcExt = ".bin"
	}
	input := filepath.Join(dir, "in"+srcExt)
	if err := os.WriteFile(input, src, 0o600); err != nil {
		return nil, fmt.Errorf("mediaconv: write input: %w", err)
	}
	output := filepath.Join(dir, outName)
	if _, err := run(ctx, "ffmpeg", args(input, output)...); err != nil {
		return nil, err
	}
	return os.ReadFile(output)
}
