CREATE TABLE ferrum_auth.operations (
    id bytea PRIMARY KEY CHECK (octet_length(id) = 16),
    expires timestamptz NOT NULL DEFAULT (clock_timestamp() + interval '24 hours')
)
