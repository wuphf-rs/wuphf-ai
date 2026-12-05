package xconnector

import (
	"context"
	"testing"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

type memoryReactions map[string]string

func (m memoryReactions) OwnReaction(_ context.Context, chat, seq string) (string, error) {
	return m[chat+"/"+seq], nil
}

func (m memoryReactions) SetOwnReaction(_ context.Context, chat, seq, emoji string) error {
	if emoji == "" {
		delete(m, chat+"/"+seq)
	} else {
		m[chat+"/"+seq] = emoji
	}
	return nil
}

func newTestNormalizer() (*Normalizer, chan *wuphfpb.ClientFrame, memoryReactions) {
	dir := NewDirectory("1")
	dir.RecordItem(directItem("1-2", userResult("2", "Bob", "bob")))
	dir.RecordItem(groupItem("g9", "Climbers", userResult("3", "Carol", "carol")))
	frames := make(chan *wuphfpb.ClientFrame, 8)
	reactions := memoryReactions{}
	return NewNormalizer(frames, dir, "1", reactions, zerolog.Nop()), frames, reactions
}

func handle(t *testing.T, n *Normalizer, frames chan *wuphfpb.ClientFrame, evt types.TwitterEvent) []*wuphfpb.ClientFrame {
	t.Helper()
	if !n.Handle(context.Background(), evt) {
		t.Fatalf("Handle(%T) = false", evt)
	}
	var out []*wuphfpb.ClientFrame
	for {
		select {
		case frame := <-frames:
			out = append(out, frame)
		default:
			return out
		}
	}
}

func message(chat, seq, sender, text string) *types.Message {
	return &types.Message{ID: seq, SequenceID: seq, ConversationID: chat,
		MessageData: types.MessageData{ID: seq, SenderID: sender, Text: text, Time: "1700000000000"}}
}

func TestADirectMessageIsReportedByItsSequenceID(t *testing.T) {
	n, frames, _ := newTestNormalizer()
	msg := message("1-2", "900", "2", "hi https://t.co/abc")
	msg.MessageData.Entities = &types.Entities{URLs: []types.URLs{{URL: "https://t.co/abc", ExpandedURL: "https://example.com/page"}}}
	msg.MessageData.ReplyData = types.ReplyData{ID: "850"}
	out := handle(t, n, frames, msg)
	if len(out) != 1 {
		t.Fatalf("frames = %v", out)
	}
	event := out[0].GetMessageCreate()
	if event.GetChatId() != "1-2" || event.GetPlatformMessageId() != "900" || event.GetSender() != "2" ||
		event.GetParticipant() != "2" || event.GetSenderName() != "Bob" || event.GetReplyToPlatformMessageId() != "850" ||
		event.GetTimestampMs() != 1700000000000 {
		t.Fatalf("event = %v", event)
	}
	if event.GetText() != "hi https://example.com/page" {
		t.Fatalf("text = %q (t.co links expand)", event.GetText())
	}
	if event.GetChatName().GetTitle() != "Bob" {
		t.Fatalf("chat name = %v", event.GetChatName())
	}
}

func TestAGroupMessageNamesItsAuthorAndTheOwnersIsMe(t *testing.T) {
	n, frames, _ := newTestNormalizer()
	carol := handle(t, n, frames, message("g9", "1", "3", "hello"))[0].GetMessageCreate()
	if carol.GetParticipant() != "3" || carol.GetSenderName() != "Carol" || carol.GetChatName().GetTitle() != "Climbers" {
		t.Fatalf("group message = %v", carol)
	}
	mine := handle(t, n, frames, message("g9", "2", "1", "mine"))[0].GetMessageCreate()
	if mine.GetSender() != "1" || mine.GetSenderName() != "Me" {
		t.Fatalf("own message = %v (submitted, so the core decides echo suppression)", mine)
	}
}

func TestNoticesForwardsAndAttachments(t *testing.T) {
	n, frames, _ := newTestNormalizer()
	call := message("1-2", "5", "2", "")
	call.MessageData.Notice = &types.MessageNotice{Type: types.MessageNoticeCallMissed, AudioOnly: true}
	if text := handle(t, n, frames, call)[0].GetMessageCreate().GetText(); text != "📵 Missed voice call" {
		t.Fatalf("call notice = %q", text)
	}
	forward := message("1-2", "6", "2", "")
	forward.MessageData.Forwarded, forward.MessageData.ForwardedText = true, "original"
	if text := handle(t, n, frames, forward)[0].GetMessageCreate().GetText(); text != "↪️ Forwarded:\noriginal" {
		t.Fatalf("forward = %q", text)
	}
	photo := message("1-2", "7", "2", "look")
	photo.MessageData.Attachments = []*types.Attachment{{}}
	if text := handle(t, n, frames, photo)[0].GetMessageCreate().GetText(); text != "look\n📎 1 attachment(s), open on X" {
		t.Fatalf("attachment note = %q", text)
	}
	if out := handle(t, n, frames, message("1-2", "8", "2", "  ")); len(out) != 0 {
		t.Fatal("an empty message is not reported")
	}
}

func TestEditsDeletesAndRenames(t *testing.T) {
	n, frames, _ := newTestNormalizer()
	edit := (*types.MessageEdit)(message("1-2", "950", "2", "fixed"))
	edit.MessageData.ID = "900"
	if e := handle(t, n, frames, edit)[0].GetMessageEdit(); e.GetPlatformMessageId() != "900" || e.GetText() != "fixed" {
		t.Fatalf("edit = %v (it targets the edited message's sequence id)", e)
	}
	deleted := &types.MessageDelete{ConversationID: "1-2", Messages: []types.MessagesDeleted{{MessageID: "900"}, {MessageCreateEventID: "901"}}}
	out := handle(t, n, frames, deleted)
	if len(out) != 2 || out[0].GetMessageDelete().GetPlatformMessageId() != "900" || out[1].GetMessageDelete().GetPlatformMessageId() != "901" {
		t.Fatalf("deletes = %v", out)
	}
	rename := handle(t, n, frames, &types.ConversationNameUpdate{ConversationID: "g9", ConversationName: "Boulderers"})
	update := rename[0].GetChatUpdate().GetUpdates()[0]
	if update.GetChatId() != "g9" || update.GetName().GetTitle() != "Boulderers" {
		t.Fatalf("rename = %v", update)
	}
	if out := handle(t, n, frames, &types.ConversationNameUpdate{ConversationID: "g9", ConversationName: "Boulderers"}); len(out) != 0 {
		t.Fatal("the same title again is no rename")
	}
}

func TestReactionsAndTheOwnersIsRemembered(t *testing.T) {
	n, frames, reactions := newTestNormalizer()
	bob := (*types.MessageReactionCreate)(&types.MessageReaction{ConversationID: "1-2", MessageID: "900", SenderID: "2", EmojiReaction: "😂"})
	if r := handle(t, n, frames, bob)[0].GetReaction(); r.GetEmoji() != "😂" || r.GetSender() != "2" || r.GetFromMe() || r.GetSenderName() != "Bob" {
		t.Fatalf("reaction = %v", r)
	}
	if len(reactions) != 0 {
		t.Fatal("only the owner's reactions are remembered")
	}
	mine := (*types.MessageReactionCreate)(&types.MessageReaction{ConversationID: "1-2", MessageID: "900", SenderID: "1", EmojiReaction: "👍"})
	if r := handle(t, n, frames, mine)[0].GetReaction(); !r.GetFromMe() {
		t.Fatalf("own reaction = %v", r)
	}
	if reactions["1-2/900"] != "👍" {
		t.Fatalf("remembered = %v", reactions)
	}
	removed := (*types.MessageReactionDelete)(&types.MessageReaction{ConversationID: "1-2", MessageID: "900", SenderID: "1", EmojiReaction: "👍"})
	if r := handle(t, n, frames, removed)[0].GetReaction(); r.GetEmoji() != "" {
		t.Fatalf("a removal clears: %v", r)
	}
	if len(reactions) != 0 {
		t.Fatal("a removed own reaction is forgotten")
	}
}

func TestHandleReportsFalseWhenStopping(t *testing.T) {
	n, _, _ := newTestNormalizer()
	n.inputs = make(chan *wuphfpb.ClientFrame) // nobody reads
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if n.Handle(ctx, message("1-2", "1", "2", "hi")) {
		t.Fatal("a frame that could not be handed over must keep the event as failed")
	}
}
