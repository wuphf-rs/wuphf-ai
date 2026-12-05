package xconnector

import (
	"context"
	"errors"
	"fmt"
	"strings"

	coreclient "github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	render "github.com/wuphf-rs/wuphf-ai/connectors/shared/rendering"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"

	"github.com/google/uuid"
)

// SendClient is the part of the twittermeow client the sender drives.
type SendClient interface {
	SendEncryptedMessage(ctx context.Context, opts twittermeow.SendEncryptedMessageOpts) (*response.SendMessageMutationResponse, error)
	SendEncryptedEdit(ctx context.Context, opts twittermeow.SendEncryptedEditOpts) (*response.SendMessageMutationResponse, error)
	DeleteXChatMessage(ctx context.Context, opts twittermeow.DeleteXChatMessageOpts) error
	SendXChatReaction(ctx context.Context, conversationID, targetMessageSequenceID, emoji string, remove, encrypted bool) (*response.SendMessageMutationResponse, error)
}

// reactionBook remembers the owner's reaction per message, since X removes a
// reaction by naming its emoji. *Store is one.
type reactionBook interface {
	OwnReaction(ctx context.Context, conversationID, sequenceID string) (string, error)
	SetOwnReaction(ctx context.Context, conversationID, sequenceID, emoji string) error
}

// Sender executes the core's dispatches on X. Copies are addressed by their
// XChat sequence id, which is what X's edits, deletes, reactions and replies
// name, and what the websocket echo of a send carries as its message id.
// outboundMedia uploads a dispatch's media for a message; *MediaCodec is one.
type outboundMedia interface {
	Outbound(ctx context.Context, conversationID, messageID string, attachments []*wuphfpb.Attachment) ([]*payload.MessageAttachment, []string, error)
}

type Sender struct {
	client    SendClient
	reactions reactionBook
	media     outboundMedia
}

var _ coreclient.Reactor = Sender{}

func NewSender(client SendClient, reactions reactionBook) Sender {
	return Sender{client: client, reactions: reactions}
}

// WithMedia sends dispatches' media through media (nil: a note instead).
func (s Sender) WithMedia(media outboundMedia) Sender {
	s.media = media
	return s
}

// SendMessage sends a text dispatch. X has no topics, so the returned thread
// id is always empty.
func (s Sender) SendMessage(ctx context.Context, dispatch *wuphfpb.MessageCreateDispatch) (string, string, error) {
	chatID := dispatch.GetTargetChatId()
	if chatID == "" {
		return "", "", coreclient.Permanent(errors.New("X dispatch has no target chat"))
	}
	// The media is uploaded for this message id, and sent under it.
	messageID := uuid.NewString()
	text := dispatch.GetText()
	var media []*payload.MessageAttachment
	if len(dispatch.Attachments) > 0 {
		if s.media == nil {
			text = appendLine(text, fmt.Sprintf("📎 %d attachment(s) not sent to X", len(dispatch.Attachments)))
		} else {
			var notes []string
			var err error
			media, notes, err = s.media.Outbound(ctx, chatID, messageID, dispatch.Attachments)
			if err != nil {
				return "", "", err
			}
			for _, note := range notes {
				text = appendLine(text, note)
			}
		}
	}
	if strings.TrimSpace(text) == "" && len(media) == 0 {
		return "", "", coreclient.Permanent(errors.New("X dispatch has nothing to send"))
	}
	opts := twittermeow.SendEncryptedMessageOpts{
		ConversationID: chatID,
		MessageID:      messageID,
		// The X account is the owner's: the owner's own copies are unlabelled.
		Text:        strings.TrimSpace(labelledText(render.SenderLabel(dispatch, true), text)),
		Attachments: media,
	}
	if reply := dispatch.GetReplyToPlatformMessageId(); reply != "" {
		opts.ReplyTo = &payload.ReplyingToPreview{ReplyingToMessageSequenceId: &reply}
	}
	resp, err := s.client.SendEncryptedMessage(ctx, opts)
	if err != nil {
		return "", "", fmt.Errorf("send to X: %w", err)
	}
	sequenceID, err := sentSequenceID(resp)
	if err != nil {
		return "", "", err
	}
	return sequenceID, "", nil
}

// sentSequenceID is the sequence id X gave a sent message: the id its
// websocket echo carries, so the core recognises the echo as its own copy.
func sentSequenceID(resp *response.SendMessageMutationResponse) (string, error) {
	if resp == nil {
		return "", coreclient.Permanent(errors.New("X send returned no response"))
	}
	if len(resp.Errors) > 0 {
		return "", coreclient.Permanent(fmt.Errorf("X refused the message: %s", resp.Errors[0].Message))
	}
	encoded := resp.Data.XChatSendCreateMessageEvent.EncodedMessageEvent
	if encoded == "" {
		return "", coreclient.Permanent(errors.New("X send response carried no message event"))
	}
	evt, err := twittermeow.DecodeSendMessageMutationMessageEvent(encoded)
	if err != nil {
		return "", coreclient.Permanent(fmt.Errorf("decode X's send response: %w", err))
	}
	if evt == nil || evt.SequenceId == nil || *evt.SequenceId == "" {
		return "", coreclient.Permanent(errors.New("X send response carried no sequence id"))
	}
	return *evt.SequenceId, nil
}

// EditMessage revises a sent copy. X allows 10 edits within 15 minutes; past
// that X refuses, and the refusal is reported, never worked around.
func (s Sender) EditMessage(ctx context.Context, dispatch *wuphfpb.MessageEditDispatch) (string, error) {
	target := dispatch.GetTargetPlatformMessageId()
	if target == "" {
		return "", coreclient.Permanent(errors.New("X edit dispatch has no target message"))
	}
	if dispatch.GetText() == "" {
		return "", coreclient.Permanent(errors.New("X edit dispatch has no text"))
	}
	resp, err := s.client.SendEncryptedEdit(ctx, twittermeow.SendEncryptedEditOpts{
		ConversationID:          dispatch.GetTargetChatId(),
		TargetMessageSequenceID: target,
		UpdatedText:             labelledText(render.SenderLabel(dispatch, true), dispatch.GetText()),
	})
	if err != nil {
		return "", fmt.Errorf("edit on X: %w", err)
	}
	if resp != nil && len(resp.Errors) > 0 {
		return "", coreclient.Permanent(fmt.Errorf("X refused the edit: %s", resp.Errors[0].Message))
	}
	return target, nil
}

// DeleteMessage deletes a sent copy for everyone.
func (s Sender) DeleteMessage(ctx context.Context, dispatch *wuphfpb.MessageDeleteDispatch) (string, error) {
	target := dispatch.GetTargetPlatformMessageId()
	if target == "" {
		return "", coreclient.Permanent(errors.New("X delete dispatch has no target message"))
	}
	if err := s.client.DeleteXChatMessage(ctx, twittermeow.DeleteXChatMessageOpts{
		ConversationID: dispatch.GetTargetChatId(),
		SequenceIDs:    []string{target},
		DeleteForAll:   true,
	}); err != nil {
		return "", fmt.Errorf("delete on X: %w", err)
	}
	return target, nil
}

// ApplyReaction sets or clears the owner's reaction. The account is the
// owner's, so anyone else's reaction is acknowledged without sending.
func (s Sender) ApplyReaction(ctx context.Context, dispatch *wuphfpb.ReactionDispatch) (string, error) {
	target := dispatch.GetTargetPlatformMessageId()
	if !dispatch.GetByOwner() || target == "" {
		return target, nil
	}
	chatID := dispatch.GetTargetChatId()
	current, err := s.reactions.OwnReaction(ctx, chatID, target)
	if err != nil {
		return "", err
	}
	emoji := dispatch.GetEmoji()
	if emoji == current {
		return target, nil
	}
	// X keeps one reaction per person: a new one replaces the old, and a
	// clear removes the one set before.
	if emoji == "" {
		if err := s.react(ctx, chatID, target, current, true); err != nil {
			return "", err
		}
	} else if err := s.react(ctx, chatID, target, emoji, false); err != nil {
		return "", err
	}
	if err := s.reactions.SetOwnReaction(ctx, chatID, target, emoji); err != nil {
		return "", err
	}
	return target, nil
}

func (s Sender) react(ctx context.Context, chatID, target, emoji string, remove bool) error {
	resp, err := s.client.SendXChatReaction(ctx, chatID, target, emoji, remove, true)
	if err != nil {
		return fmt.Errorf("react on X: %w", err)
	}
	if resp != nil && len(resp.Errors) > 0 {
		return coreclient.Permanent(fmt.Errorf("X refused the reaction %q: %s", emoji, resp.Errors[0].Message))
	}
	return nil
}

// labelledText starts the text with the sender label (plan 098), when any.
func labelledText(label, text string) string {
	if label == "" {
		return text
	}
	return label + "\n\n" + text
}

func appendLine(text, line string) string {
	if text == "" {
		return line
	}
	return text + "\n" + line
}
