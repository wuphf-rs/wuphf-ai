package functions

import "testing"

func TestAStickerPackResultMustFitItsCall(t *testing.T) {
	t.Parallel()
	good := MediaStickerPackResult{Kept: []int{0, 2}, Animated: []bool{true, false}}
	if err := good.check(3, 4); err != nil {
		t.Fatalf("a fitting result: %v", err)
	}
	for name, bad := range map[string]struct {
		result       MediaStickerPackResult
		asked, media int
	}{
		"nothing kept":          {MediaStickerPackResult{}, 3, 2},
		"no cover or thumbnail": {good, 3, 2},
		"flags missing":         {MediaStickerPackResult{Kept: []int{0}}, 1, 3},
		"out of order":          {MediaStickerPackResult{Kept: []int{2, 0}, Animated: []bool{true, true}}, 3, 4},
		"beyond the call":       {MediaStickerPackResult{Kept: []int{3}, Animated: []bool{true}}, 3, 3},
	} {
		if err := bad.result.check(bad.asked, bad.media); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
}
