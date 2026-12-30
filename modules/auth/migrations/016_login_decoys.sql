CREATE TABLE ferrum_auth.login_decoys AS
SELECT bucket::smallint AS bucket, NULL::bigint AS started,
    0::integer AS failures, NULL::bigint AS blocked_until
FROM generate_series(0, 15) AS buckets(bucket)
