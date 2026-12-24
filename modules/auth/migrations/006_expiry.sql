CREATE INDEX session_expiry ON ferrum_auth.sessions (cleanup_at, id)
