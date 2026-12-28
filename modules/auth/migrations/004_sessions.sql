CREATE TABLE ferrum_auth.sessions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES ferrum_auth.accounts,
    revision bigint NOT NULL CHECK (revision > 0),
    digest bytea UNIQUE NOT NULL CHECK (octet_length(digest) = 32),
    generation bigint NOT NULL DEFAULT 1 CHECK (generation > 0),
    created bigint NOT NULL CHECK (created > 0),
    last_used bigint NOT NULL CHECK (last_used >= created),
    expires bigint GENERATED ALWAYS AS (created + 43200000000) STORED,
    revoked bigint,
    cleanup_at bigint GENERATED ALWAYS AS
        (least(revoked, last_used + 1800000000, created + 43200000000)) STORED
)
