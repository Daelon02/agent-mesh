CREATE TABLE kb_collections (
    id TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
    description TEXT NOT NULL CHECK(length(description) <= 1024),
    embedding TEXT NOT NULL CHECK(json_valid(embedding)),
    service_id TEXT GENERATED ALWAYS AS (json_extract(embedding,'$.ApiService.service_id')) STORED
        REFERENCES api_services(id) ON DELETE RESTRICT,
    canvas_x REAL NOT NULL,
    canvas_y REAL NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX kb_by_project ON kb_collections(workspace_id);

CREATE TABLE kb_documents (
    id TEXT PRIMARY KEY,
    collection_id TEXT NOT NULL REFERENCES kb_collections(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    sha256 TEXT NOT NULL CHECK(length(sha256)=64),
    source_kind TEXT NOT NULL CHECK(source_kind IN ('File','Chat')),
    chunk_count INTEGER NOT NULL CHECK(chunk_count BETWEEN 1 AND 2048),
    byte_len INTEGER NOT NULL CHECK(byte_len BETWEEN 1 AND 12582912),
    created_at INTEGER NOT NULL,
    UNIQUE(collection_id,sha256),
    UNIQUE(id,collection_id)
) STRICT;

CREATE TABLE kb_chunks (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    document_id TEXT NOT NULL,
    collection_id TEXT NOT NULL REFERENCES kb_collections(id) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL CHECK(chunk_index>=0),
    content TEXT NOT NULL,
    char_len INTEGER NOT NULL CHECK(char_len=length(content) AND char_len>0),
    UNIQUE(document_id,chunk_index),
    FOREIGN KEY(document_id,collection_id) REFERENCES kb_documents(id,collection_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX kb_by_collection ON kb_chunks(collection_id);

CREATE TABLE kb_embeddings (
    chunk_id TEXT PRIMARY KEY REFERENCES kb_chunks(id) ON DELETE CASCADE,
    model_key TEXT NOT NULL,
    dim INTEGER NOT NULL CHECK(dim BETWEEN 1 AND 16384),
    vector BLOB NOT NULL CHECK(length(vector)=dim*4)
) STRICT;
CREATE TABLE kb_agent_links (
    collection_id TEXT NOT NULL REFERENCES kb_collections(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    top_k INTEGER NOT NULL DEFAULT 5 CHECK(top_k BETWEEN 1 AND 20),
    PRIMARY KEY(collection_id,agent_id)
) STRICT;
CREATE INDEX kb_by_agent ON kb_agent_links(agent_id);

CREATE VIRTUAL TABLE kb_chunks_fts USING fts5(content, chunk_id UNINDEXED, collection_id UNINDEXED, tokenize='unicode61');
CREATE TRIGGER kb_index AFTER INSERT ON kb_chunks BEGIN
    INSERT INTO kb_chunks_fts(rowid, content, chunk_id, collection_id)
    VALUES (new.rowid, new.content, new.id, new.collection_id);
END;
CREATE TRIGGER kb_unindex AFTER DELETE ON kb_chunks BEGIN
    DELETE FROM kb_chunks_fts WHERE chunk_id=old.id AND rowid=old.rowid;
END;
