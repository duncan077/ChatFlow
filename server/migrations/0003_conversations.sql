ALTER TABLE pc_messages
    ADD reply_to INT UNSIGNED NULL,
    ADD edited BOOLEAN NOT NULL DEFAULT FALSE,
    ADD deleted BOOLEAN NOT NULL DEFAULT FALSE,
    ADD FOREIGN KEY (reply_to) REFERENCES pc_messages(id),
    ADD INDEX (room_id, deleted, id);
CREATE TABLE pc_reactions (
    message_id INT UNSIGNED NOT NULL,
    account_id INT UNSIGNED NOT NULL,
    emoji VARCHAR(16) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
    PRIMARY KEY (message_id, account_id, emoji),
    FOREIGN KEY (message_id) REFERENCES pc_messages(id),
    FOREIGN KEY (account_id) REFERENCES pc_accounts(id)
) ENGINE=InnoDB;
CREATE TABLE pc_files (
    message_id INT UNSIGNED PRIMARY KEY,
    name VARCHAR(180) NOT NULL,
    content MEDIUMBLOB NOT NULL,
    size INT UNSIGNED AS (OCTET_LENGTH(content)) STORED,
    FOREIGN KEY (message_id) REFERENCES pc_messages(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
CREATE TABLE pc_private_rooms (
    room_id INT UNSIGNED PRIMARY KEY,
    first_id INT UNSIGNED NOT NULL,
    second_id INT UNSIGNED NOT NULL,
    UNIQUE (first_id, second_id),
    FOREIGN KEY (room_id) REFERENCES pc_rooms(id),
    FOREIGN KEY (first_id) REFERENCES pc_accounts(id),
    FOREIGN KEY (second_id) REFERENCES pc_accounts(id)
) ENGINE=InnoDB;
