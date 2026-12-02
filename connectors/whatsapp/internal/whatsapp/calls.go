package whatsappconnector

import (
	"context"
	"slices"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

// callSighting is one phase of an incoming call, as WhatsApp reported it
// (plan 094). The connector only names the phase; the core keeps the call's
// state and decides what the owner reads (a ring that ends without an outcome
// is a missed call).
type callSighting struct {
	meta  types.BasicCallMeta
	group types.JID
	video bool
	phase wuphfpb.CallPhase
}

// sightCall maps a whatsmeow call event to the phase the core shows: a ring,
// its end, or how another of this account's devices settled it. Call setup
// and media signaling (accept, transport, relay latency...) are not shown.
func sightCall(raw any) (callSighting, bool) {
	switch evt := raw.(type) {
	case *events.CallOffer:
		video := false
		if evt.Data != nil {
			_, video = evt.Data.GetOptionalChildByTag("video")
		}
		return callSighting{meta: evt.BasicCallMeta, group: evt.GroupJID, video: video, phase: wuphfpb.CallPhase_CALL_PHASE_RINGING}, true
	case *events.CallOfferNotice:
		group := evt.GroupJID
		if group.IsEmpty() && evt.Type == "group" && evt.From.Server == types.GroupServer {
			group = evt.From
		}
		return callSighting{meta: evt.BasicCallMeta, group: group, video: evt.Media == "video", phase: wuphfpb.CallPhase_CALL_PHASE_RINGING}, true
	case *events.CallTerminate:
		return callSighting{meta: evt.BasicCallMeta, phase: terminatedPhase(evt.Reason)}, true
	default:
		return callSighting{}, false
	}
}

// terminatedPhase reads a terminate's reason as WhatsApp Web does:
// accepted_elsewhere / rejected_elsewhere are another of our devices
// answering or declining; anything else (a timeout, the caller hanging up) is
// an end without an outcome.
func terminatedPhase(reason string) wuphfpb.CallPhase {
	switch reason {
	case "accepted_elsewhere":
		return wuphfpb.CallPhase_CALL_PHASE_ANSWERED_ELSEWHERE
	case "rejected_elsewhere":
		return wuphfpb.CallPhase_CALL_PHASE_DECLINED_ELSEWHERE
	default:
		return wuphfpb.CallPhase_CALL_PHASE_ENDED
	}
}

// callReporter reports incoming calls to the core.
type callReporter struct {
	normalizer Normalizer
	// own names this account's users (phone number and LID): a call it placed
	// from another of its devices is not an incoming one.
	own func() []string
}

// Handle reports raw when it is a call phase the core shows.
func (r callReporter) Handle(ctx context.Context, raw any) error {
	sighting, ok := sightCall(raw)
	if !ok {
		return nil
	}
	caller := sighting.meta.CallCreator.ToNonAD()
	if caller.IsEmpty() {
		caller = sighting.meta.From.ToNonAD()
	}
	if r.own != nil && slices.Contains(r.own(), caller.User) {
		return nil
	}
	return r.normalizer.send(ctx, &wuphfpb.ClientFrame{
		Body: &wuphfpb.ClientFrame_Call{Call: r.event(ctx, sighting, caller)},
	})
}

func (r callReporter) event(ctx context.Context, sighting callSighting, caller types.JID) *wuphfpb.CallEvent {
	n := r.normalizer
	event := &wuphfpb.CallEvent{
		CallId:      sighting.meta.CallID,
		CallerId:    n.canonical(ctx, caller).String(),
		Video:       sighting.video,
		Phase:       sighting.phase,
		TimestampMs: sighting.meta.Timestamp.UnixMilli(),
	}
	if phone := callerPhone(caller, sighting.meta.CallCreatorAlt, n.alternate(ctx, caller)); phone != "" {
		event.CallerPhone = proto.String(phone)
	}
	if n.namer != nil {
		// PersonName falls back to the bare number: that is no name.
		if name := n.namer.PersonName(ctx, caller, ""); name != "" && name != caller.User && name != event.GetCallerPhone() {
			event.CallerName = proto.String(name)
		}
	}
	if !sighting.group.IsEmpty() {
		event.GroupChatId = proto.String(n.canonical(ctx, sighting.group).String())
	}
	return event
}

// callerPhone is the caller's phone number: their own JID's when it is a
// phone JID, else the alternate form the call or the store knows.
func callerPhone(caller, alt, stored types.JID) string {
	for _, jid := range []types.JID{caller, alt, stored} {
		if jid.Server == types.DefaultUserServer && jid.User != "" {
			return jid.User
		}
	}
	return ""
}
