package telegramconnector

import (
	"context"

	"github.com/gotd/td/bin"
	"github.com/gotd/td/tg"
)

// A forum files a reply in the topic of the message it quotes, unless the
// reply names its own topic (top_msg_id). A copy that quotes a message of
// another topic of the same chat (plan 083: a group message or a story
// quoted in a member's DM topic, as Telegram itself sends such a quote)
// would otherwise land in the quoted message's topic. A send names its topic
// with withReplyTopic; the sender's API (replyTopics) and the raw inline
// sends (replyHeader) put it on the reply.

type replyTopicKey struct{}

// withReplyTopic is ctx for a send into forum topic (0: none).
func withReplyTopic(ctx context.Context, topic int) context.Context {
	if topic == 0 {
		return ctx
	}
	return context.WithValue(ctx, replyTopicKey{}, topic)
}

func replyTopic(ctx context.Context) int {
	topic, _ := ctx.Value(replyTopicKey{}).(int)
	return topic
}

// replyHeader replies to message id in ctx's topic.
func replyHeader(ctx context.Context, id int) *tg.InputReplyToMessage {
	reply := &tg.InputReplyToMessage{ReplyToMsgID: id}
	inTopic(reply, replyTopic(ctx))
	return reply
}

// inTopic names topic on reply, unless it quotes the topic's root (the plain
// way into a topic) or names a topic already.
func inTopic(reply tg.InputReplyToClass, topic int) {
	message, ok := reply.(*tg.InputReplyToMessage)
	if !ok || topic == 0 || message.ReplyToMsgID == topic {
		return
	}
	if _, named := message.GetTopMsgID(); !named {
		message.SetTopMsgID(topic)
	}
}

// replyTopics puts ctx's topic on the reply of every send through it: the
// message builder sets only the quoted id.
type replyTopics struct {
	next tg.Invoker
}

func (r replyTopics) Invoke(ctx context.Context, input bin.Encoder, output bin.Decoder) error {
	if topic := replyTopic(ctx); topic != 0 {
		if send, ok := input.(interface {
			GetReplyTo() (tg.InputReplyToClass, bool)
		}); ok {
			if reply, has := send.GetReplyTo(); has {
				inTopic(reply, topic)
			}
		}
	}
	return r.next.Invoke(ctx, input, output)
}
