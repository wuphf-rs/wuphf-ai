package whatsappconnector

import (
	"context"
	"strings"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// A person's bio and number change (plan 092), as the whatsmeow fork
// (github.com/wuphf-rs/whatsmeow) reports them. The core decides where a
// change is posted; these only report it, with the DM's title so the core
// can open a topic for it.

// HandleAbout reports a person's new bio. An empty one is dropped: WhatsApp
// sends those for an About that expired or is hidden from this account.
func (n Normalizer) HandleAbout(ctx context.Context, evt *events.UserAbout) error {
	person := evt.JID.ToNonAD()
	if !isPerson(person) || strings.TrimSpace(evt.Status) == "" {
		return nil
	}
	status := evt.Status
	update := &wuphfpb.ChatUpdate{ChatId: n.canonical(ctx, person).String(), About: &status}
	n.titled(ctx, update, person)
	return n.sendChatUpdates(ctx, []*wuphfpb.ChatUpdate{update}, false)
}

// HandleNumberChange moves a person's chat to its new canonical id (the old
// number, and an old LID, stay known to the core, so the topic stays), then
// reports the change there with the DM's fresh title.
func (n Normalizer) HandleNumberChange(ctx context.Context, evt *events.ContactNumberChanged) error {
	oldPN, newPN := evt.OldJID.ToNonAD(), evt.NewJID.ToNonAD()
	if !isPerson(oldPN) || !isPerson(newPN) {
		return nil
	}
	canonical := n.canonical(ctx, newPN)
	for _, migration := range numberMigrations(oldPN, newPN, evt.OldLID, canonical) {
		if err := n.send(ctx, &wuphfpb.ClientFrame{
			Body: &wuphfpb.ClientFrame_IdentityMigrated{IdentityMigrated: migration},
		}); err != nil {
			return err
		}
	}
	update := &wuphfpb.ChatUpdate{
		ChatId:       canonical.String(),
		NumberChange: &wuphfpb.NumberChange{OldNumber: oldPN.User, NewNumber: newPN.User},
	}
	n.forgetTitle(oldPN)
	n.titled(ctx, update, newPN)
	return n.sendChatUpdates(ctx, []*wuphfpb.ChatUpdate{update}, false)
}

// numberMigrations are the moves a number change makes: the old number, the
// old LID when the server named one, and the new number, each to the chat's
// new canonical id. whatsapp-rust's number_migrations makes the same.
func numberMigrations(oldPN, newPN, oldLID, canonical types.JID) []*wuphfpb.IdentityMigrated {
	forms := []types.JID{oldPN}
	if !oldLID.IsEmpty() {
		forms = append(forms, oldLID.ToNonAD())
	}
	forms = append(forms, newPN)
	seen := map[types.JID]bool{}
	var migrations []*wuphfpb.IdentityMigrated
	for _, form := range forms {
		if form == canonical || seen[form] {
			continue
		}
		seen[form] = true
		migrations = append(migrations, &wuphfpb.IdentityMigrated{
			OldChatId: form.String(),
			NewChatId: canonical.String(),
		})
	}
	return migrations
}

// titled puts a person's DM title on update, when anything names them.
func (n Normalizer) titled(ctx context.Context, update *wuphfpb.ChatUpdate, person types.JID) {
	if n.namer == nil || !isPerson(person) {
		return
	}
	if title := n.namer.ChatTitle(ctx, person); title != "" {
		update.Title = &title
	}
}

// isPerson reports whether jid is a person (a phone number or a LID).
func isPerson(jid types.JID) bool {
	return jid.Server == types.DefaultUserServer || jid.Server == types.HiddenUserServer
}
