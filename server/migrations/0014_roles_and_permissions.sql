CREATE TABLE pc_roles (
    id INT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(40) NOT NULL UNIQUE,
    color VARCHAR(16) NOT NULL DEFAULT '',
    priority INT UNSIGNED NOT NULL DEFAULT 0,
    permissions BIGINT UNSIGNED NOT NULL DEFAULT 0,
    is_default BOOLEAN NOT NULL DEFAULT FALSE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE pc_account_roles (
    account_id INT UNSIGNED NOT NULL,
    role_id INT UNSIGNED NOT NULL,
    PRIMARY KEY (account_id, role_id),
    INDEX (role_id),
    CONSTRAINT fk_account_roles_account FOREIGN KEY (account_id) REFERENCES pc_accounts(id) ON DELETE CASCADE,
    CONSTRAINT fk_account_roles_role FOREIGN KEY (role_id) REFERENCES pc_roles(id) ON DELETE CASCADE
) ENGINE=InnoDB;

CREATE TABLE pc_room_role_overrides (
    room_id INT UNSIGNED NOT NULL,
    role_id INT UNSIGNED NOT NULL,
    allow_mask BIGINT UNSIGNED NOT NULL DEFAULT 0,
    deny_mask BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (room_id, role_id),
    INDEX (role_id),
    CONSTRAINT fk_room_overrides_room FOREIGN KEY (room_id) REFERENCES pc_rooms(id) ON DELETE CASCADE,
    CONSTRAINT fk_room_overrides_role FOREIGN KEY (role_id) REFERENCES pc_roles(id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- Seed default roles matching existing PrivateChat capabilities:
-- Miembro (default): 0x03FF (1023) = VIEW | SEND | ATTACH | REACT | STICKERS | ADD_ASSETS | CONNECT | SPEAK | VIDEO | PLAY_SOUNDS
-- Moderador: 0x1FFF (8191) = Miembro + ADD_SOUNDS | MODERATE_MESSAGES | MODERATE_MEMBERS
-- Administrador: 0x7FFF (32767) = Moderador + MANAGE_CHANNELS | MANAGE_ROLES
INSERT INTO pc_roles (name, color, priority, permissions, is_default) VALUES
    ('Miembro', '#8ca4ff', 0, 1023, TRUE),
    ('Moderador', '#3dd68c', 10, 8191, FALSE),
    ('Administrador', '#f0b85c', 20, 32767, FALSE);

INSERT IGNORE INTO pc_account_roles (account_id, role_id)
SELECT a.id, r.id FROM pc_accounts a JOIN pc_roles r ON r.name = 'Moderador' WHERE a.moderation_rank = 1;

INSERT IGNORE INTO pc_account_roles (account_id, role_id)
SELECT a.id, r.id FROM pc_accounts a JOIN pc_roles r ON r.name = 'Administrador' WHERE a.moderation_rank >= 2;
