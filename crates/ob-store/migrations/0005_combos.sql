-- Router data that was only in memory before M3 (PRD §5.9 combo row): a combo's start mode,
-- how many turns one round-robin step serves, and when the owner last changed it. Add-only.
ALTER TABLE combos ADD COLUMN mode TEXT NOT NULL DEFAULT 'fallback'
    CHECK (mode IN ('fallback', 'round-robin'));
ALTER TABLE combos ADD COLUMN stickiness INTEGER NOT NULL DEFAULT 1;
ALTER TABLE combos ADD COLUMN updated_at INTEGER;
