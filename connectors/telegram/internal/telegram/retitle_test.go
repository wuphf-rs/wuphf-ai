package telegramconnector

import (
	"context"
	"errors"
	"testing"

	"github.com/gotd/td/bin"
	"github.com/gotd/td/tg"
	"github.com/gotd/td/tgerr"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// failingInvoker answers every request with err.
type failingInvoker struct{ err error }

func (f failingInvoker) Invoke(context.Context, bin.Encoder, bin.Decoder) error { return f.err }

func retitle(err error) (string, error) {
	sender := Sender{api: tg.NewClient(failingInvoker{err: err}), peers: NewPeerCache()}
	return sender.RetitleThread(context.Background(), &wuphfpb.MessageRetitleDispatch{
		TargetChatId:   "telegram:chat:5",
		TargetThreadId: "777",
		Title:          "[G] Family",
	})
}

// Plan 091: a /resync of a topic that already has its title is done, and
// says it changed nothing.
func TestARetitleToTheSameTitleIsUnchanged(t *testing.T) {
	t.Parallel()
	thread, err := retitle(tgerr.New(400, "TOPIC_NOT_MODIFIED"))
	if !errors.Is(err, coreclient.ErrUnchanged) || thread != "777" {
		t.Fatalf("RetitleThread() = %q, %v; want the thread, unchanged", thread, err)
	}
}

func TestARefusedRetitleStillFails(t *testing.T) {
	t.Parallel()
	_, err := retitle(tgerr.New(400, "CHAT_ADMIN_REQUIRED"))
	if !tgerr.Is(err, "CHAT_ADMIN_REQUIRED") {
		t.Fatalf("RetitleThread() error = %v, want the refusal", err)
	}
}
