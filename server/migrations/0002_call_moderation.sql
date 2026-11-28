ALTER TABLE pc_accounts ADD moderation_rank TINYINT UNSIGNED NOT NULL DEFAULT 0
    CHECK (moderation_rank <= 2);

CREATE TABLE pc_owner (
    slot TINYINT PRIMARY KEY CHECK (slot = 1),
    account_id INT UNSIGNED NOT NULL UNIQUE,
    FOREIGN KEY (account_id) REFERENCES pc_accounts(id)
) ENGINE=InnoDB;

INSERT INTO pc_owner (slot, account_id) SELECT 1, id FROM pc_accounts ORDER BY id LIMIT 1;
