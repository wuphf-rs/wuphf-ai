package xconnector

import (
	"context"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

// Normalizer turns twittermeow's processed XChat events into client frames
// for the core, tagged with X's own conversation and message ids. It owns
// no mapping and decides nothing about routing: the core does.
// inboundMedia brings a message's media into the core; *MediaCodec is one.
type inboundMedia interface {
	Inbound(ctx context.Context, msg *types.Message) ([]*wuphfpb.Attachment, []string)
}

type Normalizer struct {
	dir       *Directory
	media     inboundMedia
	ownID     string
	reactions reactionBook
	inputs    chan<- *wuphfpb.ClientFrame
	logger    zerolog.Logger
}

// NewNormalizer sends frames to inputs, naming chats and people from dir.
// The owner's own reactions are kept in reactions, so the sender can clear
// them.
func NewNormalizer(inputs chan<- *wuphfpb.ClientFrame, dir *Directory, ownID string, reactions reactionBook, logger zerolog.Logger) *Normalizer {
	return &Normalizer{dir: dir, ownID: ownID, reactions: reactions, inputs: inputs, logger: logger}
}

// WithMedia bridges messages' media through media (nil: notes only).
func (n *Normalizer) WithMedia(media inboundMedia) *Normalizer {
	n.media = media
	return n
}

// Handle is twittermeow's XChat event handler. It reports false only when a
// frame could not be handed over (the connector is stopping), so twittermeow
// keeps the event as failed instead of losing it.
func (n *Normalizer) Handle(ctx context.Context, evt types.TwitterEvent) bool {
	var err error
	switch e := evt.(type) {
	case *types.Message:
		err = n.emitMessage(ctx, e)
	case *types.MessageEdit:
		err = n.emitEdit(ctx, e)
	case *types.MessageDelete:
		err = n.emitDelete(ctx, e)
	case *types.MessageReactionCreate:
		err = n.emitReaction(ctx, (*types.MessageReaction)(e), false)
	case *types.MessageReactionDelete:
		err = n.emitReaction(ctx, (*types.MessageReaction)(e), true)
	case *types.ConversationNameUpdate:
		err = n.emitRename(ctx, e.ConversationID, e.ConversationName)
	default:
		n.logger.Debug().Str("type", fmt.Sprintf("%T", evt)).Msg("XChat event not bridged")
	}
	if err != nil {
		n.logger.Warn().Err(err).Str("type", fmt.Sprintf("%T", evt)).Msg("XChat event not handed to the core")
		return false
	}
	return true
}

func (n *Normalizer) emitMessage(ctx context.Context, msg *types.Message) error {
	data := msg.MessageData
	if msg.ID == "" || msg.ConversationID == "" {
		return nil
	}
	text := messageText(data)
	var attachments []*wuphfpb.Attachment
	if n.media != nil {
		var notes []string
		attachments, notes = n.media.Inbound(ctx, msg)
		for _, note := range notes {
			text = appendLine(text, note)
		}
	} else if count := len(attachmentsOf(data)); count > 0 {
		text = appendLine(text, fmt.Sprintf("📎 %d attachment(s), open on X", count))
	}
	if text == "" && len(attachments) == 0 {
		return nil
	}
	sender := data.SenderID
	if sender == "" {
		// The core refuses a message without a sender, ending the session.
		n.logger.Warn().Str("message_id", msg.ID).Msg("XChat message without a sender not bridged")
		return nil
	}
	event := &wuphfpb.MessageCreateEvent{
		ChatId:            msg.ConversationID,
		ChatName:          n.dir.ChatName(msg.ConversationID),
		PlatformMessageId: msg.ID,
		Sender:            sender,
		// Set on every message so mirrors label the author; without it a
		// direct chat's two sides are indistinguishable (as Instagram does).
		Participant: &sender,
		TimestampMs: timestampMS(firstNonEmpty(data.Time, msg.Time)),
		Attachments: attachments,
	}
	if text != "" {
		event.Text = &text
	}
	if name := n.dir.UserName(sender); name != "" {
		event.SenderName = &name
	}
	if reply := data.ReplyData.ID; reply != "" {
		event.ReplyToPlatformMessageId = &reply
	}
	return n.send(ctx, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_MessageCreate{MessageCreate: event}})
}

// emitEdit reports a message's new text; the edit names its target by sequence
// id, the id the message was reported with.
func (n *Normalizer) emitEdit(ctx context.Context, edit *types.MessageEdit) error {
	target := edit.MessageData.ID
	if target == "" || edit.ConversationID == "" {
		return nil
	}
	text := expandLinks(edit.MessageData.Text, edit.MessageData.Entities)
	return n.send(ctx, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_MessageEdit{MessageEdit: &wuphfpb.MessageEditEvent{
		ChatId:            edit.ConversationID,
		PlatformMessageId: target,
		Text:              &text,
	}}})
}

// emitDelete reports each message deleted for everyone.
func (n *Normalizer) emitDelete(ctx context.Context, deleted *types.MessageDelete) error {
	for _, message := range deleted.Messages {
		target := firstNonEmpty(message.MessageID, message.MessageCreateEventID)
		if target == "" || deleted.ConversationID == "" {
			continue
		}
		if err := n.send(ctx, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_MessageDelete{MessageDelete: &wuphfpb.MessageDeleteEvent{
			ChatId:            deleted.ConversationID,
			PlatformMessageId: target,
		}}}); err != nil {
			return err
		}
	}
	return nil
}

// emitReaction reports one person's reaction set or cleared. X keeps one
// reaction per person, as the core's per-reactor model does. The owner's own
// is remembered so a clear from a mirror can name it.
func (n *Normalizer) emitReaction(ctx context.Context, reaction *types.MessageReaction, removed bool) error {
	if reaction.MessageID == "" || reaction.ConversationID == "" || reaction.SenderID == "" {
		return nil
	}
	emoji := reaction.EmojiReaction
	if removed {
		emoji = ""
	}
	fromMe := reaction.SenderID == n.ownID
	if fromMe && n.reactions != nil {
		if err := n.reactions.SetOwnReaction(ctx, reaction.ConversationID, reaction.MessageID, emoji); err != nil {
			n.logger.Warn().Err(err).Msg("could not remember the owner's reaction")
		}
	}
	event := &wuphfpb.ReactionEvent{
		ChatId:            reaction.ConversationID,
		PlatformMessageId: reaction.MessageID,
		Sender:            reaction.SenderID,
		Emoji:             emoji,
		FromMe:            fromMe,
	}
	if name := n.dir.UserName(reaction.SenderID); name != "" {
		event.SenderName = &name
	}
	return n.send(ctx, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_Reaction{Reaction: event}})
}

// emitRename reports a group's new title; the core renames its topic.
func (n *Normalizer) emitRename(ctx context.Context, chatID, title string) error {
	if chatID == "" || !n.dir.RecordTitle(chatID, title) {
		return nil
	}
	name := n.dir.ChatName(chatID)
	if name == nil {
		return nil
	}
	return n.send(ctx, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_ChatUpdate{ChatUpdate: &wuphfpb.ChatUpdateEvent{
		Updates: []*wuphfpb.ChatUpdate{{ChatId: chatID, Name: name}},
	}}})
}

// messageText is what a message says, with X's short links expanded, a
// forward's text, and notices (calls) as a line of text. Media is the
// codec's.
func messageText(data types.MessageData) string {
	var lines []string
	if data.Notice != nil {
		if line := noticeText(data.Notice); line != "" {
			lines = append(lines, line)
		}
	}
	if data.Forwarded && data.ForwardedText != "" {
		lines = append(lines, "↪️ Forwarded:", expandLinks(data.ForwardedText, data.ForwardedEntities))
	}
	if text := strings.TrimSpace(expandLinks(data.Text, data.Entities)); text != "" {
		lines = append(lines, text)
	}
	return strings.Join(lines, "\n")
}

// expandLinks replaces X's t.co links with the links they stand for.
func expandLinks(text string, entities *types.Entities) string {
	if entities == nil {
		return text
	}
	for _, link := range entities.URLs {
		if link.URL != "" && link.ExpandedURL != "" {
			text = strings.ReplaceAll(text, link.URL, link.ExpandedURL)
		}
	}
	return text
}

func noticeText(notice *types.MessageNotice) string {
	kind := "📹 Video call"
	if notice.AudioOnly {
		kind = "📞 Voice call"
	}
	switch notice.Type {
	case types.MessageNoticeCallStarted:
		return kind + " started"
	case types.MessageNoticeCallEnded:
		if notice.DurationSeconds > 0 {
			return fmt.Sprintf("%s ended (%s)", kind, time.Duration(notice.DurationSeconds)*time.Second)
		}
		return kind + " ended"
	case types.MessageNoticeCallMissed:
		return "📵 Missed " + strings.ToLower(kind[strings.Index(kind, " ")+1:])
	case types.MessageNoticeUndecryptable:
		return "⚠️ A message X could not decrypt; open X to read it"
	}
	return ""
}

// timestampMS reads X's millisecond timestamps; 0 when absent.
func timestampMS(value string) int64 {
	ms, err := strconv.ParseInt(strings.TrimSpace(value), 10, 64)
	if err != nil {
		return 0
	}
	return ms
}

func firstNonEmpty(values ...string) string {
	for _, value := range values {
		if value != "" {
			return value
		}
	}
	return ""
}

func (n *Normalizer) send(ctx context.Context, frame *wuphfpb.ClientFrame) error {
	select {
	case n.inputs <- frame:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}
