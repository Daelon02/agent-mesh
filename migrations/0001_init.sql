-- All timestamps are UTC Unix milliseconds. Credentials live in the OS keyring.
CREATE TABLE workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE remote_nodes (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    ws_url TEXT NOT NULL,
    token_secret_key TEXT NOT NULL,
    platform TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE agents (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    provider_kind TEXT NOT NULL,
    auth_mode_json TEXT NOT NULL CHECK (json_valid(auth_mode_json)),
    node_target_json TEXT NOT NULL CHECK (json_valid(node_target_json)),
    remote_node_id TEXT GENERATED ALWAYS AS (json_extract(node_target_json, '$.Remote.node_id'))
        REFERENCES remote_nodes(id) ON DELETE RESTRICT,
    selected_model TEXT,
    system_prompt TEXT NOT NULL,
    canvas_x REAL NOT NULL,
    canvas_y REAL NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX agents_workspace ON agents(workspace_id, created_at, id);
CREATE INDEX agents_remote_node ON agents(remote_node_id);

CREATE TABLE chats (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    external_thread_id TEXT,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX chats_agent ON chats(agent_id, created_at, id);

CREATE TABLE agent_edges (
    id TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    source_agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    target_agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    edge_mode_json TEXT NOT NULL CHECK (json_valid(edge_mode_json)),
    transform_template TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE (source_agent_id, target_agent_id),
    CHECK (source_agent_id <> target_agent_id)
) STRICT;
CREATE INDEX edges_workspace ON agent_edges(workspace_id, created_at, id);
CREATE INDEX edges_target ON agent_edges(target_agent_id);

-- The join returns the shared project ID or NULL for a cross-project edge.
CREATE TRIGGER edge_scope_insert BEFORE INSERT ON agent_edges
WHEN NEW.workspace_id IS NOT (
    SELECT src.workspace_id FROM agents src JOIN agents dst USING (workspace_id)
    WHERE src.id = NEW.source_agent_id AND dst.id = NEW.target_agent_id
)
BEGIN
    SELECT RAISE(ABORT, 'invalid edge scope');
END;

CREATE TRIGGER edge_scope_update BEFORE UPDATE OF workspace_id, source_agent_id, target_agent_id ON agent_edges
WHEN NEW.workspace_id IS NOT (
    SELECT src.workspace_id FROM agents src JOIN agents dst USING (workspace_id)
    WHERE src.id = NEW.source_agent_id AND dst.id = NEW.target_agent_id
)
BEGIN
    SELECT RAISE(ABORT, 'invalid edge scope');
END;

CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    model_used TEXT,
    source_message_id TEXT,
    source_edge_id TEXT,
    delivery_key TEXT UNIQUE,
    created_at INTEGER NOT NULL,
    CHECK ((source_message_id IS NULL) = (source_edge_id IS NULL)),
    CHECK ((source_message_id IS NULL) = (delivery_key IS NULL)),
    CHECK (delivery_key IS (source_message_id || ':' || source_edge_id))
) STRICT;
CREATE INDEX messages_chat ON messages(chat_id, created_at, id);
CREATE INDEX messages_source ON messages(source_message_id);
CREATE INDEX messages_edge ON messages(source_edge_id);

-- Verify the route at delivery time. Removing an edge or the source chat
-- must not erase the receiving chat's history or its idempotency keys.
CREATE TRIGGER verify_delivery AFTER INSERT ON messages
WHEN NEW.source_message_id IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'invalid delivery route')
    WHERE NOT EXISTS (
        SELECT 1 FROM messages AS original
        JOIN chats AS src ON src.id = original.chat_id
        JOIN agent_edges AS edge ON edge.source_agent_id = src.agent_id
        JOIN chats AS dst ON dst.agent_id = edge.target_agent_id
        WHERE original.id = NEW.source_message_id
          AND edge.id = NEW.source_edge_id AND dst.id = NEW.chat_id
    );
END;

CREATE TRIGGER immutable_delivery BEFORE UPDATE OF chat_id, source_message_id, source_edge_id, delivery_key ON messages
WHEN NEW.chat_id IS NOT OLD.chat_id OR NEW.source_message_id IS NOT OLD.source_message_id
  OR NEW.source_edge_id IS NOT OLD.source_edge_id OR NEW.delivery_key IS NOT OLD.delivery_key
BEGIN
    SELECT RAISE(ABORT, 'message lineage is immutable');
END;

CREATE TABLE cached_models (
    provider_kind TEXT NOT NULL,
    auth_channel TEXT NOT NULL,
    node_scope TEXT NOT NULL,
    remote_node_id TEXT GENERATED ALWAYS AS (nullif(node_scope, 'local'))
        REFERENCES remote_nodes(id) ON DELETE CASCADE,
    model_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    tier_hint TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (provider_kind, auth_channel, node_scope, model_id)
) STRICT;
CREATE INDEX cached_models_node ON cached_models(remote_node_id);
