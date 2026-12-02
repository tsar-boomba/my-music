-- Opus always decodes at 48kHz, transcodes didn't record it
UPDATE assets SET sample_rate = 48000 WHERE codec = 'opus' AND sample_rate IS NULL;
