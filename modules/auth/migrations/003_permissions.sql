CREATE TABLE ferrum_auth.permissions (
    account_id bigint NOT NULL REFERENCES ferrum_auth.accounts,
    permission text COLLATE "C" NOT NULL CHECK (permission ~ '^[a-z][a-z0-9_.-]{0,63}$'),
    PRIMARY KEY (account_id, permission)
)
