-- Tracks whether a day was already folded into usage_daily and its request rows pruned.
-- A sealed day can only receive additive deltas (late rows); an open day is recomputed
-- from the rows it still holds. Without this, a day rolled up while open and then pruned
-- would be counted twice.
ALTER TABLE usage_daily ADD COLUMN sealed INTEGER NOT NULL DEFAULT 0 CHECK (sealed IN (0, 1));
