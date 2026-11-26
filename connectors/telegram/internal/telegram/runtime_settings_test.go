package telegramconnector

import (
	"context"
	"testing"

	"github.com/gotd/td/bin"
	"github.com/gotd/td/telegram/message"
	"github.com/gotd/td/tg"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/settings"
	"github.com/wuphf-rs/wuphf-ai/connectors/telegram/internal/config"
	"github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// A changed edit mode applies to the next edit: the sender reads its runtime
// settings on every dispatch.
func TestEditModeChangeAppliesToNextDispatch(t *testing.T) {
	invoker := &recordingInvoker{}
	api := tg.NewClient(invoker)
	live := settings.NewLive(config.Runtime{}.WithDefaults())
	sender := Sender{api: api, sender: message.NewSender(api), peers: NewPeerCache(), runtime: live}
	edit := &wuphfpb.MessageEditDispatch{
		TargetChatId:            "telegram:chat:5",
		TargetPlatformMessageId: "7",
	}
	text := "revised"
	edit.Text = &text

	if _, err := sender.EditMessage(context.Background(), edit); err != nil {
		t.Fatalf("in-place EditMessage() error = %v", err)
	}
	if _, ok := last(invoker.requests).(*tg.MessagesEditMessageRequest); !ok {
		t.Fatalf("in place: last request = %T, want an edit", last(invoker.requests))
	}

	next := live.Load()
	next.Rendering.EditMode = config.EditModeRepost
	live.Set(next)
	if _, err := sender.EditMessage(context.Background(), edit); err != nil {
		t.Fatalf("repost EditMessage() error = %v", err)
	}
	reply, ok := last(invoker.requests).(*tg.MessagesSendMessageRequest)
	if !ok {
		t.Fatalf("repost: last request = %T, want a new message", last(invoker.requests))
	}
	if to, ok := reply.ReplyTo.(*tg.InputReplyToMessage); !ok || to.ReplyToMsgID != 7 {
		t.Fatalf("repost reply-to = %#v, want message 7", reply.ReplyTo)
	}
}

// Plan 087: the core's rendering hint wins over the connector's own
// [rendering] for that dispatch only.
func TestARenderingHintOverridesTheConnectorsModes(t *testing.T) {
	invoker := &recordingInvoker{}
	api := tg.NewClient(invoker)
	live := settings.NewLive(config.Runtime{}.WithDefaults())
	sender := Sender{api: api, sender: message.NewSender(api), peers: NewPeerCache(), runtime: live}
	text := "revised"
	edit := &wuphfpb.MessageEditDispatch{
		TargetChatId:            "telegram:chat:5",
		TargetPlatformMessageId: "7",
		Text:                    &text,
		Rendering:               &wuphfpb.Rendering{EditMode: wuphfpb.EditMode_EDIT_MODE_REPOST.Enum()},
	}
	if _, err := sender.EditMessage(context.Background(), edit); err != nil {
		t.Fatalf("EditMessage() error = %v", err)
	}
	if _, ok := last(invoker.requests).(*tg.MessagesSendMessageRequest); !ok {
		t.Fatalf("a repost hint: last request = %T, want a new message", last(invoker.requests))
	}

	del := &wuphfpb.MessageDeleteDispatch{
		TargetChatId:            "telegram:chat:5",
		TargetPlatformMessageId: "7",
		Rendering:               &wuphfpb.Rendering{DeleteMode: wuphfpb.DeleteMode_DELETE_MODE_TOMBSTONE.Enum()},
	}
	if _, err := sender.DeleteMessage(context.Background(), del); err != nil {
		t.Fatalf("DeleteMessage() error = %v", err)
	}
	if _, ok := last(invoker.requests).(*tg.MessagesSendMessageRequest); !ok {
		t.Fatalf("a tombstone hint: last request = %T, want a notice", last(invoker.requests))
	}

	// Without a hint the connector's own modes apply again.
	edit.Rendering = nil
	if _, err := sender.EditMessage(context.Background(), edit); err != nil {
		t.Fatalf("EditMessage() error = %v", err)
	}
	if _, ok := last(invoker.requests).(*tg.MessagesEditMessageRequest); !ok {
		t.Fatalf("no hint: last request = %T, want an edit", last(invoker.requests))
	}
}

func last(requests []bin.Encoder) bin.Encoder {
	if len(requests) == 0 {
		return nil
	}
	return requests[len(requests)-1]
}
