CREATE TABLE IF NOT EXISTS projects (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    dir_name VARCHAR(64) NOT NULL,
    name VARCHAR(255) NOT NULL,
    created_at DATETIME(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    updated_at DATETIME(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
    PRIMARY KEY (id),
    UNIQUE KEY uq_projects_dir_name (dir_name)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

ALTER TABLE sessions
    ADD COLUMN project_id BIGINT UNSIGNED NULL AFTER tmux_name,
    ADD INDEX idx_sessions_project_id (project_id),
    ADD CONSTRAINT fk_sessions_project
        FOREIGN KEY (project_id) REFERENCES projects (id)
        ON DELETE SET NULL;

ALTER TABLE jobs
    ADD COLUMN project_id BIGINT UNSIGNED NULL AFTER session_id,
    ADD COLUMN auto_pin_output TINYINT(1) NOT NULL DEFAULT 0 AFTER output_path,
    ADD INDEX idx_jobs_project_id (project_id),
    ADD CONSTRAINT fk_jobs_project
        FOREIGN KEY (project_id) REFERENCES projects (id)
        ON DELETE SET NULL;

CREATE TABLE IF NOT EXISTS drive_items (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    project_id BIGINT UNSIGNED NOT NULL,
    rel_path VARCHAR(700) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
    is_dir TINYINT(1) NOT NULL DEFAULT 0,
    label VARCHAR(255) NULL,
    created_at DATETIME(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    PRIMARY KEY (id),
    UNIQUE KEY uq_drive_items_project_path (project_id, rel_path),
    CONSTRAINT fk_drive_items_project
        FOREIGN KEY (project_id) REFERENCES projects (id)
        ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS app_settings (
    setting_key VARCHAR(64) NOT NULL,
    setting_value TEXT NOT NULL,
    updated_at DATETIME(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
    PRIMARY KEY (setting_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
