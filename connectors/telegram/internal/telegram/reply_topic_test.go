package telegramconnector

import (
	"context"
	"testing"

	"github.com/gotd/td/tg"
	"github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"google.golang.org/protobuf/proto"
)

// sendReply sends a reply into topic 7 of basic group 42 and returns its
// reply header.
func sendReply(t *testing.T, dispatch *wuphfpb.MessageCreateDispatch) *tg.InputReplyToMessage {
	t.Helper()
	dispatch.DispatchId = "d-1"
	dispatch.TargetChatId = "telegram:chat:42"
	dispatch.TargetThreadId = proto.String("7")
	dispatch.Text = proto.String("sure")
	api := &recordingAPI{}
	if _, _, err := noteSender(api).SendMessage(context.Background(), dispatch); err != nil {
		t.Fatal(err)
	}
	messages := sent[*tg.MessagesSendMessageRequest](api)
	if len(messages) != 1 {
		t.Fatalf("got %d sends, want 1", len(messages))
	}
	reply, ok := messages[0].ReplyTo.(*tg.InputReplyToMessage)
	if !ok {
		t.Fatalf("reply = %#v, want a message reply", messages[0].ReplyTo)
	}
	return reply
}

// A copy quoting a message of another topic of the chat (a story quoted in
// its poster's DM topic) is sent as a quote from elsewhere: the quoted chat
// and the copy's own topic, or the forum files it under the story's topic.
func TestAQuoteFromAnotherTopicStaysInItsTopic(t *testing.T) {
	reply := sendReply(t, &wuphfpb.MessageCreateDispatch{
		ReplyContext: &wuphfpb.ReplyContext{PlatformMessageId: "99", ChatId: proto.String("telegram:chat:42")},
	})
	if reply.ReplyToMsgID != 99 {
		t.Fatalf("quoted %d, want 99", reply.ReplyToMsgID)
	}
	if topic, named := reply.GetTopMsgID(); !named || topic != 7 {
		t.Fatalf("topic = %d (named %v), want 7", topic, named)
	}
	from, named := reply.GetReplyToPeerID()
	if chat, ok := from.(*tg.InputPeerChat); !named || !ok || chat.ChatID != 42 {
		t.Fatalf("quoted chat = %#v (named %v), want chat 42", from, named)
	}
}

// A reply within its own topic names no chat: it is an ordinary reply.
func TestAReplyInItsOwnTopicNamesNoChat(t *testing.T) {
	reply := sendReply(t, &wuphfpb.MessageCreateDispatch{ReplyToPlatformMessageId: proto.String("99")})
	if _, named := reply.GetReplyToPeerID(); reply.ReplyToMsgID != 99 || named {
		t.Fatalf("reply = %#v, want a plain quote of 99", reply)
	}
}

// A plain message into a topic replies to its root, which already names the
// topic.
func TestAPlainSendIntoATopicRepliesToItsRoot(t *testing.T) {
	reply := sendReply(t, &wuphfpb.MessageCreateDispatch{})
	_, topicNamed := reply.GetTopMsgID()
	_, chatNamed := reply.GetReplyToPeerID()
	if reply.ReplyToMsgID != 7 || topicNamed || chatNamed {
		t.Fatalf("reply = %#v, want the root 7 alone", reply)
	}
}

func TestReplyHeaderNamesThePlaceOnlyForAnotherMessage(t *testing.T) {
	ctx := withReplyPlace(context.Background(), 7, &tg.InputPeerChat{ChatID: 42})
	header := replyHeader(ctx, 99)
	if topic, named := header.GetTopMsgID(); !named || topic != 7 {
		t.Fatalf("topic = %d (named %v), want 7", topic, named)
	}
	if _, named := header.GetReplyToPeerID(); !named {
		t.Fatal("the quoted chat is not named")
	}
	if _, named := replyHeader(ctx, 7).GetTopMsgID(); named {
		t.Fatal("a reply to the root named the topic")
	}
	if _, named := replyHeader(context.Background(), 99).GetTopMsgID(); named {
		t.Fatal("a reply outside a topic named one")
	}
}
