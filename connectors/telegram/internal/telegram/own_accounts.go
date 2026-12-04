package telegramconnector

import (
	"sync"

	"github.com/gotd/td/tg"
)

// OwnAccounts are the connector's accounts besides its session: the helper
// bot. A user session sees what the helper posts in the groups both are in
// (the settings panel in a topic, a post's preview, its "Posted"), and none
// of it was typed by anyone: it is never mirrored, nor any edit of it (a
// panel redraw). A nil *OwnAccounts holds no account.
type OwnAccounts struct {
	mu  sync.RWMutex
	ids map[int64]bool
}

func NewOwnAccounts() *OwnAccounts {
	return &OwnAccounts{ids: map[int64]bool{}}
}

// add names one more of the connector's accounts, once it has logged in.
func (o *OwnAccounts) add(id int64) {
	if o == nil {
		return
	}
	o.mu.Lock()
	defer o.mu.Unlock()
	o.ids[id] = true
}

// wrote says whether message was sent by one of the accounts.
func (o *OwnAccounts) wrote(message *tg.Message) bool {
	if o == nil {
		return false
	}
	from, ok := message.GetFromID()
	if !ok {
		return false
	}
	user, ok := from.(*tg.PeerUser)
	if !ok {
		return false
	}
	o.mu.RLock()
	defer o.mu.RUnlock()
	return o.ids[user.UserID]
}
