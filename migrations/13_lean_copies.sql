-- Songs without tags or art in front of the audio, streamed so they start
-- sooner. The complete files stay for export and the radio.
-- asset_id is NULL when a copy wouldn't be much smaller. When the complete
-- file goes, source_asset_id goes NULL and the copy is cleaned up on startup
CREATE TABLE lean_copies (
	source_asset_id INTEGER UNIQUE REFERENCES assets(id) ON DELETE SET NULL,
	asset_id INTEGER REFERENCES assets(id) ON DELETE CASCADE
);
