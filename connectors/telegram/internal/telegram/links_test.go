package telegramconnector

import (
	"fmt"
	"slices"
	"testing"
	"unicode/utf16"

	"github.com/gotd/td/telegram/message"
	"github.com/gotd/td/telegram/message/entity"
	"github.com/gotd/td/telegram/message/styling"
	"github.com/gotd/td/tg"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// rendered is what Telegram receives for options: the text, and each text
// link as "<linked text> → <url>".
func rendered(t *testing.T, options []message.StyledTextOption) (string, []string) {
	t.Helper()
	var builder entity.Builder
	if err := styling.Perform(&builder, options...); err != nil {
		t.Fatal(err)
	}
	text, entities := builder.Complete()
	// Telegram counts offsets in UTF-16 units.
	units := utf16.Encode([]rune(text))
	var links []string
	for _, class := range entities {
		link, ok := class.(*tg.MessageEntityTextURL)
		if !ok {
			continue
		}
		linked := string(utf16.Decode(units[link.Offset : link.Offset+link.Length]))
		links = append(links, fmt.Sprintf("%s → %s", linked, link.URL))
	}
	slices.Sort(links)
	return text, links
}

func mentionSpan(start, length int, thread, phone string) *wuphfpb.TextSpan {
	mention := &wuphfpb.SpanMention{UserChatId: "1@lid"}
	if thread != "" {
		mention.ThreadId = &thread
	}
	if phone != "" {
		mention.Phone = &phone
	}
	return &wuphfpb.TextSpan{Start: uint32(start), Length: uint32(length), Target: &wuphfpb.TextSpan_Mention{Mention: mention}}
}

func TestMentionsLinkToTheirTopicElseTheirNumber(t *testing.T) {
	t.Parallel()
	// "é" is two bytes: "@Bob" is bytes 7..11, "@Carol" 16..22, "@Dan" 27..31.
	text := "hé hi @Bob and @Carol and @Dan"
	spans := []*wuphfpb.TextSpan{
		mentionSpan(7, 4, "55", "15550001111"),
		mentionSpan(16, 6, "", "15550002222"),
		mentionSpan(27, 4, "", ""),
	}
	got, links := rendered(t, attributedText("Alice", "p1", bodyText(text, spans, "telegram:channel:4350116464")))
	want := "🗣️: Alice\n\nhé hi @Bob and @Carol and @" + wordJoiner + "Dan"
	if got != want {
		t.Fatalf("text = %q, want %q", got, want)
	}
	wantLinks := []string{
		"@Bob → https://t.me/c/4350116464/55",
		"@Carol → https://wa.me/15550002222",
	}
	if !slices.Equal(links, wantLinks) {
		t.Fatalf("links = %q, want %q", links, wantLinks)
	}
}

func TestALabelledLinkShowsItsLabel(t *testing.T) {
	t.Parallel()
	url := "https://www.instagram.com/p/DgUWXGlsVpU/"
	text := "a post\n" + url
	label := "Open on Instagram"
	spans := []*wuphfpb.TextSpan{{
		Start: uint32(len("a post\n")), Length: uint32(len(url)),
		Target: &wuphfpb.TextSpan_Link{Link: &wuphfpb.SpanLink{Url: url, Label: &label}},
	}}
	got, links := rendered(t, attributedText("", "", bodyText(text, spans, "telegram:channel:1")))
	if got != "a post\nOpen on Instagram" {
		t.Fatalf("text = %q", got)
	}
	if !slices.Equal(links, []string{"Open on Instagram → " + url}) {
		t.Fatalf("links = %q", links)
	}
}

func TestSpansThatDoNotFitAreDropped(t *testing.T) {
	t.Parallel()
	spans := []*wuphfpb.TextSpan{
		mentionSpan(0, 4, "", "1"),
		mentionSpan(2, 4, "", "2"),  // overlaps the first
		mentionSpan(5, 10, "", "3"), // runs past the end
	}
	body := bodyText("@Bob x", spans, "telegram:channel:1")
	if len(body.links) != 1 || body.links[0].url != "https://wa.me/1" {
		t.Fatalf("links = %+v", body.links)
	}
	// A cut caption keeps only the links that end before the cut.
	if cut := body.cut(2, "…"); cut.text != "@B…" || len(cut.links) != 0 {
		t.Fatalf("cut = %+v", cut)
	}
}
