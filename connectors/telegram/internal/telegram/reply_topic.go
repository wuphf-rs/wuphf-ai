package telegramconnector

import (
	"context"

	"github.com/gotd/td/bin"
	"github.com/gotd/td/tg"
)

// A forum files a reply in the topic of the message it quotes; top_msg_id
// alone does not move it (Telegram uses it only when the quoted message is
// gone). A copy quoting a message of another topic or chat (plan 083: a
// group message or a story quoted in a member's DM topic) is sent the way
// Telegram's apps send a quote from elsewhere (TDLib's "reply to an
// external message"): the reply names the quoted message's chat
// (reply_to_peer_id) and the copy's own topic (top_msg_id), so the copy
// stays where it belongs.
//
// A send names where it goes with withReplyPlace; the sender's API
// (replyTopics) and the raw inline sends (replyHeader) put it on the reply.

type replyPlaceKey struct{}

// replyPlace is where a send's reply belongs: the copy's forum topic (0:
// none), and the chat the quoted message is in when it is elsewhere (nil: the
// copy's own topic).
type replyPlace struct {
	topic int
	from  tg.InputPeerClass
}

// withReplyPlace is ctx for a send into topic whose quote is from from
// (nil: from the same topic).
func withReplyPlace(ctx context.Context, topic int, from tg.InputPeerClass) context.Context {
	if topic == 0 && from == nil {
		return ctx
	}
	return context.WithValue(ctx, replyPlaceKey{}, replyPlace{topic: topic, from: from})
}

func replyPlaceOf(ctx context.Context) (replyPlace, bool) {
	place, ok := ctx.Value(replyPlaceKey{}).(replyPlace)
	return place, ok
}

// replyHeader replies to message id where ctx says.
func replyHeader(ctx context.Context, id int) *tg.InputReplyToMessage {
	reply := &tg.InputReplyToMessage{ReplyToMsgID: id}
	if place, ok := replyPlaceOf(ctx); ok {
		place.apply(reply)
	}
	return reply
}

// apply names the place on reply. A reply to the topic's root is the plain
// way into the topic and is left alone, as is a reply naming a place already.
func (p replyPlace) apply(reply tg.InputReplyToClass) {
	message, ok := reply.(*tg.InputReplyToMessage)
	if !ok || (p.topic != 0 && message.ReplyToMsgID == p.topic) {
		return
	}
	if _, named := message.GetTopMsgID(); !named && p.topic != 0 {
		message.SetTopMsgID(p.topic)
	}
	if _, named := message.GetReplyToPeerID(); !named && p.from != nil {
		message.SetReplyToPeerID(p.from)
	}
}

// replyTopics puts ctx's place on the reply of every send through it: the
// message builder sets only the quoted id.
type replyTopics struct {
	next tg.Invoker
}

func (r replyTopics) Invoke(ctx context.Context, input bin.Encoder, output bin.Decoder) error {
	if place, ok := replyPlaceOf(ctx); ok {
		if send, ok := input.(interface {
			GetReplyTo() (tg.InputReplyToClass, bool)
		}); ok {
			if reply, has := send.GetReplyTo(); has {
				place.apply(reply)
			}
		}
	}
	return r.next.Invoke(ctx, input, output)
}
