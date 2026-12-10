-- Per-key model access (spec docs/specs/key-model-access.md, copied from 9router's key
-- allowlist). A JSON array of model patterns; '[]' allows every model, as before. Expand-only:
-- the previous binary selects and inserts named columns, so it keeps working on this schema.
ALTER TABLE api_keys ADD COLUMN allowed_models TEXT NOT NULL DEFAULT '[]';
