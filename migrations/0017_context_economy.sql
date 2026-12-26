CREATE TABLE chat_summaries (
    chat_id TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    through_message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    summary_text TEXT NOT NULL,
    token_estimate INTEGER NOT NULL CHECK(token_estimate >= 0),
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX summary_boundary ON chat_summaries(through_message_id);

ALTER TABLE agent_mcp_bindings ADD COLUMN allowed_tools TEXT
    CHECK(allowed_tools IS NULL OR json_valid(allowed_tools));

CREATE TABLE tool_artifacts (
    call_id TEXT PRIMARY KEY,
    chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    label TEXT NOT NULL,
    output TEXT NOT NULL
) STRICT;
CREATE INDEX artifacts_by_chat ON tool_artifacts(chat_id, call_id);

-- Bill background compactions without counting them as visible replies.
ALTER TABLE api_usage ADD COLUMN purpose TEXT NOT NULL DEFAULT 'reply'
    CHECK(purpose IN ('reply', 'summary'));
