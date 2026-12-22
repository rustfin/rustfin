-- Households, who is watching on their devices, and PINs. Times are milliseconds since 1970.

-- A household only signs in. Its role stays 'regular' here, because the table wants one; everything
-- that reads accounts shows it without a role.
ALTER TABLE accounts ADD COLUMN is_household INTEGER NOT NULL DEFAULT 0
    CHECK (is_household = 0 OR (is_household = 1 AND role = 'regular' AND rating_cap IS NULL));
-- Whom a person belongs to. Removing a household leaves its people.
ALTER TABLE accounts ADD COLUMN household_id TEXT REFERENCES accounts ON DELETE SET NULL
    CHECK (household_id IS NULL OR is_household = 0);

ALTER TABLE accounts ADD COLUMN pin_hash TEXT
    CHECK (pin_hash IS NULL OR (password_hash IS NOT NULL AND is_household = 0));
ALTER TABLE accounts ADD COLUMN pin_stamp TEXT      -- random, new with each new PIN
    CHECK ((pin_hash IS NULL) = (pin_stamp IS NULL));
ALTER TABLE accounts ADD COLUMN pin_digits INTEGER; -- how many, because an admin needs more
ALTER TABLE accounts ADD COLUMN pin_wrong INTEGER NOT NULL DEFAULT 0; -- wrong tries in a row, on all devices together
ALTER TABLE accounts ADD COLUMN pin_wrong_at INTEGER NOT NULL DEFAULT 0;

-- `account_id` is who signed the device in. When that is a household, this is who is watching.
ALTER TABLE sessions ADD COLUMN watching_id TEXT REFERENCES accounts ON DELETE SET NULL;
-- Goes up whenever someone else is watching. It starts at the time of the sign-in, so a screen from
-- an earlier sign-in never has the number of a later one.
ALTER TABLE sessions ADD COLUMN switch_number INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET switch_number = created_at;
-- The token before the last switch. It opens nothing: it only tells a request that was under way
-- from one that isn't signed in.
ALTER TABLE sessions ADD COLUMN old_token_hash BLOB;
CREATE INDEX sessions_by_old_token ON sessions (old_token_hash);

-- Every switch, also to the same person again: nothing a screen showed before counts any more, and
-- neither does a password that was typed before.
CREATE TRIGGER switched AFTER UPDATE OF watching_id ON sessions BEGIN
    UPDATE sessions SET switch_number = switch_number + 1, confirmed_at = 0 WHERE id = NEW.id;
END;

-- What sends a household's devices from someone's profile back to the picker. Removing that person
-- does too, by the reference above.
CREATE TRIGGER off_closes_profile AFTER INSERT ON account_off BEGIN
    UPDATE sessions SET watching_id = NULL WHERE watching_id = NEW.account_id;
END;
CREATE TRIGGER more_rights_close_profile AFTER UPDATE OF role, rating_cap ON accounts
WHEN (NEW.role = 'admin' AND OLD.role <> 'admin')
    OR (OLD.rating_cap IS NOT NULL AND (NEW.rating_cap IS NULL OR NEW.rating_cap > OLD.rating_cap)) BEGIN
    UPDATE sessions SET watching_id = NULL WHERE watching_id = NEW.id;
END;
CREATE TRIGGER moving_closes_profile AFTER UPDATE OF household_id ON accounts
WHEN NEW.household_id IS NOT OLD.household_id BEGIN
    UPDATE sessions SET watching_id = NULL WHERE watching_id = NEW.id;
END;

ALTER TABLE access_record ADD COLUMN household_id TEXT;
ALTER TABLE access_record ADD COLUMN pin_stamp TEXT;

-- Made again, as in 0004, now with the household and the PIN's stamp.
DROP VIEW access_now;

CREATE VIEW access_now AS SELECT
    id AS account_id,
    (SELECT json_group_array(reason ORDER BY reason) FROM account_off WHERE account_id = accounts.id) AS off,
    iif(is_household, 'household', role) AS role,
    (SELECT json_group_array(library_id ORDER BY library_id) FROM account_libraries WHERE account_id = accounts.id) AS libraries,
    rating_cap,
    password_stamp,
    (SELECT json_group_array(id ORDER BY id) FROM api_keys WHERE account_id = accounts.id) AS api_keys,
    household_id,
    pin_stamp
FROM accounts;

CREATE TRIGGER access_changed INSTEAD OF INSERT ON access_now BEGIN
    DELETE FROM access_record WHERE account_id = NEW.account_id;
    INSERT INTO access_record SELECT * FROM access_now WHERE account_id = NEW.account_id;
    UPDATE server SET access_change = access_change + 1;
END;

DROP TRIGGER account_changed;
CREATE TRIGGER account_changed
AFTER UPDATE OF role, rating_cap, password_stamp, household_id, pin_stamp ON accounts BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.id);
END;
