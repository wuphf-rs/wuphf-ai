package whatsappconnector

import (
	"context"
	"errors"
	"slices"
	"testing"

	coreclient "github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	"github.com/wuphf-rs/wuphf-ai/connectors/whatsapp/internal/config"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	waE2E "go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
)

// Plan 098: sender labels on the copies of a group member's messages.

// memberDispatch is a group member's message from another platform.
func memberDispatch(text string, attachments ...*wuphfpb.Attachment) *wuphfpb.MessageCreateDispatch {
	dispatch := &wuphfpb.MessageCreateDispatch{
		TargetChatId: "123@g.us",
		Participant:  new("telegram:user:9"),
		SenderName:   new("Alice"),
		Attachments:  attachments,
	}
	if text != "" {
		dispatch.Text = &text
	}
	return dispatch
}

func labelSender(client SendClient, rendering config.RenderingOptions) Sender {
	addressing := staticAddressing{ownPN: types.NewJID("15550001", types.DefaultUserServer)}
	return NewSender(client, &stubBroker{bytes: []byte("data")}, stubConverter{}, addressing, liveRendering(rendering))
}

func TestAGroupMembersTextIsLabelled(t *testing.T) {
	t.Parallel()
	client := &stubSendClient{}
	if _, _, err := labelSender(client, config.RenderingOptions{}).SendMessage(context.Background(), memberDispatch("hi")); err != nil {
		t.Fatalf("SendMessage() error = %v", err)
	}
	if got := client.sent.GetConversation(); got != "*🗣️: Alice*\n\nhi" {
		t.Fatalf("text = %q, want the label above the text", got)
	}
}

func TestTheOwnersOwnMessageIsNotLabelled(t *testing.T) {
	t.Parallel()
	client := &stubSendClient{}
	dispatch := memberDispatch("hi")
	dispatch.ByOwner = true
	if _, _, err := labelSender(client, config.RenderingOptions{}).SendMessage(context.Background(), dispatch); err != nil {
		t.Fatalf("SendMessage() error = %v", err)
	}
	if got := client.sent.GetConversation(); got != "hi" {
		t.Fatalf("text = %q, want it unlabelled", got)
	}
}

func TestAPhotosCaptionIsLabelled(t *testing.T) {
	t.Parallel()
	client := &stubSendClient{}
	photo := imageAttachments(1)[0]
	if _, _, err := labelSender(client, config.RenderingOptions{}).SendMessage(context.Background(), memberDispatch("look", photo)); err != nil {
		t.Fatalf("SendMessage() error = %v", err)
	}
	if got := client.sent.GetImageMessage().GetCaption(); got != "*🗣️: Alice*\n\nlook" {
		t.Fatalf("caption = %q, want the label above the caption", got)
	}
}

func TestOverLengthTextNamesItsSenderInTheFilesCaption(t *testing.T) {
	t.Parallel()
	client := &stubSendClient{}
	sender := labelSender(client, config.RenderingOptions{MaxMessageLength: 5})
	if _, _, err := sender.SendMessage(context.Background(), memberDispatch("a long message")); err != nil {
		t.Fatalf("SendMessage() error = %v", err)
	}
	document := client.sent.GetDocumentMessage()
	if document.GetCaption() != "*🗣️: Alice*" || string(client.uploaded) != "a long message" {
		t.Fatalf("caption %q, file %q; want the label as caption and the text alone in the file", document.GetCaption(), client.uploaded)
	}
}

func TestAStickerRepliesToItsLabelMessage(t *testing.T) {
	t.Parallel()
	client := &recordingSendClient{}
	mime := "image/webp"
	sticker := &wuphfpb.Attachment{MediaId: "s", Kind: wuphfpb.Attachment_KIND_STICKER, MimeType: &mime}
	dispatch := memberDispatch("", sticker)
	dispatch.ReplyContext = &wuphfpb.ReplyContext{PlatformMessageId: "parent", AuthoredByBridge: true, Text: new("earlier")}
	ctx, parts := coreclient.WithParts(context.Background())

	id, _, err := labelSender(client, config.RenderingOptions{}).SendMessage(ctx, dispatch)
	if err != nil {
		t.Fatalf("SendMessage() error = %v", err)
	}
	if len(client.sentAll) != 2 {
		t.Fatalf("sent %d messages, want the label then the sticker", len(client.sentAll))
	}
	label := client.sentAll[0].GetExtendedTextMessage()
	if label.GetText() != "*🗣️: Alice*\n_(Sticker)_" || label.GetContextInfo().GetStanzaID() != "parent" {
		t.Fatalf("label = %q quoting %q, want the label quoting the parent", label.GetText(), label.GetContextInfo().GetStanzaID())
	}
	quote := client.sentAll[1].GetStickerMessage().GetContextInfo()
	if quote.GetStanzaID() != "sent-1" || quote.GetParticipant() != "15550001@s.whatsapp.net" {
		t.Fatalf("sticker quotes %q by %q, want the label message by this account", quote.GetStanzaID(), quote.GetParticipant())
	}
	if id != "sent-2" || !slices.Equal(parts(), []string{"sent-1"}) {
		t.Fatalf("copy %q with parts %v, want the sticker with the label as its part", id, parts())
	}
}

func TestAStickersFailureAfterItsLabelIsPermanent(t *testing.T) {
	t.Parallel()
	client := &recordingSendClient{failAt: 1, err: errors.New("upstream refused")}
	mime := "image/webp"
	sticker := &wuphfpb.Attachment{MediaId: "s", Kind: wuphfpb.Attachment_KIND_STICKER, MimeType: &mime}
	_, _, err := labelSender(client, config.RenderingOptions{}).SendMessage(context.Background(), memberDispatch("", sticker))
	var permanent coreclient.PermanentError
	if !errors.As(err, &permanent) {
		t.Fatalf("SendMessage() error = %v, want permanent: a retry would send the label again", err)
	}
}

func TestAnEditKeepsTheLabel(t *testing.T) {
	t.Parallel()
	client := &stubSendClient{}
	_, err := labelSender(client, config.RenderingOptions{}).EditMessage(context.Background(), &wuphfpb.MessageEditDispatch{
		TargetChatId:            "123@g.us",
		TargetPlatformMessageId: "copy",
		Text:                    new("fixed"),
		Participant:             new("telegram:user:9"),
		SenderName:              new("Alice"),
	})
	if err != nil {
		t.Fatalf("EditMessage() error = %v", err)
	}
	if got := client.sent.GetConversation(); got != "*🗣️: Alice*\n\nfixed" {
		t.Fatalf("edited text = %q, want the label kept", got)
	}
}

// revokeRecorder keeps every message id it was asked to revoke.
type revokeRecorder struct {
	stubSendClient
	revoked []types.MessageID
}

func (r *revokeRecorder) BuildRevoke(chat, sender types.JID, id types.MessageID) *waE2E.Message {
	r.revoked = append(r.revoked, id)
	return r.stubSendClient.BuildRevoke(chat, sender, id)
}

func TestADeleteRevokesTheCopysParts(t *testing.T) {
	t.Parallel()
	client := &revokeRecorder{}
	_, err := labelSender(client, config.RenderingOptions{}).DeleteMessage(context.Background(), &wuphfpb.MessageDeleteDispatch{
		TargetChatId:            "123@g.us",
		TargetPlatformMessageId: "sticker",
		TargetPartMessageIds:    []string{"label"},
	})
	if err != nil {
		t.Fatalf("DeleteMessage() error = %v", err)
	}
	if !slices.Equal(client.revoked, []types.MessageID{"sticker", "label"}) {
		t.Fatalf("revoked %v, want the sticker and its label", client.revoked)
	}
}
