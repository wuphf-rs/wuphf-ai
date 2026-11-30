// The media.still_video@1 contract (plan 089), shared by its callers (the
// Instagram connector, for a photo post with music) and its provider
// (providers/mediaconv), so both sides encode the same bodies.

package functions

import (
	"context"
	"fmt"
	"time"
)

const (
	MediaStillVideoName  = "media.still_video"
	MediaStillVideoMajor = 1
)

// MediaStillVideoArgs are the args of media.still_video@1. The call's media
// ids are the image, then the audio; the result is an MP4 (H.264 and AAC,
// which every platform plays) showing the image for the audio's length.
type MediaStillVideoArgs struct {
	// AudioStartMs is where in the audio the video starts.
	AudioStartMs uint32 `json:"audio_start_ms,omitempty"`
	// DurationMs caps the video's length; 0 plays the audio to its end.
	DurationMs uint32 `json:"duration_ms,omitempty"`
}

// MediaStillVideoResult is the result of media.still_video@1. The video is
// the result's single media id.
type MediaStillVideoResult struct {
	MimeType string `json:"mime_type"`
	FileName string `json:"file_name"`
}

// StillVideoMaker makes still videos through media.still_video@1 and returns
// the video's bytes.
type StillVideoMaker struct {
	Functions *Client
	Media     MediaDownloader
	Timeout   time.Duration // bounds the whole call, including waiting for a provider
}

// StillVideo makes a video of the stored image imageID over the stored audio
// audioID, from startMs for durationMs (0: to the audio's end).
func (m StillVideoMaker) StillVideo(ctx context.Context, imageID, audioID string, startMs, durationMs uint32) ([]byte, error) {
	if m.Timeout > 0 {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, m.Timeout)
		defer cancel()
	}
	var result MediaStillVideoResult
	mediaIDs, err := m.Functions.Invoke(ctx, MediaStillVideoName, MediaStillVideoMajor, MediaStillVideoArgs{
		AudioStartMs: startMs,
		DurationMs:   durationMs,
	}, []string{imageID, audioID}, &result)
	if err != nil {
		return nil, err
	}
	if len(mediaIDs) != 1 {
		return nil, fmt.Errorf("%s@%d returned %d media ids, want 1", MediaStillVideoName, MediaStillVideoMajor, len(mediaIDs))
	}
	data, err := m.Media.Download(ctx, mediaIDs[0])
	if err != nil {
		return nil, fmt.Errorf("download the still video: %w", err)
	}
	return data, nil
}
