-- The catalog model id the router chose (provider-local, e.g. `kilo-auto/free`), so per-model
-- stats work for `auto/*`, combos and prefixed ids, whose `model` column holds what the client asked for.
ALTER TABLE requests ADD COLUMN routed_model TEXT;
