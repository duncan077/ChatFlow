ALTER TABLE pc_rooms ADD voice_channel BOOLEAN NOT NULL DEFAULT FALSE,
    DROP INDEX name, ADD UNIQUE KEY room_name_type (name,voice_channel);
INSERT INTO pc_rooms(name,public,voice_channel) VALUES ('Sala general',TRUE,TRUE),('Sala de equipo',TRUE,TRUE);
INSERT INTO pc_members(account_id,room_id) SELECT a.id,r.id FROM pc_accounts a CROSS JOIN pc_rooms r WHERE r.voice_channel;

CREATE TABLE pc_friends (
    owner_id INT UNSIGNED NOT NULL,
    friend_id INT UNSIGNED NOT NULL,
    PRIMARY KEY(owner_id,friend_id),
    FOREIGN KEY(owner_id) REFERENCES pc_accounts(id),
    FOREIGN KEY(friend_id) REFERENCES pc_accounts(id),
    CHECK (owner_id <> friend_id)
) ENGINE=InnoDB;
