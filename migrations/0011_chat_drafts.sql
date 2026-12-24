-- Drafts belong to a single composer, never to the message history.
CREATE TABLE chat_drafts (
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    content TEXT NOT NULL
);

CREATE TABLE draft_attachments (
    chat_id TEXT NOT NULL REFERENCES chat_drafts(chat_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal BETWEEN 0 AND 5),
    name TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size > 0),
    thumbnail BLOB CHECK (thumbnail IS NULL OR length(thumbnail) = 36864),
    extracted_text TEXT,
    image_bytes BLOB,
    original_bytes BLOB CHECK (original_bytes IS NULL OR length(original_bytes) = size),
    CHECK ((extracted_text IS NULL) <> (image_bytes IS NULL)),
    PRIMARY KEY (chat_id, ordinal)
) WITHOUT ROWID;
