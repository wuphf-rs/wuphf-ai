package telegramconnector

import (
	"context"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gotd/td/tg"
	"github.com/propheci/botconf/go/settings/settingstest"
	"github.com/propheci/botconf/go/settingspb"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/status"
)

func TestCommandMenusOfferTopicCommandsOnlyInGroups(t *testing.T) {
	t.Parallel()
	names := func(menu *tg.BotsSetBotCommandsRequest) []string {
		var found []string
		for _, command := range menu.Commands {
			found = append(found, command.Command)
		}
		return found
	}
	menus := commandMenus("wuphf")
	if len(menus) != 2 {
		t.Fatalf("menus = %d, want private chats and group admins", len(menus))
	}
	if _, ok := menus[0].Scope.(*tg.BotCommandScopeUsers); !ok {
		t.Fatalf("first menu scope = %T, want private chats", menus[0].Scope)
	}
	if got := strings.Join(names(menus[0]), " "); got != "wuphf help start update restart" {
		t.Fatalf("private menu = %q", got)
	}
	if _, ok := menus[1].Scope.(*tg.BotCommandScopeChatAdmins); !ok {
		t.Fatalf("second menu scope = %T, want group admins", menus[1].Scope)
	}
	// /pack stays out: from the menu Telegram may send /pack@bot, which the
	// normalizer does not read as the command.
	if got := strings.Join(names(menus[1]), " "); got != "wuphf help start status post resync" {
		t.Fatalf("group menu = %q", got)
	}
	for _, menu := range menus {
		for _, command := range menu.Commands {
			if len(command.Description) > 256 {
				t.Fatalf("/%s description is longer than Telegram allows", command.Command)
			}
		}
	}
}

func TestHelpListsEveryCommand(t *testing.T) {
	t.Parallel()
	help := helpText("cfg")
	for _, want := range []string{"/cfg — ", "/cfg help — ", "/help — ", "/start — ", "/update — ", "/restart [part] — ", "In a mirror topic:", "/status <text> — ", "/post <text> — ", "/resync [all] — ", "/pack — "} {
		if !strings.Contains(help, want) {
			t.Fatalf("help lacks %q:\n%s", want, help)
		}
	}
}

func TestStartShowsVersionAndUptime(t *testing.T) {
	t.Parallel()
	text := startText("wuphf", 26*time.Hour+3*time.Minute)
	if !strings.Contains(text, "wuphf-telegram dev, up 1d 2h 3m") || !strings.Contains(text, "/help — ") {
		t.Fatalf("start = %q", text)
	}
}

func TestFormatUptime(t *testing.T) {
	t.Parallel()
	for uptime, want := range map[time.Duration]string{
		42 * time.Second:                                "42s",
		5*time.Minute + 59*time.Second:                  "5m",
		3*time.Hour + 4*time.Minute:                     "3h 4m",
		2*24*time.Hour + 7*time.Minute:                  "2d 0h 7m",
		10*24*time.Hour + 23*time.Hour + 59*time.Second: "10d 23h 0m",
	} {
		if got := formatUptime(uptime); got != want {
			t.Fatalf("formatUptime(%v) = %q, want %q", uptime, got, want)
		}
	}
}

func TestBotSessionAnswersAnOwnersHelpInItsTopic(t *testing.T) {
	t.Parallel()
	f := botFixture(t, &settingstest.Server{ActFunc: postPanel})

	command := topicMessage(30, 12, 0)
	command.Message = "/help@MyBot"
	if f.normalize(t, command) {
		t.Fatal("/help was mirrored")
	}
	sends := requestsOf[*tg.MessagesSendMessageRequest](f.api)
	if len(sends) != 1 || !strings.Contains(sends[0].Message, "wuphf commands") {
		t.Fatalf("sends = %v, want the help", sends)
	}
	reply, ok := sends[0].ReplyTo.(*tg.InputReplyToMessage)
	if top, has := reply.GetTopMsgID(); !ok || reply.ReplyToMsgID != 30 || !has || top != 12 {
		t.Fatalf("help reply-to = %#v, want the command in topic 12", sends[0].ReplyTo)
	}
	if len(f.server.Acts()) != 0 {
		t.Fatal("/help reached the settings service as a command")
	}
}

func TestBotSessionAnswersStartInAPrivateChat(t *testing.T) {
	t.Parallel()
	f := botFixture(t, &settingstest.Server{ActFunc: postPanel})

	start := &tg.Message{ID: 3, PeerID: &tg.PeerUser{UserID: testOwner}, Message: "/start", Date: 7}
	start.SetFromID(&tg.PeerUser{UserID: testOwner})
	f.normalize(t, start)

	if sends := requestsOf[*tg.MessagesSendMessageRequest](f.api); len(sends) != 1 || !strings.Contains(sends[0].Message, "wuphf is up") {
		t.Fatalf("sends = %v, want the start answer", sends)
	}
}

func TestStrangersHelpIsTakenButNotAnswered(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{
		RenderFunc: func(*settingspb.RenderRequest) (*settingspb.Screen, error) {
			return nil, status.Error(codes.PermissionDenied, "not an owner")
		},
	}
	f := botFixture(t, server)

	if f.normalize(t, groupMessage(10, 1234, "/help")) {
		t.Fatal("a stranger's /help was mirrored")
	}
	if requests := f.api.recorded(); len(requests) != 0 {
		t.Fatalf("a stranger's /help got Telegram requests: %s", requestTypes(requests))
	}
}

func TestUserSessionLeavesOtherOwnersGroupHelpToTheHelperBot(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: postPanel}
	f := userFixture(t, server, &helperBot{api: &panelAPI{}, dc: &panelAPI{}})

	if f.normalize(t, groupMessage(10, testOwner, "/help")) {
		t.Fatal("someone else's /help in a group was mirrored")
	}
	if requests := f.api.recorded(); len(requests) != 0 {
		t.Fatalf("the account answered another owner's group /help the helper serves: %s", requestTypes(requests))
	}

	f.normalize(t, groupMessage(11, testSelf, "/help"))
	if sends := requestsOf[*tg.MessagesSendMessageRequest](f.api); len(sends) != 1 || !strings.Contains(sends[0].Message, "wuphf commands") {
		t.Fatalf("sends = %v, want the account's own /help answered", sends)
	}
}

func TestUserSessionAnswersOwnersWhereTheHelperCannot(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: postPanel}
	// No helper bot: the account answers every owner, in groups too.
	f := userFixture(t, server, nil)
	f.normalize(t, groupMessage(10, testOwner, "/help"))
	if sends := requestsOf[*tg.MessagesSendMessageRequest](f.api); len(sends) != 1 {
		t.Fatalf("sends = %v, want another owner's group /help answered without a helper", sends)
	}

	// With one, an owner writing to the account privately is still answered.
	f = userFixture(t, server, &helperBot{api: &panelAPI{}, dc: &panelAPI{}})
	written := &tg.Message{ID: 3, PeerID: &tg.PeerUser{UserID: testOwner}, Message: "/start", Date: 7}
	if f.normalize(t, written) {
		t.Fatal("an owner's private /start to the account was mirrored")
	}
	if sends := requestsOf[*tg.MessagesSendMessageRequest](f.api); len(sends) != 1 || !strings.Contains(sends[0].Message, "wuphf is up") {
		t.Fatalf("sends = %v, want the owner's private /start answered", sends)
	}
}

// recordingHelper is a stand-in for HelperChats: the panels opened through it.
type recordingHelper struct {
	mu     sync.Mutex
	opened []string
}

func (h *recordingHelper) OpenFor(_ context.Context, chat tg.PeerClass, topic int, owner int64) error {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.opened = append(h.opened, fmt.Sprintf("%s#%d for %d", formatPeer(chat), topic, owner))
	return nil
}

func (h *recordingHelper) got() []string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return append([]string(nil), h.opened...)
}

func TestAnotherOwnersPanelGoesThroughTheHelper(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: postPanel}
	f := userFixture(t, server, &helperBot{api: &panelAPI{}, dc: &panelAPI{}})
	helper := &recordingHelper{}
	f.panel.useHelper(helper)

	// The core opens a post's preview for an owner on another account.
	if err := f.panel.OpenFor(context.Background(), "telegram:channel:99", "12", "88"); err != nil {
		t.Fatalf("OpenFor() error = %v", err)
	}
	// Their panel command in a private chat with the bridge account.
	written := &tg.Message{ID: 3, PeerID: &tg.PeerUser{UserID: testOwner}, Message: "/wuphf", Date: 7}
	if f.normalize(t, written) {
		t.Fatal("an owner's private /wuphf to the account was mirrored")
	}
	// In a group the helper answers from its own update: not again here.
	f.normalize(t, groupMessage(10, testOwner, "/wuphf"))

	want := []string{"telegram:channel:99#12 for 88", "telegram:user:88#0 for 88"}
	if got := helper.got(); strings.Join(got, ",") != strings.Join(want, ",") {
		t.Fatalf("opened through the helper = %q, want %q", got, want)
	}
	if len(server.Acts()) != 0 || len(f.api.recorded()) != 0 {
		t.Fatal("the account drew another owner's panel itself")
	}

	// The account's own panel is still its own.
	_ = f.panel.OpenFor(context.Background(), "telegram:channel:99", "", "42")
	if len(helper.got()) != 2 {
		t.Fatal("the account's own panel went through the helper")
	}
}

func TestHelperOpensAPanelForAnOwner(t *testing.T) {
	t.Parallel()
	f := newHelperChatsFixture(t, &settingstest.Server{ActFunc: postPanel})
	// The helper saw the forum once (its access hash).
	f.handleInGroup(t, testOwner, helperGroupMessage(9, testOwner, 0, "hello"))

	if err := f.chats.OpenFor(context.Background(), &tg.PeerChannel{ChannelID: 99}, 12, testOwner); err != nil {
		t.Fatalf("OpenFor(group) error = %v", err)
	}
	if err := f.chats.OpenFor(context.Background(), &tg.PeerUser{UserID: testSelf}, 0, testOwner); err != nil {
		t.Fatalf("OpenFor(private) error = %v", err)
	}

	acts := f.server.Acts()
	if len(acts) != 2 || acts[0].GetContext().GetChat() != "telegram:channel:99" || acts[0].GetContext().GetThread() != "12" {
		t.Fatalf("acts = %v, want the group panel with its topic as context", acts)
	}
	if acts[1].GetContext() != nil {
		t.Fatalf("private panel context = %v, want none", acts[1].GetContext())
	}
	sends := requestsOf[*tg.MessagesSendMessageRequest](f.api)
	if len(sends) != 2 {
		t.Fatalf("sends = %d, want two panels", len(sends))
	}
	if peer, ok := sends[0].Peer.(*tg.InputPeerChannel); !ok || peer.AccessHash != 777 {
		t.Fatalf("group panel sent to %#v, want the forum with its hash", sends[0].Peer)
	}
	if peer, ok := sends[1].Peer.(*tg.InputPeerUser); !ok || peer.UserID != testOwner {
		t.Fatalf("private panel sent to %#v, want the owner's chat with the helper", sends[1].Peer)
	}
}

func TestUserSessionLeavesPlainStartInPrivateChatsToBots(t *testing.T) {
	t.Parallel()
	server := &settingstest.Server{ActFunc: postPanel}
	f := userFixture(t, server, nil)
	f.panel.addNames("PropheciTestBot")

	if f.panel.Take(context.Background(), tg.Entities{}, ownPrivateMessage(10, "/start")) {
		t.Fatal("the account's /start to a bot was taken")
	}
	if !f.panel.Take(context.Background(), tg.Entities{}, ownPrivateMessage(11, "/start@PropheciTestBot")) {
		t.Fatal("a /start addressed to the helper bot was not taken")
	}
}
