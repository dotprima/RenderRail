ALTER TABLE sessions
    ADD COLUMN agy_conversation_id VARCHAR(64) NULL AFTER project_id,
    ADD COLUMN resume_count INT NOT NULL DEFAULT 0 AFTER closed_at,
    ADD COLUMN last_resumed_at DATETIME(3) NULL AFTER resume_count;
