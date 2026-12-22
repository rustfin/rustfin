-- What a restore needs: the date of the access record, whether its copy is behind, and what an admin
-- still has to look at afterwards. Times are milliseconds since 1970.

ALTER TABLE server ADD COLUMN access_changed_at INTEGER NOT NULL DEFAULT 0;
-- Since the first change that isn't in the copy beside the backups. None: the copy has all of them.
ALTER TABLE server ADD COLUMN copy_behind_since INTEGER;

UPDATE server SET access_changed_at = CAST(unixepoch('subsec') * 1000 AS INTEGER),
    copy_behind_since = CAST(unixepoch('subsec') * 1000 AS INTEGER);

CREATE TRIGGER access_dated AFTER UPDATE OF access_change ON server BEGIN
    UPDATE server SET access_changed_at = CAST(unixepoch('subsec') * 1000 AS INTEGER),
        copy_behind_since = coalesce(copy_behind_since, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;

-- A restore took the PIN away because it was another one by then. Until there is a new one the
-- profile asks for its password: it must not become one that asks for nothing.
ALTER TABLE accounts ADD COLUMN pin_lost INTEGER NOT NULL DEFAULT 0 CHECK (pin_lost IN (0, 1));
-- It came back with a backup, but the access record says it was removed after that.
ALTER TABLE accounts ADD COLUMN was_removed INTEGER NOT NULL DEFAULT 0 CHECK (was_removed IN (0, 1));

ALTER TABLE access_record ADD COLUMN was_removed INTEGER NOT NULL DEFAULT 0;

-- Made again, as in 0006. A lost PIN has a stamp that no PIN ever has, so it stays lost.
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
    iif(pin_lost, 'lost', pin_stamp) AS pin_stamp,
    was_removed
FROM accounts;

CREATE TRIGGER access_changed INSTEAD OF INSERT ON access_now BEGIN
    DELETE FROM access_record WHERE account_id = NEW.account_id;
    INSERT INTO access_record SELECT * FROM access_now WHERE account_id = NEW.account_id;
    UPDATE server SET access_change = access_change + 1;
END;

-- After a restore the record can say more than the database, and also has people who aren't in it. What
-- is removed goes from those lines too, or it would come back for them with the next restore.
DROP TRIGGER account_changed;
DROP TRIGGER library_taken;
-- Both made again: not when the household or the library itself is removed, or the whole line would become
-- what the database says. The two below take care of those.
CREATE TRIGGER account_changed
AFTER UPDATE OF role, rating_cap, password_stamp, household_id, pin_stamp ON accounts
WHEN NEW.household_id IS NOT NULL OR OLD.household_id IS NULL
    OR EXISTS (SELECT 1 FROM accounts WHERE id = OLD.household_id) BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.id);
END;
CREATE TRIGGER library_taken AFTER DELETE ON account_libraries
WHEN EXISTS (SELECT 1 FROM libraries WHERE id = OLD.library_id) BEGIN
    INSERT INTO access_now (account_id) VALUES (OLD.account_id);
END;
CREATE TRIGGER library_forgotten AFTER DELETE ON libraries
WHEN EXISTS (SELECT 1 FROM access_record r, json_each(r.libraries) l WHERE l.value = OLD.id) BEGIN
    UPDATE access_record SET libraries =
        (SELECT json_group_array(value ORDER BY value) FROM json_each(access_record.libraries) WHERE value <> OLD.id)
    WHERE EXISTS (SELECT 1 FROM json_each(access_record.libraries) WHERE value = OLD.id);
    UPDATE server SET access_change = access_change + 1;
END;
-- Its own line, by `account_removed`, already counts as the change.
CREATE TRIGGER household_forgotten AFTER DELETE ON accounts WHEN OLD.is_household BEGIN
    UPDATE access_record SET household_id = NULL WHERE household_id = OLD.id;
END;
