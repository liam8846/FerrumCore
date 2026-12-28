SELECT current_setting('server_version_num')::int4 AS "version!",
       current_setting('max_connections')::int4 AS "capacity!",
       current_setting('superuser_reserved_connections')::int4
         + current_setting('reserved_connections')::int4 AS "reserved!",
       current_user::text AS "identity!",
       (NOT rolcanlogin OR rolsuper OR rolbypassrls OR rolcreaterole OR rolcreatedb OR rolreplication
         OR EXISTS (SELECT 1 FROM pg_auth_members WHERE member = r.oid)) AS "elevated!",
       (has_database_privilege(current_database(), 'CREATE')
         OR EXISTS (SELECT 1 FROM pg_namespace n
                    WHERE n.nspname !~ '^pg_(temp|toast)' AND has_schema_privilege(n.oid,'CREATE'))
         OR EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                    WHERE n.nspname = 'ferrum_meta' AND c.relname = 'migrations'
                      AND (has_table_privilege(c.oid, CASE WHEN current_setting('server_version_num')::int4 >= 170000
                            THEN 'TRUNCATE,DELETE,TRIGGER,MAINTAIN' ELSE 'TRUNCATE,DELETE,TRIGGER' END)
                        OR has_any_column_privilege(c.oid,'INSERT,UPDATE,REFERENCES')))) AS "ddl!",
       (session_user = current_user AND NOT pg_is_in_recovery()
         AND current_setting('search_path') = 'pg_catalog'
         AND CASE WHEN current_setting('server_version_num')::int4 >= 170000
                  THEN set_config('transaction_timeout', current_setting('statement_timeout'), false)
                       = current_setting('statement_timeout')
                  ELSE true END
         AND EXISTS (SELECT 1 FROM pg_stat_ssl WHERE pid = pg_backend_pid() AND ssl)) AS "primary_tls!"
FROM pg_roles r
WHERE rolname = session_user;
