package rendering

// Sender labels (plan 098). A copy of a group member's message names its
// author ("🗣️: Alice") when the dispatch carries a participant. The core says
// whether the author is one of the owner's accounts (by_owner); a connector
// whose own account is the owner's (WhatsApp, Instagram) leaves the owner's
// copies unlabelled, as they already come from the owner there.

// LabelPrefix starts every sender label.
const LabelPrefix = "🗣️: "

// labelled is what a create or an edit dispatch says about its author.
type labelled interface {
	GetParticipant() string
	GetSenderName() string
	GetByOwner() bool
}

// notedOrPosted is the part of a create dispatch that rules a label out: the
// bridge's own note, or the owner's post.
type notedOrPosted interface {
	GetSystemNote() bool
	GetPost() bool
}

// SenderLabel is the label a copy carries, "🗣️: " and the author's name
// (their participant id when the source gave no name), or "" for none: no
// participant (a direct chat, a channel post), a note or a post, or the
// owner's own message where ownerAccount says this connector posts as the
// owner. Each connector styles it its own way.
func SenderLabel(dispatch labelled, ownerAccount bool) string {
	participant := dispatch.GetParticipant()
	if participant == "" || (ownerAccount && dispatch.GetByOwner()) {
		return ""
	}
	if create, ok := dispatch.(notedOrPosted); ok && (create.GetSystemNote() || create.GetPost()) {
		return ""
	}
	name := dispatch.GetSenderName()
	if name == "" {
		name = participant
	}
	return LabelPrefix + name
}
