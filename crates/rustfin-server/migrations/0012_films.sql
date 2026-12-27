-- Films: the folders of a library, the films found in them, their files, and how each one is played.
-- Times are milliseconds since 1970.

ALTER TABLE libraries ADD COLUMN kind TEXT NOT NULL DEFAULT 'films' CHECK (kind IN ('films', 'series'));
ALTER TABLE libraries ADD COLUMN looked_at INTEGER; -- when the last look through it ended. None: not yet

-- The server reads nothing outside these: see `open_path` in `titles.rs`.
CREATE TABLE library_folders (
    library_id TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,
    path TEXT NOT NULL, -- the full path, with every link in it followed at the time it was added
    -- Whether an admin of this machine named it. 0 after a restore, when this machine didn't have it before.
    -- Then nothing in it is read, and it counts as offline.
    confirmed INTEGER NOT NULL CHECK (confirmed IN (0, 1)),
    offline_since INTEGER, -- none: it was there at the last look
    PRIMARY KEY (library_id, path)
) STRICT, WITHOUT ROWID;

-- Made again, because nothing ever filled it. A title without files stays for 90 days.
DROP TABLE titles;
CREATE TABLE titles (
    id TEXT PRIMARY KEY,
    library_id TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,
    name TEXT NOT NULL,          -- as people see it
    sort_name TEXT NOT NULL,     -- `sort_name(name, part)` in `titles.rs`: change them together
    search_name TEXT NOT NULL,   -- `fold(name)` in `titles.rs`, and other names it can be found by after it
    -- Some films come in parts, such as CD1 and CD2. Each is a title of its own, and none is ever merged with
    -- another. None: it is whole
    part INTEGER CHECK (part BETWEEN 1 AND 99),
    year INTEGER,
    age_rating INTEGER CHECK (age_rating BETWEEN 0 AND 18), -- none: hidden from everyone with a rating cap
    description TEXT,
    runtime_ms INTEGER,
    key TEXT NOT NULL,           -- of the file that gave it its name
    -- none: not found or not asked yet. unsure: found something, but it may be another film
    match TEXT NOT NULL DEFAULT 'none' CHECK (match IN ('none', 'unsure', 'matched')),
    -- As long as `match` isn't `matched` it is the ID in the names of its files
    tmdb_id INTEGER CHECK (tmdb_id > 0),
    tmdb_at INTEGER,             -- when TMDb was last asked. None: ask now, whatever `match` says
    tmdb_got_at INTEGER,         -- since when the oldest of what is here from TMDb is here: it has to go in time
    rated_for TEXT,              -- the country whose age ratings counted then
    -- The version of each picture, which is part of its address. Letters, digits, - and _. None: no picture
    poster TEXT,
    backdrop TEXT,
    poster_from TEXT,            -- the ID of the file it was taken from. None: it is from TMDb
    backdrop_from TEXT,
    added_at INTEGER NOT NULL,
    missing_since INTEGER,       -- none: at least one of its files is there. Otherwise nobody sees it
    UNIQUE (id, library_id)      -- for `files`
) STRICT;

-- For lists.
CREATE INDEX titles_by_name ON titles (sort_name, id);

CREATE TABLE files (
    id TEXT PRIMARY KEY,
    title_id TEXT,               -- none only for a moment, until `group` in `scan.rs` finds or makes it
    library_id TEXT NOT NULL REFERENCES libraries ON DELETE CASCADE,
    folder TEXT NOT NULL,        -- the path of the library folder it was found in
    path TEXT NOT NULL,          -- the full path. Never open it: `open_path` in `titles.rs` does
    size INTEGER NOT NULL,       -- in bytes
    modified_at INTEGER NOT NULL,
    -- What its name says, read with what was beside it (`names.rs`). `group` in `scan.rs` works with it.
    name TEXT NOT NULL DEFAULT '',
    year INTEGER,
    part INTEGER CHECK (part BETWEEN 1 AND 99),
    tmdb_id INTEGER CHECK (tmdb_id > 0),
    key TEXT NOT NULL DEFAULT '', -- the same for copies of one film. The name, year and part are in it
    -- The key and the ID that what is known about its title is about. None: nothing there is about this file
    known_key TEXT,
    known_id INTEGER,
    fingerprint TEXT,            -- the same after it was moved or renamed. None: the file can't be read
    container TEXT,              -- as ffprobe names it, such as `mov,mp4,m4a,3gp,3g2,mj2` or `matroska,webm`
    duration_ms INTEGER,
    tracks TEXT CHECK (json_valid(tracks)),       -- `Tracks` in `probe.rs`, as JSON
    broken TEXT,                 -- why ffprobe can't read it, as a code. None: it can
    -- Which FFmpeg says so for good (`Ffmpeg::id`). None: the next look asks again, as any other FFmpeg does
    broken_by TEXT,
    keyframes TEXT CHECK (json_valid(keyframes)), -- filled when it is first needed, as JSON
    sound_ms INTEGER,            -- how long the first sound goes on, filled when it is first needed
    missing_since INTEGER,       -- none: it was there at the last look
    -- Not the path alone: a missing file can still be here when its folder went to another library.
    UNIQUE (library_id, path),
    -- Of a title in the same library, also in a backup that someone made: who may see the title may play the file.
    FOREIGN KEY (title_id, library_id) REFERENCES titles (id, library_id) ON DELETE CASCADE
) STRICT;

-- They are of what was in the file when they were found.
CREATE TRIGGER another_file_is_looked_into_again AFTER UPDATE OF size, modified_at ON files
WHEN (OLD.size, OLD.modified_at) <> (NEW.size, NEW.modified_at) BEGIN
    UPDATE files SET keyframes = NULL, sound_ms = NULL WHERE id = NEW.id;
END;

CREATE INDEX files_by_title ON files (title_id);
CREATE INDEX files_by_fingerprint ON files (fingerprint);

-- Made again too, for what is new in it: without titles nobody could start one. One line for each time someone
-- presses play. Whether its pass still works is worked out from the other tables at every use (`playback.rs`).
DROP TABLE playbacks;
CREATE TABLE playbacks (
    id TEXT PRIMARY KEY,
    -- No references: that one of these is gone ends the pass, and the line has to say so.
    session_id TEXT NOT NULL,        -- the sign-in or API key it was started with
    signed_in_by TEXT NOT NULL,      -- whose sign-in that is: a person or a household
    person_id TEXT NOT NULL,         -- who is watching
    title_id TEXT NOT NULL,
    -- Which file is played, and how. They stay the same with a new pass.
    file_id TEXT,
    way TEXT NOT NULL DEFAULT 'as_is' CHECK (way IN ('as_is', 'sound', 'both')),
    reasons TEXT NOT NULL DEFAULT '[]', -- why it is converted, as JSON
    on_chromecast INTEGER NOT NULL CHECK (on_chromecast IN (0, 1)),
    switch_number INTEGER,           -- of the sign-in, when it started. None: an API key
    started_at INTEGER NOT NULL,
    pass_hash BLOB NOT NULL UNIQUE,  -- SHA-256. A new pass takes its place
    pass_made_at INTEGER NOT NULL,
    used_at INTEGER NOT NULL,        -- written at most once a minute
    -- Why it is over, once that is final. The others follow from the times and from the title.
    ended TEXT CHECK (ended IN ('signed_out', 'profile_switched', 'access_lost', 'switched_off', 'stopped',
        'stopped_by_admin', 'conversion_failed', 'disk_full'))
) STRICT;
