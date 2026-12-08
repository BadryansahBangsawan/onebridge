-- Model health from the 2-hourly sweep (PRD §5.6.2): every public model list shows only
-- models whose `listed` flag is set. `health` is `unknown`, `healthy` or `unhealthy`;
-- `health_fails` counts failed sweeps in a row. Models already in the catalog stay listed so an
-- upgrade does not empty `/v1/models` before the first sweep; new rows start hidden.
ALTER TABLE models ADD COLUMN health TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE models ADD COLUMN health_reason TEXT;
ALTER TABLE models ADD COLUMN health_checked_at INTEGER;
ALTER TABLE models ADD COLUMN health_fails INTEGER NOT NULL DEFAULT 0;
ALTER TABLE models ADD COLUMN listed INTEGER NOT NULL DEFAULT 0;
UPDATE models SET listed = 1 WHERE state <> 'gone';
