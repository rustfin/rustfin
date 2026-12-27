-- The newest outside check: a one-time link that shows whether the server is reached from outside. Times are
-- milliseconds since 1970.

CREATE TABLE outside_check (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1), -- a new check takes the old one's place
    token_hash BLOB NOT NULL,  -- SHA-256
    ends_at INTEGER NOT NULL,
    tried_at INTEGER,          -- the last try that didn't count, and where it came from
    tried_from TEXT CHECK (tried_from IN ('home', 'not_sure')),
    passed_at INTEGER,         -- used up
    passed_over TEXT CHECK (passed_over IN ('ipv4', 'ipv6')),
    CHECK ((tried_at IS NULL) = (tried_from IS NULL)),
    CHECK ((passed_at IS NULL) = (passed_over IS NULL))
) STRICT;
