package rendering

import (
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

func TestSenderLabel(t *testing.T) {
	member := &wuphfpb.MessageCreateDispatch{
		Participant: new("telegram:user:9"),
		SenderName:  new("Alice"),
	}
	owner := &wuphfpb.MessageCreateDispatch{
		Participant: new("telegram:user:1"),
		SenderName:  new("Me"),
		ByOwner:     true,
	}
	for _, test := range []struct {
		name         string
		dispatch     labelled
		ownerAccount bool
		want         string
	}{
		{"a member", member, true, "🗣️: Alice"},
		{"the owner, posting as the owner", owner, true, ""},
		{"the owner, posting as another account", owner, false, "🗣️: Me"},
		{"no participant", &wuphfpb.MessageCreateDispatch{SenderName: new("Alice")}, true, ""},
		{"no name", &wuphfpb.MessageCreateDispatch{Participant: new("telegram:user:9")}, true, "🗣️: telegram:user:9"},
		{"a note", &wuphfpb.MessageCreateDispatch{Participant: new("x"), SystemNote: true}, true, ""},
		{"a post", &wuphfpb.MessageCreateDispatch{Participant: new("x"), Post: true}, true, ""},
		{"an edit", &wuphfpb.MessageEditDispatch{Participant: new("x"), SenderName: new("Bob")}, true, "🗣️: Bob"},
		{"the owner's edit", &wuphfpb.MessageEditDispatch{Participant: new("x"), ByOwner: true}, true, ""},
	} {
		if got := SenderLabel(test.dispatch, test.ownerAccount); got != test.want {
			t.Errorf("%s: label %q, want %q", test.name, got, test.want)
		}
	}
}
