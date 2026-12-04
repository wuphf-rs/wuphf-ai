package instagramconnector

import (
	"context"
	"strconv"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// threadRefresher re-reads a thread and names it; *ThreadDirectory is one.
type threadRefresher interface {
	Refresh(ctx context.Context, threadKey int64) error
	ChatName(threadKey int64) *wuphfpb.ChatName
}

// describer answers the core's DescribeChats (plan 099) from the thread
// directory, asking Instagram for each thread first so a rename since shows
// up. A thread Instagram cannot read now is named from what the directory
// knows; one it knows nothing of is left out.
type describer struct {
	threads threadRefresher
}

func (d describer) Describe(ctx context.Context, chatIDs []string) []*wuphfpb.ChatNameEntry {
	var out []*wuphfpb.ChatNameEntry
	for _, chatID := range chatIDs {
		threadKey, err := strconv.ParseInt(chatID, 10, 64)
		if err != nil {
			continue
		}
		_ = d.threads.Refresh(ctx, threadKey)
		if name := d.threads.ChatName(threadKey); name != nil {
			out = append(out, &wuphfpb.ChatNameEntry{ChatId: chatID, Name: name})
		}
	}
	return out
}
