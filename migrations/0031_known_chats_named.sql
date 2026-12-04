-- Known chats carry their name as parts (plan 099): a ListedChat's payload
-- is `{chat_id, name}` instead of `{chat_id, title, kind}`, and the old
-- titles were already tagged ("[P] Alice"). Each connector lists its chats in
-- full whenever it connects, so the old rows are dropped rather than
-- converted: the pickers fill again as the connectors come back.
DELETE FROM known_chats;
