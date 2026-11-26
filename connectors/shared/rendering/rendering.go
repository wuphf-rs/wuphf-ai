// Package rendering applies the core's per-dispatch rendering hint (plan 087)
// over a connector's own [rendering] defaults. The core decides from its
// [chats] blocks; a connector only reads the hint, field by field, and keeps
// its own value for a field the hint leaves unset.
package rendering

import (
	"slices"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// Kind is the media kind the hint's files list names an attachment by:
// image, video, GIF (an animated video) or audio. Stickers and files have
// none, so a hint never turns them into documents.
func Kind(attachment *wuphfpb.Attachment) wuphfpb.MediaKind {
	switch attachment.GetKind() {
	case wuphfpb.Attachment_KIND_IMAGE:
		return wuphfpb.MediaKind_MEDIA_KIND_IMAGE
	case wuphfpb.Attachment_KIND_VIDEO:
		if attachment.GetAnimated() {
			return wuphfpb.MediaKind_MEDIA_KIND_GIF
		}
		return wuphfpb.MediaKind_MEDIA_KIND_VIDEO
	case wuphfpb.Attachment_KIND_AUDIO:
		return wuphfpb.MediaKind_MEDIA_KIND_AUDIO
	default:
		return wuphfpb.MediaKind_MEDIA_KIND_UNSPECIFIED
	}
}

// AsFile reports whether attachment is sent as a file (a document, which
// the platform does not recompress): as the hint's files list says when it
// has one (an empty list sends none), else the connector's own
// attachments_as_files.
func AsFile(hint *wuphfpb.Rendering, attachment *wuphfpb.Attachment, connectorDefault bool) bool {
	if hint.GetFiles() == nil {
		return connectorDefault
	}
	kind := Kind(attachment)
	return kind != wuphfpb.MediaKind_MEDIA_KIND_UNSPECIFIED && slices.Contains(hint.GetFiles().GetKinds(), kind)
}

// AnyAsFile reports whether any of attachments is sent as a file: an album
// mixing documents with photos is not possible, so it goes as files whole.
func AnyAsFile(hint *wuphfpb.Rendering, attachments []*wuphfpb.Attachment, connectorDefault bool) bool {
	return slices.ContainsFunc(attachments, func(attachment *wuphfpb.Attachment) bool {
		return AsFile(hint, attachment, connectorDefault)
	})
}

// MaxMessageLength is the hint's limit when it sets one, else the
// connector's own. 0 means no limit.
func MaxMessageLength(hint *wuphfpb.Rendering, connectorDefault uint32) uint32 {
	if hint != nil && hint.MaxMessageLength != nil {
		return hint.GetMaxMessageLength()
	}
	return connectorDefault
}

// Repost reports whether an edit is posted as a reply with the new text
// rather than revising the copy: the hint's mode when it sets one, else the
// connector's own.
func Repost(hint *wuphfpb.Rendering, connectorDefault bool) bool {
	switch hint.GetEditMode() {
	case wuphfpb.EditMode_EDIT_MODE_REPOST:
		return true
	case wuphfpb.EditMode_EDIT_MODE_IN_PLACE:
		return false
	default:
		return connectorDefault
	}
}

// Tombstone reports whether a delete is posted as a reply notice rather than
// deleting the copy: the hint's mode when it sets one, else the connector's
// own.
func Tombstone(hint *wuphfpb.Rendering, connectorDefault bool) bool {
	switch hint.GetDeleteMode() {
	case wuphfpb.DeleteMode_DELETE_MODE_TOMBSTONE:
		return true
	case wuphfpb.DeleteMode_DELETE_MODE_REVOKE:
		return false
	default:
		return connectorDefault
	}
}
