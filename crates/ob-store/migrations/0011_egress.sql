-- Egress routes (v0.1.21 feature 4): expand only. New tables and one new column; nothing is
-- renamed or dropped, so the previous binary keeps reading accounts.proxy_url and the
-- `egress`/`egress.<provider>` settings while this version migrates them into rows.
CREATE TABLE egress_routes (
    id           TEXT PRIMARY KEY NOT NULL,
    name         TEXT NOT NULL,
    -- `direct` | `tunnel` | `proxy`
    kind         TEXT NOT NULL,
    -- `builtin` | `setting` | `env` | `account`
    source       TEXT NOT NULL,
    -- AES-256-GCM, associated data `egress:<id>`; NULL for a direct route.
    proxy_sealed BLOB,
    created_at   INTEGER NOT NULL
);

-- One route per provider. `source = env` rows are read-only: the daemon owns the URL.
CREATE TABLE egress_assignments (
    provider TEXT PRIMARY KEY NOT NULL,
    route_id TEXT NOT NULL,
    source   TEXT NOT NULL
);

CREATE TABLE egress_tunnels (
    id          TEXT PRIMARY KEY NOT NULL,
    -- `share` (ssh -R, lend this host's IP) | `use` (ssh -D, use the peer's IP)
    mode        TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 0,
    ssh_host    TEXT NOT NULL DEFAULT '',
    remote_port INTEGER,
    local_port  INTEGER,
    -- The route a `use` tunnel exposes; NULL for `share`.
    route_id    TEXT,
    created_at  INTEGER NOT NULL
);

ALTER TABLE accounts ADD COLUMN egress_route TEXT;

INSERT OR IGNORE INTO egress_routes (id, name, kind, source, created_at)
    VALUES ('direct', 'Direct', 'direct', 'builtin', 0);
