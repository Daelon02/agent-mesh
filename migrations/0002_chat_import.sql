-- A local snapshot never binds to the original vendor thread.
CREATE TABLE chat_imports (
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    source_key BLOB NOT NULL UNIQUE CHECK(length(source_key) = 32),
    message_count INTEGER NOT NULL CHECK(message_count > 0)
) STRICT;
