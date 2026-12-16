CREATE SCHEMA IF NOT EXISTS ferrum_meta AUTHORIZATION ferrum_migrator;
REVOKE ALL ON SCHEMA ferrum_meta FROM PUBLIC;
GRANT USAGE ON SCHEMA ferrum_meta TO ferrum_service;
CREATE TABLE IF NOT EXISTS ferrum_meta.migrations (
    module VARCHAR(64) NOT NULL,
    version BIGINT NOT NULL CHECK (version BETWEEN 1 AND 4294967295),
    checksum BYTEA NOT NULL CHECK (octet_length(checksum) = 32),
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    finished_at TIMESTAMPTZ,
    outcome TEXT NOT NULL DEFAULT 'running' CHECK (outcome IN ('running', 'failed', 'applied')),
    PRIMARY KEY (module, version),
    CHECK ((outcome = 'running') = (finished_at IS NULL))
);
REVOKE ALL ON TABLE ferrum_meta.migrations FROM PUBLIC;
GRANT SELECT ON TABLE ferrum_meta.migrations TO ferrum_service;
