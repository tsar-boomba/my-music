-- Links anyone can open, each to one song, album or playlist. Times are unix
-- seconds, permanent ones don't expire
CREATE TABLE shares (
	token TEXT PRIMARY KEY NOT NULL,
	username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
	track_id INTEGER REFERENCES tracks(id) ON DELETE CASCADE,
	album_id INTEGER REFERENCES albums(id) ON DELETE CASCADE,
	playlist_id INTEGER REFERENCES playlists(id) ON DELETE CASCADE,
	created_at INTEGER NOT NULL DEFAULT (unixepoch()),
	expires_at INTEGER,
	CHECK ((track_id IS NOT NULL) + (album_id IS NOT NULL) + (playlist_id IS NOT NULL) = 1)
) STRICT, WITHOUT ROWID;
CREATE INDEX shares_username ON shares(username);

CREATE VIEW live_shares AS
SELECT * FROM shares WHERE expires_at IS NULL OR expires_at > unixepoch();

-- Every song a link opens right now, the only thing that says what it may play
CREATE VIEW share_tracks AS
SELECT token, track_id, 0 AS position FROM live_shares WHERE track_id IS NOT NULL
UNION ALL
SELECT s.token, t.id, 0 FROM live_shares s JOIN tracks t ON t.album_id = s.album_id
UNION ALL
SELECT s.token, p.track_id, p.position FROM live_shares s JOIN playlist_tracks p ON p.playlist_id = s.playlist_id;
