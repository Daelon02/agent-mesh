-- A workspace keeps its UUID, while imported groups keep the original folded folder name.
CREATE TABLE sidebar_projects (
    workspace_id TEXT UNIQUE REFERENCES workspaces(id) ON DELETE CASCADE,
    folder_key TEXT UNIQUE,
    folder_label TEXT,
    position INTEGER CHECK (position >= 0),
    pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0,1)),
    CHECK ((workspace_id IS NULL) <> (folder_key IS NULL)),
    CHECK (folder_label IS NULL OR folder_key IS NOT NULL)
) STRICT;
