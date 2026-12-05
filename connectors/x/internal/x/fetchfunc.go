package xconnector

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/rs/zerolog"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// FetchPostRequestSchema describes functions.XFetchPostArgs.
const FetchPostRequestSchema = `{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "x.fetch_post@1 args",
  "description": "Read a public X post and download its media.",
  "type": "object",
  "properties": {
    "url": {"type": "string", "description": "An x.com or twitter.com /<user>/status/<id> or /i/status/<id> link."}
  },
  "required": ["url"]
}`

// FetchPostResponseSchema describes functions.XFetchPostResult.
const FetchPostResponseSchema = `{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "x.fetch_post@1 result",
  "description": "The downloaded media are the result's media ids, in items order. A post without media has no items.",
  "type": "object",
  "properties": {
    "items": {"type": "array", "items": {"type": "object", "properties": {"kind": {"enum": ["video", "image"]}}, "required": ["kind"]}},
    "author": {"type": "string", "description": "The poster's handle, without the @."},
    "text": {"type": "string", "description": "The post's text, short links expanded."},
    "skipped": {"type": "integer", "description": "Media left out: too large, or a failed download."}
  },
  "required": ["items"]
}`

// fetchPostDeadline is the deadline the core gives a call that names none: a
// post of four videos takes four downloads.
const fetchPostDeadline = 60 * time.Second

// FetchPostFunction returns the x.fetch_post@1 declaration and handler. It
// reads posts from X's public embed endpoint, never as the linked account.
func FetchPostFunction(posts postSource, maxConcurrency uint32, logger zerolog.Logger) functions.Function {
	return functions.Function{
		Name:            functions.XFetchPostName,
		Major:           functions.XFetchPostMajor,
		RequestSchema:   FetchPostRequestSchema,
		ResponseSchema:  FetchPostResponseSchema,
		Idempotent:      true, // a read; running it twice only uploads twice
		MaxConcurrency:  maxConcurrency,
		DefaultDeadline: fetchPostDeadline,
		Handle:          fetchPostHandler{posts: posts, logger: logger}.handle,
	}
}

type fetchPostHandler struct {
	posts  postSource
	logger zerolog.Logger
}

func (h fetchPostHandler) handle(ctx context.Context, call functions.Call) (functions.Result, error) {
	var args functions.XFetchPostArgs
	if err := json.Unmarshal(call.Args, &args); err != nil {
		return functions.Result{}, functions.InvalidArgument("decode %s args: %v", functions.XFetchPostName, err)
	}
	id, ok := functions.ParseXPostLink(args.URL)
	if !ok {
		return functions.Result{}, functions.InvalidArgument("%q is not an X post link", args.URL)
	}
	post, err := h.posts.Fetch(ctx, id)
	if errors.Is(err, ErrPostUnavailable) {
		// Retrying elsewhere cannot help: the post is not public.
		return functions.Result{}, functions.Unsupported("post %s: %v", id, err)
	}
	if err != nil {
		return functions.Result{}, fmt.Errorf("fetch post %s: %w", id, err)
	}
	attachments, skipped, err := h.posts.Store(ctx, post)
	if err != nil {
		return functions.Result{}, err
	}
	if len(post.Media) > 0 && len(attachments) == 0 {
		return functions.Result{}, fmt.Errorf("fetch post %s: none of its %d media could be downloaded", id, len(post.Media))
	}
	result := functions.XFetchPostResult{
		Items:   make([]functions.XPostItem, 0, len(attachments)),
		Author:  post.Author,
		Text:    post.Text,
		Skipped: skipped,
	}
	mediaIDs := make([]string, 0, len(attachments))
	for _, attachment := range attachments {
		kind := functions.XPostImage
		if attachment.GetKind() == wuphfpb.Attachment_KIND_VIDEO {
			kind = functions.XPostVideo
		}
		result.Items = append(result.Items, functions.XPostItem{Kind: kind})
		mediaIDs = append(mediaIDs, attachment.GetMediaId())
	}
	return functions.Result{Body: result, MediaIDs: mediaIDs}, nil
}
