package coreclient

import (
	"context"
	"net"
	"testing"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"google.golang.org/grpc"
	"google.golang.org/protobuf/proto"
)

// typingCore sends a TypingSignal and then a ChatState dispatch, and records
// every acknowledgement.
type typingCore struct {
	wuphfpb.UnimplementedConnectorTransportServer
	acknowledgements chan *wuphfpb.Acknowledgement
}

func (c *typingCore) OpenSession(stream grpc.BidiStreamingServer[wuphfpb.ClientFrame, wuphfpb.ServerFrame]) error {
	if _, err := stream.Recv(); err != nil {
		return err
	}
	frames := []*wuphfpb.ServerFrame{
		{Body: &wuphfpb.ServerFrame_Typing{Typing: &wuphfpb.TypingSignal{
			TargetChatId:   "telegram:channel:1",
			TargetThreadId: proto.String("57"),
			Activity:       wuphfpb.ChatActivity_CHAT_ACTIVITY_TYPING,
		}}},
		{Body: &wuphfpb.ServerFrame_ChatState{ChatState: &wuphfpb.ChatStateDispatch{
			DispatchId:   "d-1",
			TargetChatId: "telegram:channel:1",
		}}},
	}
	for _, frame := range frames {
		if err := stream.Send(frame); err != nil {
			return err
		}
	}
	for {
		frame, err := stream.Recv()
		if err != nil {
			return err
		}
		if ack := frame.GetAcknowledgement(); ack != nil {
			c.acknowledgements <- ack
		}
	}
}

// typingSender records the typing it is asked to show.
type typingSender struct {
	flakySender
	shown chan *wuphfpb.TypingSignal
}

func (s *typingSender) ShowTyping(_ context.Context, signal *wuphfpb.TypingSignal) {
	s.shown <- signal
}

// Plan 087 phase 4c: a TypingSignal reaches the Typer and is never
// acknowledged; the dispatch after it is.
func TestATypingSignalIsShownAndNeverAcknowledged(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	core := &typingCore{acknowledgements: make(chan *wuphfpb.Acknowledgement, 2)}
	server := grpc.NewServer()
	wuphfpb.RegisterConnectorTransportServer(server, core)
	go func() { _ = server.Serve(listener) }()
	t.Cleanup(server.Stop)

	sender := &typingSender{shown: make(chan *wuphfpb.TypingSignal, 1)}
	client := New(Options{
		CoreAddress: listener.Addr().String(),
		ConnectorID: "telegram-main",
		Platform:    wuphfpb.Platform_PLATFORM_TELEGRAM,
		Token:       "tg-secret",
	}, zerolog.Nop())
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	go func() { _ = client.runSession(ctx, sender, make(chan *wuphfpb.ClientFrame), func() {}) }()

	select {
	case ack := <-core.acknowledgements:
		if ack.GetDispatchId() != "d-1" {
			t.Fatalf("ack = %v, want only the chat-state dispatch acknowledged", ack)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("the chat-state dispatch was not acknowledged")
	}
	select {
	case signal := <-sender.shown:
		if signal.GetTargetThreadId() != "57" || signal.GetActivity() != wuphfpb.ChatActivity_CHAT_ACTIVITY_TYPING {
			t.Fatalf("shown %v", signal)
		}
	default:
		t.Fatal("the sender's ShowTyping was not called")
	}
	select {
	case ack := <-core.acknowledgements:
		t.Fatalf("a second acknowledgement %v", ack)
	case <-time.After(50 * time.Millisecond):
	}
}
