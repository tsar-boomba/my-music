-- Downloads from storage per day, by who asked
CREATE TABLE storage_reads (
    day TEXT NOT NULL,
    -- server, or client for presigned urls
    source TEXT NOT NULL,
    caller TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0,
    bytes INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, source, caller)
) WITHOUT ROWID;
