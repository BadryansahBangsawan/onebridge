-- Free-lane probe results (PRD §5.6.1, §5.10): the provider keeps hidden state in memory,
-- this table lets the dashboard and a later job show why a model was hidden and when it was
-- last checked. Add-only.
CREATE TABLE IF NOT EXISTS probe_reports (
    provider   TEXT NOT NULL,
    model      TEXT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('available', 'unavailable', 'unknown')),
    detail     TEXT,
    checked_at INTEGER NOT NULL,
    PRIMARY KEY (provider, model)
);
