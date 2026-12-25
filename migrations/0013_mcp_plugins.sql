-- Configuration contains references to credentials only. An absent binding is disabled.
CREATE TABLE mcp_servers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    config_json TEXT NOT NULL CHECK(json_valid(config_json))
) STRICT;
CREATE TABLE skills (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    config_json TEXT NOT NULL CHECK(json_valid(config_json))
) STRICT;
CREATE TABLE plugin_marketplaces (
    id TEXT PRIMARY KEY,
    owner_repo TEXT NOT NULL COLLATE NOCASE,
    format TEXT NOT NULL,
    config_json TEXT NOT NULL CHECK(json_valid(config_json)),
    UNIQUE(owner_repo,format)
) STRICT;
CREATE TABLE agent_mcp_bindings (
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
    model TEXT,
    policy TEXT NOT NULL CHECK(policy IN ('AskInInbox','Auto')),
    PRIMARY KEY(agent_id,server_id)
) STRICT;
CREATE INDEX mcp_bindings_server ON agent_mcp_bindings(server_id);
CREATE TABLE agent_skill_bindings (
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    skill_id TEXT NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    model TEXT,
    PRIMARY KEY(agent_id,skill_id)
) STRICT;
CREATE INDEX skill_bindings_skill ON agent_skill_bindings(skill_id);
