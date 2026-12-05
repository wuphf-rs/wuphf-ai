package xconnector

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"image"
	_ "image/gif" // registers the decoders image.DecodeConfig reads sizes with
	_ "image/jpeg"
	_ "image/png"
	"io"
	"mime"
	"path"
	"strings"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/crypto"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

// maxMediaBytes caps one medium either way, as the Instagram connector does.
const maxMediaBytes = 64 << 20

// mediaKind is how one XChat attachment is bridged.
type mediaKind struct {
	kind     wuphfpb.Attachment_Kind
	mime     string
	fileName string
	animated bool
	// noun names the medium in a note when it cannot be bridged.
	noun string
}

// classify reads what an XChat attachment is. Links (cards) and shared posts
// are not media here: the text carries a card's link, and shared posts are
// shares.go's.
func classify(att *types.Attachment) (*types.AttachmentInfo, mediaKind, bool) {
	switch {
	case att.Photo != nil:
		return att.Photo, mediaKind{wuphfpb.Attachment_KIND_IMAGE, "image/jpeg", "photo.jpg", false, "photo"}, true
	case att.AnimatedGif != nil:
		// XChat GIFs are real GIFs; Telegram plays a GIF sent as an animation.
		return att.AnimatedGif, mediaKind{wuphfpb.Attachment_KIND_VIDEO, "image/gif", "animation.gif", true, "GIF"}, true
	case att.Video != nil && att.Video.AudioOnly:
		return att.Video, mediaKind{wuphfpb.Attachment_KIND_AUDIO, "audio/mp4", "voice.m4a", false, "voice note"}, true
	case att.Video != nil:
		return att.Video, mediaKind{wuphfpb.Attachment_KIND_VIDEO, "video/mp4", "video.mp4", false, "video"}, true
	case att.File != nil:
		name := att.File.Filename
		if name == "" {
			name = "file"
		}
		mimeType := mime.TypeByExtension(path.Ext(name))
		if mimeType == "" {
			mimeType = "application/octet-stream"
		}
		return att.File, mediaKind{wuphfpb.Attachment_KIND_FILE, mimeType, name, false, "file"}, true
	}
	return nil, mediaKind{}, false
}

// xchatMedia is the client's encrypted media; *twittermeow.Client is one.
type xchatMedia interface {
	DownloadXChatMedia(ctx context.Context, conversationID, mediaHashKey, keyVersion string, keyInfo *crypto.AttachmentKeyInfo, into io.Writer) (int, error)
	UploadXChatMedia(ctx context.Context, conversationID, messageID string, mediaBytes []byte, ttl time.Duration) (*twittermeow.XChatMediaUploadResult, error)
}

// coreMedia is the core's media store; *coreclient.MediaClient is one.
type coreMedia interface {
	Upload(ctx context.Context, metadata *wuphfpb.MediaMetadata, data []byte) (*wuphfpb.Attachment, error)
	Download(ctx context.Context, mediaID string) ([]byte, error)
}

// converter converts stored media through the core's media.convert@1;
// functions.MediaConverter is one.
type converter interface {
	Convert(ctx context.Context, mediaID, sourceMime, sourceName, targetMime string) ([]byte, error)
}

// MediaCodec carries media between X and the core.
type MediaCodec struct {
	x       xchatMedia
	core    coreMedia
	convert converter
	posts   postSource
	logger  zerolog.Logger
}

func NewMediaCodec(x xchatMedia, core coreMedia, convert converter, logger zerolog.Logger) *MediaCodec {
	return &MediaCodec{x: x, core: core, convert: convert, logger: logger}
}

// attachmentsOf are a message's attachments, XChat's list or the legacy one.
func attachmentsOf(data types.MessageData) []*types.Attachment {
	if len(data.Attachments) > 0 {
		return data.Attachments
	}
	if data.Attachment != nil {
		return []*types.Attachment{data.Attachment}
	}
	return nil
}

// Inbound downloads and decrypts a message's media and stores it in the core.
// A medium that cannot be bridged becomes a note in the text instead.
func (m *MediaCodec) Inbound(ctx context.Context, msg *types.Message) (attachments []*wuphfpb.Attachment, notes []string) {
	data := msg.MessageData
	keyVersion := firstNonEmpty(data.ConversationKeyVersion, msg.ConversationKeyVersion)
	for _, att := range attachmentsOf(data) {
		if att.Tweet != nil {
			shared, lines := m.share(ctx, msg.ID, att.Tweet)
			attachments = append(attachments, shared...)
			notes = append(notes, lines...)
			continue
		}
		info, kind, ok := classify(att)
		if !ok {
			continue
		}
		stored, err := m.inbound(ctx, msg.ConversationID, keyVersion, att, info, kind)
		if err != nil {
			if ctx.Err() != nil {
				return attachments, notes
			}
			m.logger.Warn().Err(err).Str("message_id", msg.ID).Str("medium", kind.noun).Msg("XChat medium not bridged")
			notes = append(notes, fmt.Sprintf("📎 A %s that could not be bridged; open X to see it", kind.noun))
			continue
		}
		attachments = append(attachments, stored)
	}
	return attachments, notes
}

func (m *MediaCodec) inbound(ctx context.Context, conversationID, keyVersion string, att *types.Attachment, info *types.AttachmentInfo, kind mediaKind) (*wuphfpb.Attachment, error) {
	if info.MediaHashKey == "" {
		// Legacy (unencrypted) DM media needs the account's session; XChat
		// is what the connector bridges.
		return nil, errors.New("not XChat media (no media hash key)")
	}
	var buf limitedBuffer
	if _, err := m.x.DownloadXChatMedia(ctx, conversationID, info.MediaHashKey, keyVersion, att.XChatKeyInfo, &buf); err != nil {
		return nil, fmt.Errorf("download: %w", err)
	}
	if buf.exceeded {
		return nil, fmt.Errorf("over %d MiB", maxMediaBytes>>20)
	}
	size := uint64(buf.Len())
	return m.core.Upload(ctx, &wuphfpb.MediaMetadata{
		Kind:      kind.kind,
		FileName:  &kind.fileName,
		MimeType:  &kind.mime,
		SizeBytes: &size,
		Animated:  kind.animated,
	}, buf.Bytes())
}

// limitedBuffer stops taking bytes past maxMediaBytes and says so.
type limitedBuffer struct {
	bytes.Buffer
	exceeded bool
}

func (b *limitedBuffer) Write(p []byte) (int, error) {
	if b.Len()+len(p) > maxMediaBytes {
		b.exceeded = true
		return 0, errors.New("medium too large")
	}
	return b.Buffer.Write(p)
}

// outgoing is one medium on its way to X.
type outgoing struct {
	data      []byte
	mediaType payload.MediaType
	fileName  string
	width     int64
	height    int64
}

// Outbound uploads a dispatch's attachments to the conversation, encrypted,
// for the message messageID. A medium X cannot take becomes a note.
func (m *MediaCodec) Outbound(ctx context.Context, conversationID, messageID string, attachments []*wuphfpb.Attachment) (media []*payload.MessageAttachment, notes []string, err error) {
	for _, att := range attachments {
		out, note, err := m.prepare(ctx, att)
		if err != nil {
			if ctx.Err() != nil {
				return nil, nil, ctx.Err()
			}
			return nil, nil, err
		}
		if note != "" {
			notes = append(notes, note)
			continue
		}
		uploaded, err := m.x.UploadXChatMedia(ctx, conversationID, messageID, out.data, 0)
		if errors.Is(err, twittermeow.ErrXChatMediaSizeUnsupported) {
			notes = append(notes, fmt.Sprintf("📎 %s is too large for X", describe(att)))
			continue
		}
		if err != nil {
			return nil, nil, fmt.Errorf("upload to X: %w", err)
		}
		size := int64(len(out.data))
		mediaType := int32(out.mediaType)
		attachment := &payload.MediaAttachment{
			MediaHashKey:  &uploaded.MediaHashKey,
			Type:          &mediaType,
			FilesizeBytes: &size,
			Filename:      &out.fileName,
		}
		if out.width > 0 && out.height > 0 {
			attachment.Dimensions = &payload.MediaDimensions{Width: &out.width, Height: &out.height}
		}
		media = append(media, &payload.MessageAttachment{Media: attachment})
	}
	return media, notes, nil
}

// prepare fetches one attachment from the core and turns it into what X
// takes: a voice note as M4A, an animation as a GIF (both through
// media.convert@1), other media as they are. A note instead says why a
// medium is not sent; an error is a failure worth retrying.
func (m *MediaCodec) prepare(ctx context.Context, att *wuphfpb.Attachment) (outgoing, string, error) {
	data, err := m.core.Download(ctx, att.GetMediaId())
	if err != nil {
		return outgoing{}, "", fmt.Errorf("download %s from the core: %w", att.GetMediaId(), err)
	}
	if len(data) > maxMediaBytes {
		return outgoing{}, fmt.Sprintf("📎 %s is too large for X", describe(att)), nil
	}
	mimeType := att.GetMimeType()
	name := att.GetFileName()
	out := outgoing{data: data, fileName: name}
	switch att.GetKind() {
	case wuphfpb.Attachment_KIND_IMAGE, wuphfpb.Attachment_KIND_STICKER:
		if mimeType == "image/gif" {
			out.mediaType = payload.MediaTypeGif
		} else if att.GetKind() == wuphfpb.Attachment_KIND_STICKER && att.GetAnimated() && mimeType != "image/webp" {
			// A video sticker (WebM): X plays it as a GIF.
			return m.converted(ctx, att, out, "image/gif", payload.MediaTypeGif, "sticker.gif", payload.MediaTypeImage)
		} else {
			out.mediaType = payload.MediaTypeImage
		}
	case wuphfpb.Attachment_KIND_VIDEO:
		if att.GetAnimated() && mimeType != "image/gif" {
			// A Telegram "GIF" is an MP4; X wants a real GIF, else a video.
			return m.converted(ctx, att, out, "image/gif", payload.MediaTypeGif, "animation.gif", payload.MediaTypeVideo)
		}
		out.mediaType = payload.MediaTypeVideo
		if mimeType == "image/gif" {
			out.mediaType = payload.MediaTypeGif
		}
	case wuphfpb.Attachment_KIND_AUDIO:
		if isVoiceNote(mimeType, name) {
			out, note, err := m.converted(ctx, att, out, "audio/mp4", payload.MediaTypeAudio, "voice.m4a", 0)
			if note != "" {
				note = "🎤 A voice note X could not take (not converted)"
			}
			return out, note, err
		}
		if mimeType == "audio/mp4" {
			out.mediaType = payload.MediaTypeAudio
		} else {
			out.mediaType = payload.MediaTypeFile
		}
	default:
		out.mediaType = payload.MediaTypeFile
	}
	if out.fileName == "" {
		out.fileName = defaultName(out.mediaType, mimeType)
	}
	out.width, out.height = imageSize(data)
	return out, "", nil
}

// converted converts the attachment to target through media.convert@1. When
// the conversion fails (no provider, a format it cannot read), the medium is
// sent as fallback when that is non-zero, else it becomes a note.
func (m *MediaCodec) converted(ctx context.Context, att *wuphfpb.Attachment, out outgoing, target string, as payload.MediaType, name string, fallback payload.MediaType) (outgoing, string, error) {
	if m.convert != nil {
		data, err := m.convert.Convert(ctx, att.GetMediaId(), att.GetMimeType(), att.GetFileName(), target)
		if err == nil {
			out.data, out.mediaType, out.fileName = data, as, name
			out.width, out.height = imageSize(data)
			return out, "", nil
		}
		if ctx.Err() != nil {
			return outgoing{}, "", ctx.Err()
		}
		m.logger.Warn().Err(err).Str("target", target).Msg("media.convert failed; sending the medium another way")
	}
	if fallback == 0 {
		return outgoing{}, fmt.Sprintf("📎 %s X could not take", describe(att)), nil
	}
	out.mediaType = fallback
	if out.fileName == "" {
		out.fileName = defaultName(fallback, att.GetMimeType())
	}
	return out, "", nil
}

// isVoiceNote reports audio recorded as a voice note: WhatsApp and Telegram
// voice notes are OGG/Opus.
func isVoiceNote(mimeType, name string) bool {
	mimeType = strings.ToLower(mimeType)
	if strings.HasPrefix(mimeType, "audio/ogg") || mimeType == "audio/opus" {
		return true
	}
	ext := strings.ToLower(path.Ext(name))
	return ext == ".ogg" || ext == ".opus" || ext == ".oga"
}

func defaultName(mediaType payload.MediaType, mimeType string) string {
	ext := ""
	if exts, _ := mime.ExtensionsByType(mimeType); len(exts) > 0 {
		ext = exts[0]
	}
	switch mediaType {
	case payload.MediaTypeImage:
		return "image" + firstNonEmpty(ext, ".jpg")
	case payload.MediaTypeGif:
		return "animation.gif"
	case payload.MediaTypeVideo:
		return "video" + firstNonEmpty(ext, ".mp4")
	case payload.MediaTypeAudio:
		return "voice.m4a"
	}
	return "file" + ext
}

// imageSize is an image's width and height, 0 when they cannot be read
// (a video, a WebP).
func imageSize(data []byte) (int64, int64) {
	config, _, err := image.DecodeConfig(bytes.NewReader(data))
	if err != nil {
		return 0, 0
	}
	return int64(config.Width), int64(config.Height)
}

// describe names an attachment in a note: its file name, else its kind.
func describe(att *wuphfpb.Attachment) string {
	if name := att.GetFileName(); name != "" {
		return name
	}
	switch att.GetKind() {
	case wuphfpb.Attachment_KIND_IMAGE:
		return "A photo"
	case wuphfpb.Attachment_KIND_VIDEO:
		return "A video"
	case wuphfpb.Attachment_KIND_AUDIO:
		return "An audio clip"
	case wuphfpb.Attachment_KIND_STICKER:
		return "A sticker"
	}
	return "A file"
}
