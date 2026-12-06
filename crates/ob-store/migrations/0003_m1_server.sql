-- M1 server additions (add-only).
-- `provider_instances` gains the dashboard fields the admin contract exposes; `models` are a
-- JSON list for `model_source = static`. Secrets keep the sealed `secret` column.
ALTER TABLE provider_instances ADD COLUMN display TEXT;
ALTER TABLE provider_instances ADD COLUMN models TEXT NOT NULL DEFAULT '[]';

-- Default client prefixes and model aliases (PRD §6.1). Editable rows: source `seed` marks
-- the ones that ship; the dashboard may add `user` rows next to them.
INSERT OR IGNORE INTO aliases (kind, provider, "from", "to", source) VALUES
    ('prefix', NULL, 'gsb', 'gemini', 'seed'),
    ('prefix', NULL, 'fpi', 'freepi', 'seed'),
    ('prefix', NULL, 'fp', 'freepi', 'seed'),
    ('prefix', NULL, 'ofm', 'free', 'seed'),
    ('prefix', NULL, 'cmc', 'commandcode', 'seed'),
    ('model', 'gemini', 'gemini-auto', 'gemini-adapts-to-your-needs', 'seed'),
    ('model', 'freecode', 'deepseek-4.1-flash-10-17', 'free', 'seed');
