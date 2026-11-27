package telegramconnector

import (
	"context"
	"fmt"

	"github.com/gotd/td/telegram/message"
	"github.com/gotd/td/telegram/message/entity"
	"github.com/gotd/td/telegram/message/styling"
	"github.com/gotd/td/tg"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// The sender's side of the "Mark read" button (plan 087 phase 4b; see
// read_buttons.go).

// WithReadButtons lets the sender put the button on the copies the core flags.
func (s Sender) WithReadButtons(buttons *ReadButtons) Sender {
	s.buttons = buttons
	return s
}

// wantsReadButton reports whether a send carries the button: the core flagged
// it, it is not the bridge's own note, and it is one message (an album takes
// no buttons).
func (s Sender) wantsReadButton(dispatch *wuphfpb.MessageCreateDispatch) bool {
	return s.buttons != nil &&
		dispatch.GetRendering().GetReadButton() &&
		!dispatch.GetSystemNote() &&
		len(dispatch.Attachments) <= 1
}

// inlineable reports whether a user session can send the copy through the
// helper bot: text that fits, or one attachment that is not a sticker (a
// sticker goes its own labelled way).
func inlineable(dispatch *wuphfpb.MessageCreateDispatch, maxLength uint32) bool {
	switch len(dispatch.Attachments) {
	case 0:
		return !textExceedsLimit(dispatch.GetText(), maxLength)
	case 1:
		return dispatch.Attachments[0].GetKind() != wuphfpb.Attachment_KIND_STICKER
	default:
		return false
	}
}

// sendInlineCopy sends a user session's copy through the helper bot with the
// button, and returns the updates and the inline query's nonce.
func (s Sender) sendInlineCopy(
	ctx context.Context,
	target sendTarget,
	dispatch *wuphfpb.MessageCreateDispatch,
	body []message.StyledTextOption,
	asFile bool,
) (tg.UpdatesClass, string, error) {
	var text entity.Builder
	if err := styling.Perform(&text, body...); err != nil {
		return nil, "", fmt.Errorf("format the copy: %w", err)
	}
	copy := inlineCopy{markup: readButtonMarkup()}
	copy.text, copy.entities = text.Complete()
	if len(dispatch.Attachments) == 1 {
		attachment := dispatch.Attachments[0]
		data, err := s.media.Download(ctx, attachment.MediaId)
		if err != nil {
			return nil, "", fmt.Errorf("download media from core: %w", err)
		}
		name, hasExtension := uploadName(attachment)
		copy.media = &inlineMedia{
			data:     data,
			name:     name,
			mime:     attachment.GetMimeType(),
			kind:     attachment.GetKind(),
			animated: attachment.GetAnimated(),
			asFile:   asFile || !hasExtension,
		}
	}
	return s.stickers.SendCopy(ctx, target.peer, target.replyTo, copy)
}

// placeButton records the copy just sent with the button as its topic's,
// and takes the button off the copy that had it before. A failed removal is
// logged: the old button still works (it marks the chat read), it only
// lingers.
func (s Sender) placeButton(ctx context.Context, peer tg.InputPeerClass, chatID, threadID string, messageID int, nonce string) {
	previous, had := s.buttons.placed(buttonCopy{chatID: chatID, threadID: threadID, messageID: messageID, peer: peer}, nonce)
	if !had {
		return
	}
	var err error
	switch {
	case previous.inline != nil:
		err = s.stickers.EditInlineMarkup(ctx, previous.inline, &tg.ReplyInlineMarkup{})
	case s.bot:
		_, err = s.api.MessagesEditMessage(ctx, &tg.MessagesEditMessageRequest{
			Peer: previous.peer, ID: previous.messageID, ReplyMarkup: &tg.ReplyInlineMarkup{},
		})
	default:
		// A user session's copy whose inline message the helper never named
		// (inline feedback off): it cannot be edited.
		return
	}
	if err != nil {
		s.peers.logger.Debug().Err(err).Msg("could not take the Mark read button off the previous copy")
	}
}
