ALTER TABLE chats ADD COLUMN pin_order INTEGER NOT NULL DEFAULT 0 CHECK(pin_order >= 0);

-- Preserve the old sidebar order on upgrade, then keep it independent of activity.
WITH ordered AS MATERIALIZED (
    SELECT c.id, ROW_NUMBER() OVER (ORDER BY COALESCE(
        (SELECT created_at FROM messages WHERE chat_id=c.id ORDER BY created_at DESC,id DESC LIMIT 1),
        c.created_at) DESC,c.id DESC) AS position
    FROM chats c WHERE pinned = 1
)
UPDATE chats SET pin_order = (SELECT position FROM ordered WHERE ordered.id = chats.id)
WHERE pinned = 1;

CREATE INDEX chats_pin_order ON chats(pin_order) WHERE pinned = 1;
