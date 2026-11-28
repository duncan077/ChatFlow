CREATE TABLE pc_accounts (
    id INT UNSIGNED PRIMARY KEY AUTO_INCREMENT,
    username VARCHAR(32) CHARACTER SET ascii COLLATE ascii_general_ci NOT NULL UNIQUE,
    password_hash VARCHAR(128) CHARACTER SET ascii NOT NULL
) ENGINE=InnoDB;

CREATE TABLE pc_rooms (
    id INT UNSIGNED PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(80) NOT NULL UNIQUE,
    public BOOLEAN NOT NULL DEFAULT FALSE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE pc_members (
    account_id INT UNSIGNED NOT NULL,
    room_id INT UNSIGNED NOT NULL,
    last_read INT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, room_id),
    FOREIGN KEY (account_id) REFERENCES pc_accounts(id),
    FOREIGN KEY (room_id) REFERENCES pc_rooms(id)
) ENGINE=InnoDB;

CREATE TABLE pc_messages (
    id INT UNSIGNED PRIMARY KEY AUTO_INCREMENT,
    room_id INT UNSIGNED NOT NULL,
    author_id INT UNSIGNED NOT NULL,
    request_id CHAR(36) CHARACTER SET ascii NOT NULL,
    body TEXT NOT NULL,
    sent_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    UNIQUE KEY (author_id, request_id),
    INDEX (room_id, id),
    FOREIGN KEY (author_id) REFERENCES pc_accounts(id),
    FOREIGN KEY (room_id) REFERENCES pc_rooms(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

INSERT INTO pc_rooms (name, public) VALUES ('General', TRUE), ('Desarrollo', TRUE), ('Música', TRUE);
