-- Plan 096: media retention. A purge drops a blob's bytes and keeps its row
-- and metadata, so attachments stay resolvable; `purged_at_ms` marks it
-- (NULL while the bytes are stored).
ALTER TABLE media_blobs ADD COLUMN purged_at_ms INTEGER;

-- The conversation each message's media belongs to, so a per-chat retention
-- pass is an index lookup rather than a scan of message payloads. Kept by
-- `put_message`; backfilled here.
ALTER TABLE message_media ADD COLUMN conversation_id TEXT;

UPDATE message_media
SET conversation_id = (
    SELECT messages.payload ->> '$.conversation_id'
    FROM messages
    WHERE messages.id = message_media.message_id
);

CREATE INDEX message_media_conversation_idx ON message_media (conversation_id);

-- Unpurged media by age, with each one's size. `stored_at_ms` and
-- `purged_at_ms` sit after the `contents` blob in each row, so reading them
-- from the table walks the blob's overflow pages, i.e. reads every byte. A
-- retention sweep reads only this index (queries name it with INDEXED BY):
-- "unpurged, oldest first", the ids and the sizes, without touching a row.
CREATE INDEX media_blobs_unpurged_idx ON media_blobs (stored_at_ms, id, length(contents))
WHERE purged_at_ms IS NULL;
