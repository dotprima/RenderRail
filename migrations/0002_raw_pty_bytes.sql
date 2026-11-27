ALTER TABLE session_messages
    MODIFY COLUMN content LONGTEXT NULL,
    ADD COLUMN payload LONGBLOB NULL AFTER content;
