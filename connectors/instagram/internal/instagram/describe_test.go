package instagramconnector

import (
	"context"
	"errors"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// shown renders a name as the core's default topic templates do (plan 099),
// so the tests read as the topic names this connector gave before.
func shown(name *wuphfpb.ChatName) string {
	switch name.GetKind() {
	case wuphfpb.ChatKind_CHAT_KIND_DIRECT:
		return "[P] " + name.GetTitle()
	case wuphfpb.ChatKind_CHAT_KIND_GROUP:
		return "[G] " + name.GetTitle()
	}
	return name.GetTitle()
}

// fakeThreads names threads from fixed names, failing some refreshes.
type fakeThreads struct {
	names     map[int64]*wuphfpb.ChatName
	failing   map[int64]bool
	refreshed []int64
}

func (f *fakeThreads) Refresh(_ context.Context, threadKey int64) error {
	f.refreshed = append(f.refreshed, threadKey)
	if f.failing[threadKey] {
		return errors.New("instagram is away")
	}
	return nil
}

func (f *fakeThreads) ChatName(threadKey int64) *wuphfpb.ChatName {
	return f.names[threadKey]
}

// Plan 099: each thread is read again first; one Instagram cannot read now
// is named from what is known, and one nothing names is left out.
func TestTheDescriberRefreshesThenNames(t *testing.T) {
	t.Parallel()
	threads := &fakeThreads{
		names: map[int64]*wuphfpb.ChatName{
			1: threadName("Squad", true, "ignored"),
			2: threadName("Pam", false, "pam.ig"),
		},
		failing: map[int64]bool{2: true},
	}
	got := describer{threads: threads}.Describe(context.Background(), []string{"1", "2", "3", "x"})
	if len(got) != 2 || shown(got[0].GetName()) != "[G] Squad" || shown(got[1].GetName()) != "[P] Pam" {
		t.Fatalf("Describe() = %v", got)
	}
	if got[0].GetName().GetUsername() != "" || got[1].GetName().GetUsername() != "pam.ig" {
		t.Fatalf("handles: %v", got)
	}
	if len(threads.refreshed) != 3 {
		t.Fatalf("refreshed %v, want the three thread keys", threads.refreshed)
	}
}
