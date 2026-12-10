-- Merging or deleting a custom provider left its catalog behind until v0.1.27 (owner report
-- 2026-12-10: Models tabs fp1..fp5 after merging them into one provider). Data-only: catalog
-- and probe rows whose provider is neither a built-in (the five in this release) nor a stored
-- instance go. Model overrides (the user's own) and history stay. The previous binary still
-- starts against this schema.
DELETE FROM models
    WHERE provider NOT IN ('gemini', 'freepi', 'free', 'commandcode', 'antigravity')
      AND provider NOT IN (SELECT id FROM provider_instances);
DELETE FROM probe_reports
    WHERE provider NOT IN ('gemini', 'freepi', 'free', 'commandcode', 'antigravity')
      AND provider NOT IN (SELECT id FROM provider_instances);
