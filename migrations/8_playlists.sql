CREATE TABLE playlists (
	id INTEGER PRIMARY KEY,
	username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
	name TEXT NOT NULL,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX playlists_user ON playlists(username);

-- A track can be in a playlist more than once
CREATE TABLE playlist_tracks (
	playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
	position INTEGER NOT NULL,
	track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
	PRIMARY KEY (playlist_id, position)
);
CREATE INDEX playlist_tracks_track ON playlist_tracks(track_id);

CREATE TRIGGER update_playlists AFTER UPDATE ON playlists FOR EACH ROW
BEGIN
	UPDATE playlists SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;

CREATE TABLE plays (
	id INTEGER PRIMARY KEY,
	username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
	track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
	played_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX plays_user ON plays(username, played_at);

-- The old library as it was, in add order, for everyone
INSERT INTO playlists (username, name)
SELECT username, 'good ''ol days' FROM users
WHERE EXISTS (SELECT 1 FROM legacy_songs s JOIN tracks t ON t.id = s.id);

INSERT INTO playlist_tracks (playlist_id, position, track_id)
SELECT p.id, ROW_NUMBER() OVER (PARTITION BY p.id ORDER BY s.created_at, s.id) - 1, s.id
FROM playlists p
JOIN legacy_songs s
JOIN tracks t ON t.id = s.id;
