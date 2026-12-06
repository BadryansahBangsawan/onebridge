-- Auto profiles and bench results (PRD §5.16). The tables shipped in 0001; this migration
-- adds the seed flag and the indexes the nightly scheduler and score query need. Add-only.

ALTER TABLE auto_profiles ADD COLUMN seed INTEGER NOT NULL DEFAULT 0
    CHECK (seed IN (0, 1));

-- The four profiles OneBridge ships with. Their capabilities are the JSON object the server
-- stores; `min_context` stays in its own column. `INSERT OR IGNORE` keeps an owner's edit.
INSERT OR IGNORE INTO auto_profiles
    (name, caps_required, min_context, providers_allow, providers_deny, weights, enabled, seed)
VALUES
    ('auto/fast', '{"tools":false,"vision":false,"reasoning":false}', NULL, '[]', '[]',
     '{"success":1.0,"ttft":0.5,"bench":1.0}', 1, 1),
    ('auto/coding', '{"tools":true,"vision":false,"reasoning":false}', NULL, '[]', '[]',
     '{"success":1.0,"ttft":0.2,"bench":1.5}', 1, 1),
    ('auto/vision', '{"tools":false,"vision":true,"reasoning":false}', NULL, '[]', '[]',
     '{"success":1.0,"ttft":0.5,"bench":1.0}', 1, 1),
    ('auto/reasoning', '{"tools":false,"vision":false,"reasoning":true}', NULL, '[]', '[]',
     '{"success":1.0,"ttft":0.2,"bench":1.5}', 1, 1);

CREATE INDEX IF NOT EXISTS bench_runs_model ON bench_runs (provider, model, ts DESC);
