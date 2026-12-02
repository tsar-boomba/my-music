-- Server settings changed from the ui, one json row
CREATE TABLE settings (
	id INTEGER PRIMARY KEY CHECK (id = 1),
	value TEXT NOT NULL
);
