-- Every public model list shows only models that passed the health sweep (PRD §5.6.2).
-- 0009 kept rows that existed before it listed so an upgrade would not empty /v1/models, but
-- on bbserver (2026-12-09, v0.1.14) that kept 55 Command Code models listed with no account to
-- serve them (502 no_active_account) and the first sweep checked almost nothing. A model that
-- never passed is hidden now; one pass lists it again.
UPDATE models SET listed = 0 WHERE health = 'unknown';
