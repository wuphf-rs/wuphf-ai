package coreclient

import (
	"context"
	"sync"
)

// A copy's parts (plan 098). One dispatch can take several platform messages:
// a sticker on WhatsApp replies to a short message naming its sender. The
// first is the copy (its id is what SendMessage returns); the others are its
// parts. The core records them with the copy, so a reply quoting one resolves
// to the message and deleting the copy deletes them too
// (MessageDeleteDispatch.target_part_message_ids).
//
// A sender reports a part with RecordPart on the context its dispatch method
// was given, which keeps Sender's signatures unchanged for the connectors
// that never send one.

// partsKey keys the delivery attempt's part recorder in its context.
type partsKey struct{}

// partRecorder collects one delivery attempt's parts.
type partRecorder struct {
	mu  sync.Mutex
	ids []string
}

// RecordPart notes that the send in progress also sent messageID as part of
// its copy. Outside a delivery (a context the session did not give), or with
// an empty id, it does nothing.
func RecordPart(ctx context.Context, messageID string) {
	recorder, ok := ctx.Value(partsKey{}).(*partRecorder)
	if !ok || messageID == "" {
		return
	}
	recorder.mu.Lock()
	defer recorder.mu.Unlock()
	recorder.ids = append(recorder.ids, messageID)
}

// WithParts returns a context that collects RecordPart calls, and the function
// that reads them. The session wraps each delivery attempt in one; tests use it
// to see the parts a send reports.
func WithParts(ctx context.Context) (context.Context, func() []string) {
	recorder := &partRecorder{}
	return context.WithValue(ctx, partsKey{}, recorder), func() []string {
		recorder.mu.Lock()
		defer recorder.mu.Unlock()
		return append([]string(nil), recorder.ids...)
	}
}
