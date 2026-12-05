package xconnector

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"github.com/rs/zerolog"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

// postServer serves the embed endpoint at /tweet-result (posts by id) and
// media at their paths; requests records every path asked for.
type postServer struct {
	*httptest.Server
	posts    map[string]string
	media    map[string]string
	requests []string
	cookies  bool
}

func newPostServer(t *testing.T) *postServer {
	t.Helper()
	s := &postServer{posts: map[string]string{}, media: map[string]string{}}
	s.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		s.requests = append(s.requests, r.URL.RequestURI())
		if r.Header.Get("Cookie") != "" {
			s.cookies = true
		}
		if r.URL.Path == "/tweet-result" {
			body, ok := s.posts[r.URL.Query().Get("id")]
			if !ok {
				http.NotFound(w, r)
				return
			}
			_, _ = w.Write([]byte(body))
			return
		}
		body, ok := s.media[r.URL.Path]
		if !ok {
			http.NotFound(w, r)
			return
		}
		_, _ = w.Write([]byte(body))
	}))
	t.Cleanup(s.Close)
	return s
}

func (s *postServer) fetcher(t *testing.T, core coreMedia) *PostFetcher {
	t.Helper()
	f, err := NewPostFetcher("", core, zerolog.Nop())
	if err != nil {
		t.Fatal(err)
	}
	f.endpoint = s.URL + "/tweet-result"
	return f
}

// mediaPost is a post as the endpoint describes it, with a photo, a video
// (an HLS playlist and two MP4 renditions) and a GIF, its media served by s.
func (s *postServer) mediaPost() string {
	return `{"__typename":"Tweet","id_str":"42","text":"Tom &amp; Jerry https://t.co/link https://t.co/media",
	"user":{"name":"Cartoon Fan","screen_name":"fan"},
	"entities":{"urls":[{"url":"https://t.co/link","expanded_url":"https://example.com/story"}],"media":[{"url":"https://t.co/media"}]},
	"mediaDetails":[
	 {"type":"photo","media_url_https":"` + s.URL + `/photo.jpg"},
	 {"type":"video","video_info":{"variants":[
	   {"content_type":"application/x-mpegURL","url":"` + s.URL + `/v.m3u8"},
	   {"bitrate":256000,"content_type":"video/mp4","url":"` + s.URL + `/low.mp4"},
	   {"bitrate":2176000,"content_type":"video/mp4","url":"` + s.URL + `/high.mp4"}]}},
	 {"type":"animated_gif","video_info":{"variants":[{"bitrate":0,"content_type":"video/mp4","url":"` + s.URL + `/gif.mp4"}]}}
	]}`
}

func TestFetchReadsAPublicPost(t *testing.T) {
	s := newPostServer(t)
	s.posts["42"] = s.mediaPost()
	post, err := s.fetcher(t, nil).Fetch(context.Background(), "42")
	if err != nil {
		t.Fatal(err)
	}
	if post.ID != "42" || post.Author != "fan" || post.AuthorName != "Cartoon Fan" {
		t.Fatalf("post %+v", post)
	}
	// Entities unescaped, the short link expanded, the media's link gone.
	if post.Text != "Tom & Jerry https://example.com/story" {
		t.Fatalf("text %q", post.Text)
	}
	if len(post.Media) != 3 {
		t.Fatalf("media %+v", post.Media)
	}
	photo, video, gif := post.Media[0], post.Media[1], post.Media[2]
	if photo.Kind != wuphfpb.Attachment_KIND_IMAGE || photo.URLs[0] != s.URL+"/photo.jpg?name=orig" || photo.URLs[1] != s.URL+"/photo.jpg" {
		t.Fatalf("photo %+v", photo)
	}
	if video.Kind != wuphfpb.Attachment_KIND_VIDEO || video.Animated || !slices.Equal(video.URLs, []string{s.URL + "/high.mp4", s.URL + "/low.mp4"}) {
		t.Fatalf("video %+v (MP4s only, highest bitrate first)", video)
	}
	if gif.Kind != wuphfpb.Attachment_KIND_VIDEO || !gif.Animated || gif.URLs[0] != s.URL+"/gif.mp4" {
		t.Fatalf("gif %+v", gif)
	}
	if s.cookies {
		t.Fatal("the embed endpoint was sent cookies")
	}
	if !strings.Contains(s.requests[0], "token=") {
		t.Fatalf("request %q has no token", s.requests[0])
	}
}

func TestFetchRefusesWhatIsNotPublic(t *testing.T) {
	s := newPostServer(t)
	s.posts["7"] = `{"__typename":"TweetTombstone","tombstone":{"text":{"text":"protected"}}}`
	s.posts["8"] = `{}`
	fetcher := s.fetcher(t, nil)
	for _, id := range []string{"7", "8", "9"} {
		if _, err := fetcher.Fetch(context.Background(), id); !errors.Is(err, ErrPostUnavailable) {
			t.Errorf("post %s: %v, want ErrPostUnavailable", id, err)
		}
	}
}

func TestStoreFallsBackAndCountsWhatItSkips(t *testing.T) {
	s := newPostServer(t)
	s.posts["42"] = s.mediaPost()
	// The original photo and the best video are missing; the GIF is gone.
	s.media["/photo.jpg"] = "jpeg"
	s.media["/low.mp4"] = "mp4"
	core := &fakeCore{}
	fetcher := s.fetcher(t, core)
	post, err := fetcher.Fetch(context.Background(), "42")
	if err != nil {
		t.Fatal(err)
	}
	attachments, skipped, err := fetcher.Store(context.Background(), post)
	if err != nil {
		t.Fatal(err)
	}
	if len(attachments) != 2 || skipped != 1 {
		t.Fatalf("attachments %v, skipped %d", attachments, skipped)
	}
	if core.uploaded[0].GetMimeType() != "image/jpeg" || core.uploaded[0].GetSizeBytes() != 4 ||
		core.uploaded[1].GetKind() != wuphfpb.Attachment_KIND_VIDEO || core.uploaded[1].GetSizeBytes() != 3 {
		t.Fatalf("uploaded %v", core.uploaded)
	}
}

func TestSyndicationToken(t *testing.T) {
	for _, id := range []string{"20", "1590450458929618944"} {
		token := syndicationToken(id)
		if token == "" || strings.ContainsAny(token, "0.") || token != syndicationToken(id) {
			t.Errorf("token for %s = %q", id, token)
		}
	}
	if syndicationToken("not a number") != "a" {
		t.Error("an unparsable id still gets a token")
	}
}

// fakePosts serves posts by id and stores each medium as one attachment.
type fakePosts struct {
	posts   map[string]Post
	err     error
	skipped int
}

func (f *fakePosts) Fetch(_ context.Context, id string) (Post, error) {
	if f.err != nil {
		return Post{}, f.err
	}
	post, ok := f.posts[id]
	if !ok {
		return Post{}, ErrPostUnavailable
	}
	return post, nil
}

func (f *fakePosts) Store(_ context.Context, post Post) ([]*wuphfpb.Attachment, int, error) {
	var attachments []*wuphfpb.Attachment
	for index, medium := range post.Media[f.skipped:] {
		attachments = append(attachments, &wuphfpb.Attachment{MediaId: "p" + string(rune('0'+index)), Kind: medium.Kind})
	}
	return attachments, f.skipped, nil
}

func TestInboundResolvesASharedPost(t *testing.T) {
	posts := &fakePosts{posts: map[string]Post{"20": {
		ID: "20", Author: "jack", AuthorName: "jack", Text: "just setting up my twttr",
		Media: []PostMedium{{Kind: wuphfpb.Attachment_KIND_IMAGE}, {Kind: wuphfpb.Attachment_KIND_VIDEO}},
	}}, skipped: 1}
	codec := NewMediaCodec(&fakeX{}, &fakeCore{}, nil, zerolog.Nop()).WithPosts(posts)
	msg := message("1-2", "900", "2", "https://x.com/jack/status/20")
	msg.MessageData.Attachments = []*types.Attachment{{Tweet: &types.AttachmentTweet{ExpandedURL: "https://x.com/jack/status/20"}}}
	attachments, notes := codec.Inbound(context.Background(), msg)
	if len(attachments) != 1 || attachments[0].GetKind() != wuphfpb.Attachment_KIND_VIDEO {
		t.Fatalf("attachments %v", attachments)
	}
	if len(notes) != 2 || notes[0] != "🔁 @jack:\njust setting up my twttr" || !strings.Contains(notes[1], "1 medium") {
		t.Fatalf("notes %q", notes)
	}
}

func TestInboundKeepsAnUnreadableShareAsItsLink(t *testing.T) {
	for _, posts := range []*fakePosts{{}, {err: errors.New("endpoint down")}} {
		codec := NewMediaCodec(&fakeX{}, &fakeCore{}, nil, zerolog.Nop()).WithPosts(posts)
		msg := message("1-2", "900", "2", "https://x.com/i/status/5")
		msg.MessageData.Attachments = []*types.Attachment{{Tweet: &types.AttachmentTweet{ExpandedURL: "https://x.com/i/status/5"}}}
		if attachments, notes := codec.Inbound(context.Background(), msg); len(attachments) != 0 || len(notes) != 0 {
			t.Fatalf("attachments %v, notes %v (the text's link stands for the post)", attachments, notes)
		}
	}
}

func TestShareText(t *testing.T) {
	for _, test := range []struct {
		post Post
		want string
	}{
		{Post{Author: "fan", AuthorName: "Cartoon Fan", Text: "hi"}, "🔁 Cartoon Fan (@fan):\nhi"},
		{Post{Author: "fan"}, "🔁 @fan"},
		{Post{Text: "hi"}, "🔁 a post:\nhi"},
	} {
		if got := shareText(test.post); got != test.want {
			t.Errorf("shareText(%+v) = %q, want %q", test.post, got, test.want)
		}
	}
}

func callFetchPost(t *testing.T, posts postSource, url string) (functions.XFetchPostResult, []string, error) {
	t.Helper()
	args, _ := json.Marshal(functions.XFetchPostArgs{URL: url})
	fn := FetchPostFunction(posts, 2, zerolog.Nop())
	result, err := fn.Handle(context.Background(), functions.Call{Args: args})
	if err != nil {
		return functions.XFetchPostResult{}, nil, err
	}
	return result.Body.(functions.XFetchPostResult), result.MediaIDs, nil
}

func TestFetchPostFunction(t *testing.T) {
	posts := &fakePosts{posts: map[string]Post{
		"42": {ID: "42", Author: "fan", Text: "two media", Media: []PostMedium{{Kind: wuphfpb.Attachment_KIND_IMAGE}, {Kind: wuphfpb.Attachment_KIND_VIDEO}}},
		"43": {ID: "43", Author: "fan", Text: "text only"},
	}}
	result, ids, err := callFetchPost(t, posts, "https://twitter.com/fan/status/42?s=20")
	if err != nil {
		t.Fatal(err)
	}
	if result.Author != "fan" || result.Text != "two media" || len(result.Items) != 2 ||
		result.Items[0].Kind != functions.XPostImage || result.Items[1].Kind != functions.XPostVideo || !slices.Equal(ids, []string{"p0", "p1"}) {
		t.Fatalf("result %+v, ids %v", result, ids)
	}
	// A post without media answers with its text and no items.
	result, ids, err = callFetchPost(t, posts, "https://x.com/i/status/43")
	if err != nil || result.Items == nil || len(result.Items) != 0 || len(ids) != 0 || result.Text != "text only" {
		t.Fatalf("text-only post: %+v, %v, %v", result, ids, err)
	}

	var callErr *functions.Error
	if _, _, err := callFetchPost(t, posts, "https://example.com/fan/status/42"); !errors.As(err, &callErr) ||
		callErr.Code != wuphfpb.CallErrorCode_CALL_ERROR_CODE_INVALID_ARGUMENT {
		t.Fatalf("a foreign link: %v", err)
	}
	if _, _, err := callFetchPost(t, posts, "https://x.com/fan/status/99"); !errors.As(err, &callErr) ||
		callErr.Code != wuphfpb.CallErrorCode_CALL_ERROR_CODE_UNSUPPORTED {
		t.Fatalf("a post that is not public: %v", err)
	}
	// Every medium failing is a failure, not an empty answer.
	posts.skipped = 2
	if _, _, err := callFetchPost(t, posts, "https://x.com/fan/status/42"); err == nil {
		t.Fatal("a post none of whose media downloaded answered")
	}
}
