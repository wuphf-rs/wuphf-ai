package coreclient

import (
	"context"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// Describer tells the names of chats as parts (plan 099): the core asks with
// a DescribeChats for the chats it mirrors without them, and for a chat
// before a /resync. The core renders topic names; a connector only looks.
//
// Answer within the core's timeout (20 s). A chat left out keeps what the
// core knows.
type Describer interface {
	Describe(ctx context.Context, chatIDs []string) []*wuphfpb.ChatNameEntry
}

// answerDescribe asks describer (when set) for the request's chats and
// returns the ChatNames frame.
func answerDescribe(ctx context.Context, describer Describer, request *wuphfpb.DescribeChats) *wuphfpb.ClientFrame {
	var chats []*wuphfpb.ChatNameEntry
	if describer != nil {
		chats = describer.Describe(ctx, request.GetChatIds())
	}
	return &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_ChatNames{ChatNames: &wuphfpb.ChatNames{
		RequestId: request.GetRequestId(),
		Chats:     chats,
	}}}
}

// topicIcons reports the icons, none without a reporter.
func topicIcons(report func() []string) []string {
	if report == nil {
		return nil
	}
	return report()
}
