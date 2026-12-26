ALTER TABLE agents ADD COLUMN verification_gate TEXT
    CHECK(verification_gate IS NULL OR json_valid(verification_gate));

ALTER TABLE api_usage ADD COLUMN chat_id TEXT;
ALTER TABLE api_usage ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
-- Separate receipts keep retries in their actual UTC day, grouped under one reply.
ALTER TABLE api_usage ADD COLUMN retry_for TEXT;
UPDATE api_usage SET (chat_id, created_at) =
    (SELECT chat_id, created_at FROM messages WHERE messages.id = api_usage.message_id)
    WHERE EXISTS (SELECT 1 FROM messages WHERE messages.id = api_usage.message_id);
CREATE INDEX api_usage_by_time ON api_usage(created_at);
CREATE INDEX api_usage_by_chat ON api_usage(chat_id);
