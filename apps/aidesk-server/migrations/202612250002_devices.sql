CREATE TABLE devices (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    device_code CHAR(10) NOT NULL,
    endpoint_id BINARY(32) NOT NULL,
    name VARCHAR(64) NOT NULL,
    platform VARCHAR(16) NOT NULL,
    runtime_version VARCHAR(64) NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    PRIMARY KEY (id),
    UNIQUE KEY devices_code_unique (device_code),
    UNIQUE KEY devices_endpoint_unique (endpoint_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- One device has one current owner. Unbinding retains its identity and code.
CREATE TABLE user_devices (
    device_id BIGINT UNSIGNED NOT NULL,
    user_id BIGINT UNSIGNED NOT NULL,
    bound_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    PRIMARY KEY (device_id),
    KEY user_devices_user_index (user_id, device_id),
    CONSTRAINT user_devices_device_fk FOREIGN KEY (device_id) REFERENCES devices(id) ON DELETE CASCADE,
    CONSTRAINT user_devices_user_fk FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE device_challenges (
    id BINARY(32) NOT NULL,
    user_id BIGINT UNSIGNED NOT NULL,
    endpoint_id BINARY(32) NOT NULL,
    message VARCHAR(255) NOT NULL,
    expires_at DATETIME(6) NOT NULL,
    used_at DATETIME(6) NULL,
    PRIMARY KEY (id),
    KEY device_challenges_expiry_index (expires_at),
    KEY device_challenges_user_index (user_id),
    CONSTRAINT device_challenges_user_fk FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
