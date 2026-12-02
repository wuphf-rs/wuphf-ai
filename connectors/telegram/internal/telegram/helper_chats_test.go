package telegramconnector

import (
	"context"
	"strings"
	"testing"

	"github.com/gotd/td/tg"
	"github.com/propheci/botconf/go/settings/settingstest"
	"github.com/propheci/botconf/go/settingspb"
	"github.com/rs/zerolog"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/status"
)

// helperChatsFixture is the helper bot's dispatcher with its
// panel started, a scripted settings server and the helper's recorded API.
type helperChatsFixture struct {
	dispatcher tg.UpdateDispatcher
	server     *settingstest.Server
	api        *panelAPI
	chats      *HelperChats
}

func newHelperChatsFixture(t *testing.T, server *settingstest.Server) helperChatsFixture {
	t.Helper()
	api := &panelAPI{}
	helperAPI := tg.NewClient(api)
	chats := NewHelperChats("wuphf", zerolog.Nop())
	chats.start(settingstest.Start(t, server), helperAPI, "PropheciTestBot")
	panel := NewPanel("wuphf", NewPeerCache(), zerolog.Nop())
	return helperChatsFixture{
		dispatcher: newHelperDispatcher(panel, NewInlineStickers(zerolog.Nop()), nil, chats, func() *tg.Client { return helperAPI }),
		server:     server,
		api:        api,
		chats:      chats,
	}
}

// handle feeds the helper one update, with user's entity carrying hash 555.
func (f helperChatsFixture) handle(t *testing.T, user int64, update tg.UpdateClass) {
	t.Helper()
	updates := &tg.Updates{
		Updates: []tg.UpdateClass{update},
		Users:   []tg.UserClass{&tg.User{ID: user, AccessHash: 555}},
	}
	if err := f.dispatcher.Handle(context.Background(), updates); err != nil {
		t.Fatalf("helper update error = %v", err)
	}
}

// privateToHelper is a message user sends the helper bot in a private chat.
func privateToHelper(id int, user int64, text string) *tg.UpdateNewMessage {
	return &tg.UpdateNewMessage{Message: &tg.Message{ID: id, PeerID: &tg.PeerUser{UserID: user}, Message: text, Date: 7}}
}

func TestOwnerOpensThePanelInAPrivateChatWithTheHelper(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	f.handle(t, testOwner, privateToHelper(10, testOwner, "/wuphf"))

	if renders := f.server.Renders(); len(renders) != 1 || renders[0].GetActor().GetId() != "88" {
		t.Fatalf("renders = %v, want one probe acting for the sender", renders)
	}
	if got := commands(f.server); len(got) != 1 || got[0] != "" {
		t.Fatalf("commands sent to the core = %q, want one empty command (open the panel)", got)
	}
	sends := requestsOf[*tg.MessagesSendMessageRequest](f.api)
	if len(sends) != 1 {
		t.Fatalf("the helper sent %d messages, want the panel", len(sends))
	}
	peer, ok := sends[0].Peer.(*tg.InputPeerUser)
	if !ok || peer.UserID != testOwner || peer.AccessHash != 555 {
		t.Fatalf("panel sent to %#v, want the owner's private chat with their access hash", sends[0].Peer)
	}
	if _, ok := sends[0].ReplyMarkup.(*tg.ReplyInlineMarkup); !ok {
		t.Fatalf("panel markup = %T, want an inline keyboard", sends[0].ReplyMarkup)
	}
}

func TestAddressedCommandInAPrivateChatWithTheHelper(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	f.handle(t, testOwner, privateToHelper(10, testOwner, "/wuphf@propheciTestBot set x 1"))
	f.handle(t, testOwner, privateToHelper(11, testOwner, "/wuphf@SomeOtherBot"))

	if got := commands(f.server); len(got) != 1 || got[0] != "set x 1" {
		t.Fatalf("commands sent to the core = %q, want [set x 1] only", got)
	}
}

func TestStrangerGetsNoReplyFromTheHelper(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{
		RenderFunc: func(*settingspb.RenderRequest) (*settingspb.Screen, error) {
			return nil, status.Error(codes.PermissionDenied, "not an owner")
		},
		ActFunc: postPanel,
	}
	f := newHelperChatsFixture(t, server)

	f.handle(t, 1234, privateToHelper(10, 1234, "/wuphf"))
	f.handle(t, 1234, privateToHelper(11, 1234, "/help"))
	f.handle(t, 1234, privateToHelper(12, 1234, "/start"))

	if len(server.Acts()) != 0 {
		t.Fatal("a stranger's command reached Act")
	}
	if requests := f.api.recorded(); len(requests) != 0 {
		t.Fatalf("a stranger's command got Telegram requests: %s", requestTypes(requests))
	}
}

func TestPressInAPrivateChatWithTheHelperReachesThePanel(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: func(*settingspb.ActRequest) (*settingspb.ActResponse, error) {
		return &settingspb.ActResponse{Screen: &settingspb.Screen{Text: &settingspb.Text{Spans: []*settingspb.Span{{Text: "Rules"}}}}}, nil
	}}
	f := newHelperChatsFixture(t, server)

	f.handle(t, testOwner, &tg.UpdateBotCallbackQuery{
		QueryID: 5, UserID: testOwner, Peer: &tg.PeerUser{UserID: testOwner}, MsgID: 200, Data: []byte("cfg:s:rules"),
	})

	acts := server.Acts()
	if len(acts) != 1 || acts[0].GetPress() != "s:rules" || acts[0].GetActor().GetId() != "88" {
		t.Fatalf("acts = %v, want the press as the presser", acts)
	}
	edits := requestsOf[*tg.MessagesEditMessageRequest](f.api)
	if len(edits) != 1 || edits[0].ID != 200 {
		t.Fatalf("edits = %v, want the panel message redrawn", edits)
	}
	if answers := requestsOf[*tg.MessagesSetBotCallbackAnswerRequest](f.api); len(answers) != 1 {
		t.Fatalf("answered the press %d times, want once", len(answers))
	}
}

// helperGroupMessage is user's message in the forum (channel 99), in topic
// (0: General).
func helperGroupMessage(id int, user int64, topic int, text string) *tg.UpdateNewChannelMessage {
	message := groupMessage(id, user, text)
	if topic != 0 {
		message = topicMessage(id, topic, 0)
		message.SetFromID(&tg.PeerUser{UserID: user})
		message.Message = text
	}
	return &tg.UpdateNewChannelMessage{Message: message}
}

// handleInGroup feeds the helper one update from the forum, whose entity
// carries hash 777.
func (f helperChatsFixture) handleInGroup(t *testing.T, user int64, update tg.UpdateClass) {
	t.Helper()
	updates := &tg.Updates{
		Updates: []tg.UpdateClass{update},
		Users:   []tg.UserClass{&tg.User{ID: user, AccessHash: 555}},
		Chats:   []tg.ChatClass{&tg.Channel{ID: 99, AccessHash: 777, Megagroup: true, Forum: true}},
	}
	if err := f.dispatcher.Handle(context.Background(), updates); err != nil {
		t.Fatalf("helper update error = %v", err)
	}
}

func TestOwnerOpensThePanelInAGroupsGeneralTopic(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	f.handleInGroup(t, testOwner, helperGroupMessage(10, testOwner, 0, "/wuphf@PropheciTestBot"))

	if renders := f.server.Renders(); len(renders) != 1 || renders[0].GetActor().GetId() != "88" {
		t.Fatalf("renders = %v, want one probe acting for the sender", renders)
	}
	acts := f.server.Acts()
	if len(acts) != 1 {
		t.Fatalf("acts = %v, want the command", acts)
	}
	if context := acts[0].GetContext(); context.GetChat() != "telegram:channel:99" || context.GetThread() != "" {
		t.Fatalf("command context = %v, want the forum with no topic", context)
	}
	sends := requestsOf[*tg.MessagesSendMessageRequest](f.api)
	if len(sends) != 1 {
		t.Fatalf("the helper sent %d messages, want the panel", len(sends))
	}
	peer, ok := sends[0].Peer.(*tg.InputPeerChannel)
	if !ok || peer.ChannelID != 99 || peer.AccessHash != 777 {
		t.Fatalf("panel sent to %#v, want the forum with its access hash", sends[0].Peer)
	}
	if _, ok := sends[0].ReplyMarkup.(*tg.ReplyInlineMarkup); !ok {
		t.Fatalf("panel markup = %T, want an inline keyboard", sends[0].ReplyMarkup)
	}
	if reply, ok := sends[0].ReplyTo.(*tg.InputReplyToMessage); ok && reply.ReplyToMsgID != 0 {
		t.Fatalf("panel reply-to = %#v, want General (no topic)", sends[0].ReplyTo)
	}
	deletes := requestsOf[*tg.ChannelsDeleteMessagesRequest](f.api)
	if len(deletes) != 1 || deletes[0].ID[0] != 10 {
		t.Fatalf("deletes = %v, want the command deleted", deletes)
	}
}

func TestOwnerOpensThePanelInAGroupTopic(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	f.handleInGroup(t, testOwner, helperGroupMessage(30, testOwner, 12, "/wuphf"))

	if context := f.server.Acts()[0].GetContext(); context.GetThread() != "12" {
		t.Fatalf("command context = %v, want topic 12", context)
	}
	sends := requestsOf[*tg.MessagesSendMessageRequest](f.api)
	if len(sends) != 1 {
		t.Fatalf("the helper sent %d messages, want the panel", len(sends))
	}
	if reply, ok := sends[0].ReplyTo.(*tg.InputReplyToMessage); !ok || reply.ReplyToMsgID != 12 {
		t.Fatalf("panel reply-to = %#v, want the topic root 12", sends[0].ReplyTo)
	}
}

func TestHelperLeavesTheBridgeAccountsGroupCommandsToItsSession(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})
	f.chats.setBridge(testSelf)

	f.handleInGroup(t, testSelf, helperGroupMessage(10, testSelf, 0, "/wuphf"))
	f.handleInGroup(t, testSelf, helperGroupMessage(11, testSelf, 0, "/help"))

	if len(f.server.Renders()) != 0 || len(f.api.recorded()) != 0 {
		t.Fatal("the helper answered the bridge account's own group command")
	}
	// Privately, the bridge account is an owner like any other.
	f.handle(t, testSelf, privateToHelper(12, testSelf, "/wuphf"))
	if len(f.server.Acts()) != 1 {
		t.Fatal("the bridge account's private command to the helper was not served")
	}
}

func TestStrangerGetsNoReplyFromTheHelperInAGroup(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{
		RenderFunc: func(*settingspb.RenderRequest) (*settingspb.Screen, error) {
			return nil, status.Error(codes.PermissionDenied, "not an owner")
		},
		ActFunc: postPanel,
	}
	f := newHelperChatsFixture(t, server)

	f.handleInGroup(t, 1234, helperGroupMessage(10, 1234, 0, "/wuphf"))
	f.handleInGroup(t, 1234, helperGroupMessage(11, 1234, 0, "/start"))

	if len(server.Acts()) != 0 || len(f.api.recorded()) != 0 {
		t.Fatal("a stranger's group command got an answer")
	}
}

func TestHelperIgnoresOrdinaryGroupMessages(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	f.handleInGroup(t, testOwner, helperGroupMessage(10, testOwner, 0, "hello there"))
	f.handleInGroup(t, testOwner, helperGroupMessage(11, testOwner, 0, "/wuphf@SomeOtherBot"))

	if len(f.server.Renders()) != 0 || len(f.server.Acts()) != 0 || len(f.api.recorded()) != 0 {
		t.Fatal("an ordinary group message reached the panel")
	}
}

func TestOwnerGetsHelpAndStartFromTheHelper(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	f.handle(t, testOwner, privateToHelper(10, testOwner, "/help"))
	f.handleInGroup(t, testOwner, helperGroupMessage(11, testOwner, 12, "/start@PropheciTestBot"))

	if len(f.server.Acts()) != 0 {
		t.Fatal("/help or /start reached the settings service as a command")
	}
	sends := requestsOf[*tg.MessagesSendMessageRequest](f.api)
	if len(sends) != 2 {
		t.Fatalf("the helper sent %d messages, want two answers", len(sends))
	}
	if !strings.Contains(sends[0].Message, "/wuphf — Open the wuphf settings") {
		t.Fatalf("/help answer = %q, want the command list", sends[0].Message)
	}
	if _, ok := sends[0].Peer.(*tg.InputPeerUser); !ok {
		t.Fatalf("/help answered in %#v, want the private chat", sends[0].Peer)
	}
	if !strings.Contains(sends[1].Message, "wuphf is up") || !strings.Contains(sends[1].Message, ", up ") {
		t.Fatalf("/start answer = %q, want the version and uptime", sends[1].Message)
	}
	reply, ok := sends[1].ReplyTo.(*tg.InputReplyToMessage)
	if top, has := reply.GetTopMsgID(); !ok || reply.ReplyToMsgID != 11 || !has || top != 12 {
		t.Fatalf("/start reply-to = %#v, want the command in topic 12", sends[1].ReplyTo)
	}
}

func TestPressInAGroupReachesTheHelpersPanel(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: func(*settingspb.ActRequest) (*settingspb.ActResponse, error) {
		return &settingspb.ActResponse{Screen: &settingspb.Screen{Text: &settingspb.Text{Spans: []*settingspb.Span{{Text: "Rules"}}}}}, nil
	}}
	f := newHelperChatsFixture(t, server)

	f.handleInGroup(t, testOwner, &tg.UpdateBotCallbackQuery{
		QueryID: 5, UserID: testOwner, Peer: &tg.PeerChannel{ChannelID: 99}, MsgID: 200, Data: []byte("cfg:s:rules"),
	})

	if acts := server.Acts(); len(acts) != 1 || acts[0].GetPress() != "s:rules" {
		t.Fatalf("acts = %v, want the press", acts)
	}
	edits := requestsOf[*tg.MessagesEditMessageRequest](f.api)
	if len(edits) != 1 {
		t.Fatalf("edits = %v, want the panel redrawn", edits)
	}
	if peer, ok := edits[0].Peer.(*tg.InputPeerChannel); !ok || peer.AccessHash != 777 {
		t.Fatalf("redrawn in %#v, want the forum with its access hash", edits[0].Peer)
	}
}

func TestHelperAnswersOtherPressesSilently(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})

	// A sticker's label button, pressed on an inline sticker message.
	f.handle(t, testOwner, &tg.UpdateInlineBotCallbackQuery{QueryID: 33, UserID: testOwner, Data: []byte(labelCallbackData)})
	// A press in a group on something that is not a panel.
	f.handle(t, testOwner, &tg.UpdateBotCallbackQuery{QueryID: 34, UserID: testOwner, Peer: &tg.PeerChat{ChatID: 99}, Data: []byte("other")})

	if len(f.server.Acts()) != 0 {
		t.Fatal("a press that is not a panel's reached Act")
	}
	answers := requestsOf[*tg.MessagesSetBotCallbackAnswerRequest](f.api)
	if len(answers) != 2 {
		t.Fatalf("answered %d presses, want both", len(answers))
	}
	for _, answer := range answers {
		if answer.Message != "" || answer.Alert {
			t.Fatalf("press answer = %#v, want a silent answer", answer)
		}
	}
}

func TestHelperChatsWaitForTheHelperToStart(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: postPanel}
	chats := NewHelperChats("wuphf", zerolog.Nop())

	taken, err := chats.HandleMessage(context.Background(), tg.Entities{}, privateToHelper(10, testOwner, "/wuphf").Message)
	if err != nil || taken {
		t.Fatalf("HandleMessage() before start = %v, %v; want nothing taken", taken, err)
	}
	if len(server.Renders()) != 0 {
		t.Fatal("a command before start reached the settings service")
	}
}
