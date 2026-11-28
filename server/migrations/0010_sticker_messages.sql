ALTER TABLE pc_chat_assets ADD listed BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE pc_files ADD asset_id INT UNSIGNED NULL,
    ADD FOREIGN KEY (asset_id) REFERENCES pc_chat_assets(id);
