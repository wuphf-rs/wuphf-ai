package whatsappconnector

import (
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// communitySeparator joins a community's name and its group's in a title.
const communitySeparator = " › "

// groupNamer looks up a group's name by its address ("" when unknown).
type groupNamer func(group types.JID) string

// communityName is a group's plain name inside its community (plan 085):
// "Community › Group". A community whose name is unknown leaves the group's.
func communityName(community, group string) string {
	if community == "" {
		return group
	}
	return community + communitySeparator + group
}

// groupName is a group's name as parts (plan 099): its subject, and the
// community it belongs to; a community itself is of the community kind. Nil
// when the group could not be read or has no subject.
func groupName(info *types.GroupInfo, name groupNamer) *wuphfpb.ChatName {
	if info == nil {
		return nil
	}
	kind := wuphfpb.ChatKind_CHAT_KIND_GROUP
	if info.IsParent {
		kind = wuphfpb.ChatKind_CHAT_KIND_COMMUNITY
	}
	group := titledName(kind, info.Name)
	if group == nil {
		return nil
	}
	if parent := parentOf(info); !parent.IsEmpty() {
		group.Community = name(parent)
	}
	return group
}

// groupCommunity is the community a group belongs to, as the core is told
// it: the parent's id and name, or an empty one when it belongs to none.
func groupCommunity(info *types.GroupInfo, name groupNamer) *wuphfpb.ChatCommunity {
	parent := parentOf(info)
	if parent.IsEmpty() {
		return &wuphfpb.ChatCommunity{}
	}
	return &wuphfpb.ChatCommunity{ChatId: parent.String(), Title: name(parent)}
}

// parentOf is the community a group is linked to; empty for a group in none
// and for a community itself.
func parentOf(info *types.GroupInfo) types.JID {
	if info == nil || info.IsParent {
		return types.JID{}
	}
	return info.LinkedParentJID
}

// communityChange is the community a group notification links the group to
// or unlinks it from: nil when it changed no community of this group.
func communityChange(evt *events.GroupInfo) *wuphfpb.ChatCommunity {
	switch {
	case evt.Link != nil && evt.Link.Type == types.GroupLinkChangeTypeParent:
		return &wuphfpb.ChatCommunity{ChatId: evt.Link.Group.JID.String(), Title: evt.Link.Group.Name}
	case evt.Unlink != nil && evt.Unlink.Type == types.GroupLinkChangeTypeParent:
		return &wuphfpb.ChatCommunity{}
	default:
		return nil
	}
}

// groupNames is a groupNamer over a list of groups (the joined groups).
func groupNames(groups []*types.GroupInfo) groupNamer {
	names := make(map[types.JID]string, len(groups))
	for _, group := range groups {
		names[group.JID] = group.Name
	}
	return func(group types.JID) string { return names[group] }
}
