-- Keep lightweight receipts, never the document contents or local file paths.
CREATE TABLE message_attachments (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    name TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size > 0),
    thumbnail BLOB CHECK (thumbnail IS NULL OR length(thumbnail) = 36864),
    PRIMARY KEY (message_id, ordinal)
) WITHOUT ROWID;
