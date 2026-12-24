-- HTTPS at home: runs of jobs that were asked for, and the DNS records this server made. Times are
-- milliseconds since 1970.

-- 1: someone asked for a run that has not begun yet. How an earlier run ends doesn't change that.
ALTER TABLE jobs ADD COLUMN is_wanted INTEGER NOT NULL DEFAULT 0 CHECK (is_wanted IN (0, 1));
-- What the last run went by, such as settings. NULL: the job doesn't say.
ALTER TABLE jobs ADD COLUMN went_by TEXT;

-- The records. It changes no others.
CREATE TABLE dns_records (
    host TEXT NOT NULL, -- the DNS host, as in https.dns_host
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('A', 'AAAA', 'CNAME', 'TXT')),
    content TEXT NOT NULL,
    changed_at INTEGER, -- when we last made it at the DNS host. NULL: written down, but perhaps it never got there
    -- 1: someone else made it and the owner handed it over. It stays until the server runs with this name.
    is_taken_over INTEGER NOT NULL DEFAULT 0 CHECK (is_taken_over IN (0, 1)),
    PRIMARY KEY (host, name, kind, content)
) STRICT;
