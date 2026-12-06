-- The MusicBrainz release a CD was imported from, so its other discs join it
ALTER TABLE albums ADD COLUMN musicbrainz_release_id TEXT;
CREATE INDEX albums_musicbrainz_release_id ON albums (musicbrainz_release_id);
