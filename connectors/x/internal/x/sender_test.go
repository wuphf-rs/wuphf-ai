package xconnector

import (
	"context"
	"encoding/base64"
	"strings"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

type reaction struct {
	chat, target, emoji string
	remove              bool
}

type fakeSendClient struct {
	sent      []twittermeow.SendEncryptedMessageOpts
	edits     []twittermeow.SendEncryptedEditOpts
	deletes   []twittermeow.DeleteXChatMessageOpts
	reactions []reaction
	response  *response.SendMessageMutationResponse
}

// sendResponse is a send response in the wrapper form X returns: a
// SendMessageEventResponse holding the encoded message event.
func sendResponse(t *testing.T, sequenceID string) *response.SendMessageMutationResponse {
	t.Helper()
	inner, err := payload.Encode(&payload.MessageEvent{SequenceId: &sequenceID})
	if err != nil {
		t.Fatal(err)
	}
	innerB64 := base64.StdEncoding.EncodeToString(inner)
	outer, err := payload.Encode(&payload.SendMessageEventResponse{MessageEvent: &innerB64})
	if err != nil {
		t.Fatal(err)
	}
	var resp response.SendMessageMutationResponse
	resp.Data.XChatSendCreateMessageEvent.EncodedMessageEvent = base64.StdEncoding.EncodeToString(outer)
	return &resp
}

func (f *fakeSendClient) SendEncryptedMessage(_ context.Context, opts twittermeow.SendEncryptedMessageOpts) (*response.SendMessageMutationResponse, error) {
	f.sent = append(f.sent, opts)
	return f.response, nil
}

func (f *fakeSendClient) SendEncryptedEdit(_ context.Context, opts twittermeow.SendEncryptedEditOpts) (*response.SendMessageMutationResponse, error) {
	f.edits = append(f.edits, opts)
	return &response.SendMessageMutationResponse{}, nil
}

func (f *fakeSendClient) DeleteXChatMessage(_ context.Context, opts twittermeow.DeleteXChatMessageOpts) error {
	f.deletes = append(f.deletes, opts)
	return nil
}

func (f *fakeSendClient) SendXChatReaction(_ context.Context, chat, target, emoji string, remove, _ bool) (*response.SendMessageMutationResponse, error) {
	f.reactions = append(f.reactions, reaction{chat, target, emoji, remove})
	return &response.SendMessageMutationResponse{}, nil
}

func TestSendReturnsTheSequenceIDTheEchoCarries(t *testing.T) {
	client := &fakeSendClient{response: sendResponse(t, "777")}
	sender := NewSender(client, memoryReactions{})
	name := "Alice"
	id, thread, err := sender.SendMessage(context.Background(), &wuphfpb.MessageCreateDispatch{
		TargetChatId:             "1-2",
		Text:                     ptr("hello"),
		ReplyToPlatformMessageId: ptr("700"),
		Participant:              ptr("tg:5"),
		SenderName:               &name,
	})
	if err != nil {
		t.Fatal(err)
	}
	if id != "777" || thread != "" {
		t.Fatalf("SendMessage = %q, %q", id, thread)
	}
	opts := client.sent[0]
	if opts.ConversationID != "1-2" || opts.ReplyTo == nil || *opts.ReplyTo.ReplyingToMessageSequenceId != "700" {
		t.Fatalf("opts = %+v", opts)
	}
	if !strings.HasPrefix(opts.Text, "🗣️: Alice\n\n") || !strings.HasSuffix(opts.Text, "hello") {
		t.Fatalf("a group member's copy starts with the sender label, got %q", opts.Text)
	}
}

func TestSendRefusesWhatXCannotTake(t *testing.T) {
	sender := NewSender(&fakeSendClient{}, memoryReactions{})
	if _, _, err := sender.SendMessage(context.Background(), &wuphfpb.MessageCreateDispatch{TargetChatId: "1-2"}); err == nil {
		t.Fatal("an empty dispatch must be refused")
	}
	if _, err := sentSequenceID(&response.SendMessageMutationResponse{}); err == nil {
		t.Fatal("a response without an event must be refused")
	}
	refused := &response.SendMessageMutationResponse{}
	refused.Errors = append(refused.Errors, struct {
		Message string `json:"message,omitempty"`
	}{Message: "nope"})
	if _, err := sentSequenceID(refused); err == nil || !strings.Contains(err.Error(), "nope") {
		t.Fatalf("X's refusal is reported: %v", err)
	}
}

func TestEditAndDeleteAddressTheSequenceID(t *testing.T) {
	client := &fakeSendClient{}
	sender := NewSender(client, memoryReactions{})
	id, err := sender.EditMessage(context.Background(), &wuphfpb.MessageEditDispatch{
		TargetChatId: "1-2", TargetPlatformMessageId: "777", Text: ptr("fixed"),
	})
	if err != nil || id != "777" || client.edits[0].TargetMessageSequenceID != "777" || client.edits[0].UpdatedText != "fixed" {
		t.Fatalf("edit = %q, %v, %+v", id, err, client.edits)
	}
	id, err = sender.DeleteMessage(context.Background(), &wuphfpb.MessageDeleteDispatch{TargetChatId: "1-2", TargetPlatformMessageId: "777"})
	if err != nil || id != "777" || !client.deletes[0].DeleteForAll || client.deletes[0].SequenceIDs[0] != "777" {
		t.Fatalf("delete = %q, %v, %+v", id, err, client.deletes)
	}
}

func TestReactionsAreTheOwnersOnly(t *testing.T) {
	client := &fakeSendClient{}
	book := memoryReactions{}
	sender := NewSender(client, book)
	ctx := context.Background()
	react := func(emoji string, byOwner bool) {
		t.Helper()
		if _, err := sender.ApplyReaction(ctx, &wuphfpb.ReactionDispatch{
			TargetChatId: "1-2", TargetPlatformMessageId: "777", Emoji: emoji, ByOwner: byOwner,
		}); err != nil {
			t.Fatal(err)
		}
	}
	react("😂", false)
	if len(client.reactions) != 0 {
		t.Fatal("someone else's reaction is not set on the owner's account")
	}
	react("👍", true)
	react("👍", true) // unchanged: nothing sent
	react("", true)  // clear: removes the one set before
	want := []reaction{{"1-2", "777", "👍", false}, {"1-2", "777", "👍", true}}
	if len(client.reactions) != len(want) {
		t.Fatalf("reactions = %+v", client.reactions)
	}
	for i := range want {
		if client.reactions[i] != want[i] {
			t.Fatalf("reaction %d = %+v, want %+v", i, client.reactions[i], want[i])
		}
	}
	if len(book) != 0 {
		t.Fatal("a cleared reaction is forgotten")
	}
}

func ptr(s string) *string { return &s }
