-- Accounts, libraries, signed-in devices and activity, and the access record that follows them.
-- IDs are 128 random bits in hex, so none is ever used twice. Times are milliseconds since 1970.

CREATE TABLE accounts (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    name_key TEXT NOT NULL UNIQUE, -- the name without upper case, to find it by
    role TEXT NOT NULL CHECK (role IN ('admin', 'regular')),
    rating_cap INTEGER CHECK (rating_cap BETWEEN 0 AND 18),
    password_hash TEXT,
    password_stamp TEXT,           -- random, new with each new password
    password_meets TEXT CHECK (password_meets IN ('admin', 'regular')), -- the strictest rule it met when last typed
    CHECK (role = 'regular' OR rating_cap IS NULL),
    CHECK ((password_hash IS NULL) = (password_stamp IS NULL))
) STRICT;

-- Why an account is off. It works only without a row here.
CREATE TABLE account_off (
    account_id TEXT NOT NULL REFERENCES accounts ON DELETE CASCADE,
    reason TEXT NOT NULL CHECK (reason IN ('switched_off', 'needs_password', 'restore_review')),
    PRIMARY KEY (account_id, reason)
) STRICT, WITHOUT ROWID;

CREATE TABLE libraries (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL
) STRICT;

-- For regular accounts only: an admin reaches every library.
CREATE TABLE account_libraries (
    account_id TEXT NOT NULL REFERENCES accounts ON DELETE CASCADE,
    library_id TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,
    PRIMARY KEY (account_id, library_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX account_libraries_by_library ON account_libraries (library_id);

CREATE TABLE sessions (
    id TEXT PRIMARY KEY,             -- public, for the list of devices
    account_id TEXT NOT NULL REFERENCES accounts ON DELETE CASCADE,
    token_hash BLOB NOT NULL UNIQUE, -- SHA-256
    device TEXT NOT NULL,
    network TEXT NOT NULL,           -- where it was last used, as the limit on wrong passwords counts it
    created_at INTEGER NOT NULL,
    used_at INTEGER NOT NULL,        -- written at most once an hour
    confirmed_at INTEGER NOT NULL    -- when the password was last typed on this device
) STRICT;

CREATE INDEX sessions_by_account ON sessions (account_id);

-- Switching an account on again must not bring its old sign-ins back.
CREATE TRIGGER off_signs_out AFTER INSERT ON account_off BEGIN
    DELETE FROM sessions WHERE account_id = NEW.account_id;
END;

-- No references: what someone did stays when they are removed.
CREATE TABLE activity (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    what TEXT NOT NULL,
    subject_id TEXT,   -- the account or library it is about
    subject_name TEXT,
    by_id TEXT,        -- none: a refused sign-in, or a command on the server's machine
    by_name TEXT,
    address TEXT
) STRICT;

-- Anyone can add a line by failing to sign in, so the table must not grow for ever.
CREATE TRIGGER activity_forgets AFTER INSERT ON activity BEGIN
    DELETE FROM activity WHERE id <= NEW.id - 100000;
END;

-- The access record: what each account may do now, and a number that goes up with every change.
-- Triggers write it, so no change to the tables above can leave it behind.
ALTER TABLE server ADD COLUMN access_change INTEGER NOT NULL DEFAULT 0;

CREATE TABLE access_record (
    account_id TEXT PRIMARY KEY,
    off TEXT NOT NULL,       -- the reasons, as a JSON list
    role TEXT NOT NULL,
    libraries TEXT NOT NULL, -- IDs, as a JSON list; empty for an admin
    rating_cap INTEGER,
    password_stamp TEXT
) STRICT;

CREATE VIEW access_now AS SELECT
    id AS account_id,
    (SELECT json_group_array(reason ORDER BY reason) FROM account_off WHERE account_id = accounts.id) AS off,
    role,
    (SELECT json_group_array(library_id ORDER BY library_id) FROM account_libraries WHERE account_id = accounts.id) AS libraries,
    rating_cap,
    password_stamp
FROM accounts;

-- What every trigger below does: write one account's line again.
CREATE TRIGGER access_changed INSTEAD OF INSERT ON access_now BEGIN
    DELETE FROM access_record WHERE account_id = NEW.account_id;
    INSERT INTO access_record SELECT * FROM access_now WHERE account_id = NEW.account_id;
    UPDATE server SET access_change = access_change + 1;
END;

CREATE TRIGGER account_added AFTER INSERT ON accounts BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.id);
END;
CREATE TRIGGER account_changed AFTER UPDATE OF role, rating_cap, password_stamp ON accounts BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.id);
END;
CREATE TRIGGER account_removed AFTER DELETE ON accounts BEGIN
    INSERT INTO access_now (account_id) VALUES (OLD.id);
END;
CREATE TRIGGER reason_added AFTER INSERT ON account_off BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.account_id);
END;
CREATE TRIGGER reason_removed AFTER DELETE ON account_off BEGIN
    INSERT INTO access_now (account_id) VALUES (OLD.account_id);
END;
CREATE TRIGGER library_given AFTER INSERT ON account_libraries BEGIN
    INSERT INTO access_now (account_id) VALUES (NEW.account_id);
END;
CREATE TRIGGER library_taken AFTER DELETE ON account_libraries BEGIN
    INSERT INTO access_now (account_id) VALUES (OLD.account_id);
END;
