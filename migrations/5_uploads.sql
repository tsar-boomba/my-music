CREATE TABLE upload_sessions (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- status: waiting | downloading | ready | duplicate | error
CREATE TABLE upload_files (
	id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
	session_id INTEGER NOT NULL REFERENCES upload_sessions(id) ON DELETE CASCADE,
	name TEXT NOT NULL,
	size INTEGER,
	mime_type TEXT,
	sha256 TEXT,
	yt_url TEXT,
	status TEXT NOT NULL DEFAULT 'waiting',
	error TEXT,
	duplicate_of_track_id INTEGER,
	meta TEXT,
	created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
	updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX upload_files_session ON upload_files(session_id);

CREATE TRIGGER update_upload_sessions AFTER UPDATE ON upload_sessions FOR EACH ROW
BEGIN
	UPDATE upload_sessions SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;

CREATE TRIGGER update_upload_files AFTER UPDATE ON upload_files FOR EACH ROW
BEGIN
	UPDATE upload_files SET updated_at = CURRENT_TIMESTAMP WHERE id = OLD.id;
END;
