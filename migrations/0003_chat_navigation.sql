ALTER TABLE chats ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1));
ALTER TABLE chats ADD COLUMN chat_model TEXT;
ALTER TABLE chats ADD COLUMN folder_hint TEXT;
ALTER TABLE chats ADD COLUMN group_workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL;
-- NULL means automatic grouping, an empty folder means explicitly ungrouped.
ALTER TABLE chats ADD COLUMN folder TEXT CHECK(folder IS NULL OR group_workspace_id IS NULL);

CREATE INDEX chats_group_workspace ON chats(group_workspace_id);

UPDATE chats SET chat_model = COALESCE(
    (SELECT model_used FROM messages WHERE chat_id = chats.id AND role = 'Assistant'
     AND model_used IS NOT NULL ORDER BY created_at DESC, id DESC LIMIT 1),
    (SELECT selected_model FROM agents WHERE id = chats.agent_id)
);

CREATE TRIGGER chat_default_model AFTER INSERT ON chats
WHEN NEW.chat_model IS NULL
BEGIN
    UPDATE chats SET chat_model = (SELECT selected_model FROM agents WHERE id = NEW.agent_id)
    WHERE id = NEW.id;
END;

-- Session-state changes alone must not reset a chat's model.
CREATE TRIGGER reset_chat_models AFTER UPDATE OF provider_kind,auth_mode_json ON agents
WHEN OLD.provider_kind <> NEW.provider_kind
    OR json_remove(OLD.auth_mode_json, '$.OAuth.session', '$.Subscription.session',
        '$.WebSubscription.session', '$.LocalDesktop.session')
    <> json_remove(NEW.auth_mode_json, '$.OAuth.session', '$.Subscription.session',
        '$.WebSubscription.session', '$.LocalDesktop.session')
BEGIN
    UPDATE chats SET chat_model = NEW.selected_model WHERE agent_id = NEW.id;
END;
