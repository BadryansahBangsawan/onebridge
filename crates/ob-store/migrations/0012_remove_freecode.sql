-- FreeCode was removed from the build (owner decision 2026-12-10: the upstream refused
-- inference from the server's IP; 0 of 3 requests succeeded in 3 days). Data-only: no table or
-- column changes, so the previous binary still starts against this schema. Configuration and
-- catalog rows go; history (requests, events, usage_daily, bench_runs) stays. Deleting the
-- accounts cascades only into account_models and quota_buckets (their foreign keys); no
-- history table references accounts.
DELETE FROM accounts WHERE provider = 'freecode';
DELETE FROM models WHERE provider = 'freecode';
DELETE FROM model_overrides WHERE provider = 'freecode';
DELETE FROM aliases
    WHERE provider = 'freecode' OR "to" = 'freecode' OR "to" LIKE 'freecode/%';
DELETE FROM provider_instances WHERE id = 'freecode' OR kind = 'freecode';
DELETE FROM probe_reports WHERE provider = 'freecode';
DELETE FROM egress_assignments WHERE provider = 'freecode';
DELETE FROM settings WHERE key LIKE 'provider.freecode.%' OR key = 'egress.freecode';
DELETE FROM system_prompts WHERE target_kind = 'provider' AND target = 'freecode';
