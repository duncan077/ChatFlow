ALTER TABLE pc_rooms ADD history_revision BIGINT UNSIGNED NOT NULL DEFAULT 0;

CREATE TABLE pc_extra_files (
    message_id INT UNSIGNED NOT NULL,
    position TINYINT UNSIGNED NOT NULL,
    name VARCHAR(180) NOT NULL,
    size INT UNSIGNED NOT NULL,
    transfer CHAR(36) CHARACTER SET ascii NOT NULL UNIQUE,
    PRIMARY KEY(message_id, position),
    FOREIGN KEY(message_id) REFERENCES pc_files(message_id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
