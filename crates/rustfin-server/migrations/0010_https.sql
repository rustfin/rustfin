-- The DNS records this server made. It changes no others. Times are milliseconds since 1970.

CREATE TABLE dns_records (
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('A', 'AAAA', 'CNAME', 'TXT')),
    content TEXT NOT NULL,
    changed_at INTEGER, -- when it was last changed at the DNS host. NULL: written down, but perhaps it never got there
    PRIMARY KEY (name, kind, content)
) STRICT;
