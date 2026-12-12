//! Attachments: streamed uploads from disk and downloads to disk.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::io::AsyncWriteExt;
use tokio_stream::StreamExt;
use tokio_util::io::ReaderStream;

use crate::{ClientError, ObserverClient, pb};

/// The largest chunk one upload frame carries, as in the connector clients.
const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// How far a transfer has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    /// The whole size, when known (uploads know it; downloads do not).
    pub total: Option<u64>,
}

/// The upload metadata for the file at `path` of `size` bytes: its name, and
/// a kind and MIME type guessed from its extension (a file of an unknown
/// extension is sent as a plain file).
pub fn metadata_for_path(path: &Path, size: u64) -> pb::MediaMetadata {
    use pb::attachment::Kind;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let (kind, mime) = match extension.as_str() {
        "jpg" | "jpeg" => (Kind::Image, "image/jpeg"),
        "png" => (Kind::Image, "image/png"),
        "webp" => (Kind::Image, "image/webp"),
        "heic" => (Kind::Image, "image/heic"),
        "gif" => (Kind::Image, "image/gif"),
        "mp4" | "m4v" => (Kind::Video, "video/mp4"),
        "mov" => (Kind::Video, "video/quicktime"),
        "webm" => (Kind::Video, "video/webm"),
        "mkv" => (Kind::Video, "video/x-matroska"),
        "mp3" => (Kind::Audio, "audio/mpeg"),
        "ogg" | "oga" | "opus" => (Kind::Audio, "audio/ogg"),
        "m4a" => (Kind::Audio, "audio/mp4"),
        "wav" => (Kind::Audio, "audio/wav"),
        "flac" => (Kind::Audio, "audio/flac"),
        "pdf" => (Kind::File, "application/pdf"),
        "txt" => (Kind::File, "text/plain"),
        "zip" => (Kind::File, "application/zip"),
        _ => (Kind::File, "application/octet-stream"),
    };
    pb::MediaMetadata {
        kind: kind.into(),
        file_name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        mime_type: Some(mime.to_owned()),
        size_bytes: Some(size),
        animated: false,
        emojis: Vec::new(),
    }
}

pub(crate) async fn upload_file(
    client: &ObserverClient,
    path: &Path,
    mut progress: impl FnMut(Progress) + Send + 'static,
) -> Result<pb::Attachment, ClientError> {
    let file = tokio::fs::File::open(path).await?;
    let total = file.metadata().await?.len();
    let metadata = metadata_for_path(path, total);

    // A read error ends the frame stream early; it is kept here and returned
    // in place of whatever the server answers to the truncated upload.
    let read_error: Arc<Mutex<Option<std::io::Error>>> = Arc::default();
    let stream_error = Arc::clone(&read_error);
    let mut done = 0u64;
    let chunks =
        ReaderStream::with_capacity(file, UPLOAD_CHUNK_BYTES).map_while(move |chunk| match chunk {
            Ok(bytes) => {
                done += bytes.len() as u64;
                progress(Progress {
                    done,
                    total: Some(total),
                });
                Some(pb::UploadMediaFrame {
                    body: Some(pb::upload_media_frame::Body::Chunk(bytes.to_vec())),
                })
            }
            Err(error) => {
                *stream_error.lock().expect("upload error lock") = Some(error);
                None
            }
        });
    let frames = tokio_stream::once(pb::UploadMediaFrame {
        body: Some(pb::upload_media_frame::Body::Metadata(metadata)),
    })
    .chain(chunks);

    let result = client
        .media
        .clone()
        .upload_media(client.authed(frames))
        .await;
    if let Some(error) = read_error.lock().expect("upload error lock").take() {
        return Err(error.into());
    }
    Ok(result?.into_inner())
}

pub(crate) async fn download_to(
    client: &ObserverClient,
    media_id: &str,
    path: &Path,
    mut progress: impl FnMut(Progress),
) -> Result<u64, ClientError> {
    let request = client.authed(pb::DownloadMediaRequest {
        media_id: media_id.to_owned(),
    });
    let mut stream = client
        .media
        .clone()
        .download_media(request)
        .await?
        .into_inner();

    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let partial = partial_path(path);
    let result = async {
        let mut file = tokio::fs::File::create(&partial).await?;
        let mut done = 0u64;
        while let Some(chunk) = stream.message().await? {
            file.write_all(&chunk.chunk).await?;
            done += chunk.chunk.len() as u64;
            progress(Progress { done, total: None });
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok::<_, ClientError>(done)
    }
    .await;
    match result {
        Ok(done) => {
            tokio::fs::rename(&partial, path).await?;
            Ok(done)
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&partial).await;
            Err(error)
        }
    }
}

fn partial_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_guesses_kind_and_mime_from_the_extension() {
        let photo = metadata_for_path(Path::new("/tmp/Photo.JPG"), 10);
        assert_eq!(photo.kind, pb::attachment::Kind::Image as i32);
        assert_eq!(photo.mime_type.as_deref(), Some("image/jpeg"));
        assert_eq!(photo.file_name.as_deref(), Some("Photo.JPG"));
        assert_eq!(photo.size_bytes, Some(10));

        let voice = metadata_for_path(Path::new("note.opus"), 1);
        assert_eq!(voice.kind, pb::attachment::Kind::Audio as i32);

        let unknown = metadata_for_path(Path::new("archive.xyz"), 1);
        assert_eq!(unknown.kind, pb::attachment::Kind::File as i32);
        assert_eq!(
            unknown.mime_type.as_deref(),
            Some("application/octet-stream")
        );

        let bare = metadata_for_path(Path::new("Makefile"), 1);
        assert_eq!(bare.kind, pb::attachment::Kind::File as i32);
    }

    #[test]
    fn partial_downloads_sit_next_to_the_target() {
        assert_eq!(
            partial_path(Path::new("/cache/media/abc.jpg")),
            PathBuf::from("/cache/media/abc.jpg.part")
        );
    }
}
