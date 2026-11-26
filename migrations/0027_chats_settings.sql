-- Plan 087 moved four runtime settings into `[chats.<name>]` blocks. Rewrite
-- stored overrides of them into `chats.<name>` rows, so they still apply
-- instead of being refused:
--
--   chat_state.chats.<name>  {chat, pin, mute, archive}  -> chats.<name>, as is
--   chat_state.chats         {<name>: entry, ...}        -> chats.<name> each
--   receive_only             [chat, ...]   -> chats.receive-only-<n> {chat, receive_only: true}
--   stories.muted            [chat, ...]   -> chats.story-muted-<n> {chat, stories: false}
--   mirror_deletes_kept      [connector, ...]
--                                          -> chats.keep-deletes-<n> {connector, keep_mirror_deletes: true}
--
-- <n> counts from 1 in list order. A `chats.<name>` row already there is kept.
-- The old rows are deleted.

INSERT INTO settings (key, value, updated_by, updated_at_ms)
SELECT 'chats.' || substr(key, length('chat_state.chats.') + 1), value, updated_by, updated_at_ms
FROM settings
WHERE substr(key, 1, length('chat_state.chats.')) = 'chat_state.chats.'
ON CONFLICT(key) DO NOTHING;

INSERT INTO settings (key, value, updated_by, updated_at_ms)
SELECT 'chats.' || entry.key, entry.value, s.updated_by, s.updated_at_ms
FROM settings AS s, json_each(s.value) AS entry
WHERE s.key = 'chat_state.chats' AND json_type(s.value) = 'object'
ON CONFLICT(key) DO NOTHING;

INSERT INTO settings (key, value, updated_by, updated_at_ms)
SELECT 'chats.receive-only-' || (chat.key + 1),
    json_object('chat', chat.value, 'receive_only', json('true')),
    s.updated_by, s.updated_at_ms
FROM settings AS s, json_each(s.value) AS chat
WHERE s.key = 'receive_only' AND json_type(s.value) = 'array'
ON CONFLICT(key) DO NOTHING;

INSERT INTO settings (key, value, updated_by, updated_at_ms)
SELECT 'chats.story-muted-' || (chat.key + 1),
    json_object('chat', chat.value, 'stories', json('false')),
    s.updated_by, s.updated_at_ms
FROM settings AS s, json_each(s.value) AS chat
WHERE s.key = 'stories.muted' AND json_type(s.value) = 'array'
ON CONFLICT(key) DO NOTHING;

INSERT INTO settings (key, value, updated_by, updated_at_ms)
SELECT 'chats.keep-deletes-' || (connector.key + 1),
    json_object('connector', connector.value, 'keep_mirror_deletes', json('true')),
    s.updated_by, s.updated_at_ms
FROM settings AS s, json_each(s.value) AS connector
WHERE s.key = 'mirror_deletes_kept' AND json_type(s.value) = 'array'
ON CONFLICT(key) DO NOTHING;

DELETE FROM settings
WHERE key IN ('receive_only', 'stories.muted', 'mirror_deletes_kept', 'chat_state.chats')
    OR substr(key, 1, length('chat_state.chats.')) = 'chat_state.chats.';
