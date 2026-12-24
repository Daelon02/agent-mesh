-- A local branch starts a fresh provider thread with this history prefix.
ALTER TABLE chats ADD COLUMN fork_message_count INTEGER NOT NULL DEFAULT 0
    CHECK (fork_message_count >= 0);
