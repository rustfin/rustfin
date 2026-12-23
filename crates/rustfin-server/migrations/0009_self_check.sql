-- What the self-check has to remember over a restart. Times are milliseconds since 1970.

CREATE TABLE self_check (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    outside_at INTEGER,                  -- the last visit from outside without HTTPS, written once an hour at most
    releases TEXT NOT NULL DEFAULT '[]', -- what GitHub's last good answer had, as JSON: only versions, dates and kinds
    checked_at INTEGER,                  -- when that answer came
    failing_since INTEGER,               -- the first look for updates that failed after it, or after more than 25 hours without one
    failed_at INTEGER                    -- and the last one
) STRICT;
