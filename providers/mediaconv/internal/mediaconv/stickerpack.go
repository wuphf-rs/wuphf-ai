package mediaconv

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
)

// A WhatsApp sticker pack (plan 090) holds 512x512 WebP stickers within
// WhatsApp's size limits, a small WebP cover and a JPEG thumbnail. A sticker
// that is not square is centred on a transparent square.
const (
	packStickerEdge       = 512
	packStaticMaxBytes    = 100 << 10
	packAnimatedMaxBytes  = 500 << 10
	packCoverEdge         = 96
	packThumbnailEdge     = 252
	packAnimatedMaxLength = stickerMaxSeconds
)

// packSquareFilter fits a frame into the pack's square without distorting
// it, padding the rest transparent.
var packSquareFilter = fmt.Sprintf(
	"format=rgba,scale=%[1]d:%[1]d:force_original_aspect_ratio=decrease,pad=%[1]d:%[1]d:(ow-iw)/2:(oh-ih)/2:color=0x00000000,format=yuva420p",
	packStickerEdge,
)

// packStep is one try at fitting a sticker under its size limit.
type packStep struct {
	quality int
	fps     int // animated only
}

// The tries, best first: quality, then frame rate, step down until the
// sticker fits.
var (
	packStaticSteps   = []packStep{{quality: 90}, {quality: 75}, {quality: 55}, {quality: 35}, {quality: 15}}
	packAnimatedSteps = []packStep{{75, 30}, {55, 24}, {40, 20}, {25, 15}, {10, 10}}
)

// PackSticker makes one sticker of a WhatsApp pack: a 512x512 WebP, animated
// when the source plays. srcExt is the source's container extension: ".tgs"
// (a Lottie sticker, already square), ".webm" (a video sticker) or an image
// (".webp", ".png", ".jpg"). It reports whether the result plays.
func PackSticker(ctx context.Context, src []byte, srcExt string) ([]byte, bool, error) {
	switch srcExt {
	case ".tgs":
		webp, err := tgsToAnimatedWebP(src, packAnimatedMaxBytes)
		return webp, true, err
	case ".webm", ".mp4", ".gif":
		webp, err := packEncode(ctx, src, srcExt, true)
		return webp, true, err
	default:
		webp, err := packEncode(ctx, src, srcExt, false)
		return webp, false, err
	}
}

// packEncode squares src with ffmpeg and encodes it as WebP, stepping down
// until it fits the pack's limit.
func packEncode(ctx context.Context, src []byte, srcExt string, animated bool) ([]byte, error) {
	dir, err := os.MkdirTemp("", "mediaconv-pack-*")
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
	output := filepath.Join(dir, "out.webp")
	steps, limit := packStaticSteps, packStaticMaxBytes
	if animated {
		steps, limit = packAnimatedSteps, packAnimatedMaxBytes
	}
	for _, step := range steps {
		if _, err := run(ctx, "ffmpeg", packArgs(input, output, srcExt, animated, step)...); err != nil {
			return nil, err
		}
		webp, err := os.ReadFile(output)
		if err != nil {
			return nil, fmt.Errorf("mediaconv: read output: %w", err)
		}
		if len(webp) > 0 && len(webp) <= limit {
			return webp, nil
		}
	}
	return nil, fmt.Errorf("mediaconv: sticker exceeds WhatsApp's %d KB pack limit even at the lowest quality", limit>>10)
}

// packArgs are ffmpeg's arguments for one try.
func packArgs(input, output, srcExt string, animated bool, step packStep) []string {
	args := []string{"-hide_banner", "-loglevel", "error", "-y"}
	if srcExt == ".webm" {
		// Telegram's VP9 stickers keep their alpha in side data that only
		// libvpx decodes; ffmpeg's own VP9 decoder drops it.
		args = append(args, "-c:v", "libvpx-vp9")
	}
	args = append(args, "-i", input, "-an")
	if animated {
		return append(args,
			"-vf", packSquareFilter+",fps="+strconv.Itoa(step.fps),
			"-c:v", "libwebp_anim", "-loop", "0",
			"-quality", strconv.Itoa(step.quality),
			"-t", strconv.Itoa(packAnimatedMaxLength),
			output,
		)
	}
	return append(args,
		"-vf", packSquareFilter,
		"-frames:v", "1",
		"-c:v", "libwebp",
		"-quality", strconv.Itoa(step.quality),
		output,
	)
}

// PackCover makes a pack's cover from one of its stickers (a WebP, animated
// or not): its first frame as a 96x96 WebP.
func PackCover(ctx context.Context, sticker []byte) ([]byte, error) {
	return packStill(ctx, sticker, "cover.webp", packCoverEdge, "none", false)
}

// PackThumbnail makes a pack's thumbnail from one of its stickers: its first
// frame as a 252x252 JPEG on white.
func PackThumbnail(ctx context.Context, sticker []byte) ([]byte, error) {
	return packStill(ctx, sticker, "thumbnail.jpg", packThumbnailEdge, "white", true)
}

// packStill renders sticker's first frame square at edge pixels with
// ImageMagick, which decodes animated WebP (ffmpeg cannot).
func packStill(ctx context.Context, sticker []byte, name string, edge int, background string, flatten bool) ([]byte, error) {
	tool, err := imageMagickTool()
	if err != nil {
		return nil, err
	}
	dir, err := os.MkdirTemp("", "mediaconv-packstill-*")
	if err != nil {
		return nil, fmt.Errorf("mediaconv: temp dir: %w", err)
	}
	defer os.RemoveAll(dir)
	input := filepath.Join(dir, "in.webp")
	if err := os.WriteFile(input, sticker, 0o600); err != nil {
		return nil, fmt.Errorf("mediaconv: write input: %w", err)
	}
	output := filepath.Join(dir, name)
	size := fmt.Sprintf("%dx%d", edge, edge)
	args := []string{input + "[0]", "-resize", size, "-background", background, "-gravity", "center", "-extent", size}
	if flatten {
		args = append(args, "-flatten", "-quality", "85")
	}
	if _, err := run(ctx, tool, append(args, output)...); err != nil {
		return nil, err
	}
	return os.ReadFile(output)
}
