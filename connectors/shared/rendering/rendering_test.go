package rendering

import (
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"google.golang.org/protobuf/proto"
)

func attachment(kind wuphfpb.Attachment_Kind, animated bool) *wuphfpb.Attachment {
	return &wuphfpb.Attachment{Kind: kind, Animated: animated}
}

func files(kinds ...wuphfpb.MediaKind) *wuphfpb.Rendering {
	return &wuphfpb.Rendering{Files: &wuphfpb.MediaKinds{Kinds: kinds}}
}

func TestTheHintsFilesListDecidesPerKind(t *testing.T) {
	photo := attachment(wuphfpb.Attachment_KIND_IMAGE, false)
	video := attachment(wuphfpb.Attachment_KIND_VIDEO, false)
	gif := attachment(wuphfpb.Attachment_KIND_VIDEO, true)
	sticker := attachment(wuphfpb.Attachment_KIND_STICKER, false)

	hint := files(wuphfpb.MediaKind_MEDIA_KIND_IMAGE, wuphfpb.MediaKind_MEDIA_KIND_GIF)
	for _, test := range []struct {
		name       string
		attachment *wuphfpb.Attachment
		want       bool
	}{
		{"photo", photo, true},
		{"video", video, false},
		{"gif", gif, true},
		{"sticker", sticker, false},
	} {
		if got := AsFile(hint, test.attachment, false); got != test.want {
			t.Errorf("%s: as file %v, want %v", test.name, got, test.want)
		}
	}
	// An empty list sends none, over the connector's default.
	if AsFile(files(), photo, true) {
		t.Error("an empty list sent a photo as a file")
	}
	// No list (or no hint) keeps the connector's default.
	if !AsFile(&wuphfpb.Rendering{}, photo, true) || !AsFile(nil, photo, true) || AsFile(nil, photo, false) {
		t.Error("no list did not keep the connector's default")
	}
	// An album goes as files when any of it would.
	if !AnyAsFile(hint, []*wuphfpb.Attachment{video, photo}, false) || AnyAsFile(hint, []*wuphfpb.Attachment{video}, false) {
		t.Error("album")
	}
}

func TestScalarHintsReplaceTheDefaultOnlyWhenSet(t *testing.T) {
	if MaxMessageLength(nil, 4096) != 4096 || MaxMessageLength(&wuphfpb.Rendering{MaxMessageLength: proto.Uint32(0)}, 4096) != 0 {
		t.Error("max message length")
	}
	repost := &wuphfpb.Rendering{EditMode: wuphfpb.EditMode_EDIT_MODE_REPOST.Enum()}
	inPlace := &wuphfpb.Rendering{EditMode: wuphfpb.EditMode_EDIT_MODE_IN_PLACE.Enum()}
	if !Repost(repost, false) || Repost(inPlace, true) || !Repost(nil, true) {
		t.Error("edit mode")
	}
	tombstone := &wuphfpb.Rendering{DeleteMode: wuphfpb.DeleteMode_DELETE_MODE_TOMBSTONE.Enum()}
	revoke := &wuphfpb.Rendering{DeleteMode: wuphfpb.DeleteMode_DELETE_MODE_REVOKE.Enum()}
	if !Tombstone(tombstone, false) || Tombstone(revoke, true) || Tombstone(nil, false) {
		t.Error("delete mode")
	}
}
