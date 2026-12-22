-- API keys, which join the access record, and what people keep for themselves.
-- Times are milliseconds since 1970.

CREATE TABLE api_keys (
    id TEXT PRIMARY KEY,             -- public, for the list of keys
    account_id TEXT NOT NULL REFERENCES accounts ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash BLOB NOT NULL UNIQUE, -- SHA-256
    created_at INTEGER NOT NULL,
    used_at INTEGER                  -- written at most once an hour
) STRICT;

CREATE INDEX api_keys_by_account ON api_keys (account_id);

-- Never anything about access: people change these themselves.
CREATE TABLE account_settings (
    account_id TEXT NOT NULL REFERENCES accounts ON DELETE CASCADE,
    name TEXT NOT NULL,
    value TEXT NOT NULL,             -- JSON
    PRIMARY KEY (account_id, name)
) STRICT, WITHOUT ROWID;

ALTER TABLE access_record ADD COLUMN api_keys TEXT NOT NULL DEFAULT '[]'; -- IDs, as a JSON list

-- A view can't get a column more, so it is made again, with the trigger that goes with it.
DROP VIEW access_now;

CREATE VIEW access_now AS SELECT
    id AS account_id,
    (SELECT json_group_array(reason ORDER BY reason) FROM account_off WHERE account_id = accounts.id) AS off,
    role,
    (SELECT json_group_array(library_id ORDER BY library_id) FROM account_libraries WHERE account_id = accounts.id) AS libraries,
    rating_cap,
    password_stamp,
    (SELECT json_group_array(id ORDER BY id) FROM api_keys WHERE account_id = accounts.id) AS api_keys
FROM accounts;

CREATE TRIGGER access_changed INSTEAD OF INSERT ON access_now BEGIN
    DELETE FROM access_record WHERE account_id = NEW.account_id;
    INSERT INTO access_record SELECT * FROM access_now WHERE account_id = NEW.account_id;
    UPDATE server SET access_change = access_change + 1;
END;

CREATE TRIGGER api_key_added AFTER INSERT ON api_keys BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.account_id);
END;
CREATE TRIGGER api_key_removed AFTER DELETE ON api_keys BEGIN
    INSERT INTO access_now (account_id) VALUES (OLD.account_id);
END;
