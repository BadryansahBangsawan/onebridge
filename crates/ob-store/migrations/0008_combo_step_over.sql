-- Combo step-over conditions (dashboard v3 contract A1): which pre-commit failure classes let
-- the walk continue on the next step. Add-only; the default keeps today's behaviour.
ALTER TABLE combos ADD COLUMN step_over TEXT NOT NULL
    DEFAULT '["quota","rate_limit","capacity","server_error"]';
