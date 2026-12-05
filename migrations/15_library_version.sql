-- Bumped by any change /library shows, so it can serve a cached copy until then
CREATE TABLE library_version (
	id INTEGER PRIMARY KEY CHECK (id = 0),
	version INTEGER NOT NULL
);
INSERT INTO library_version (id, version) VALUES (0, 0);

CREATE TRIGGER library_version_tracks_insert AFTER INSERT ON tracks BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_tracks_update AFTER UPDATE ON tracks BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_tracks_delete AFTER DELETE ON tracks BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_albums_insert AFTER INSERT ON albums BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_albums_update AFTER UPDATE ON albums BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_albums_delete AFTER DELETE ON albums BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_artists_insert AFTER INSERT ON artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_artists_update AFTER UPDATE ON artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_artists_delete AFTER DELETE ON artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_tags_insert AFTER INSERT ON tags BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_tags_update AFTER UPDATE ON tags BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_tags_delete AFTER DELETE ON tags BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_assets_insert AFTER INSERT ON assets BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_assets_update AFTER UPDATE ON assets BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_assets_delete AFTER DELETE ON assets BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_renditions_insert AFTER INSERT ON renditions BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_renditions_update AFTER UPDATE ON renditions BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_renditions_delete AFTER DELETE ON renditions BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_track_artists_insert AFTER INSERT ON track_artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_track_artists_update AFTER UPDATE ON track_artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_track_artists_delete AFTER DELETE ON track_artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_album_artists_insert AFTER INSERT ON album_artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_album_artists_update AFTER UPDATE ON album_artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_album_artists_delete AFTER DELETE ON album_artists BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_track_tags_insert AFTER INSERT ON track_tags BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_track_tags_update AFTER UPDATE ON track_tags BEGIN UPDATE library_version SET version = version + 1; END;
CREATE TRIGGER library_version_track_tags_delete AFTER DELETE ON track_tags BEGIN UPDATE library_version SET version = version + 1; END;
