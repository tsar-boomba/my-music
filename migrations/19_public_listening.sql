-- What a user plays can be seen by anyone, only once they say so
ALTER TABLE users ADD COLUMN public_listening BOOLEAN NOT NULL DEFAULT FALSE;
