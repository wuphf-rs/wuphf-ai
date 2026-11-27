package telegramconnector

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/gotd/td/telegram/uploader"
	"github.com/gotd/td/tg"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// Copies with buttons from a user session (plan 087 phase 4b). As with a
// labelled sticker (sticker_inline.go), a user session cannot attach buttons
// to its own messages, but a message it sends from the helper bot's inline
// results carries the bot's buttons. So a copy that needs one (the newest in
// its topic, with the "Mark read" button) goes through the helper: the helper
// answers an inline query with the copy (text, or media it uploads) and the
// button, and the user session sends that result.
const (
	// copyNoncePrefix marks the helper's inline queries that carry a copy.
	copyNoncePrefix = "copy:"
	// inlineCopyResultID names the one result the helper answers with.
	inlineCopyResultID = "copy"
)

// inlineCopy is what a copy sent through the helper holds: its text (or
// caption) with entities, its media when it has one, and its buttons.
type inlineCopy struct {
	text     string
	entities []tg.MessageEntityClass
	media    *inlineMedia
	markup   *tg.ReplyInlineMarkup
}

// inlineMedia is a copy's one attachment, as downloaded from the core.
type inlineMedia struct {
	data     []byte
	name     string
	mime     string
	kind     wuphfpb.Attachment_Kind
	animated bool
	asFile   bool
}

// pendingCopy is a copy waiting for its inline query.
type pendingCopy struct {
	copy    inlineCopy
	expires time.Time
}

// SendCopy sends copy to peer (replying to replyTo when it is not 0) as the
// helper bot's inline result, and returns the user session's updates and
// the query's nonce, which the helper's inline feedback names
// (HandleInlineSend). Any error means nothing was sent, so the caller can
// send the copy plainly instead.
func (s *InlineStickers) SendCopy(ctx context.Context, peer tg.InputPeerClass, replyTo int, copy inlineCopy) (tg.UpdatesClass, string, error) {
	var raw [16]byte
	if _, err := rand.Read(raw[:]); err != nil {
		return nil, "", fmt.Errorf("make a copy nonce: %w", err)
	}
	nonce := copyNoncePrefix + hex.EncodeToString(raw[:])
	s.mu.Lock()
	route := s.route
	if route != nil {
		if s.copies == nil {
			s.copies = map[string]pendingCopy{}
		}
		s.copies[nonce] = pendingCopy{copy: copy, expires: s.now().Add(stickerNonceLifetime)}
	}
	s.mu.Unlock()
	if route == nil {
		return nil, "", errNoStickerHelper
	}
	defer func() {
		s.mu.Lock()
		delete(s.copies, nonce)
		s.mu.Unlock()
	}()
	results, err := route.user.MessagesGetInlineBotResults(ctx, &tg.MessagesGetInlineBotResultsRequest{
		Bot:   route.bot,
		Peer:  peer,
		Query: nonce,
	})
	if err != nil {
		return nil, "", fmt.Errorf("ask the helper bot for the copy: %w", err)
	}
	if !hasResult(results, inlineCopyResultID) {
		return nil, "", errors.New("the helper bot answered without the copy")
	}
	randomID, err := randomInt64()
	if err != nil {
		return nil, "", err
	}
	request := &tg.MessagesSendInlineBotResultRequest{
		Peer:     peer,
		RandomID: randomID,
		QueryID:  results.QueryID,
		ID:       inlineCopyResultID,
	}
	if replyTo != 0 {
		request.SetReplyTo(&tg.InputReplyToMessage{ReplyToMsgID: replyTo})
	}
	updates, err := route.user.MessagesSendInlineBotResult(ctx, request)
	if err != nil {
		return nil, "", fmt.Errorf("send the helper bot's copy: %w", err)
	}
	return updates, nonce, nil
}

// takeCopy returns the copy waiting under nonce for user and uses the nonce
// up, like take does for stickers.
func (s *InlineStickers) takeCopy(nonce string, user int64) (pendingCopy, *inlineStickerRoute, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	route := s.route
	pending, ok := s.copies[nonce]
	if !ok || route == nil || user != route.owner {
		return pendingCopy{}, nil, false
	}
	delete(s.copies, nonce)
	if s.now().After(pending.expires) {
		return pendingCopy{}, nil, false
	}
	return pending, route, true
}

// handleCopyQuery answers an inline query that carries a copy nonce: the
// account's known nonce gets the copy with its buttons; anything else under
// the prefix an empty answer.
func (s *InlineStickers) handleCopyQuery(ctx context.Context, helper *tg.Client, entities tg.Entities, update *tg.UpdateBotInlineQuery) error {
	request := &tg.MessagesSetInlineBotResultsRequest{QueryID: update.QueryID, CacheTime: 0, Private: true}
	if pending, route, ok := s.takeCopy(update.Query, update.UserID); ok {
		result, err := copyResult(ctx, route.helper, ownerPeer(entities, update.UserID), pending.copy)
		if err != nil {
			_, _ = helper.MessagesSetInlineBotResults(ctx, request)
			return err
		}
		request.Results = []tg.InputBotInlineResultClass{result}
	}
	_, err := helper.MessagesSetInlineBotResults(ctx, request)
	return err
}

// copyResult is the inline result a copy is sent as: an article for text,
// the helper's upload for media.
func copyResult(ctx context.Context, helper *tg.Client, account tg.InputPeerClass, copy inlineCopy) (tg.InputBotInlineResultClass, error) {
	if copy.media == nil {
		return &tg.InputBotInlineResult{
			ID:    inlineCopyResultID,
			Type:  "article",
			Title: "Message",
			SendMessage: &tg.InputBotInlineMessageText{
				Message:     copy.text,
				Entities:    copy.entities,
				ReplyMarkup: copy.markup,
			},
		}, nil
	}
	send := &tg.InputBotInlineMessageMediaAuto{Message: copy.text, Entities: copy.entities, ReplyMarkup: copy.markup}
	media := copy.media
	file, err := uploader.NewUploader(helper).FromBytes(ctx, media.name, media.data)
	if err != nil {
		return nil, fmt.Errorf("upload the copy's media to the helper bot: %w", err)
	}
	if media.kind == wuphfpb.Attachment_KIND_IMAGE && !media.asFile {
		uploaded, err := uploadAs(ctx, helper, account, &tg.InputMediaUploadedPhoto{File: file})
		if err != nil {
			return nil, err
		}
		photo, ok := uploaded.(*tg.MessageMediaPhoto)
		if !ok {
			return nil, fmt.Errorf("the helper bot's photo upload is a %T", uploaded)
		}
		stored, ok := photo.Photo.(*tg.Photo)
		if !ok {
			return nil, errors.New("the helper bot's photo upload has no photo")
		}
		return &tg.InputBotInlineResultPhoto{ID: inlineCopyResultID, Type: "photo", Photo: stored.AsInput(), SendMessage: send}, nil
	}
	attributes := []tg.DocumentAttributeClass{&tg.DocumentAttributeFilename{FileName: media.name}}
	kind := "file"
	if !media.asFile {
		switch {
		case media.kind == wuphfpb.Attachment_KIND_VIDEO && media.animated:
			kind = "gif"
			attributes = append(attributes, &tg.DocumentAttributeAnimated{})
		case media.kind == wuphfpb.Attachment_KIND_VIDEO:
			kind = "video"
			attributes = append(attributes, &tg.DocumentAttributeVideo{SupportsStreaming: true})
		case media.kind == wuphfpb.Attachment_KIND_AUDIO:
			kind = "audio"
			attributes = append(attributes, &tg.DocumentAttributeAudio{})
		}
	}
	mime := media.mime
	if mime == "" {
		mime = "application/octet-stream"
	}
	uploaded, err := uploadAs(ctx, helper, account, &tg.InputMediaUploadedDocument{File: file, MimeType: mime, Attributes: attributes})
	if err != nil {
		return nil, err
	}
	document, ok := uploaded.(*tg.MessageMediaDocument)
	if !ok {
		return nil, fmt.Errorf("the helper bot's upload is a %T", uploaded)
	}
	stored, ok := document.Document.(*tg.Document)
	if !ok {
		return nil, errors.New("the helper bot's upload has no document")
	}
	return &tg.InputBotInlineResultDocument{ID: inlineCopyResultID, Type: kind, Document: stored.AsInput(), SendMessage: send}, nil
}

// uploadAs stores media through the helper bot for an inline result, trying
// the peers uploadSticker does.
func uploadAs(ctx context.Context, helper *tg.Client, account tg.InputPeerClass, media tg.InputMediaClass) (tg.MessageMediaClass, error) {
	var lastErr error
	for _, peer := range []tg.InputPeerClass{&tg.InputPeerSelf{}, account} {
		if peer == nil {
			continue
		}
		uploaded, err := helper.MessagesUploadMedia(ctx, &tg.MessagesUploadMediaRequest{Peer: peer, Media: media})
		if err == nil {
			return uploaded, nil
		}
		lastErr = err
	}
	return nil, fmt.Errorf("the helper bot cannot store the copy's media: %w", lastErr)
}

// HandleInlineSend takes the helper's inline feedback (@BotFather →
// /setinlinefeedback): which inline message a copy's query became, so its
// button can be removed later. Reports whether it was a copy's.
func (s *InlineStickers) HandleInlineSend(update *tg.UpdateBotInlineSend) bool {
	if s == nil || !strings.HasPrefix(update.Query, copyNoncePrefix) {
		return false
	}
	s.mu.Lock()
	onSent := s.onSent
	s.mu.Unlock()
	if onSent != nil {
		onSent(update.Query, update.MsgID)
	}
	return true
}

// onInlineSent sets what HandleInlineSend reports to.
func (s *InlineStickers) onInlineSent(report func(nonce string, id tg.InputBotInlineMessageIDClass)) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.onSent = report
}

// attachDC gives the inline route a way to reach any data center as the
// helper: an inline message is edited on the one it lives on.
func (s *InlineStickers) attachDC(onDC func(ctx context.Context, dc int, call func(*tg.Client) error) error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.onDC = onDC
}

// EditInlineMarkup replaces the buttons of an inline message the helper sent
// (an empty markup removes them), on the data center it lives on.
func (s *InlineStickers) EditInlineMarkup(ctx context.Context, id tg.InputBotInlineMessageIDClass, markup *tg.ReplyInlineMarkup) error {
	s.mu.Lock()
	route, onDC := s.route, s.onDC
	s.mu.Unlock()
	if route == nil {
		return errNoStickerHelper
	}
	request := &tg.MessagesEditInlineBotMessageRequest{ID: id, ReplyMarkup: markup}
	edit := func(api *tg.Client) error {
		_, err := api.MessagesEditInlineBotMessage(ctx, request)
		return err
	}
	dc := 0
	switch id := id.(type) {
	case *tg.InputBotInlineMessageID:
		dc = id.DCID
	case *tg.InputBotInlineMessageID64:
		dc = id.DCID
	}
	if dc == 0 || onDC == nil {
		return edit(route.helper)
	}
	return onDC(ctx, dc, edit)
}
