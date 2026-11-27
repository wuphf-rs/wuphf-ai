package telegramconnector

import (
	"context"
	"testing"

	"github.com/gotd/td/telegram/message"
	"github.com/gotd/td/tg"
	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

func flaggedCopy(text string) *wuphfpb.MessageCreateDispatch {
	thread := "7"
	return &wuphfpb.MessageCreateDispatch{
		TargetChatId:   "telegram:chat:5",
		TargetThreadId: &thread,
		Text:           &text,
		Rendering:      &wuphfpb.Rendering{ReadButton: true},
	}
}

// Plan 087 phase 4b: a bot's newest flagged copy carries the button, the
// copy before it loses it, and a tap reports the newest to the core.
func TestTheNewestCopyCarriesTheButtonAndATapIsReported(t *testing.T) {
	invoker := &recordingInvoker{}
	api := tg.NewClient(invoker)
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	buttons := NewReadButtons(inputs, zerolog.Nop())
	sender := Sender{api: api, sender: message.NewSender(api), peers: NewPeerCache(), bot: true}.WithReadButtons(buttons)

	first, _, err := sender.SendMessage(context.Background(), flaggedCopy("one"))
	if err != nil {
		t.Fatal(err)
	}
	send, ok := last(invoker.requests).(*tg.MessagesSendMessageRequest)
	if !ok || send.ReplyMarkup == nil {
		t.Fatalf("first copy: %T %+v", last(invoker.requests), send)
	}

	second, _, err := sender.SendMessage(context.Background(), flaggedCopy("two"))
	if err != nil {
		t.Fatal(err)
	}
	edit, ok := last(invoker.requests).(*tg.MessagesEditMessageRequest)
	if !ok || edit.ID != 1 || len(edit.ReplyMarkup.(*tg.ReplyInlineMarkup).Rows) != 0 {
		t.Fatalf("the first copy kept its button: %T %+v", last(invoker.requests), edit)
	}
	if first != "1" || second != "2" {
		t.Fatalf("copies %s, %s", first, second)
	}

	taken, err := buttons.HandleBotTap(context.Background(), api, &tg.UpdateBotCallbackQuery{
		QueryID: 9, UserID: 704338780, Peer: &tg.PeerChat{ChatID: 5}, MsgID: 2, Data: []byte(readCallbackData),
	})
	if !taken || err != nil {
		t.Fatalf("HandleBotTap() = %v, %v", taken, err)
	}
	request := (<-inputs).GetReadRequest()
	if request.GetChatId() != "telegram:chat:5" || request.GetThreadId() != "7" ||
		request.GetPlatformMessageId() != "2" || request.GetActor() != "704338780" {
		t.Fatalf("read request %+v", request)
	}
	// Tapped once: the button is gone, a second tap reports nothing.
	if _, err := buttons.HandleBotTap(context.Background(), api, &tg.UpdateBotCallbackQuery{
		Peer: &tg.PeerChat{ChatID: 5}, MsgID: 2, Data: []byte(readCallbackData),
	}); err != nil || len(inputs) != 0 {
		t.Fatalf("second tap: %v, %d frames", err, len(inputs))
	}
	// Another button's press is not ours.
	if taken, _ := buttons.HandleBotTap(context.Background(), api, &tg.UpdateBotCallbackQuery{Data: []byte("other")}); taken {
		t.Fatal("took another button's press")
	}
}

// A copy without the flag (or from the bridge itself) carries no button.
func TestAnUnflaggedCopyCarriesNoButton(t *testing.T) {
	invoker := &recordingInvoker{}
	api := tg.NewClient(invoker)
	sender := Sender{api: api, sender: message.NewSender(api), peers: NewPeerCache(), bot: true}.
		WithReadButtons(NewReadButtons(make(chan *wuphfpb.ClientFrame, 1), zerolog.Nop()))
	plain := flaggedCopy("plain")
	plain.Rendering = nil
	note := flaggedCopy("note")
	note.SystemNote = true
	for _, dispatch := range []*wuphfpb.MessageCreateDispatch{plain, note} {
		if _, _, err := sender.SendMessage(context.Background(), dispatch); err != nil {
			t.Fatal(err)
		}
		if send := last(invoker.requests).(*tg.MessagesSendMessageRequest); send.ReplyMarkup != nil {
			t.Fatalf("%q carries a button", dispatch.GetText())
		}
	}
}

// A user session's text copy goes through the helper as an article carrying
// the button, its text and entities as sent.
func TestATextCopyIsAnArticleWithTheButton(t *testing.T) {
	copy := inlineCopy{
		text:     "Alice: hi",
		entities: []tg.MessageEntityClass{&tg.MessageEntityBold{Offset: 0, Length: 5}},
		markup:   readButtonMarkup(),
	}
	result, err := copyResult(context.Background(), nil, nil, copy)
	if err != nil {
		t.Fatal(err)
	}
	article, ok := result.(*tg.InputBotInlineResult)
	if !ok || article.ID != inlineCopyResultID || article.Type != "article" {
		t.Fatalf("result %T %+v", result, result)
	}
	send, ok := article.SendMessage.(*tg.InputBotInlineMessageText)
	if !ok || send.Message != "Alice: hi" || len(send.Entities) != 1 || send.ReplyMarkup == nil {
		t.Fatalf("send %+v", article.SendMessage)
	}
}

// The helper's inline feedback names a user session's copy either before or
// after the send returns.
func TestInlineFeedbackLinksInEitherOrder(t *testing.T) {
	buttons := NewReadButtons(make(chan *wuphfpb.ClientFrame, 1), zerolog.Nop())
	early := &tg.InputBotInlineMessageID{DCID: 2, ID: 11, AccessHash: 1}
	buttons.inlineSent("copy:a", early)
	buttons.placed(buttonCopy{chatID: "c", threadID: "1", messageID: 5}, "copy:a")

	late := &tg.InputBotInlineMessageID{DCID: 4, ID: 12, AccessHash: 2}
	previous, had := buttons.placed(buttonCopy{chatID: "c", threadID: "1", messageID: 6}, "copy:b")
	if !had || inlineKey(previous.inline) != inlineKey(early) {
		t.Fatalf("previous %+v, %v", previous, had)
	}
	buttons.inlineSent("copy:b", late)
	copy, ok := buttons.tapped(func(copy buttonCopy) bool { return copy.messageID == 6 })
	if !ok || inlineKey(copy.inline) != inlineKey(late) {
		t.Fatalf("tapped %+v, %v", copy, ok)
	}
}
