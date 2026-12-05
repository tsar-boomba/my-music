-- Unix seconds. Cookies issued before signed_out_at, in ms, no longer sign in
ALTER TABLE users ADD COLUMN last_login_at INTEGER;
ALTER TABLE users ADD COLUMN last_seen_at INTEGER;
ALTER TABLE users ADD COLUMN signed_out_at INTEGER NOT NULL DEFAULT 0;

-- Being seen isn't a change to the user
DROP TRIGGER update_users;
CREATE TRIGGER update_users
AFTER UPDATE OF username, hashed_pass, admin ON users
FOR EACH ROW
BEGIN
    UPDATE users
    SET updated_at = CURRENT_TIMESTAMP
    WHERE username = OLD.username;
END;
