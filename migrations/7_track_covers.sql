-- Own art, only when it differs from the album's
ALTER TABLE tracks ADD COLUMN cover_asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL;

-- Pull art out of every existing track once
INSERT OR IGNORE INTO jobs (kind, dedupe_key, payload)
SELECT 'track_cover', 'track_cover:track:' || id, json_object('kind', 'track_cover', 'track_id', id)
FROM tracks;
