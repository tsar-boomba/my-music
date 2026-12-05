-- Measured once per track, EBU R128, for leveling playback
ALTER TABLE tracks ADD COLUMN loudness_lufs REAL;
ALTER TABLE tracks ADD COLUMN peak_dbfs REAL;
