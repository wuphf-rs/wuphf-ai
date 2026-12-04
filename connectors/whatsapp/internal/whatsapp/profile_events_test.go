package whatsappconnector

import (
	"context"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

func TestABioIsReportedLiveWithTheDMTitle(t *testing.T) {
	t.Parallel()
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	person := types.NewJID("15550001111", types.DefaultUserServer)
	namer := &recordingNamer{titles: map[string]string{person.String(): "[P] Bob"}}
	normalizer := NewNormalizer(inputs, MediaCodec{}, namer, nil, nil, nil)

	if err := normalizer.HandleAbout(context.Background(), &events.UserAbout{JID: person, Status: "Out hiking"}); err != nil {
		t.Fatal(err)
	}
	event := nextChatUpdate(t, inputs)
	update := event.GetUpdates()[0]
	if event.GetSnapshot() || update.GetChatId() != person.String() || update.GetAbout() != "Out hiking" || shown(update.GetName()) != "[P] Bob" {
		t.Fatalf("event = %v, want a live bio with the DM's title", event)
	}

	// Empty (an expired or hidden About) and group JIDs report nothing.
	for _, evt := range []*events.UserAbout{
		{JID: person, Status: ""},
		{JID: person, Status: "  "},
		{JID: types.NewJID("123", types.GroupServer), Status: "Hi"},
	} {
		if err := normalizer.HandleAbout(context.Background(), evt); err != nil {
			t.Fatal(err)
		}
	}
	select {
	case frame := <-inputs:
		t.Fatalf("an empty bio produced %v", frame)
	default:
	}
}

func TestANumberChangeMovesTheChatThenReportsIt(t *testing.T) {
	t.Parallel()
	inputs := make(chan *wuphfpb.ClientFrame, 8)
	oldPN := types.NewJID("15550001", types.DefaultUserServer)
	newPN := types.NewJID("15550002", types.DefaultUserServer)
	namer := &recordingNamer{titles: map[string]string{newPN.String(): "[P] Bob"}}
	normalizer := NewNormalizer(inputs, MediaCodec{}, namer, nil, nil, nil)

	// Without an identity resolver the new number is canonical.
	err := normalizer.HandleNumberChange(context.Background(), &events.ContactNumberChanged{OldJID: oldPN, NewJID: newPN})
	if err != nil {
		t.Fatal(err)
	}
	migration := (<-inputs).GetIdentityMigrated()
	if migration.GetOldChatId() != oldPN.String() || migration.GetNewChatId() != newPN.String() {
		t.Fatalf("migration = %v, want the old number moved to the new one", migration)
	}
	event := nextChatUpdate(t, inputs)
	update := event.GetUpdates()[0]
	if event.GetSnapshot() || update.GetChatId() != newPN.String() || shown(update.GetName()) != "[P] Bob" ||
		update.GetNumberChange().GetOldNumber() != "15550001" || update.GetNumberChange().GetNewNumber() != "15550002" {
		t.Fatalf("event = %v, want the change reported on the new number", event)
	}
}

func TestNumberMigrationsMatchWhatsappRust(t *testing.T) {
	t.Parallel()
	oldPN := types.NewJID("15550001", types.DefaultUserServer)
	newPN := types.NewJID("15550002", types.DefaultUserServer)
	lid := types.NewJID("9001", types.HiddenUserServer)
	newLID := types.NewJID("9002", types.HiddenUserServer)
	moves := func(migrations []*wuphfpb.IdentityMigrated) []string {
		var out []string
		for _, migration := range migrations {
			out = append(out, migration.GetOldChatId()+">"+migration.GetNewChatId())
		}
		return out
	}
	for name, test := range map[string]struct {
		oldLID, canonical types.JID
		want              []string
	}{
		"the LID survives": {lid, lid, []string{"15550001@s.whatsapp.net>9001@lid", "15550002@s.whatsapp.net>9001@lid"}},
		"a new LID": {lid, newLID, []string{
			"15550001@s.whatsapp.net>9002@lid", "9001@lid>9002@lid", "15550002@s.whatsapp.net>9002@lid",
		}},
		"no LID": {types.EmptyJID, newPN, []string{"15550001@s.whatsapp.net>15550002@s.whatsapp.net"}},
	} {
		got := moves(numberMigrations(oldPN, newPN, test.oldLID, test.canonical))
		if len(got) != len(test.want) {
			t.Errorf("%s: %v, want %v", name, got, test.want)
			continue
		}
		for i := range got {
			if got[i] != test.want[i] {
				t.Errorf("%s: %v, want %v", name, got, test.want)
			}
		}
	}
}
