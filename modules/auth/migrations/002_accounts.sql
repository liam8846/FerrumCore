CREATE TABLE ferrum_auth.accounts (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    login text COLLATE "C" UNIQUE NOT NULL CHECK (login ~ '^[a-z0-9][a-z0-9_.-]{0,63}$'),
    phc text NOT NULL CHECK (octet_length(phc) BETWEEN 1 AND 256),
    disabled boolean NOT NULL DEFAULT false,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    started bigint,
    failures integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    blocked_until bigint
)
