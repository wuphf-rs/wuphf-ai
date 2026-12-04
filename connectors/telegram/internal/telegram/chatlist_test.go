package telegramconnector

import (
	"testing"

	"github.com/gotd/td/telegram/message/peer"
	"github.com/gotd/td/tg"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

func TestDialogsAreListedByTheirReportedIDs(t *testing.T) {
	entities := peer.NewEntities(
		map[int64]*tg.User{7: {ID: 7, FirstName: "Ann"}},
		map[int64]*tg.Chat{8: {ID: 8, Title: "Old group"}},
		map[int64]*tg.Channel{9: {ID: 9, Title: "News", Broadcast: true}, 10: {ID: 10, Title: "Forum"}},
	)
	dialogs := []struct {
		peer tg.PeerClass
		kind wuphfpb.ChatKind
	}{
		{&tg.PeerUser{UserID: 7}, wuphfpb.ChatKind_CHAT_KIND_DIRECT},
		{&tg.PeerChat{ChatID: 8}, wuphfpb.ChatKind_CHAT_KIND_GROUP},
		{&tg.PeerChannel{ChannelID: 9}, wuphfpb.ChatKind_CHAT_KIND_CHANNEL},
		{&tg.PeerChannel{ChannelID: 10}, wuphfpb.ChatKind_CHAT_KIND_GROUP},
	}
	var entries []listedDialog
	for _, dialog := range dialogs {
		entry, ok := dialogEntry(&tg.Dialog{Peer: dialog.peer}, entities)
		if !ok {
			t.Fatalf("%v not listed", dialog.peer)
		}
		entries = append(entries, entry)
	}
	for i, chat := range listedDialogs(entries) {
		want := dialogs[i]
		if chat.GetName().GetKind() != want.kind || chat.GetChatId() != formatPeer(want.peer) || chat.GetName().GetTitle() == "" {
			t.Fatalf("chat %d = %v", i, chat)
		}
	}

	// A folder is not a chat.
	if _, ok := dialogEntry(&tg.DialogFolder{}, entities); ok {
		t.Fatal("a folder was listed")
	}
}
