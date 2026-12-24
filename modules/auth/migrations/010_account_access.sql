GRANT SELECT, INSERT (login, phc), UPDATE (phc, disabled, revision, started, failures, blocked_until)
ON ferrum_auth.accounts TO ferrum_service
