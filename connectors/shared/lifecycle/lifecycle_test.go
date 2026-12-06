package lifecycle

import (
	"context"
	"errors"
	"net"
	"sync"
	"testing"
	"time"

	"github.com/rs/zerolog"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/test/bufconn"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/process"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// patience bounds every wait so a broken test fails instead of hanging.
const patience = 5 * time.Second

// fakeCore sends a restart to each part that attends, once.
type fakeCore struct {
	wuphfpb.UnimplementedLifecycleTransportServer

	mu       sync.Mutex
	attended []*wuphfpb.AttendRequest
	tokens   []string
}

func (c *fakeCore) Attend(request *wuphfpb.AttendRequest, stream grpc.ServerStreamingServer[wuphfpb.LifecycleSignal]) error {
	md, _ := metadata.FromIncomingContext(stream.Context())
	c.mu.Lock()
	c.attended = append(c.attended, request)
	c.tokens = append(c.tokens, md.Get("authorization")...)
	c.mu.Unlock()
	if err := stream.Send(&wuphfpb.LifecycleSignal{
		Body: &wuphfpb.LifecycleSignal_Restart{Restart: &wuphfpb.Restart{}},
	}); err != nil {
		return err
	}
	<-stream.Context().Done()
	return nil
}

func serve(t *testing.T, core *fakeCore) grpc.DialOption {
	t.Helper()
	listener := bufconn.Listen(1 << 20)
	server := grpc.NewServer()
	wuphfpb.RegisterLifecycleTransportServer(server, core)
	go func() { _ = server.Serve(listener) }()
	t.Cleanup(server.Stop)
	return grpc.WithContextDialer(func(ctx context.Context, _ string) (net.Conn, error) {
		return listener.DialContext(ctx)
	})
}

func TestARestartFromTheCoreReExecutesTheBinary(t *testing.T) {
	core := &fakeCore{}
	image, err := process.Capture()
	if err != nil {
		t.Fatal(err)
	}
	execs := make(chan struct{}, 4)
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	defer cancel()
	done := make(chan struct{})
	go func() {
		defer close(done)
		Attend(ctx, Options{
			CoreAddress: "passthrough:///bufnet",
			Token:       "secret",
			Part:        "telegram-main",
			Image:       image,
			dialOptions: []grpc.DialOption{
				grpc.WithTransportCredentials(insecure.NewCredentials()),
				serve(t, core),
			},
			exec: func() error {
				execs <- struct{}{}
				// A failed exec: the binary keeps running and attends again.
				return errors.New("no such binary")
			},
		}, zerolog.Nop())
	}()
	for range 2 {
		select {
		case <-execs:
		case <-ctx.Done():
			t.Fatal("no re-exec after the core asked for a restart")
		}
	}
	cancel()
	<-done

	core.mu.Lock()
	defer core.mu.Unlock()
	if len(core.attended) < 2 {
		t.Fatalf("attended %d times, want it to attend again after a failed exec", len(core.attended))
	}
	first := core.attended[0]
	if first.Binary != image.Binary() || first.Part != "telegram-main" || first.Version == "" {
		t.Fatalf("attended as %+v", first)
	}
	if core.tokens[0] != "Bearer secret" {
		t.Fatalf("token %q", core.tokens[0])
	}
}

func TestWithoutAnImageNothingAttends(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	defer cancel()
	Attend(ctx, Options{CoreAddress: "passthrough:///nowhere"}, zerolog.Nop())
	if ctx.Err() != nil {
		t.Fatal("Attend without an image should return at once")
	}
}
