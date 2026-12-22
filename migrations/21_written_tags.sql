-- What write_tags last did to each file, so it can skip ones it'd leave the
-- same without downloading them. Only counts while the file is still that rev
CREATE TABLE written_tags (
	asset_id INTEGER PRIMARY KEY NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
	rev INTEGER NOT NULL,
	-- of the tags and cover
	hash TEXT NOT NULL
);
