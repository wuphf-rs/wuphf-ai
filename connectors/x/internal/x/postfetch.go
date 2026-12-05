package xconnector

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"html"
	"io"
	"math"
	"net/http"
	"net/url"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// syndicationEndpoint is X's public embed endpoint: the JSON the embedded-post
// widget renders, served without login for public posts.
const syndicationEndpoint = "https://cdn.syndication.twimg.com/tweet-result"

const (
	// maxPostResponseBytes caps a post's JSON.
	maxPostResponseBytes = 2 << 20
	// postHTTPTimeout backs up the callers' deadlines for one request, a
	// large video's download included.
	postHTTPTimeout = 5 * time.Minute
	// postUserAgent is a browser's, as the widget's requests are; X serves
	// the endpoint to any client today.
	postUserAgent = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"
)

// ErrPostUnavailable is a post X does not serve publicly: deleted, protected,
// or from a suspended account.
var ErrPostUnavailable = errors.New("the post is not public, or no longer exists")

// Post is a public post as the embed endpoint describes it.
type Post struct {
	ID string
	// Author is the poster's handle; AuthorName their display name.
	Author     string
	AuthorName string
	// Text has X's short links expanded and the media's link removed.
	Text  string
	Media []PostMedium
}

// PostMedium is one photo, video or GIF of a post.
type PostMedium struct {
	Kind wuphfpb.Attachment_Kind
	// Animated marks a GIF (X serves GIFs as silent looping MP4s).
	Animated bool
	MIME     string
	FileName string
	// URLs are the medium's renditions, best first; a rendition over the
	// download cap gives way to the next.
	URLs []string
}

// PostFetcher reads public posts and their media from X's embed endpoint. It
// sends no account cookies, so it never acts as the linked account, but it
// goes through the connector's proxy like every other X request.
type PostFetcher struct {
	http     *http.Client
	endpoint string
	core     coreMedia
	logger   zerolog.Logger
}

// NewPostFetcher fetches through proxy (empty: directly) and stores media in
// core.
func NewPostFetcher(proxy string, core coreMedia, logger zerolog.Logger) (*PostFetcher, error) {
	transport := http.DefaultTransport.(*http.Transport).Clone()
	if proxy != "" {
		proxyURL, err := url.Parse(proxy)
		if err != nil {
			return nil, fmt.Errorf("parse the proxy URL: %w", err)
		}
		transport.Proxy = http.ProxyURL(proxyURL)
	} else {
		transport.Proxy = nil
	}
	return &PostFetcher{
		http:     &http.Client{Transport: transport, Timeout: postHTTPTimeout},
		endpoint: syndicationEndpoint,
		core:     core,
		logger:   logger,
	}, nil
}

// syndicationPost is the part of the endpoint's JSON the fetcher reads.
type syndicationPost struct {
	Typename string `json:"__typename"`
	ID       string `json:"id_str"`
	Text     string `json:"text"`
	User     struct {
		Name       string `json:"name"`
		ScreenName string `json:"screen_name"`
	} `json:"user"`
	Entities struct {
		URLs []struct {
			URL         string `json:"url"`
			ExpandedURL string `json:"expanded_url"`
		} `json:"urls"`
		Media []struct {
			URL string `json:"url"`
		} `json:"media"`
	} `json:"entities"`
	MediaDetails []struct {
		Type          string `json:"type"`
		MediaURLHTTPS string `json:"media_url_https"`
		VideoInfo     struct {
			Variants []syndicationVariant `json:"variants"`
		} `json:"video_info"`
	} `json:"mediaDetails"`
}

// syndicationVariant is one rendition of a video or GIF.
type syndicationVariant struct {
	Bitrate     int    `json:"bitrate"`
	ContentType string `json:"content_type"`
	URL         string `json:"url"`
}

// Fetch reads the post id. A post X does not serve publicly is
// ErrPostUnavailable.
func (f *PostFetcher) Fetch(ctx context.Context, id string) (Post, error) {
	query := url.Values{"id": {id}, "token": {syndicationToken(id)}}
	body, status, err := f.get(ctx, f.endpoint+"?"+query.Encode(), maxPostResponseBytes)
	if err != nil {
		return Post{}, err
	}
	if status == http.StatusNotFound {
		return Post{}, ErrPostUnavailable
	}
	if status != http.StatusOK {
		return Post{}, fmt.Errorf("X's embed endpoint answered HTTP %d", status)
	}
	var raw syndicationPost
	if err := json.Unmarshal(body, &raw); err != nil {
		return Post{}, fmt.Errorf("decode the post: %w", err)
	}
	// A removed or protected post is a TweetTombstone; an unknown id can be
	// an empty object.
	if raw.Typename != "Tweet" {
		return Post{}, ErrPostUnavailable
	}
	return raw.post(id), nil
}

func (raw syndicationPost) post(id string) Post {
	text := html.UnescapeString(raw.Text)
	for _, link := range raw.Entities.URLs {
		if link.URL != "" && link.ExpandedURL != "" {
			text = strings.ReplaceAll(text, link.URL, link.ExpandedURL)
		}
	}
	// The text ends with a t.co link to its own media, which the media are.
	for _, media := range raw.Entities.Media {
		if media.URL != "" {
			text = strings.ReplaceAll(text, media.URL, "")
		}
	}
	post := Post{
		ID:         cmp.Or(raw.ID, id),
		Author:     raw.User.ScreenName,
		AuthorName: raw.User.Name,
		Text:       strings.TrimSpace(text),
	}
	for _, details := range raw.MediaDetails {
		switch details.Type {
		case "photo":
			if details.MediaURLHTTPS == "" {
				continue
			}
			post.Media = append(post.Media, PostMedium{
				Kind:     wuphfpb.Attachment_KIND_IMAGE,
				MIME:     "image/jpeg",
				FileName: "photo.jpg",
				// The original first; the default size if it is too large.
				URLs: []string{withQuery(details.MediaURLHTTPS, "name", "orig"), details.MediaURLHTTPS},
			})
		case "video", "animated_gif":
			// MP4 renditions, highest bitrate first (the HLS playlist is
			// not a file).
			variants := slices.Clone(details.VideoInfo.Variants)
			variants = slices.DeleteFunc(variants, func(v syndicationVariant) bool {
				return v.ContentType != "video/mp4" || v.URL == ""
			})
			slices.SortStableFunc(variants, func(a, b syndicationVariant) int {
				return cmp.Compare(b.Bitrate, a.Bitrate)
			})
			if len(variants) == 0 {
				continue
			}
			medium := PostMedium{Kind: wuphfpb.Attachment_KIND_VIDEO, MIME: "video/mp4", FileName: "video.mp4"}
			if details.Type == "animated_gif" {
				medium.Animated = true
				medium.FileName = "animation.mp4"
			}
			for _, variant := range variants {
				medium.URLs = append(medium.URLs, variant.URL)
			}
			post.Media = append(post.Media, medium)
		}
	}
	return post
}

// Store downloads each medium's best rendition that fits the cap and stores
// it in the core. A medium none of whose renditions could be stored counts as
// skipped; only a cancelled ctx is an error.
func (f *PostFetcher) Store(ctx context.Context, post Post) (attachments []*wuphfpb.Attachment, skipped int, err error) {
	for index, medium := range post.Media {
		stored, err := f.store(ctx, medium)
		if err != nil {
			if ctx.Err() != nil {
				return nil, 0, ctx.Err()
			}
			f.logger.Warn().Err(err).Str("post", post.ID).Int("item", index).Msg("medium of an X post skipped")
			skipped++
			continue
		}
		attachments = append(attachments, stored)
	}
	return attachments, skipped, nil
}

func (f *PostFetcher) store(ctx context.Context, medium PostMedium) (*wuphfpb.Attachment, error) {
	var lastErr error
	for _, link := range medium.URLs {
		data, status, err := f.get(ctx, link, maxMediaBytes)
		if err == nil && status != http.StatusOK {
			err = fmt.Errorf("HTTP %d", status)
		}
		if err != nil {
			if ctx.Err() != nil {
				return nil, ctx.Err()
			}
			lastErr = err
			continue
		}
		size := uint64(len(data))
		return f.core.Upload(ctx, &wuphfpb.MediaMetadata{
			Kind:      medium.Kind,
			FileName:  &medium.FileName,
			MimeType:  &medium.MIME,
			SizeBytes: &size,
			Animated:  medium.Animated,
		}, data)
	}
	if lastErr == nil {
		lastErr = errors.New("no rendition")
	}
	return nil, lastErr
}

// errTooLarge is a body over its cap.
var errTooLarge = errors.New("too large")

// get reads link's body, up to limit bytes. No cookies are sent.
func (f *PostFetcher) get(ctx context.Context, link string, limit int64) ([]byte, int, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return nil, 0, err
	}
	req.Header.Set("User-Agent", postUserAgent)
	resp, err := f.http.Do(req)
	if err != nil {
		return nil, 0, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 64<<10))
		return nil, resp.StatusCode, nil
	}
	if resp.ContentLength > limit {
		return nil, resp.StatusCode, fmt.Errorf("%w: %d bytes", errTooLarge, resp.ContentLength)
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil {
		return nil, resp.StatusCode, err
	}
	if int64(len(body)) > limit {
		return nil, resp.StatusCode, fmt.Errorf("%w: over %d MiB", errTooLarge, limit>>20)
	}
	return body, resp.StatusCode, nil
}

// syndicationToken is the token the embed widget sends: the id / 1e15 * π in
// base 36, without zeros or the point. The endpoint does not check it today
// (any token is served), so a float rounding differently from the widget's
// is harmless; it is sent in case X starts checking its presence.
func syndicationToken(id string) string {
	n, err := strconv.ParseFloat(id, 64)
	if err != nil || n <= 0 {
		return "a"
	}
	const digits = "0123456789abcdefghijklmnopqrstuvwxyz"
	value := n / 1e15 * math.Pi
	whole := math.Floor(value)
	token := strconv.FormatInt(int64(whole), 36)
	frac := value - whole
	for i := 0; i < 12 && frac > 0; i++ {
		frac *= 36
		digit := int(frac)
		token += string(digits[digit])
		frac -= float64(digit)
	}
	token = strings.ReplaceAll(token, "0", "")
	if token == "" {
		return "a"
	}
	return token
}

// withQuery sets key=value on link's query.
func withQuery(link, key, value string) string {
	parsed, err := url.Parse(link)
	if err != nil {
		return link
	}
	query := parsed.Query()
	query.Set(key, value)
	parsed.RawQuery = query.Encode()
	return parsed.String()
}
