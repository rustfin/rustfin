-- Carrying on with a film, the subtitle files beside films, and which sound is heard.
-- Times are milliseconds since 1970.

-- Where someone is in a film. `save` in `progress.rs` says which places count.
CREATE TABLE progress (
    account_id TEXT NOT NULL REFERENCES accounts ON DELETE CASCADE,
    title_id TEXT NOT NULL REFERENCES titles ON DELETE CASCADE,
    position_ms INTEGER NOT NULL CHECK (position_ms >= 0), -- 0: not started, or watched to the end
    is_watched INTEGER NOT NULL CHECK (is_watched IN (0, 1)),
    changed_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, title_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX progress_by_title ON progress (title_id);

-- Subtitles beside a film. Those in its own file are in `files.tracks`.
CREATE TABLE subtitle_files (
    id TEXT PRIMARY KEY,
    file_id TEXT NOT NULL REFERENCES files ON DELETE CASCADE,
    path TEXT NOT NULL,          -- the full path. Opened only as `files.path` is
    size INTEGER NOT NULL,       -- in bytes
    modified_at INTEGER NOT NULL,
    language TEXT,               -- as `languages.rs` writes it. None: unknown
    title TEXT,
    is_forced INTEGER NOT NULL CHECK (is_forced IN (0, 1)),
    is_for_deaf INTEGER NOT NULL CHECK (is_for_deaf IN (0, 1)),
    UNIQUE (file_id, path)
) STRICT;

-- One from before doesn't say which sound is heard. Whoever is watching presses play again.
DELETE FROM playbacks;
ALTER TABLE playbacks ADD COLUMN sound INTEGER;       -- the number of the stream that is heard. None: the film has no sound
ALTER TABLE playbacks ADD COLUMN position_ms INTEGER; -- the last place that was reported. Before that, where it began
ALTER TABLE playbacks ADD COLUMN reported_at INTEGER; -- when that was, see `save_place` in `playback.rs`. None: none was yet

-- Every file is looked into again: which sound is a commentary, for one, wasn't written down before. And a sound that
-- begins late has to be converted, which `sound_ms` doesn't say yet.
UPDATE files SET fingerprint = NULL, sound_ms = NULL;
