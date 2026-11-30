package instagramconnector

import (
	"strings"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// postLinkLabel is what a target that shows links (Telegram) shows in place
// of a post's or reel's link line (plan 089).
const postLinkLabel = "Open on Instagram"

// postLinkSpans finds the lines of text that are a post's or reel's link and
// nothing else (the link a share ends with), writes each in its canonical
// form, without the tracking query, and marks it with a span labelled
// postLinkLabel. A target that cannot show links shows the link itself.
// Links inside other text are left alone.
func postLinkSpans(text string) (string, []*wuphfpb.TextSpan) {
	lines := strings.Split(text, "\n")
	var spans []*wuphfpb.TextSpan
	offset := 0
	for index, line := range lines {
		if link, ok := parseShareLink(line); ok && !strings.ContainsAny(strings.TrimSpace(line), " \t") {
			url, label := link.canonical(), postLinkLabel
			lines[index] = url
			spans = append(spans, &wuphfpb.TextSpan{
				Start:  uint32(offset),
				Length: uint32(len(url)),
				Target: &wuphfpb.TextSpan_Link{Link: &wuphfpb.SpanLink{Url: url, Label: &label}},
			})
		}
		offset += len(lines[index]) + len("\n")
	}
	return strings.Join(lines, "\n"), spans
}
