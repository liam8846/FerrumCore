CREATE TABLE ferrum_example.greetings (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    operation_id TEXT NOT NULL,
    message TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT uq_greetings_operation_id UNIQUE (operation_id),
    CONSTRAINT ck_greetings_operation_id CHECK (char_length(operation_id) BETWEEN 1 AND 64),
    CONSTRAINT ck_greetings_message CHECK (char_length(message) BETWEEN 1 AND 128)
);
