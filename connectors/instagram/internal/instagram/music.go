package instagramconnector

import (
	"context"
	"encoding/json"
	"fmt"
	"time"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-meta/pkg/messagix/responses"
)

// A photo post can carry music: Instagram shows the photo while a clip of a
// track plays. The media API names the track under the post's
// music_metadata, which messagix leaves untyped. The bridge sends such a post
// as one video of the photo over the clip (plan 089), made by the core's
// media.still_video function, and names the track in the text.

// defaultMusicClipMs is the clip's length when the post names none: what
// Instagram plays by default.
const defaultMusicClipMs = 30_000

// stillVideoTimeout bounds one media.still_video call, waiting for a
// provider included; past it the photo arrives alone.
const stillVideoTimeout = 60 * time.Second

// postMusic is the clip a photo post plays.
type postMusic struct {
	url     string
	startMs uint32
	// lengthMs is the clip's length; 0 when unknown.
	lengthMs uint32
	title    string
	artist   string
}

// musicMetadata is the part of a post's music_metadata the bridge reads: a
// licensed track (music_info), or a user's original sound.
type musicMetadata struct {
	MusicInfo *struct {
		MusicAssetInfo struct {
			ProgressiveDownloadURL string `json:"progressive_download_url"`
			Title                  string `json:"title"`
			DisplayArtist          string `json:"display_artist"`
			DurationInMs           int64  `json:"duration_in_ms"`
		} `json:"music_asset_info"`
		MusicConsumptionInfo struct {
			AudioAssetStartTimeInMs int64 `json:"audio_asset_start_time_in_ms"`
			OverlapDurationInMs     int64 `json:"overlap_duration_in_ms"`
		} `json:"music_consumption_info"`
	} `json:"music_info"`
	OriginalSoundInfo *struct {
		ProgressiveDownloadURL  string `json:"progressive_download_url"`
		OriginalAudioTitle      string `json:"original_audio_title"`
		DurationInMs            int64  `json:"duration_in_ms"`
		AudioAssetStartTimeInMs int64  `json:"audio_asset_start_time_in_ms"`
		OverlapDurationInMs     int64  `json:"overlap_duration_in_ms"`
		IgArtist                struct {
			Username string `json:"username"`
		} `json:"ig_artist"`
	} `json:"original_sound_info"`
}

// isSinglePhoto says whether item is a post of one photo, the only kind whose
// music is bridged: a video brings its own sound, and a carousel's music
// plays across all its items.
func isSinglePhoto(item *responses.Items) bool {
	return item != nil && len(item.VideoVersions) == 0 && len(item.CarouselMedia) == 0
}

// musicOf is the music of a single-photo post, as a web media API item names
// it. The web API names none (music_metadata's fields are null), so
// MediaCodec.musicFor then asks the app API (MusicFetcher).
func musicOf(item *responses.Items) (postMusic, bool) {
	if !isSinglePhoto(item) || item.MusicMetadata == nil {
		return postMusic{}, false
	}
	raw, err := json.Marshal(item.MusicMetadata)
	if err != nil {
		return postMusic{}, false
	}
	return parseMusic(raw)
}

// parseMusic reads the clip a post's music_metadata (raw JSON, either API's)
// names; there is none when it names no downloadable track.
func parseMusic(raw []byte) (postMusic, bool) {
	var metadata musicMetadata
	if len(raw) == 0 || json.Unmarshal(raw, &metadata) != nil {
		return postMusic{}, false
	}
	if info := metadata.MusicInfo; info != nil && info.MusicAssetInfo.ProgressiveDownloadURL != "" {
		asset, use := info.MusicAssetInfo, info.MusicConsumptionInfo
		return postMusic{
			url:      asset.ProgressiveDownloadURL,
			startMs:  clampMs(use.AudioAssetStartTimeInMs),
			lengthMs: clipMs(use.AudioAssetStartTimeInMs, use.OverlapDurationInMs, asset.DurationInMs),
			title:    asset.Title,
			artist:   asset.DisplayArtist,
		}, true
	}
	if sound := metadata.OriginalSoundInfo; sound != nil && sound.ProgressiveDownloadURL != "" {
		return postMusic{
			url:      sound.ProgressiveDownloadURL,
			startMs:  clampMs(sound.AudioAssetStartTimeInMs),
			lengthMs: clipMs(sound.AudioAssetStartTimeInMs, sound.OverlapDurationInMs, sound.DurationInMs),
			title:    sound.OriginalAudioTitle,
			artist:   sound.IgArtist.Username,
		}, true
	}
	return postMusic{}, false
}

// clipMs is the length of the clip a post plays from startMs: the post's
// own (overlapMs), else Instagram's default, within the track.
func clipMs(startMs, overlapMs, trackMs int64) uint32 {
	if overlapMs > 0 {
		return clampMs(overlapMs)
	}
	return clampMs(min(trackMs-startMs, defaultMusicClipMs))
}

// musicFor is the music of a fetched post: read off item, else, for a single
// photo, off the app API's copy of it. The error is a failed app lookup; the
// post then arrives without music.
func (m MediaCodec) musicFor(ctx context.Context, mediaID string, item *responses.Items) (postMusic, bool, error) {
	if music, ok := musicOf(item); ok || !isSinglePhoto(item) || m.musicFetcher == nil {
		return music, ok, nil
	}
	music, ok, err := m.musicFetcher.FetchMusic(ctx, mediaID)
	if err != nil {
		return postMusic{}, false, fmt.Errorf("look up the post's music: %w", err)
	}
	return music, ok, nil
}

// MusicFetcher looks up a single-photo post's music by media id; *AppAPI
// satisfies it.
type MusicFetcher interface {
	FetchMusic(ctx context.Context, mediaID string) (postMusic, bool, error)
}

// clampMs keeps a millisecond count in a uint32; a negative one is 0.
func clampMs(ms int64) uint32 {
	return uint32(max(0, min(ms, int64(^uint32(0)))))
}

// line names the track as the text shows it ("🎵 Title — Artist").
func (m postMusic) line() string {
	name := joinNonEmpty(" — ", m.title, m.artist)
	if name == "" {
		return ""
	}
	return "🎵 " + name
}

// StillVideoMaker makes a video of a stored image over a stored audio clip;
// functions.StillVideoMaker (media.still_video@1) satisfies it.
type StillVideoMaker interface {
	StillVideo(ctx context.Context, imageID, audioID string, startMs, durationMs uint32) ([]byte, error)
}

// musicPhoto stores a video of the photo over the post's clip, and says which
// kind it stored. On any failure the photo alone is returned with the error,
// so the post still arrives (its text names the track).
func (m MediaCodec) musicPhoto(ctx context.Context, photo mediaRef, music postMusic) (*wuphfpb.Attachment, wuphfpb.Attachment_Kind, error) {
	image, err := m.fetch(ctx, photo)
	if err != nil {
		return nil, 0, err
	}
	photoKind := photo.metadata.GetKind()
	if m.stills == nil {
		return image, photoKind, nil
	}
	audio, err := m.fetch(ctx, mediaRef{metadata: &wuphfpb.MediaMetadata{Kind: wuphfpb.Attachment_KIND_AUDIO}, url: music.url})
	if err != nil {
		return image, photoKind, fmt.Errorf("download the post's music: %w", err)
	}
	video, err := m.stills.StillVideo(ctx, image.GetMediaId(), audio.GetMediaId(), music.startMs, music.lengthMs)
	if err != nil {
		return image, photoKind, fmt.Errorf("make the photo's music video: %w", err)
	}
	name, mime := "music.mp4", "video/mp4"
	attachment, err := m.broker.Upload(ctx, &wuphfpb.MediaMetadata{Kind: wuphfpb.Attachment_KIND_VIDEO, FileName: &name, MimeType: &mime}, video)
	if err != nil {
		return image, photoKind, fmt.Errorf("store the photo's music video in core: %w", err)
	}
	return attachment, wuphfpb.Attachment_KIND_VIDEO, nil
}
