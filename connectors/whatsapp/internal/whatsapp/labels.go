package whatsappconnector

import (
	"context"
	"fmt"

	coreclient "github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	waE2E "go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

// Sender labels (plan 098). A group member's message mirrored here names its
// author: "*🗣️: Alice*", a blank line, then the text or caption. The owner's
// own messages carry none (render.SenderLabel), since this account is the
// owner's. A sticker or an audio message takes no caption, so its label is a
// message of its own that the medium replies to; that message is a part of
// the copy (coreclient.RecordPart), deleted with it.

// labelledText is a copy's text under its sender label (bold, WhatsApp's
// *…*), or the text alone when there is no label.
func labelledText(label, text string) string {
	switch {
	case label == "":
		return text
	case text == "":
		return "*" + label + "*"
	default:
		return "*" + label + "*\n\n" + text
	}
}

// uncaptioned names the kind of a built message that cannot carry a caption,
// so its label goes in a message of its own; ok is false for the rest.
func uncaptioned(message *waE2E.Message) (kind string, ok bool) {
	switch {
	case message.GetStickerMessage() != nil:
		return "Sticker", true
	case message.GetAudioMessage() != nil:
		if message.GetAudioMessage().GetPTT() {
			return "Voice note", true
		}
		return "Audio", true
	default:
		return "", false
	}
}

// labelBody is the label message's text: the label, the kind of what follows,
// and the dispatch's text, which the medium cannot carry.
func labelBody(label, kind, text string) string {
	body := "*" + label + "*\n_(" + kind + ")_"
	if text != "" {
		body += "\n\n" + text
	}
	return body
}

// sendLabelMessage sends the label message an uncaptioned medium replies to.
// It quotes what the dispatch quotes (contextInfo) and carries the chat's
// timer. It returns the context the medium quotes the label message with.
func (s Sender) sendLabelMessage(
	ctx context.Context,
	chat types.JID,
	mode types.AddressingMode,
	body string,
	contextInfo *waE2E.ContextInfo,
	timer *wuphfpb.DisappearingTimer,
) (*waE2E.ContextInfo, error) {
	own, err := s.messageAuthor(ctx, true, "", "", mode)
	if err != nil {
		return nil, err
	}
	label := withDisappearing(withContext(textMessage(body), contextInfo), timer)
	response, err := s.client.SendMessage(ctx, chat, label)
	if err != nil {
		return nil, fmt.Errorf("send WhatsApp sender label: %w", err)
	}
	coreclient.RecordPart(ctx, string(response.ID))
	return &waE2E.ContextInfo{
		StanzaID:      proto.String(string(response.ID)),
		Participant:   proto.String(own),
		QuotedMessage: textMessage(body),
	}, nil
}

// labelFirst sends a label message ahead of message when it needs one (a
// labelled sticker or audio), returning the context message quotes then:
// the label message, else contextInfo unchanged. sent says whether a label
// message went out, after which a failed send of message cannot be retried
// without sending a second label.
func (s Sender) labelFirst(
	ctx context.Context,
	chat types.JID,
	mode types.AddressingMode,
	message *waE2E.Message,
	label, text string,
	contextInfo *waE2E.ContextInfo,
	timer *wuphfpb.DisappearingTimer,
) (quote *waE2E.ContextInfo, sent bool, err error) {
	kind, ok := uncaptioned(message)
	if !ok || label == "" {
		return contextInfo, false, nil
	}
	quote, err = s.sendLabelMessage(ctx, chat, mode, labelBody(label, kind, text), contextInfo, timer)
	if err != nil {
		return nil, false, err
	}
	return quote, true, nil
}

// afterLabel makes a failure permanent once a label message was sent: a
// redelivery would send the label again.
func afterLabel(err error, sent bool) error {
	if err == nil || !sent {
		return err
	}
	return coreclient.Permanent(fmt.Errorf("sent the sender label but not the message: %w", err))
}
