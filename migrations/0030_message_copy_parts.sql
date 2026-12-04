-- Plan 098: the other native messages a connector sent for one copy (the
-- label message a WhatsApp sticker or voice note replies to). The copy's own
-- payload lists them; this index resolves a reply or a delete that names a
-- part back to its message. Only sent copies have parts.
CREATE TABLE message_copy_parts (
    endpoint_id TEXT NOT NULL,
    platform_message_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    PRIMARY KEY (endpoint_id, platform_message_id)
);
