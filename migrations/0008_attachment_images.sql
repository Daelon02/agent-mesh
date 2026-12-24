-- Leave pre-existing thumbnails usable. Keep large payloads separate from
-- the rows scanned when the chat is refreshed.
CREATE TABLE attachment_images (
    message_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    image_bytes BLOB NOT NULL CHECK (length(image_bytes) BETWEEN 1 AND 12582912),
    PRIMARY KEY (message_id, ordinal),
    FOREIGN KEY (message_id, ordinal)
        REFERENCES message_attachments(message_id, ordinal) ON DELETE CASCADE
) WITHOUT ROWID;
