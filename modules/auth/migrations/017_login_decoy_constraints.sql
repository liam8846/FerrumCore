ALTER TABLE ferrum_auth.login_decoys
ADD PRIMARY KEY (bucket),
ADD CHECK (bucket BETWEEN 0 AND 15),
ADD CHECK (failures >= 0),
ALTER COLUMN failures SET NOT NULL
