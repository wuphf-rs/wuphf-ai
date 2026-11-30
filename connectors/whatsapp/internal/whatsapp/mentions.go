package whatsappconnector

import (
	"context"
	"strings"
	"unicode"
	"unicode/utf8"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
)

// mention is a person a message mentions (plan 089): WhatsApp writes
// "@<user>" in the text and lists their JID. The mirror shows "@<name>" when
// the name is known, and links it to their direct chat.
type mention struct {
	// user is the JID's user part, as it follows the "@" in the text.
	user string
	// name is their display name; "" when only the number is known.
	name string
	// chatID is their direct chat as this connector names chats (canonical).
	chatID string
	// phone is their phone number; "" when unknown.
	phone string
}

// mentions are the people message mentions, with their names, direct chats
// and numbers. For an edit, pass the new body: it lists the edit's mentions.
func (n Normalizer) mentions(ctx context.Context, message *waE2E.Message) []mention {
	var found []mention
	for _, raw := range messageContext(message).GetMentionedJID() {
		jid, err := types.ParseJID(raw)
		if err != nil {
			continue
		}
		jid = jid.ToNonAD()
		person := mention{user: jid.User, chatID: n.canonical(ctx, jid).String()}
		if name := n.personName(ctx, jid); name != jid.User {
			person.name = name
		}
		phone := jid
		if phone.Server != types.DefaultUserServer {
			phone = n.alternate(ctx, jid)
		}
		if phone.Server == types.DefaultUserServer {
			person.phone = phone.User
		}
		found = append(found, person)
	}
	return found
}

// renderMentions replaces each "@<user>" in text with "@<name>" (the name
// when known) and returns a span over each, linking it to the person's direct
// chat. Only a whole user part matches: "@1555" does not touch "@15550".
func renderMentions(text string, mentions []mention) (string, []*wuphfpb.TextSpan) {
	if len(mentions) == 0 {
		return text, nil
	}
	var rendered strings.Builder
	var spans []*wuphfpb.TextSpan
	rest := text
	for {
		at := strings.IndexByte(rest, '@')
		if at < 0 {
			break
		}
		rendered.WriteString(rest[:at])
		after := rest[at+1:]
		start := rendered.Len()
		rendered.WriteByte('@')
		person, ok := mentionAt(after, mentions)
		if !ok {
			rest = after
			continue
		}
		label := person.user
		if person.name != "" {
			label = person.name
		}
		rendered.WriteString(label)
		rest = after[len(person.user):]
		target := &wuphfpb.SpanMention{UserChatId: person.chatID}
		if person.phone != "" {
			target.Phone = &person.phone
		}
		spans = append(spans, &wuphfpb.TextSpan{
			Start:  uint32(start),
			Length: uint32(rendered.Len() - start),
			Target: &wuphfpb.TextSpan_Mention{Mention: target},
		})
	}
	rendered.WriteString(rest)
	return rendered.String(), spans
}

// mentionAt is the mention whose whole user part starts after.
func mentionAt(after string, mentions []mention) (mention, bool) {
	for _, person := range mentions {
		if person.user == "" || !strings.HasPrefix(after, person.user) {
			continue
		}
		next, size := utf8.DecodeRuneInString(after[len(person.user):])
		if size > 0 && (unicode.IsLetter(next) || unicode.IsDigit(next)) {
			continue
		}
		return person, true
	}
	return mention{}, false
}
