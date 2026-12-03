-- Small ids for listens, which repeat them on every row
CREATE TABLE listeners (
	id INTEGER PRIMARY KEY,
	username TEXT NOT NULL UNIQUE REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE
);

-- Stretches of a song heard straight through, until a pause, seek or skip.
-- started_at is unix seconds, position is seconds into the song, heard is how
-- many seconds. Rows sit in listener then time order, no other index needed.
-- No foreign key on track_id: deletes stay fast and stats keep removed songs
CREATE TABLE listens (
	listener_id INTEGER NOT NULL REFERENCES listeners(id) ON DELETE CASCADE,
	started_at INTEGER NOT NULL,
	track_id INTEGER NOT NULL,
	position INTEGER NOT NULL,
	heard INTEGER NOT NULL,
	PRIMARY KEY (listener_id, started_at, track_id)
) STRICT, WITHOUT ROWID;
