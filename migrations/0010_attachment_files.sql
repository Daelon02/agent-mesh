-- Text is enough to restore UTF-8 files byte for byte. Keep the source
-- separately when the provider receives a conversion (PDF, DOCX, GIF, ...).
CREATE TABLE attachment_files (
    message_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    extracted_text TEXT CHECK (length(CAST(extracted_text AS BLOB)) BETWEEN 1 AND 262144),
    original_bytes BLOB CHECK (length(original_bytes) BETWEEN 1 AND 12582912),
    CHECK (extracted_text IS NOT NULL OR original_bytes IS NOT NULL),
    PRIMARY KEY (message_id, ordinal),
    FOREIGN KEY (message_id, ordinal)
        REFERENCES message_attachments(message_id, ordinal) ON DELETE CASCADE
) WITHOUT ROWID;
