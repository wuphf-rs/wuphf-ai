package telegramconnector

import (
	"context"
	"testing"

	"github.com/gotd/td/tg"
	"github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"google.golang.org/protobuf/proto"
)

// A copy quoting a message of another topic of the chat (a group message
// quoted in a member's DM topic) names its own topic, or the forum would
// file it under the quoted message's.
func TestAQuoteOfAnotherTopicStaysInItsTopic(t *testing.T) {
	api := &recordingAPI{}
	dispatch := &wuphfpb.MessageCreateDispatch{
		DispatchId:               "d-1",
		TargetChatId:             "telegram:chat:42",
		TargetThreadId:           proto.String("7"),
		ReplyToPlatformMessageId: proto.String("99"),
		Text:                     proto.String("sure"),
	}
	if _, _, err := noteSender(api).SendMessage(context.Background(), dispatch); err != nil {
		t.Fatal(err)
	}
	messages := sent[*tg.MessagesSendMessageRequest](api)
	if len(messages) != 1 {
		t.Fatalf("got %d sends, want 1", len(messages))
	}
	reply, ok := messages[0].ReplyTo.(*tg.InputReplyToMessage)
	if !ok || reply.ReplyToMsgID != 99 {
		t.Fatalf("reply = %#v, want a quote of 99", messages[0].ReplyTo)
	}
	if topic, named := reply.GetTopMsgID(); !named || topic != 7 {
		t.Fatalf("topic = %d (named %v), want 7", topic, named)
	}
}

// A plain message into a topic replies to its root, which already names the
// topic: no top_msg_id.
func TestAPlainSendIntoATopicRepliesToItsRoot(t *testing.T) {
	api := &recordingAPI{}
	dispatch := &wuphfpb.MessageCreateDispatch{
		DispatchId:     "d-1",
		TargetChatId:   "telegram:chat:42",
		TargetThreadId: proto.String("7"),
		Text:           proto.String("hello"),
	}
	if _, _, err := noteSender(api).SendMessage(context.Background(), dispatch); err != nil {
		t.Fatal(err)
	}
	reply := sent[*tg.MessagesSendMessageRequest](api)[0].ReplyTo.(*tg.InputReplyToMessage)
	if _, named := reply.GetTopMsgID(); reply.ReplyToMsgID != 7 || named {
		t.Fatalf("reply = %#v, want the root 7 without a topic", reply)
	}
}

func TestReplyHeaderNamesTheTopicOnlyForAnotherMessage(t *testing.T) {
	ctx := withReplyTopic(context.Background(), 7)
	if topic, named := replyHeader(ctx, 99).GetTopMsgID(); !named || topic != 7 {
		t.Fatalf("topic = %d (named %v), want 7", topic, named)
	}
	if _, named := replyHeader(ctx, 7).GetTopMsgID(); named {
		t.Fatal("a reply to the root named the topic")
	}
	if _, named := replyHeader(context.Background(), 99).GetTopMsgID(); named {
		t.Fatal("a reply outside a topic named one")
	}
}
