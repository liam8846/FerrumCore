CREATE INDEX session_owner ON ferrum_auth.sessions (account_id, created, id) WHERE revoked IS NULL
