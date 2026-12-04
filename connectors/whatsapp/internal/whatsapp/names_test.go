package whatsappconnector

import (
	"strings"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

func TestFormatPersonName(t *testing.T) {
	t.Parallel()

	jid := types.NewJID("15550001111", types.DefaultUserServer)
	cases := []struct {
		name     string
		contact  types.ContactInfo
		pushHint string
		want     string
	}{
		{"saved contact uses address-book name", types.ContactInfo{FullName: "John Doe", PushName: "JD"}, "ignored", "John Doe"},
		{"business is tagged not numbered", types.ContactInfo{BusinessName: "Acme"}, "Acme Sales", "Acme (Business)"},
		{"unsaved with push hint shows id in brackets", types.ContactInfo{}, "Johnny", "Johnny (15550001111)"},
		{"unsaved falls back to stored push name", types.ContactInfo{PushName: "Stored"}, "", "Stored (15550001111)"},
		{"unknown person is just the id", types.ContactInfo{}, "", "15550001111"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := formatPersonName(jid, tc.contact, tc.pushHint); got != tc.want {
				t.Fatalf("formatPersonName() = %q, want %q", got, tc.want)
			}
		})
	}
}

// shown renders a name as the core's default topic templates do (plan
// 099), so the tests read as the topic names the owner sees: what this
// connector reported before plan 099.
func shown(name *wuphfpb.ChatName) string {
	if name == nil {
		return ""
	}
	switch name.GetKind() {
	case wuphfpb.ChatKind_CHAT_KIND_DIRECT:
		return "[P] " + shownPerson(name)
	case wuphfpb.ChatKind_CHAT_KIND_GROUP:
		if name.GetCommunity() != "" {
			return "[G] " + name.GetCommunity() + " › " + name.GetTitle()
		}
		return "[G] " + name.GetTitle()
	case wuphfpb.ChatKind_CHAT_KIND_CHANNEL:
		return "[C] " + name.GetTitle()
	case wuphfpb.ChatKind_CHAT_KIND_COMMUNITY:
		return "[G] " + name.GetTitle()
	case wuphfpb.ChatKind_CHAT_KIND_STATUS:
		return "📢 Status"
	}
	return name.GetTitle()
}

// shownPerson is the core's `name` of a person (ChatName::display).
func shownPerson(name *wuphfpb.ChatName) string {
	switch {
	case name.GetSaved() != "":
		return name.GetSaved()
	case name.GetBusiness() != "":
		return name.GetBusiness() + " (Business)"
	case name.GetPush() != "" && name.GetNumber() != "":
		return name.GetPush() + " (" + name.GetNumber() + ")"
	case name.GetPush() != "":
		return name.GetPush()
	case name.GetNumber() != "":
		return name.GetNumber()
	}
	return name.GetTitle()
}

// untagged is the name a pre-plan-099 title like "[G] Family" stands for,
// for the test namers.
func untagged(title string) *wuphfpb.ChatName {
	for tag, kind := range map[string]wuphfpb.ChatKind{
		"[P] ": wuphfpb.ChatKind_CHAT_KIND_DIRECT,
		"[G] ": wuphfpb.ChatKind_CHAT_KIND_GROUP,
		"[C] ": wuphfpb.ChatKind_CHAT_KIND_CHANNEL,
	} {
		if rest, ok := strings.CutPrefix(title, tag); ok {
			return &wuphfpb.ChatName{Kind: kind, Title: rest}
		}
	}
	if title == "" {
		return nil
	}
	return &wuphfpb.ChatName{Kind: wuphfpb.ChatKind_CHAT_KIND_GROUP, Title: title}
}

// A person's parts render as formatPersonName joins them: the core's
// default direct template names the topic as this connector used to.
func TestPersonPartsRenderAsTheyAlwaysWere(t *testing.T) {
	t.Parallel()
	jid := types.NewJID("15551234", types.DefaultUserServer)
	for _, tc := range []struct {
		contact  types.ContactInfo
		pushHint string
	}{
		{types.ContactInfo{FullName: "Alice", PushName: "Al"}, ""},
		{types.ContactInfo{BusinessName: "Shop"}, ""},
		{types.ContactInfo{PushName: "Al"}, ""},
		{types.ContactInfo{PushName: "Al"}, "Allie"},
		{types.ContactInfo{}, ""},
	} {
		parts := personParts(jid, tc.contact, tc.pushHint)
		if got, want := shownPerson(parts), formatPersonName(jid, tc.contact, tc.pushHint); got != want {
			t.Errorf("%+v: parts show %q, want %q", tc.contact, got, want)
		}
		if parts.GetNumber() != "15551234" || parts.GetKind() != wuphfpb.ChatKind_CHAT_KIND_DIRECT {
			t.Errorf("%+v: parts %v", tc.contact, parts)
		}
	}
}

func TestATitledNameNeedsATitle(t *testing.T) {
	t.Parallel()
	if got := titledName(wuphfpb.ChatKind_CHAT_KIND_CHANNEL, " Tech News "); shown(got) != "[C] Tech News" {
		t.Fatalf("titledName() = %v", got)
	}
	if got := titledName(wuphfpb.ChatKind_CHAT_KIND_GROUP, " "); got != nil {
		t.Fatalf("titledName() = %v, want nil for no title", got)
	}
}
