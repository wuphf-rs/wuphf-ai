package telegramconnector

import (
	"context"
	"testing"

	"github.com/gotd/td/tg"
	"github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

func topicMessage(id int, topID, replyID int) *tg.Message {
	header := &tg.MessageReplyHeader{ForumTopic: true}
	if topID != 0 {
		header.SetReplyToTopID(topID)
	}
	if replyID != 0 {
		header.SetReplyToMsgID(replyID)
	}
	message := &tg.Message{
		ID:      id,
		PeerID:  &tg.PeerChannel{ChannelID: 99},
		Message: "hello",
		Date:    7,
	}
	message.SetFromID(&tg.PeerUser{UserID: 88})
	message.SetReplyTo(header)
	return message
}

func TestNormalizeEmitsRawAddressTopicAndLogicalReply(t *testing.T) {
	t.Parallel()

	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	event, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, topicMessage(42, 12, 21))
	if err != nil {
		t.Fatalf("normalize() error = %v", err)
	}
	if !ok {
		t.Fatal("normalize() ignored topic message")
	}
	if event.GetChatId() != "telegram:channel:99" || event.GetThreadId() != "12" {
		t.Fatalf("normalize() address = %q/%q", event.GetChatId(), event.GetThreadId())
	}
	if event.GetSender() != "telegram:user:88" || event.GetPlatformMessageId() != "42" {
		t.Fatalf("normalize() identity = %q/%q", event.GetSender(), event.GetPlatformMessageId())
	}
	if event.GetReplyToPlatformMessageId() != "21" || event.GetTimestampMs() != 7000 {
		t.Fatalf("normalize() reply/time = %q/%d", event.GetReplyToPlatformMessageId(), event.GetTimestampMs())
	}
}

func TestNormalizeTopicRootAnchorIsNotLogicalReply(t *testing.T) {
	t.Parallel()

	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	event, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, topicMessage(42, 0, 12))
	if err != nil {
		t.Fatalf("normalize() error = %v", err)
	}
	if !ok {
		t.Fatal("normalize() ignored topic-root anchored message")
	}
	if event.ReplyToPlatformMessageId != nil {
		t.Fatalf("normalize() exposed topic root as logical reply: %q", event.GetReplyToPlatformMessageId())
	}
	if event.GetThreadId() != "12" {
		t.Fatalf("normalize() thread = %q, want 12", event.GetThreadId())
	}
}

func TestNormalizeSetsChatTitleFromEntities(t *testing.T) {
	t.Parallel()

	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	entities := tg.Entities{Channels: map[int64]*tg.Channel{99: {ID: 99, Title: "Project Chat"}}}
	message := &tg.Message{ID: 1, PeerID: &tg.PeerChannel{ChannelID: 99}, Message: "hi"}
	event, ok, err := normalizer.normalize(context.Background(), entities, message)
	if err != nil || !ok {
		t.Fatalf("normalize() ok=%v err=%v", ok, err)
	}
	if name := event.GetChatName(); name.GetTitle() != "Project Chat" || name.GetKind() != wuphfpb.ChatKind_CHAT_KIND_GROUP {
		t.Fatalf("normalize() chat name = %v", name)
	}
}

func TestNormalizeSkipsUnsupportedMediaAndOutgoing(t *testing.T) {
	t.Parallel()

	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	media := &tg.Message{ID: 1, PeerID: &tg.PeerChannel{ChannelID: 99}, Message: "caption"}
	media.SetMedia(&tg.MessageMediaEmpty{})
	if _, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, media); err != nil || ok {
		t.Fatal("normalize() accepted unsupported media")
	}
	outgoing := &tg.Message{ID: 2, PeerID: &tg.PeerChannel{ChannelID: 99}, Message: "mine", Out: true}
	if _, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, outgoing); err != nil || ok {
		t.Fatal("normalize() accepted outgoing message")
	}
}

// A message with a link carries Telegram's preview of it as media; the
// message is bridged as its text, and the preview is neither an attachment
// nor downloaded (the zero codec has no downloader).
func TestNormalizeBridgesALinkWithItsPreviewAsText(t *testing.T) {
	t.Parallel()

	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	previews := map[string]tg.WebPageClass{
		"pending": &tg.WebPagePending{ID: 1},
		"loaded":  &tg.WebPage{ID: 2, URL: "https://example.com/a", DisplayURL: "example.com/a"},
		"empty":   &tg.WebPageEmpty{ID: 3},
	}
	for name, preview := range previews {
		message := &tg.Message{ID: 1, PeerID: &tg.PeerChannel{ChannelID: 99}, Message: "see https://example.com/a"}
		message.SetMedia(&tg.MessageMediaWebPage{Webpage: preview})
		event, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, message)
		if err != nil || !ok {
			t.Fatalf("%s preview: normalize() ok=%v err=%v", name, ok, err)
		}
		if event.GetText() != "see https://example.com/a" || len(event.GetAttachments()) != 0 {
			t.Fatalf("%s preview: text = %q, attachments = %v", name, event.GetText(), event.GetAttachments())
		}
	}
}

func TestHandleQueuesMessageCreateFrame(t *testing.T) {
	t.Parallel()

	inputs := make(chan *wuphfpb.ClientFrame, 1)
	normalizer := NewNormalizer(NewPeerCache(), inputs, MediaCodec{})
	message := &tg.Message{ID: 42, PeerID: &tg.PeerChannel{ChannelID: 99}, Message: "hello"}
	if err := normalizer.handle(context.Background(), tg.Entities{}, message); err != nil {
		t.Fatalf("handle() error = %v", err)
	}
	frame := <-inputs
	if frame.GetMessageCreate().GetChatId() != "telegram:channel:99" {
		t.Fatalf("handle() frame = %#v", frame)
	}
}

// A user's message names them as owner_ids do, for the core's owner checks.
func TestNormalizeNamesTheSendersAccount(t *testing.T) {
	t.Parallel()
	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	event, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, topicMessage(42, 12, 21))
	if err != nil || !ok {
		t.Fatalf("normalize() = %v, %v", ok, err)
	}
	if event.Sender != "telegram:user:88" || event.GetSenderAccount() != "88" {
		t.Fatalf("sender = %q, account = %q", event.Sender, event.GetSenderAccount())
	}
}

// Plan 098: a group member's message names its author as its participant, so
// its copies carry a sender label; a direct chat's message and a broadcast
// channel's post do not.
func TestNormalizeNamesTheParticipantOfAGroupMessage(t *testing.T) {
	t.Parallel()
	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{})
	message := func(peer tg.PeerClass, from tg.PeerClass, post bool) *tg.Message {
		message := &tg.Message{ID: 1, PeerID: peer, Message: "hi", Post: post}
		if from != nil {
			message.SetFromID(from)
		}
		return message
	}
	for _, test := range []struct {
		name    string
		message *tg.Message
		want    string
	}{
		{"a basic group", message(&tg.PeerChat{ChatID: 5}, &tg.PeerUser{UserID: 88}, false), "telegram:user:88"},
		{"a supergroup", message(&tg.PeerChannel{ChannelID: 99}, &tg.PeerUser{UserID: 88}, false), "telegram:user:88"},
		{"a member writing as a channel", message(&tg.PeerChannel{ChannelID: 99}, &tg.PeerChannel{ChannelID: 7}, false), "telegram:channel:7"},
		{"a broadcast post", message(&tg.PeerChannel{ChannelID: 99}, nil, true), ""},
		{"a direct chat", message(&tg.PeerUser{UserID: 88}, &tg.PeerUser{UserID: 88}, false), ""},
	} {
		event, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, test.message)
		if err != nil || !ok {
			t.Fatalf("%s: normalize() = %v, %v", test.name, ok, err)
		}
		if got := event.GetParticipant(); got != test.want {
			t.Errorf("%s: participant %q, want %q", test.name, got, test.want)
		}
	}
}

// What the helper bot posts in a bridged group (a post's preview, the panel
// in a topic) is seen by the user session but never mirrored, nor its edits:
// the bridge would refuse it as the owner's message into a receive-only chat.
func TestNormalizeIgnoresTheHelperBotsMessagesAndEdits(t *testing.T) {
	t.Parallel()
	own := NewOwnAccounts()
	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{}).WithOwnAccounts(own)
	message := topicMessage(42, 12, 0)
	if _, ok, _ := normalizer.normalize(context.Background(), tg.Entities{}, message); !ok {
		t.Fatal("a user's message was ignored before the helper is known")
	}

	own.add(88)
	if _, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, message); err != nil || ok {
		t.Fatalf("the helper's message was mirrored: ok=%v err=%v", ok, err)
	}
	if _, ok := normalizer.normalizeEdit(message); ok {
		t.Fatal("the helper's edit was mirrored")
	}
	other := topicMessage(43, 12, 0)
	other.SetFromID(&tg.PeerUser{UserID: 77})
	if _, ok, _ := normalizer.normalize(context.Background(), tg.Entities{}, other); !ok {
		t.Fatal("another user's message was ignored")
	}
	if _, ok := normalizer.normalizeEdit(other); !ok {
		t.Fatal("another user's edit was ignored")
	}
}
