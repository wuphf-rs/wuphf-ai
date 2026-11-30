package telegramconnector

import (
	"fmt"
	"strings"

	"github.com/gotd/td/telegram/message"
	"github.com/gotd/td/telegram/message/styling"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// Links in a mirrored message's text (plan 089). The core sends the text
// whole and marks ranges of it that link somewhere: a link (with a label to
// show in its place, like Instagram's "Open on Instagram"), or a person the
// source mentioned. Telegram shows each as a text link, so a mention links to
// the topic that mirrors the person's chat in this group, else to their
// WhatsApp chat, and is never read as a Telegram @username.

// wordJoiner follows the "@" of a mention that has nowhere to link: it is
// invisible, and it stops Telegram from reading "@name" as a username.
const wordJoiner = "⁠"

// textLink is one range of a body's text, in byte offsets, that links to url.
// A label replaces the range's text when set; an empty url leaves the range
// plain (a mention with nowhere to link).
type textLink struct {
	start, end int
	url        string
	label      string
}

// richText is a body's text and the links in it.
type richText struct {
	text  string
	links []textLink
}

func plainText(text string) richText { return richText{text: text} }

// bodyText resolves a dispatch's text and spans for a send into chatID.
// Spans that do not fit the text, overlap or point nowhere are dropped.
func bodyText(text string, spans []*wuphfpb.TextSpan, chatID string) richText {
	body := richText{text: text}
	end := 0
	for _, span := range spans {
		start, stop := int(span.GetStart()), int(span.GetStart()+span.GetLength())
		if start < end || stop <= start || stop > len(text) {
			continue
		}
		link, ok := spanLink(span, chatID)
		if !ok {
			continue
		}
		link.start, link.end = start, stop
		body.links = append(body.links, link)
		end = stop
	}
	return body
}

// spanLink is where span points from a message in chatID.
func spanLink(span *wuphfpb.TextSpan, chatID string) (textLink, bool) {
	switch target := span.GetTarget().(type) {
	case *wuphfpb.TextSpan_Link:
		if target.Link.GetUrl() == "" {
			return textLink{}, false
		}
		return textLink{url: target.Link.GetUrl(), label: target.Link.GetLabel()}, true
	case *wuphfpb.TextSpan_Mention:
		return textLink{url: mentionURL(target.Mention, chatID)}, true
	}
	return textLink{}, false
}

// mentionURL links a mention to the topic of chatID that mirrors the person's
// chat, else to their WhatsApp chat by number; "" when neither is known.
func mentionURL(mention *wuphfpb.SpanMention, chatID string) string {
	if thread := mention.GetThreadId(); thread != "" {
		if kind, id, err := parseChatID(chatID); err == nil && kind == "channel" {
			return fmt.Sprintf("https://t.me/c/%d/%s", id, thread)
		}
	}
	if phone := mention.GetPhone(); phone != "" {
		return "https://wa.me/" + phone
	}
	return ""
}

// cut is the body shortened to its first n bytes (on a character boundary)
// plus suffix, keeping the links that end within.
func (r richText) cut(n int, suffix string) richText {
	cut := richText{text: r.text[:n] + suffix}
	for _, link := range r.links {
		if link.end <= n {
			cut.links = append(cut.links, link)
		}
	}
	return cut
}

// styled renders the body as Telegram styled text: plain runs, with a text
// link over each linked range. The first run is prefixed with prefix.
func (r richText) styled(prefix string) []message.StyledTextOption {
	var options []message.StyledTextOption
	plain := prefix
	at := 0
	for _, link := range r.links {
		plain += r.text[at:link.start]
		shown := r.text[link.start:link.end]
		if link.label != "" {
			shown = link.label
		}
		if link.url == "" {
			plain += strings.Replace(shown, "@", "@"+wordJoiner, 1)
		} else {
			if plain != "" {
				options = append(options, styling.Plain(plain))
				plain = ""
			}
			options = append(options, styling.TextURL(shown, link.url))
		}
		at = link.end
	}
	plain += r.text[at:]
	if plain != "" {
		options = append(options, styling.Plain(plain))
	}
	return options
}
