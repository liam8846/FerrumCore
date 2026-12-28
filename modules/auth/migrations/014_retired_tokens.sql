CREATE TABLE ferrum_auth.retired_tokens (
    session_id bigint NOT NULL REFERENCES ferrum_auth.sessions ON DELETE CASCADE,
    slot smallint NOT NULL CHECK (slot BETWEEN 0 AND 63),
    digest bytea UNIQUE NOT NULL CHECK (octet_length(digest) = 32),
    expires timestamptz NOT NULL,
    PRIMARY KEY (session_id, slot)
)
