package whatsappconnector

import (
	"context"
	"testing"
	"time"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

type namedCaller struct{ stubNamer }

func (namedCaller) PersonName(context.Context, types.JID, string) string { return "Bob" }

func callMeta(creator types.JID) types.BasicCallMeta {
	return types.BasicCallMeta{
		From:        creator,
		Timestamp:   time.UnixMilli(1_700_000_000_000),
		CallCreator: creator,
		CallID:      "c1",
	}
}

func reportCall(t *testing.T, reporter callReporter, inputs chan *wuphfpb.ClientFrame, raw any) *wuphfpb.CallEvent {
	t.Helper()
	if err := reporter.Handle(context.Background(), raw); err != nil {
		t.Fatalf("Handle() error = %v", err)
	}
	select {
	case frame := <-inputs:
		return frame.GetCall()
	default:
		return nil
	}
}

func TestAnOfferRingsWithItsCallerAndVideo(t *testing.T) {
	t.Parallel()
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	reporter := callReporter{normalizer: NewNormalizer(inputs, MediaCodec{}, namedCaller{}, nil, nil, nil)}
	caller := types.NewJID("15550001111", types.DefaultUserServer)
	offer := &waBinary.Node{Tag: "offer", Content: []waBinary.Node{{Tag: "video"}}}
	call := reportCall(t, reporter, inputs, &events.CallOffer{BasicCallMeta: callMeta(caller), Data: offer})
	if call == nil {
		t.Fatal("no call reported")
	}
	if call.GetCallId() != "c1" || call.GetCallerId() != "15550001111@s.whatsapp.net" {
		t.Fatalf("call = %#v", call)
	}
	if call.GetPhase() != wuphfpb.CallPhase_CALL_PHASE_RINGING || !call.GetVideo() {
		t.Fatalf("phase %v video %v", call.GetPhase(), call.GetVideo())
	}
	if call.GetCallerName() != "Bob" || call.GetCallerPhone() != "15550001111" {
		t.Fatalf("name %q phone %q", call.GetCallerName(), call.GetCallerPhone())
	}
	if call.GetTimestampMs() != 1_700_000_000_000 {
		t.Fatalf("timestamp %d", call.GetTimestampMs())
	}
}

func TestAnUnnamedCallerSendsNoName(t *testing.T) {
	t.Parallel()
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	reporter := callReporter{normalizer: NewNormalizer(inputs, MediaCodec{}, stubNamer{}, nil, nil, nil)}
	call := reportCall(t, reporter, inputs, &events.CallOffer{BasicCallMeta: callMeta(types.NewJID("1555", types.DefaultUserServer))})
	if call.CallerName != nil {
		t.Fatalf("name = %q, want none", call.GetCallerName())
	}
}

func TestAGroupOfferNoticeRingsInItsGroup(t *testing.T) {
	t.Parallel()
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	reporter := callReporter{normalizer: NewNormalizer(inputs, MediaCodec{}, stubNamer{}, nil, nil, nil)}
	meta := callMeta(types.NewJID("77", types.HiddenUserServer))
	meta.From = types.NewJID("1203", types.GroupServer)
	call := reportCall(t, reporter, inputs, &events.CallOfferNotice{BasicCallMeta: meta, Media: "audio", Type: "group"})
	if call.GetGroupChatId() != "1203@g.us" || call.GetCallerId() != "77@lid" || call.GetVideo() {
		t.Fatalf("call = %#v", call)
	}
}

func TestATerminateReadsByItsReason(t *testing.T) {
	t.Parallel()
	cases := map[string]wuphfpb.CallPhase{
		"":                   wuphfpb.CallPhase_CALL_PHASE_ENDED,
		"timeout":            wuphfpb.CallPhase_CALL_PHASE_ENDED,
		"accepted_elsewhere": wuphfpb.CallPhase_CALL_PHASE_ANSWERED_ELSEWHERE,
		"rejected_elsewhere": wuphfpb.CallPhase_CALL_PHASE_DECLINED_ELSEWHERE,
	}
	for reason, want := range cases {
		sighting, ok := sightCall(&events.CallTerminate{BasicCallMeta: callMeta(types.NewJID("1555", types.DefaultUserServer)), Reason: reason})
		if !ok || sighting.phase != want {
			t.Fatalf("reason %q: phase %v, want %v", reason, sighting.phase, want)
		}
	}
}

func TestCallSetupAndOwnCallsAreNotReported(t *testing.T) {
	t.Parallel()
	if _, ok := sightCall(&events.CallAccept{}); ok {
		t.Fatal("an accept is reported")
	}
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	reporter := callReporter{
		normalizer: NewNormalizer(inputs, MediaCodec{}, stubNamer{}, nil, nil, nil),
		own:        func() []string { return []string{"1999"} },
	}
	if call := reportCall(t, reporter, inputs, &events.CallOffer{BasicCallMeta: callMeta(types.NewJID("1999", types.DefaultUserServer))}); call != nil {
		t.Fatalf("own call reported: %#v", call)
	}
}

func TestTheStoryFeedIsNamedAsTheStatusKind(t *testing.T) {
	t.Parallel()
	namer := &chatNamer{}
	got := namer.resolve(context.Background(), types.StatusBroadcastJID)
	if got.GetKind() != wuphfpb.ChatKind_CHAT_KIND_STATUS || shown(got) != "📢 Status" {
		t.Fatalf("resolve(status@broadcast) = %v", got)
	}
}
