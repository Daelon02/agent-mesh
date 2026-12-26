ALTER TABLE agents ADD COLUMN fan_in_policy TEXT NOT NULL DEFAULT 'Immediate'
    CHECK(fan_in_policy IN ('Immediate', 'WaitForAllUpstream'));
ALTER TABLE agent_edges ADD COLUMN handoff_format TEXT NOT NULL DEFAULT 'FullText'
    CHECK(handoff_format IN ('FullText', 'StructuredBrief'));

CREATE TABLE project_memory (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('Decision', 'Constraint', 'Stack', 'Pitfall')),
    title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
    content TEXT NOT NULL CHECK(length(trim(content)) BETWEEN 1 AND 4096),
    source_message_id TEXT REFERENCES messages(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX project_memory_by_workspace ON project_memory(workspace_id, created_at, id);
CREATE INDEX project_memory_source ON project_memory(source_message_id);

-- The first input uses messages.delivery_key. Keep all other inputs linked
-- to the same chat message, with the same retry semantics.
CREATE TABLE fan_in_sources (
    source_message_id TEXT NOT NULL,
    source_edge_id TEXT NOT NULL,
    destination_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    PRIMARY KEY (source_message_id, source_edge_id)
) STRICT;
CREATE INDEX fan_in_destination ON fan_in_sources(destination_id);
