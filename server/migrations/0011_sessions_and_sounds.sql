CREATE TABLE pc_sessions (
    token_hash BINARY(32) PRIMARY KEY,
    account_id INT UNSIGNED NOT NULL REFERENCES pc_accounts(id) ON DELETE CASCADE,
    expires_at DATETIME(6) NOT NULL,
    INDEX (expires_at)
) ENGINE=InnoDB;

CREATE TABLE pc_sounds (
    id INT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(40) NOT NULL,
    icon TEXT NOT NULL,
    pcm MEDIUMBLOB NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE pc_sound_mutes (
    listener INT UNSIGNED NOT NULL REFERENCES pc_accounts(id) ON DELETE CASCADE,
    sender INT UNSIGNED NOT NULL REFERENCES pc_accounts(id) ON DELETE CASCADE,
    PRIMARY KEY(listener, sender)
) ENGINE=InnoDB;
