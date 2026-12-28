-- Series: they, their seasons and their episodes are titles too, so that who may see one, its pictures, playing it
-- and everyone's place in it work as for a film. Times are milliseconds since 1970.

ALTER TABLE titles ADD COLUMN kind TEXT NOT NULL DEFAULT 'film' CHECK (kind IN ('film', 'series', 'season', 'episode'));
-- For seasons and episodes. In the same library: one of another library counts as none (`select_titles!`).
ALTER TABLE titles ADD COLUMN series_id TEXT REFERENCES titles ON DELETE CASCADE;
-- For seasons and episodes. 0: the specials. None: videos of the series whose names say no episode
ALTER TABLE titles ADD COLUMN season INTEGER CHECK (season BETWEEN 0 AND 9999);
-- An episode has all three numbers or none. One file can be several episodes, and then these are the first and the last.
ALTER TABLE titles ADD COLUMN episode INTEGER CHECK (episode BETWEEN 0 AND 99999);
ALTER TABLE titles ADD COLUMN last_episode INTEGER CHECK (last_episode BETWEEN episode AND 99999);
ALTER TABLE titles ADD COLUMN last_year INTEGER; -- of a series that has ended
-- The picture of an episode, as the others.
ALTER TABLE titles ADD COLUMN still TEXT;
ALTER TABLE titles ADD COLUMN still_from TEXT;

-- For lists: each has only its own kinds.
DROP INDEX titles_by_name;
CREATE INDEX titles_by_kind ON titles (kind, sort_name, id);
CREATE INDEX titles_on_wall ON titles (sort_name, id) WHERE series_id IS NULL;
CREATE INDEX titles_in_series ON titles (series_id, kind, season, episode, last_episode) WHERE series_id IS NOT NULL;

-- What the name of an episode's file says. `name`, `year` and `tmdb_id` are then those of the series, and `key` is of
-- the episode.
ALTER TABLE files ADD COLUMN season INTEGER CHECK (season BETWEEN 0 AND 9999);
ALTER TABLE files ADD COLUMN episode INTEGER CHECK (episode BETWEEN 0 AND 99999);
ALTER TABLE files ADD COLUMN last_episode INTEGER CHECK (last_episode BETWEEN episode AND 99999);
ALTER TABLE files ADD COLUMN episode_name TEXT;
-- The same for all files of a series. None: a film. `known_key` is then the one that its series has it from.
ALTER TABLE files ADD COLUMN series_key TEXT;

-- When this person last watched it, or marked it so that others come next. The last one in a series says which episode
-- comes next. Not `changed_at`: a short look at an episode that was seen long ago changes that too.
ALTER TABLE progress ADD COLUMN seen_at INTEGER;
