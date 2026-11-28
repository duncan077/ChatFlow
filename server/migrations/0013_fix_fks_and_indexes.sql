DELETE s FROM pc_sessions s
LEFT JOIN pc_accounts a ON a.id = s.account_id
WHERE a.id IS NULL;

DELETE m FROM pc_sound_mutes m
LEFT JOIN pc_accounts l ON l.id = m.listener
LEFT JOIN pc_accounts s ON s.id = m.sender
WHERE l.id IS NULL OR s.id IS NULL;

ALTER TABLE pc_sessions
    ADD CONSTRAINT fk_pc_sessions_account
    FOREIGN KEY (account_id) REFERENCES pc_accounts(id) ON DELETE CASCADE;

ALTER TABLE pc_sound_mutes
    ADD CONSTRAINT fk_pc_sound_mutes_listener
    FOREIGN KEY (listener) REFERENCES pc_accounts(id) ON DELETE CASCADE,
    ADD CONSTRAINT fk_pc_sound_mutes_sender
    FOREIGN KEY (sender) REFERENCES pc_accounts(id) ON DELETE CASCADE;

ALTER TABLE pc_messages
    ADD INDEX idx_pc_messages_unread (room_id, deleted, id, author_id);
