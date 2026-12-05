package functions

import (
	"slices"
	"testing"
)

func TestParseXPostLink(t *testing.T) {
	t.Parallel()
	for _, test := range []struct {
		link string
		id   string
	}{
		{"https://x.com/jack/status/20", "20"},
		{"https://twitter.com/jack/status/20?s=46&t=abc", "20"},
		{"https://mobile.twitter.com/jack/status/20", "20"},
		{"https://WWW.X.com/jack/status/20#reply", "20"},
		{"https://x.com/i/status/1590450458929618944", "1590450458929618944"},
		{"https://x.com/i/web/status/20", "20"},
		{"https://x.com/someone/status/20/photo/1", "20"},
		{"https://twitter.com/someone/statuses/20", "20"},
		{"https://x.com/someone", ""},
		{"https://x.com/someone/status/", ""},
		{"https://x.com/someone/status/abc", ""},
		{"https://x.com.evil.example/jack/status/20", ""},
		{"https://example.com/jack/status/20", ""},
		{"ftp://x.com/jack/status/20", ""},
		{"x.com/jack/status/20", ""},
	} {
		id, ok := ParseXPostLink(test.link)
		if id != test.id || ok != (test.id != "") {
			t.Errorf("ParseXPostLink(%q) = %q, %v; want %q", test.link, id, ok, test.id)
		}
	}
}

func TestXPostLinks(t *testing.T) {
	t.Parallel()
	text := "look (https://x.com/a/status/1?s=20) and https://twitter.com/b/status/2. " +
		"again https://mobile.x.com/a/status/1 and a profile https://x.com/a " +
		"and https://example.com/a/status/3"
	got := XPostLinks(text)
	want := []string{"https://x.com/a/status/1?s=20", "https://twitter.com/b/status/2"}
	if !slices.Equal(got, want) {
		t.Fatalf("XPostLinks = %q, want %q", got, want)
	}
}
