// The x.fetch_post@1 contract, shared by its provider (the X connector) and
// its callers (wuphf-misc), so both sides encode the same bodies and agree on
// which links are posts.

package functions

import (
	"net/url"
	"regexp"
	"strings"
)

const (
	XFetchPostName  = "x.fetch_post"
	XFetchPostMajor = 1
)

// XFetchPostArgs are the args of x.fetch_post@1.
type XFetchPostArgs struct {
	// URL is a post link (see ParseXPostLink).
	URL string `json:"url"`
}

// XFetchPostResult is the result of x.fetch_post@1. The downloaded media are
// the result's media ids, in Items order. A post without media has no items.
type XFetchPostResult struct {
	Items []XPostItem `json:"items"`
	// Author is the poster's handle, without the @.
	Author string `json:"author,omitempty"`
	// Text is the post's text, with X's short links expanded.
	Text string `json:"text,omitempty"`
	// Skipped counts the post's media left out (too large, or a download
	// that failed).
	Skipped int `json:"skipped,omitempty"`
}

// XPostItem describes one downloaded medium.
type XPostItem struct {
	// Kind is "video" or "image". An animated GIF is a video (X serves it
	// as an MP4).
	Kind string `json:"kind"`
}

// Kinds of XPostItem.
const (
	XPostVideo = "video"
	XPostImage = "image"
)

// xPostPath matches /<user>/status/<id> and /i/status/<id>, with an optional
// trailing segment X appends (/photo/1, /video/1, /analytics).
var xPostPath = regexp.MustCompile(`^/(?:\w{1,15}|i(?:/web)?)/status(?:es)?/(\d{1,20})(?:/[\w/]*)?$`)

var xPostHosts = map[string]bool{
	"x.com": true, "www.x.com": true, "mobile.x.com": true,
	"twitter.com": true, "www.twitter.com": true, "mobile.twitter.com": true,
}

// ParseXPostLink returns the id of an x.com or twitter.com post link. Query
// and fragment are ignored. Profiles and other hosts are not post links.
func ParseXPostLink(raw string) (id string, ok bool) {
	link, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || (link.Scheme != "http" && link.Scheme != "https") {
		return "", false
	}
	if !xPostHosts[strings.ToLower(link.Hostname())] {
		return "", false
	}
	match := xPostPath.FindStringSubmatch(link.Path)
	if match == nil {
		return "", false
	}
	return match[1], true
}

// xLinkCandidate finds URL-like words that mention X; each is then checked
// with ParseXPostLink.
var xLinkCandidate = regexp.MustCompile(`(?i)https?://(?:(?:www|mobile)\.)?(?:x|twitter)\.com/[^\s<>"']+`)

// XPostLinks returns the post links in text, in order, one per post id.
func XPostLinks(text string) []string {
	var links []string
	seen := map[string]bool{}
	for _, candidate := range xLinkCandidate.FindAllString(text, -1) {
		candidate = strings.TrimRight(candidate, ".,;:!?)]}")
		id, ok := ParseXPostLink(candidate)
		if !ok || seen[id] {
			continue
		}
		seen[id] = true
		links = append(links, candidate)
	}
	return links
}
