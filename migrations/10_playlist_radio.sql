-- Off by default, a station is public to anyone on the relay
ALTER TABLE playlists ADD COLUMN radio BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE playlists ADD COLUMN radio_shuffle BOOLEAN NOT NULL DEFAULT FALSE;
