package instagramconnector

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"slices"
	"strings"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-meta/pkg/messagix/responses"
)

// photoPost decodes a media API item the way the client does, so the music
// is read from music_metadata as Instagram sends it.
func photoPost(t *testing.T, music string) *responses.Items {
	t.Helper()
	raw := `{"image_versions2":{"candidates":[{"width":1080,"height":1350,"url":"https://cdn.example/photo.jpg"}]}`
	if music != "" {
		raw += `,"music_metadata":` + music
	}
	var item responses.Items
	if err := json.Unmarshal([]byte(raw+"}"), &item); err != nil {
		t.Fatal(err)
	}
	return &item
}

const licensedTrack = `{"audio_type":"licensed_music","music_info":{
	"music_asset_info":{"progressive_download_url":"https://cdn.example/song.m4a","title":"Song","display_artist":"Artist","duration_in_ms":200000},
	"music_consumption_info":{"audio_asset_start_time_in_ms":12000,"overlap_duration_in_ms":15000}}}`

func TestMusicOfAPhotoPost(t *testing.T) {
	t.Parallel()
	music, ok := musicOf(photoPost(t, licensedTrack))
	want := postMusic{url: "https://cdn.example/song.m4a", startMs: 12_000, lengthMs: 15_000, title: "Song", artist: "Artist"}
	if !ok || music != want {
		t.Fatalf("musicOf() = %+v, %v, want %+v", music, ok, want)
	}
	if music.line() != "🎵 Song — Artist" {
		t.Fatalf("line = %q", music.line())
	}

	// No clip length: Instagram's default, within the track.
	music, _ = musicOf(photoPost(t, `{"music_info":{"music_asset_info":{"progressive_download_url":"u","duration_in_ms":20000},
		"music_consumption_info":{"audio_asset_start_time_in_ms":5000}}}`))
	if music.lengthMs != 15_000 {
		t.Fatalf("lengthMs = %d, want the rest of the track", music.lengthMs)
	}

	// A user's original sound.
	music, ok = musicOf(photoPost(t, `{"original_sound_info":{"progressive_download_url":"https://cdn.example/sound.m4a",
		"original_audio_title":"Original audio","duration_in_ms":8000,"ig_artist":{"username":"bob"}}}`))
	if !ok || music.url != "https://cdn.example/sound.m4a" || music.lengthMs != 8_000 || music.line() != "🎵 Original audio — bob" {
		t.Fatalf("original sound = %+v, %v", music, ok)
	}

	for name, item := range map[string]*responses.Items{
		"no music":   photoPost(t, ""),
		"null music": photoPost(t, "null"),
		"a video": func() *responses.Items {
			i := photoPost(t, licensedTrack)
			i.VideoVersions = []responses.VideoVersions{{URL: "v"}}
			return i
		}(),
		"a carousel": func() *responses.Items {
			i := photoPost(t, licensedTrack)
			i.CarouselMedia = []*responses.Items{{}}
			return i
		}(),
	} {
		if _, ok := musicOf(item); ok {
			t.Errorf("%s: musicOf() found music", name)
		}
	}
}

// echoCDN answers each request with its URL as the body.
type echoCDN struct{}

func (echoCDN) Do(request *http.Request) (*http.Response, error) {
	return &http.Response{StatusCode: http.StatusOK, Status: "OK", Header: http.Header{},
		Body: io.NopCloser(strings.NewReader(request.URL.String()))}, nil
}

// stubStills records its call and returns video or err.
type stubStills struct {
	err   error
	calls [][]any
}

func (s *stubStills) StillVideo(_ context.Context, imageID, audioID string, startMs, durationMs uint32) ([]byte, error) {
	s.calls = append(s.calls, []any{imageID, audioID, startMs, durationMs})
	if s.err != nil {
		return nil, s.err
	}
	return []byte("mp4"), nil
}

func musicRef(t *testing.T) mediaRef {
	music, _ := musicOf(photoPost(t, licensedTrack))
	return mediaRef{metadata: &wuphfpb.MediaMetadata{Kind: wuphfpb.Attachment_KIND_IMAGE}, url: "https://cdn.example/photo.jpg", music: &music}
}

func TestAPhotoWithMusicArrivesAsAVideoOfIt(t *testing.T) {
	t.Parallel()
	broker, stills := &recordingBroker{}, &stubStills{}
	codec := NewMediaCodec(broker, echoCDN{}, nil).WithStillVideos(stills)
	fetched, err := codec.fetchAll(context.Background(), []mediaRef{musicRef(t)})
	if err != nil {
		t.Fatal(err)
	}
	// The photo and the track are stored, then the video made of them.
	wantKinds := []wuphfpb.Attachment_Kind{wuphfpb.Attachment_KIND_IMAGE, wuphfpb.Attachment_KIND_AUDIO, wuphfpb.Attachment_KIND_VIDEO}
	if !slices.Equal(broker.kinds, wantKinds) || string(broker.uploads[2]) != "mp4" {
		t.Fatalf("uploaded %v", broker.kinds)
	}
	if len(stills.calls) != 1 || !slices.Equal(stills.calls[0], []any{"media-1", "media-2", uint32(12_000), uint32(15_000)}) {
		t.Fatalf("still video calls = %v", stills.calls)
	}
	if len(fetched.attachments) != 1 || fetched.attachments[0].GetMediaId() != "media-3" {
		t.Fatalf("attachments = %v", fetched.attachments)
	}
	if !slices.Equal(fetched.notes, []string{"🎵 Song — Artist"}) || len(fetched.degraded) != 0 {
		t.Fatalf("notes = %q, degraded = %v", fetched.notes, fetched.degraded)
	}
}

func TestAPhotoWithMusicFallsBackToThePhoto(t *testing.T) {
	t.Parallel()
	broker := &recordingBroker{}
	codec := NewMediaCodec(broker, echoCDN{}, nil).WithStillVideos(&stubStills{err: errors.New("no provider")})
	fetched, err := codec.fetchAll(context.Background(), []mediaRef{musicRef(t)})
	if err != nil {
		t.Fatal(err)
	}
	if len(fetched.attachments) != 1 || fetched.attachments[0].GetMediaId() != "media-1" {
		t.Fatalf("attachments = %v, want the photo", fetched.attachments)
	}
	if len(fetched.degraded) != 1 || !slices.Equal(fetched.notes, []string{"🎵 Song — Artist"}) {
		t.Fatalf("degraded = %v, notes = %q", fetched.degraded, fetched.notes)
	}
}

func TestPostLinkLinesGetALabelledSpan(t *testing.T) {
	t.Parallel()
	text := "look at this https://www.instagram.com/p/AAA/\nCaption — Bob\nhttps://www.instagram.com/p/DgUWXGlsVpU/?is_sponsored=false&igsh=x"
	got, spans := postLinkSpans(text)
	want := "look at this https://www.instagram.com/p/AAA/\nCaption — Bob\nhttps://www.instagram.com/p/DgUWXGlsVpU/"
	if got != want {
		t.Fatalf("text = %q, want %q", got, want)
	}
	// Only the line that is a link alone; the one in the sentence is left.
	if len(spans) != 1 {
		t.Fatalf("spans = %v", spans)
	}
	span := spans[0]
	linked := got[span.GetStart() : span.GetStart()+span.GetLength()]
	if linked != "https://www.instagram.com/p/DgUWXGlsVpU/" || span.GetLink().GetUrl() != linked || span.GetLink().GetLabel() != postLinkLabel {
		t.Fatalf("span = %q → %v", linked, span)
	}
}

// webNoMusic is music_metadata as the web media API sends it for a photo
// post with music: every field null.
const webNoMusic = `{"audio_type":null,"music_canonical_id":"0","pinned_media_ids":null,"music_info":null,"original_sound_info":null}`

// appOriginalSound is the same post's music_metadata from the app media API
// (trimmed; the real one also carries a DASH manifest).
const appOriginalSound = `{"audio_type":"original_sounds","music_canonical_id":"18559586605011063","music_info":null,
	"original_sound_info":{"audio_asset_id":25682689301388802,"duration_in_ms":83200,"original_audio_title":"Original audio",
	"progressive_download_url":"https://cdn.example/sound.m4a","overlap_duration_in_ms":0,"audio_asset_start_time_in_ms":0,
	"original_media_id":3818662622019489276,"ig_artist":{"pk":74163243363,"username":"lostmemesfinder"}}}`

// appMediaBody is an app media API response for a photo post: its ids are
// numbers, where the web API's are strings.
func appMediaBody(music string) string {
	return `{"items":[{"pk":4040953110304217684,"id":"4040953110304217684_48405297288","media_type":1,"product_type":"feed",
		"code":"DgUWXGlsVpU","taken_at":1796000000,"user":{"pk":48405297288,"username":"poster"},
		"image_versions2":{"candidates":[{"width":1080,"height":1350,"url":"https://cdn.example/photo.jpg"}]},
		"music_metadata":` + music + `}],"num_results":1,"status":"ok"}`
}

// appWithMusic is an app API that answers the media lookup with music.
func appWithMusic(music string) (*AppAPI, *pagedDoer) {
	doer := &pagedDoer{bodies: []string{appMediaBody(music)}}
	return newTestAppAPI(doer), doer
}

func TestAPhotosMusicIsReadOffTheAppAPI(t *testing.T) {
	t.Parallel()
	app, doer := appWithMusic(appOriginalSound)
	codec := NewMediaCodec(&recordingBroker{}, echoCDN{}, nil).WithMusicFetcher(app)

	music, ok, err := codec.musicFor(context.Background(), "4040953110304217684", photoPost(t, webNoMusic))
	want := postMusic{url: "https://cdn.example/sound.m4a", lengthMs: 30_000, title: "Original audio", artist: "lostmemesfinder"}
	if err != nil || !ok || music != want {
		t.Fatalf("musicFor() = %+v, %v, %v, want %+v", music, ok, err, want)
	}
	if len(doer.requests) != 1 {
		t.Fatalf("app requests = %d", len(doer.requests))
	}
}

func TestTheAppAPIIsAskedOnlyForASinglePhotoWithoutMusic(t *testing.T) {
	t.Parallel()
	app, doer := appWithMusic(appOriginalSound)
	codec := NewMediaCodec(&recordingBroker{}, echoCDN{}, nil).WithMusicFetcher(app)
	carousel := photoPost(t, webNoMusic)
	carousel.CarouselMedia = []*responses.Items{{}}
	video := photoPost(t, webNoMusic)
	video.VideoVersions = []responses.VideoVersions{{URL: "v"}}

	for name, item := range map[string]*responses.Items{"a carousel": carousel, "a video": video} {
		if _, ok, err := codec.musicFor(context.Background(), "1", item); ok || err != nil {
			t.Errorf("%s: found music (%v)", name, err)
		}
	}
	// The web item already names the track.
	if music, ok, _ := codec.musicFor(context.Background(), "1", photoPost(t, licensedTrack)); !ok || music.title != "Song" {
		t.Fatalf("licensed track = %+v, %v", music, ok)
	}
	if len(doer.requests) != 0 {
		t.Fatalf("app requests = %d", len(doer.requests))
	}
}

func TestAFailedAppLookupLeavesThePhotoWithoutMusic(t *testing.T) {
	t.Parallel()
	app := newTestAppAPI(&pagedDoer{status: http.StatusUnauthorized})
	codec := NewMediaCodec(&recordingBroker{}, echoCDN{}, nil).WithMusicFetcher(app)
	if _, ok, err := codec.musicFor(context.Background(), "1", photoPost(t, webNoMusic)); ok || err == nil {
		t.Fatalf("musicFor() = %v, %v, want no music and the error", ok, err)
	}
	// Without an app fetcher there is nothing to ask.
	if _, ok, err := NewMediaCodec(&recordingBroker{}, echoCDN{}, nil).musicFor(context.Background(), "1", photoPost(t, webNoMusic)); ok || err != nil {
		t.Fatalf("no fetcher: %v, %v", ok, err)
	}
}

func TestAnOriginalSoundPlaysItsOwnClip(t *testing.T) {
	t.Parallel()
	music, ok := musicOf(photoPost(t, `{"original_sound_info":{"progressive_download_url":"u","duration_in_ms":60000,
		"audio_asset_start_time_in_ms":20000,"overlap_duration_in_ms":12000}}`))
	if !ok || music.startMs != 20_000 || music.lengthMs != 12_000 {
		t.Fatalf("musicOf() = %+v, %v", music, ok)
	}
}

// A shared photo whose web item names no music arrives as the video of it
// over the track the app API names.
func TestASharedPhotoGetsItsMusicFromTheAppAPI(t *testing.T) {
	t.Parallel()
	broker, stills := &recordingBroker{}, &stubStills{}
	web := &postFetcher{response: &responses.FetchMediaResponse{Items: []*responses.Items{photoPost(t, webNoMusic)}}}
	app, _ := appWithMusic(appOriginalSound)
	codec := NewMediaCodec(broker, echoCDN{}, web).WithStillVideos(stills).WithMusicFetcher(app)
	share := mediaRef{
		metadata: &wuphfpb.MediaMetadata{Kind: wuphfpb.Attachment_KIND_IMAGE},
		url:      "https://cdn.example/preview.jpg",
		share:    &shareMedia{mediaID: "4040953110304217684", shortcode: "DgUWXGlsVpU"},
	}
	fetched, err := codec.fetchAll(context.Background(), []mediaRef{share})
	if err != nil {
		t.Fatal(err)
	}
	wantKinds := []wuphfpb.Attachment_Kind{wuphfpb.Attachment_KIND_IMAGE, wuphfpb.Attachment_KIND_AUDIO, wuphfpb.Attachment_KIND_VIDEO}
	if !slices.Equal(broker.kinds, wantKinds) || string(broker.uploads[1]) != "https://cdn.example/sound.m4a" {
		t.Fatalf("uploaded %v", broker.kinds)
	}
	if len(stills.calls) != 1 || !slices.Equal(stills.calls[0], []any{"media-1", "media-2", uint32(0), uint32(30_000)}) {
		t.Fatalf("still video calls = %v", stills.calls)
	}
	if !slices.Equal(fetched.notes, []string{"🎵 Original audio — lostmemesfinder"}) || len(fetched.degraded) != 0 {
		t.Fatalf("notes = %q, degraded = %v", fetched.notes, fetched.degraded)
	}
}
