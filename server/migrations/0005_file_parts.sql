ALTER TABLE pc_files ADD transfer CHAR(36) CHARACTER SET ascii NULL UNIQUE, ADD transfer_size INT UNSIGNED NULL;
CREATE TABLE pc_file_parts (
    transfer CHAR(36) CHARACTER SET ascii NOT NULL,
    start_byte INT UNSIGNED NOT NULL,
    bytes MEDIUMBLOB NOT NULL,
    message_id INT UNSIGNED NULL,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY(transfer,start_byte),
    INDEX(message_id,created_at),
    FOREIGN KEY(message_id) REFERENCES pc_files(message_id) ON DELETE CASCADE
) ENGINE=InnoDB;
