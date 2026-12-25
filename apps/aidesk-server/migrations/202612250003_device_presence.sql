ALTER TABLE device_challenges
    ADD COLUMN purpose VARCHAR(16) NOT NULL DEFAULT 'registration',
    ADD COLUMN binding_generation BIGINT UNSIGNED NULL;

-- Presence belongs to the current binding, not to a former owner.
ALTER TABLE user_devices
    ADD COLUMN last_seen_at DATETIME(6) NULL,
    ADD COLUMN heartbeat_session_hash BINARY(32) NULL,
    ADD COLUMN binding_generation BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    ADD UNIQUE KEY user_devices_generation_unique (binding_generation);
