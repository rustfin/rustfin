-- Titles, what is being played and its video passes, and what each device can play.
-- Times are milliseconds since 1970.

-- Only what playing one needs. Nothing fills it yet: finding videos comes later.
CREATE TABLE titles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    library_id TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,
    age_rating INTEGER CHECK (age_rating BETWEEN 0 AND 18), -- none: nobody with a rating cap may watch it
    file TEXT NOT NULL                                      -- the full path
) STRICT;

CREATE INDEX titles_by_library ON titles (library_id);

-- One line for each time someone presses play. Whether its pass still works is worked out from the
-- other tables at every use (`playback.rs`).
CREATE TABLE playbacks (
    id TEXT PRIMARY KEY,
    -- No references: that one of these is gone ends the pass, and the line has to say so.
    session_id TEXT NOT NULL,        -- the sign-in or API key it was started with
    signed_in_by TEXT NOT NULL,      -- whose sign-in that is: a person or a household
    person_id TEXT NOT NULL,         -- who is watching
    title_id TEXT NOT NULL,
    on_chromecast INTEGER NOT NULL CHECK (on_chromecast IN (0, 1)),
    switch_number INTEGER,           -- of the sign-in, when it started. None: an API key
    started_at INTEGER NOT NULL,
    pass_hash BLOB NOT NULL UNIQUE,  -- SHA-256. A new pass takes its place
    pass_made_at INTEGER NOT NULL,
    used_at INTEGER NOT NULL,        -- written at most once a minute
    -- Why it is over, once that is final. Silence and the time limit aren't, and follow from the times.
    ended TEXT CHECK (ended IN ('signed_out', 'profile_switched', 'access_lost', 'switched_off', 'stopped', 'stopped_by_admin'))
) STRICT;

-- The reason goes when the account is switched on again, and what it ended must stay ended.
CREATE TRIGGER switched_on_keeps_playbacks_ended BEFORE DELETE ON account_off BEGIN
    UPDATE playbacks SET ended = 'switched_off'
    WHERE OLD.account_id IN (person_id, signed_in_by) AND ended IS NULL;
END;

-- What the device said it can play, as JSON.
ALTER TABLE sessions ADD COLUMN abilities TEXT;
