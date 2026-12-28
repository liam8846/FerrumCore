GRANT SELECT, INSERT (account_id, revision, digest, created, last_used),
UPDATE (digest, generation, last_used, revoked), DELETE ON ferrum_auth.sessions TO ferrum_service
