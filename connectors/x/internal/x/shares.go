package xconnector

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

// postSource reads public posts and stores their media; *PostFetcher is one.
type postSource interface {
	Fetch(ctx context.Context, id string) (Post, error)
	Store(ctx context.Context, post Post) ([]*wuphfpb.Attachment, int, error)
}

// WithPosts resolves shared posts through posts: their author, text and media
// join the message (nil: the message keeps the post's link only).
func (m *MediaCodec) WithPosts(posts postSource) *MediaCodec {
	m.posts = posts
	return m
}

// share brings a shared post into the message. XChat carries only the post's
// link, which twittermeow already put in the message text, so the post is
// read from X's public embed endpoint. A post that cannot be read stays a
// link: it may be protected, which the link still opens for the owner.
func (m *MediaCodec) share(ctx context.Context, messageID string, tweet *types.AttachmentTweet) ([]*wuphfpb.Attachment, []string) {
	if m.posts == nil {
		return nil, nil
	}
	id, ok := functions.ParseXPostLink(tweet.ExpandedURL)
	if !ok {
		return nil, nil
	}
	post, err := m.posts.Fetch(ctx, id)
	if err != nil {
		if !errors.Is(err, ErrPostUnavailable) && ctx.Err() == nil {
			m.logger.Warn().Err(err).Str("message_id", messageID).Str("post", id).Msg("shared X post not resolved")
		}
		return nil, nil
	}
	attachments, skipped, err := m.posts.Store(ctx, post)
	if err != nil {
		return nil, nil
	}
	lines := []string{shareText(post)}
	if skipped > 0 {
		lines = append(lines, fmt.Sprintf("📎 %d medium/media of the post could not be bridged; open the link to see them", skipped))
	}
	return attachments, lines
}

// shareText renders a shared post's author and text:
//
//	🔁 Jack (@jack):
//	just setting up my twttr
func shareText(post Post) string {
	author := "@" + post.Author
	if post.AuthorName != "" && post.AuthorName != post.Author {
		author = fmt.Sprintf("%s (@%s)", post.AuthorName, post.Author)
	}
	if post.Author == "" {
		author = "a post"
	}
	if post.Text == "" {
		return "🔁 " + author
	}
	return "🔁 " + author + ":\n" + strings.TrimSpace(post.Text)
}
