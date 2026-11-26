-- Known chats (plan 088): every chat a running connector reported its account
-- can see, mirrored or not, for the settings panel's pickers. `payload` is a
-- ListedChat as JSON. `list_id` is the full list that last named the chat;
-- NULL for a chat only added since. When a full list ends, the connector's
-- rows it did not name are deleted.
CREATE TABLE known_chats (
    connector_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    list_id TEXT,
    PRIMARY KEY (connector_id, chat_id)
);
