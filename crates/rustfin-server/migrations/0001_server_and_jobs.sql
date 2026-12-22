-- This server's own ID, and when each scheduled job last ran. Times are milliseconds since 1970.

CREATE TABLE server (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1),
    id TEXT NOT NULL
) STRICT;

CREATE TABLE jobs (
    name TEXT PRIMARY KEY,
    finished_at INTEGER,
    failed_at INTEGER,
    failures INTEGER NOT NULL DEFAULT 0, -- in a row, since the last finished run
    error TEXT                           -- of the last failure
) STRICT;
