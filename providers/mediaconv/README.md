# mediaconv provider

`wuphf-mediaconv` converts animated stickers between the formats chat platforms
use, converts voice notes and GIFs to the formats X takes (plan 100), makes a
video of a photo over an audio clip (an Instagram photo post with music, plan
089), and makes a whole sticker pack ready for WhatsApp (plan
090). It is a remote-function provider: it dials the core, registers
`media.convert@1`, `media.still_video@1` and `media.sticker_pack@1`, and serves the
conversions connectors ask the core for. Connectors carry no conversion code or
tools of their own.

## The `media.convert@1` contract

The call carries the source as its single media id and these args (JSON):

| Field | Meaning |
|-------|---------|
| `source_mime_type` | MIME type of the source, e.g. `video/webm`. |
| `source_file_name` | Its file name; the extension is used when the MIME type does not settle the format. |
| `target_mime_type` | Required. `video/webm`, `image/webp`, `audio/mp4` or `image/gif`. |

The result's single media id is the converted media, uploaded to the core's
media store as an animated sticker (an `audio/mp4` result as audio, an
`image/gif` one as an animated image), and its body is
`{"mime_type": "...", "file_name": "..."}`. The JSON Schemas in
`internal/convert/handler.go` are the reference for both bodies.

Supported conversions:

| Source | Target | Tool | Used by |
|--------|--------|------|---------|
| animated WebP (WhatsApp) | `video/webm` | ImageMagick decodes to APNG, ffmpeg encodes VP9 (512 px, 3 s) | Telegram |
| Lottie `.tgs` (Telegram) | `image/webp` | rlottie renderer, stepped down to fit 1 MiB | WhatsApp |
| any ffmpeg-decodable video (Telegram WebM) | `image/webp` | ffmpeg | WhatsApp |
| any ffmpeg-decodable audio (OGG/Opus voice notes) | `audio/mp4` | ffmpeg (AAC in an M4A) | X (voice notes) |
| any ffmpeg-decodable video (Telegram MP4 GIFs) | `image/gif` | ffmpeg (palettegen, looping, stepped down to fit 15 MiB) | X (GIFs) |

Any other pair fails with `UNSUPPORTED`; a missing tool or a failed conversion
fails with `FAILED`. The caller then falls back (Telegram sends a static
sticker, WhatsApp sends a file). The function is declared idempotent, so a call
lost when the provider disconnects is re-queued for the next provider.

## The `media.still_video@1` contract

The call carries two media ids, the image then the audio, and these args
(JSON), both optional:

| Field | Meaning |
|-------|---------|
| `audio_start_ms` | Where in the audio the video starts. |
| `duration_ms` | The video's length; absent or 0 plays the audio to its end (at most 90 s). |

The result's single media id is an MP4 (H.264 and AAC, the image at most
1080 px on its longer edge, 2 frames a second), uploaded as a video, and its
body is `{"mime_type": "video/mp4", "file_name": "music.mp4"}`. The JSON
Schemas are in `internal/convert/stillvideo.go`. The Instagram connector calls
it for a photo post with music; when it fails, the photo arrives alone and the
text names the track.

## The `media.sticker_pack@1` contract

The call carries a pack's stickers as its media ids, in order (1 to 60, one
WhatsApp pack), and one args entry per sticker naming what it is:

```json
{"stickers": [{"mime_type": "application/x-tgsticker"}, {"mime_type": "video/webm"}, {"mime_type": "image/webp"}]}
```

Each sticker becomes a 512x512 WebP centred on a transparent square: a Lottie
(`.tgs`) is rasterized, a WebM video sticker transcoded (keeping its alpha), an
image squared; quality, then frame rate, step down until a static sticker fits
in 100 KB and an animated one in 500 KB. A sticker that cannot be made is left
out. The result's media ids are the kept stickers, in order, then the pack's
cover (a 96x96 WebP) and its thumbnail (a 252x252 JPEG on white), both from the
first kept sticker; its body names the kept stickers and whether each plays:
`{"kept": [0, 2], "animated": [true, false]}`. The JSON Schemas are in
`internal/convert/stickerpack.go`. Both WhatsApp connectors call it to send a
Telegram `/pack` as installable packs.

## Requirements

- At run time: `ffmpeg` (with libx264, as nixpkgs builds it) and ImageMagick
  (`magick` or `convert`) on `PATH`. The nix dev shell provides both.
- At build time: cgo and a C/C++ toolchain, for the rlottie renderer. This
  provider is the only Go module that needs them for stickers.

## Configuration

Both sides must agree. In the core configuration:

```toml
[functions]
[[functions.providers]]
id = "mediaconv"
token_env = "WUPHF_PROVIDER_MEDIACONV_TOKEN"
functions = ["media.convert", "media.still_video", "media.sticker_pack"]
```

Then copy `config.example.toml`: its `provider_id` must match the core's `id`
and its `token_env` names a variable holding the same token the core reads.

```sh
export WUPHF_PROVIDER_MEDIACONV_TOKEN=replace-me
go run ./cmd/wuphf-mediaconv -config config.example.toml
```

The provider reconnects on its own when the core restarts. To check it
registered:

```sh
cargo run -p wuphf-cli -- functions list
# media.convert@1  provider=mediaconv  in_flight=0/8  queued=0  ...
```

If you do not run this provider, remove its `[[functions.providers]]` entry
from the core configuration. Otherwise every animated sticker waits for a
converter until the connector's `media_convert_timeout_ms` before falling back,
and that connector's later messages wait behind it.
