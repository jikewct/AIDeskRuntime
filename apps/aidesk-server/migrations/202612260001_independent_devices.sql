-- Device identity and presence outlive account sessions and bindings.
ALTER TABLE devices ADD COLUMN last_seen_at DATETIME(6) NULL;

-- NULL user_id identifies device-only proofs; account binding proofs retain
-- their user scope and cannot be substituted for device-only proofs.
ALTER TABLE device_challenges MODIFY COLUMN user_id BIGINT UNSIGNED NULL;
