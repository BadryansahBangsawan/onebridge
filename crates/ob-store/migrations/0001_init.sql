-- OneBridge schema, migration 0001 (PRD §5.11).
-- Add-only: migrations run in order at open and are never edited once applied.

CREATE TABLE IF NOT EXISTS accounts (
    id            TEXT PRIMARY KEY NOT NULL,
    provider      TEXT NOT NULL,
    name          TEXT NOT NULL,
    identity      TEXT,
    label         TEXT,
    group_name    TEXT,
    plan          TEXT,
    priority      INTEGER NOT NULL DEFAULT 0,
    disabled      INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    status        TEXT NOT NULL DEFAULT 'unknown',
    status_reason TEXT,
    proxy_url     TEXT,
    secret        BLOB NOT NULL,
    meta          TEXT NOT NULL DEFAULT '{}',
    last_used_at  INTEGER,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    UNIQUE (provider, name)
);

CREATE UNIQUE INDEX IF NOT EXISTS accounts_provider_identity
    ON accounts (provider, identity) WHERE identity IS NOT NULL;
CREATE INDEX IF NOT EXISTS accounts_provider ON accounts (provider);

CREATE TABLE IF NOT EXISTS account_models (
    account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    model      TEXT NOT NULL,
    alias      TEXT,
    PRIMARY KEY (account_id, model)
);

CREATE TABLE IF NOT EXISTS quota_buckets (
    account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    bucket     TEXT NOT NULL,
    "group"    TEXT NOT NULL DEFAULT '',
    remaining  REAL NOT NULL DEFAULT 0,
    total      REAL,
    reset_at   INTEGER,
    synthetic  INTEGER NOT NULL DEFAULT 0 CHECK (synthetic IN (0, 1)),
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, bucket, "group")
);

CREATE TABLE IF NOT EXISTS models (
    provider      TEXT NOT NULL,
    id            TEXT NOT NULL,
    display       TEXT,
    context       INTEGER,
    caps          TEXT NOT NULL DEFAULT '{}',
    state         TEXT NOT NULL DEFAULT 'new',
    first_seen_at INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL,
    missed_syncs  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (provider, id)
);

CREATE TABLE IF NOT EXISTS model_overrides (
    provider TEXT NOT NULL,
    id       TEXT NOT NULL,
    display  TEXT,
    context  INTEGER,
    caps     TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (provider, id)
);

CREATE TABLE IF NOT EXISTS aliases (
    kind     TEXT NOT NULL CHECK (kind IN ('model', 'prefix')),
    provider TEXT,
    "from"   TEXT NOT NULL,
    "to"     TEXT NOT NULL,
    source   TEXT NOT NULL DEFAULT 'user' CHECK (source IN ('seed', 'user'))
);

CREATE UNIQUE INDEX IF NOT EXISTS aliases_unique
    ON aliases (kind, COALESCE(provider, ''), "from");

CREATE TABLE IF NOT EXISTS provider_instances (
    id           TEXT PRIMARY KEY NOT NULL,
    kind         TEXT NOT NULL DEFAULT 'openai-compat',
    base_url     TEXT NOT NULL,
    auth_kind    TEXT NOT NULL,
    auth_header  TEXT,
    secret       BLOB,
    headers      TEXT NOT NULL DEFAULT '{}',
    model_source TEXT NOT NULL DEFAULT 'manual',
    mode         TEXT NOT NULL DEFAULT 'passthrough',
    egress       TEXT,
    rpm          INTEGER,
    concurrency  INTEGER,
    disabled     INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1))
);

CREATE TABLE IF NOT EXISTS combos (
    name  TEXT PRIMARY KEY NOT NULL,
    steps TEXT NOT NULL DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS api_keys (
    id           TEXT PRIMARY KEY NOT NULL,
    name         TEXT NOT NULL,
    hash         BLOB NOT NULL,
    scopes       TEXT NOT NULL DEFAULT '[]',
    scope_ref    TEXT,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    revoked_at   INTEGER
);

CREATE TABLE IF NOT EXISTS requests (
    id               TEXT PRIMARY KEY NOT NULL,
    ts               INTEGER NOT NULL,
    key_id           TEXT,
    model            TEXT NOT NULL,
    served_model     TEXT,
    provider         TEXT,
    account_id       TEXT,
    prompt_id        TEXT,
    prompt_version   INTEGER,
    status           INTEGER NOT NULL DEFAULT 0,
    error_code       TEXT,
    ttft_ms          INTEGER,
    duration_ms      INTEGER NOT NULL DEFAULT 0,
    tokens_in        INTEGER NOT NULL DEFAULT 0,
    tokens_out       INTEGER NOT NULL DEFAULT 0,
    tokens_cached    INTEGER NOT NULL DEFAULT 0,
    tokens_reasoning INTEGER NOT NULL DEFAULT 0,
    failovers        INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS requests_ts ON requests (ts);
CREATE INDEX IF NOT EXISTS requests_provider_ts ON requests (provider, ts);

CREATE TABLE IF NOT EXISTS usage_daily (
    day              TEXT NOT NULL,
    provider         TEXT NOT NULL,
    model            TEXT NOT NULL,
    requests         INTEGER NOT NULL DEFAULT 0,
    tokens_in        INTEGER NOT NULL DEFAULT 0,
    tokens_out       INTEGER NOT NULL DEFAULT 0,
    tokens_cached    INTEGER NOT NULL DEFAULT 0,
    tokens_reasoning INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, provider, model)
);

CREATE TABLE IF NOT EXISTS events (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    ts         INTEGER NOT NULL,
    level      TEXT NOT NULL,
    kind       TEXT NOT NULL,
    provider   TEXT,
    account_id TEXT,
    request_id TEXT,
    message    TEXT NOT NULL,
    data       TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS events_ts ON events (ts);

CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY NOT NULL,
    value      TEXT NOT NULL DEFAULT 'null',
    secret     BLOB,
    updated_at INTEGER
);

CREATE TABLE IF NOT EXISTS peers (
    id                  TEXT PRIMARY KEY NOT NULL,
    name                TEXT NOT NULL,
    url                 TEXT NOT NULL,
    admin_key_enc       BLOB,
    cf_client_id_enc    BLOB,
    cf_client_secret_enc BLOB,
    last_seen_at        INTEGER,
    status              TEXT NOT NULL DEFAULT 'unknown'
);

CREATE TABLE IF NOT EXISTS notification_state (
    event_key    TEXT PRIMARY KEY NOT NULL,
    last_sent_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS auto_profiles (
    name            TEXT PRIMARY KEY NOT NULL,
    caps_required   TEXT NOT NULL DEFAULT '[]',
    min_context     INTEGER,
    providers_allow TEXT NOT NULL DEFAULT '[]',
    providers_deny  TEXT NOT NULL DEFAULT '[]',
    weights         TEXT NOT NULL DEFAULT '{}',
    enabled         INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1))
);

CREATE TABLE IF NOT EXISTS bench_runs (
    id       TEXT PRIMARY KEY NOT NULL,
    ts       INTEGER NOT NULL,
    provider TEXT,
    model    TEXT,
    scores   TEXT NOT NULL DEFAULT '{}',
    total    REAL,
    ttft_ms  INTEGER,
    tok_s    REAL,
    tokens   INTEGER,
    error    TEXT
);

CREATE TABLE IF NOT EXISTS system_prompts (
    id          TEXT PRIMARY KEY NOT NULL,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('model', 'combo', 'auto', 'provider')),
    target      TEXT NOT NULL,
    mode        TEXT NOT NULL CHECK (mode IN ('prepend', 'append', 'replace')),
    text        TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    version     INTEGER NOT NULL DEFAULT 1,
    updated_at  INTEGER NOT NULL
);
