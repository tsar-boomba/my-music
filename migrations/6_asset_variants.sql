-- Resized copies of an image. asset_id = source_asset_id when it's already small enough
CREATE TABLE asset_variants (
	source_asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
	max_px INTEGER NOT NULL,
	asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
	PRIMARY KEY (source_asset_id, max_px)
);
