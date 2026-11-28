CREATE TABLE pc_profile_photos (
    account_id INT UNSIGNED PRIMARY KEY,
    photo_id CHAR(36) CHARACTER SET ascii NOT NULL UNIQUE,
    image MEDIUMBLOB NOT NULL,
    FOREIGN KEY (account_id) REFERENCES pc_accounts(id) ON DELETE CASCADE
) ENGINE=InnoDB;
