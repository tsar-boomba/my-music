-- Keep old tables around for rollback
ALTER TABLE songs RENAME TO legacy_songs;
ALTER TABLE albums RENAME TO legacy_albums;
ALTER TABLE artists RENAME TO legacy_artists;
ALTER TABLE tags RENAME TO legacy_tags;
ALTER TABLE sources RENAME TO legacy_sources;
ALTER TABLE songs_to_tags RENAME TO legacy_songs_to_tags;
ALTER TABLE songs_to_sources RENAME TO legacy_songs_to_sources;

DROP TRIGGER update_songs;
DROP TRIGGER update_albums;
DROP TRIGGER update_artists;
DROP TRIGGER update_tags;
DROP TRIGGER update_sources;

CREATE TABLE assets (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	storage_backend_name TEXT NOT NULL REFERENCES storage_backends(name),
	path TEXT NOT NULL,
	rev INTEGER NOT NULL DEFAULT 0,
	mime_type TEXT NOT NULL,
	size INTEGER,
	upload_sha256 TEXT,
	codec TEXT,
	container TEXT,
	bitrate INTEGER,
	sample_rate INTEGER,
	bit_depth INTEGER,
	channels INTEGER,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX assets_upload_sha256 ON assets(upload_sha256);

CREATE TABLE artists (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	name TEXT NOT NULL,
	sort_name TEXT,
	link TEXT,
	image_asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX artists_name ON artists(name COLLATE NOCASE);

CREATE TABLE albums (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	title TEXT NOT NULL,
	sort_title TEXT,
	year INTEGER,
	link TEXT,
	cover_asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX albums_title ON albums(title COLLATE NOCASE);

CREATE TABLE album_artists (
	album_id INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
	artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
	position INTEGER NOT NULL DEFAULT 0,
	PRIMARY KEY (album_id, artist_id)
);
CREATE INDEX album_artists_artist ON album_artists(artist_id);

CREATE TABLE tracks (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	title TEXT NOT NULL,
	album_id INTEGER REFERENCES albums(id) ON DELETE SET NULL,
	disc_no INTEGER,
	track_no INTEGER,
	duration_ms INTEGER,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX tracks_album_order ON tracks(album_id, disc_no, track_no);

CREATE TABLE track_artists (
	track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
	artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
	role TEXT NOT NULL DEFAULT 'main',
	position INTEGER NOT NULL DEFAULT 0,
	PRIMARY KEY (track_id, artist_id, role)
);
CREATE INDEX track_artists_artist ON track_artists(artist_id);

CREATE TABLE tags (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	name TEXT NOT NULL UNIQUE,
	background_color TEXT,
	text_color TEXT,
	border_color TEXT,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE track_tags (
	track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
	tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
	PRIMARY KEY (track_id, tag_id)
);
CREATE INDEX track_tags_tag ON track_tags(tag_id);

CREATE TABLE renditions (
	track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
	asset_id INTEGER NOT NULL UNIQUE REFERENCES assets(id) ON DELETE CASCADE,
	kind TEXT NOT NULL,
	bitrate_kbps INTEGER,
	PRIMARY KEY (track_id, asset_id)
);

-- Copy legacy data, keeping song and source ids
INSERT INTO assets (id, storage_backend_name, path, mime_type, created_at, updated_at)
SELECT id, storage_backend_name, path, mime_type, created_at, updated_at FROM legacy_sources;

INSERT INTO artists (name, link, image_asset_id, created_at, updated_at)
SELECT name, link, image_source_id, created_at, updated_at FROM legacy_artists ORDER BY created_at;

INSERT INTO albums (title, link, cover_asset_id, created_at, updated_at)
SELECT title, link, cover_image_source_id, created_at, updated_at FROM legacy_albums ORDER BY created_at;

INSERT INTO tracks (id, title, album_id, created_at, updated_at)
SELECT
	s.id,
	s.title,
	(
		SELECT a.id FROM legacy_songs_to_tags stt
		JOIN albums a ON a.title = stt.tag_id
		WHERE stt.song_id = s.id
		ORDER BY stt.created_at LIMIT 1
	),
	s.created_at,
	s.updated_at
FROM legacy_songs s;

INSERT INTO track_artists (track_id, artist_id, position)
SELECT
	stt.song_id,
	ar.id,
	ROW_NUMBER() OVER (PARTITION BY stt.song_id ORDER BY stt.created_at, stt.rowid) - 1
FROM legacy_songs_to_tags stt
JOIN artists ar ON ar.name = stt.tag_id;

-- Anything that isn't an album or artist stays a tag
INSERT INTO tags (name, background_color, text_color, border_color, created_at, updated_at)
SELECT name, background_color, text_color, border_color, created_at, updated_at
FROM legacy_tags
WHERE name NOT IN (SELECT title FROM legacy_albums)
	AND name NOT IN (SELECT name FROM legacy_artists);

INSERT INTO track_tags (track_id, tag_id)
SELECT stt.song_id, t.id
FROM legacy_songs_to_tags stt
JOIN tags t ON t.name = stt.tag_id;

INSERT INTO renditions (track_id, asset_id, kind)
SELECT song_id, source_id, 'original' FROM legacy_songs_to_sources;

CREATE TRIGGER update_assets AFTER UPDATE ON assets FOR EACH ROW
BEGIN
	UPDATE assets SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;

CREATE TRIGGER update_artists AFTER UPDATE ON artists FOR EACH ROW
BEGIN
	UPDATE artists SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;

CREATE TRIGGER update_albums AFTER UPDATE ON albums FOR EACH ROW
BEGIN
	UPDATE albums SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;

CREATE TRIGGER update_tracks AFTER UPDATE ON tracks FOR EACH ROW
BEGIN
	UPDATE tracks SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;

CREATE TRIGGER update_tags AFTER UPDATE ON tags FOR EACH ROW
BEGIN
	UPDATE tags SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;
