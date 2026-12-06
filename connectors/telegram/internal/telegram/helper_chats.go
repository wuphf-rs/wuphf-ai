package telegramconnector

import (
	"context"
	"errors"
	"strings"
	"sync"

	"github.com/gotd/td/tg"
	render "github.com/propheci/botconf/go/render/telegram"
	botconf "github.com/propheci/botconf/go/settings"
	"github.com/rs/zerolog"
)

// HelperChats serves the bridge's commands through the helper bot, in its
// private chats and in the groups it is in. A user session's panel only
// obeys that account, so an owner who bridges through another account opens
// the panel by messaging the helper bot, or by typing the command in a
// bridged group the helper is in: there it is an ordinary bot panel with an
// inline keyboard, in the forum topic the command was typed in, and the core
// checks the sender against the connector's owner_ids like any other panel
// actor. /help and /start answer the same owners.
//
// The helper bot is not the bridge account: nothing it receives is mirrored.
// In a group it leaves the bridge account's own commands to the user session,
// which takes them itself (see Panel), so a command is answered once.
type HelperChats struct {
	command string
	logger  zerolog.Logger

	mu     sync.RWMutex
	client *botconf.Client
	api    *tg.Client
	panel  *render.BotPanel
	names  map[string]bool
	// bridge is the user session's account, whose commands in groups are the
	// session's to answer; 0 until known.
	bridge int64
	// hashes are the access hashes of the users and channels that wrote to
	// the helper, from their messages' entities, so replies and redraws
	// address them properly.
	hashes map[peerKey]int64
}

// peerKey names a user or a channel in hashes.
type peerKey struct {
	channel bool
	id      int64
}

// NewHelperChats takes the panel command (without the slash).
func NewHelperChats(command string, logger zerolog.Logger) *HelperChats {
	return &HelperChats{
		command: command,
		logger:  logger.With().Str("component", "helper-panel").Logger(),
		hashes:  map[peerKey]int64{},
	}
}

// start readies the panel once the helper bot has logged in: client is the
// core's settings service, api the helper's, and username the helper's, which
// a command may be addressed to (/wuphf@<username>). Until then messages and
// presses are not taken.
func (h *HelperChats) start(client *botconf.Client, api *tg.Client, username string) {
	panel := render.NewBotPanel(client, api, render.WithPeerResolver(h.resolvePeer), render.WithContext(helperContext))
	h.mu.Lock()
	defer h.mu.Unlock()
	h.client, h.api, h.panel = client, api, panel
	h.names = map[string]bool{}
	if username != "" {
		h.names[strings.ToLower(username)] = true
	}
}

// setBridge names the user session's account, whose own commands in groups
// the helper leaves to that session.
func (h *HelperChats) setBridge(account int64) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.bridge = account
}

type helperState struct {
	client *botconf.Client
	api    *tg.Client
	panel  *render.BotPanel
	names  map[string]bool
	bridge int64
}

func (h *HelperChats) state() helperState {
	h.mu.RLock()
	defer h.mu.RUnlock()
	return helperState{client: h.client, api: h.api, panel: h.panel, names: h.names, bridge: h.bridge}
}

// helperContext names a group command's chat and topic for the core, as the
// bridge session reports them, so the panel opens on a page about a mirror
// topic. A private chat with the helper is no chat of the bridge's: no
// context.
func helperContext(peer tg.InputPeerClass, topic int) *botconf.Context {
	if _, private := peer.(*tg.InputPeerUser); private {
		return nil
	}
	return panelContext(peer, topic)
}

// HandleMessage takes a message to the helper bot: a command (the panel's,
// /help or /start), or an answer to a question the panel asked. It returns
// false for anything else, which the helper then ignores.
func (h *HelperChats) HandleMessage(ctx context.Context, entities tg.Entities, class tg.MessageClass) (bool, error) {
	message, ok := class.(*tg.Message)
	if !ok || message.Out {
		return false, nil
	}
	state := h.state()
	if state.panel == nil {
		return false, nil
	}
	// Any message teaches the chat's access hash, for panels opened there
	// later (OpenFor).
	h.remember(entities, message.PeerID)
	sender, private, ok := helperSender(message)
	if !ok || (!private && sender == state.bridge) {
		return false, nil
	}
	h.remember(entities, &tg.PeerUser{UserID: sender})
	peer, err := h.resolvePeer(message.PeerID)
	if err != nil {
		return false, err
	}
	ctx, cancel := context.WithTimeout(ctx, panelCallTimeout)
	defer cancel()

	args, isCommand := matchCommand(message.Message, h.command, state.names)
	if !isCommand && private {
		// /update and /restart (plan 102), in the helper's private chats.
		args, isCommand = aliasArgs(message.Message, state.names)
	}
	info, isInfo := infoText(message.Message, h.command, state.names)
	if !isCommand && !isInfo {
		return state.panel.HandleMessage(ctx, peer, message)
	}
	// Ask the core first, so someone who is not an owner gets no reply at
	// all rather than an error message from the bot.
	if err := probe(ctx, state.client, sender); err != nil {
		if errors.Is(err, botconf.ErrPermissionDenied) {
			h.logger.Info().Int64("user", sender).Msg("command to the helper bot from someone not in owner_ids; ignored")
			return true, nil
		}
		return true, err
	}
	if isInfo {
		return true, sendInfo(ctx, state.api, peer, message, info)
	}
	if private {
		return true, state.panel.Command(ctx, peer, sender, message.ID, args)
	}
	// In a group the panel answers the command's topic (General: none), and
	// the command goes, as the bridge session's own panel does.
	topic, _ := topicRootID(message)
	if err := state.panel.Command(ctx, peer, sender, topic, args); err != nil {
		return true, err
	}
	deleteMessages(ctx, state.api, peer, message.ID)
	return true, nil
}

// errHelperNotStarted is OpenFor before the helper bot has logged in, or
// with no helper bot at all.
var errHelperNotStarted = errors.New("the settings panel's helper bot has not started")

// OpenFor opens the panel for owner on the user session's behalf, as the
// helper's bot panel: in chat (a peer as the bridge session names it) and
// topic, or, for a private chat with the bridge account, in the owner's
// private chat with the helper (which they must have started). The user
// session only acts as its own account, so an owner on another account is
// served here: the core opening a panel for them (a post's preview), or
// their panel command in a private chat with the bridge account. The core
// is asked first, so someone not allowed gets nothing.
func (h *HelperChats) OpenFor(ctx context.Context, chat tg.PeerClass, topic int, owner int64) error {
	state := h.state()
	if state.panel == nil {
		return errHelperNotStarted
	}
	if _, private := chat.(*tg.PeerUser); private {
		chat, topic = &tg.PeerUser{UserID: owner}, 0
	}
	peer, err := h.resolvePeer(chat)
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, panelCallTimeout)
	defer cancel()
	if err := probe(ctx, state.client, owner); err != nil {
		return err
	}
	return state.panel.Command(ctx, peer, owner, topic, "")
}

// helperSender is who sent a message to the helper and whether it is a
// private chat; false for a message from no user (a channel post, an
// anonymous admin).
func helperSender(message *tg.Message) (int64, bool, bool) {
	if chat, private := message.PeerID.(*tg.PeerUser); private {
		return chat.UserID, true, true
	}
	if from, ok := message.FromID.(*tg.PeerUser); ok {
		return from.UserID, false, true
	}
	return 0, false, false
}

// HandleCallback takes a press of a button on a panel the helper bot drew,
// in a private chat or a group. It returns false for presses it does not
// own, which the helper answers silently.
func (h *HelperChats) HandleCallback(ctx context.Context, entities tg.Entities, update *tg.UpdateBotCallbackQuery) (bool, error) {
	panel := h.state().panel
	if panel == nil {
		return false, nil
	}
	h.remember(entities, update.Peer)
	h.remember(entities, &tg.PeerUser{UserID: update.UserID})
	ctx, cancel := context.WithTimeout(ctx, panelCallTimeout)
	defer cancel()
	return panel.HandleCallback(ctx, update)
}

// remember records peer's access hash when the update's entities carry it.
func (h *HelperChats) remember(entities tg.Entities, peer tg.PeerClass) {
	var key peerKey
	var hash int64
	switch peer := peer.(type) {
	case *tg.PeerUser:
		found, ok := entities.Users[peer.UserID]
		if !ok {
			return
		}
		key, hash = peerKey{id: peer.UserID}, found.AccessHash
	case *tg.PeerChannel:
		found, ok := entities.Channels[peer.ChannelID]
		if !ok {
			return
		}
		key, hash = peerKey{channel: true, id: peer.ChannelID}, found.AccessHash
	default:
		return
	}
	if hash == 0 {
		return
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	h.hashes[key] = hash
}

// resolvePeer addresses a chat with the access hash its messages carried,
// else a zero hash, which Telegram accepts from a bot for a user who has
// written to it.
func (h *HelperChats) resolvePeer(peer tg.PeerClass) (tg.InputPeerClass, error) {
	h.mu.RLock()
	defer h.mu.RUnlock()
	switch peer := peer.(type) {
	case *tg.PeerUser:
		return &tg.InputPeerUser{UserID: peer.UserID, AccessHash: h.hashes[peerKey{id: peer.UserID}]}, nil
	case *tg.PeerChannel:
		return &tg.InputPeerChannel{ChannelID: peer.ChannelID, AccessHash: h.hashes[peerKey{channel: true, id: peer.ChannelID}]}, nil
	default:
		return render.ZeroHashPeer(peer)
	}
}
