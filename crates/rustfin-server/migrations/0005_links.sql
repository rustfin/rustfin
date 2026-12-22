-- Invites and reset links. Triggers end the ones that must not work any more, in the same write as
-- the change that ends them, so no route or command can forget it.
-- Times are milliseconds since 1970.

CREATE TABLE links (
    id TEXT PRIMARY KEY,             -- public, for the list of links
    kind TEXT NOT NULL CHECK (kind IN ('invite', 'reset')),
    token_hash BLOB NOT NULL UNIQUE, -- SHA-256
    -- No references to accounts: a link that ended stays in the list for a while.
    made_by TEXT NOT NULL,
    made_at INTEGER NOT NULL,
    ends_at INTEGER NOT NULL,        -- an open link works until then
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'used', 'cancelled', 'replaced')),
    account_id TEXT,                 -- whose password a reset link sets, or who joined with an invite
    rating_cap INTEGER CHECK (rating_cap BETWEEN 0 AND 18), -- for whoever joins
    CHECK ((account_id IS NOT NULL) = (kind = 'reset' OR state = 'used'))
) STRICT;

-- What whoever joins will reach. A library that is removed goes from here too.
CREATE TABLE link_libraries (
    link_id TEXT NOT NULL REFERENCES links ON DELETE CASCADE,
    library_id TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,
    PRIMARY KEY (link_id, library_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX link_libraries_by_library ON link_libraries (library_id);

CREATE TRIGGER newer_reset_link_ends_older BEFORE INSERT ON links WHEN NEW.kind = 'reset' BEGIN
    UPDATE links SET state = 'replaced' WHERE account_id = NEW.account_id AND state = 'open';
END;

CREATE TRIGGER new_password_ends_reset_links AFTER UPDATE OF password_stamp ON accounts
WHEN NEW.password_stamp IS NOT OLD.password_stamp BEGIN
    UPDATE links SET state = 'cancelled' WHERE account_id = NEW.id AND state = 'open';
END;

-- The three ways to stop being an admin who works.
CREATE TRIGGER demoted_ends_links AFTER UPDATE OF role ON accounts WHEN NEW.role <> 'admin' BEGIN
    UPDATE links SET state = 'cancelled' WHERE made_by = NEW.id AND state = 'open';
END;
CREATE TRIGGER off_ends_links AFTER INSERT ON account_off BEGIN
    UPDATE links SET state = 'cancelled' WHERE made_by = NEW.account_id AND state = 'open';
END;
-- Also the reset links of whoever is removed.
CREATE TRIGGER removed_ends_links AFTER DELETE ON accounts BEGIN
    UPDATE links SET state = 'cancelled' WHERE OLD.id IN (made_by, account_id) AND state = 'open';
END;
