-- Keep only numeric receipts, independent of chat/profile edits and chat deletion.
-- Forks copy messages with new IDs and never copy these receipts.
CREATE TABLE api_usage (
    message_id TEXT PRIMARY KEY,
    service_id TEXT NOT NULL,
    input_tokens INTEGER NOT NULL CHECK(input_tokens >= 0),
    output_tokens INTEGER NOT NULL CHECK(output_tokens >= 0),
    cached_tokens INTEGER NOT NULL CHECK(cached_tokens BETWEEN 0 AND input_tokens),
    cost_nanos INTEGER NOT NULL CHECK(cost_nanos >= 0),
    requests INTEGER NOT NULL CHECK(requests > 0),
    reported INTEGER NOT NULL CHECK(reported BETWEEN 0 AND requests),
    priced INTEGER NOT NULL CHECK(priced BETWEEN 0 AND reported)
) STRICT;
CREATE INDEX api_usage_by_service ON api_usage(service_id);
