-- Why the last try at adding an upload failed, shown until it's tried again
ALTER TABLE upload_sessions ADD COLUMN commit_error TEXT;
