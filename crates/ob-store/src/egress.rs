//! Egress routes, provider assignments and supervised tunnels (v0.1.21 feature 4).
//!
//! Expand-only: every route lives in a new table and `accounts.egress_route` is a new column,
//! so the previous binary keeps reading `accounts.proxy_url` and the legacy `egress` settings.
//! Route proxy URLs are sealed with the row id as associated data and never serialized.

use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{Result, Store, StoreError, db, random_text};

/// Settings key recording that the one-time legacy egress migration ran.
const MIGRATED_KEY: &str = "egress.migrated";

/// Effective proxy of a non-direct route that has no usable URL. It is not a valid proxy
/// scheme, so a provider fails the request instead of silently going direct.
pub const MISSING_ROUTE_PROXY: &str = "egress-missing://route";

/// One egress route with its unsealed URL. The URL never leaves the process as JSON; the
/// server exposes only a hint.
#[derive(Clone)]
pub struct EgressRouteRow {
    pub id: String,
    pub name: String,
    /// `direct` | `tunnel` | `proxy`.
    pub kind: String,
    /// `builtin` | `setting` | `env` | `account`.
    pub source: String,
    pub proxy_url: Option<String>,
    pub created_at_ms: i64,
}

impl std::fmt::Debug for EgressRouteRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EgressRouteRow")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("source", &self.source)
            .field("proxy_url", &self.proxy_url.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// One provider → route row. `source = env` rows are owned by the daemon and are read-only.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EgressAssignmentRow {
    pub provider: String,
    pub route_id: String,
    pub source: String,
}

/// How many accounts fall through to a route through one provider.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EgressUsageRow {
    pub provider: String,
    pub accounts: i64,
}

/// One supervised SSH tunnel, as the admin API and the supervisor see it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EgressTunnelRow {
    pub id: String,
    /// `share` (ssh -R) or `use` (ssh -D).
    pub mode: String,
    pub enabled: bool,
    pub ssh_host: String,
    pub remote_port: Option<u16>,
    pub local_port: Option<u16>,
    pub route_id: Option<String>,
}

impl Store {
    // --- routes -----------------------------------------------------------------------

    pub fn egress_routes(&self) -> Result<Vec<EgressRouteRow>> {
        let sealer = &self.inner.sealer;
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, kind, source, proxy_sealed, created_at
                 FROM egress_routes ORDER BY created_at, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<Vec<u8>>>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, name, kind, source, sealed, created_at) = row?;
                let proxy_url = sealed
                    .map(|sealed| sealer.open(&format!("egress:{id}"), &sealed))
                    .transpose()?
                    .and_then(|secret| secret.expose_str().map(str::to_string));
                out.push(EgressRouteRow {
                    id,
                    name,
                    kind,
                    source,
                    proxy_url,
                    created_at_ms: created_at,
                });
            }
            Ok(out)
        })
    }

    pub fn egress_route(&self, id: &str) -> Result<EgressRouteRow> {
        self.egress_routes()?
            .into_iter()
            .find(|route| route.id == id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))
    }

    /// Creates a route and returns it. `proxy_url` is sealed under the new row id.
    pub fn create_egress_route(
        &self,
        name: &str,
        kind: &str,
        proxy_url: Option<&str>,
    ) -> Result<EgressRouteRow> {
        let id = format!("r_{}", random_text(9));
        let name = name.to_string();
        let kind = kind.to_string();
        let source = "setting".to_string();
        let proxy = proxy_url.map(str::to_string);
        self.upsert_route(&id, &name, &kind, &source, proxy.as_deref())?;
        self.egress_route(&id)
    }

    /// Setting-source route for a provider's legacy `egress` setting. Keeps the id stable so
    /// the migration stays idempotent.
    pub fn upsert_setting_egress(
        &self,
        provider: &str,
        name: &str,
        proxy_url: &str,
    ) -> Result<String> {
        let id = format!("setting:{provider}");
        self.upsert_route(&id, name, "proxy", "setting", Some(proxy_url))?;
        Ok(id)
    }

    /// Env-source route. The daemon owns it: the admin API must reject edits and deletes.
    pub fn sync_env_egress(&self, provider: &str, proxy_url: &str) -> Result<String> {
        let id = format!("env:{provider}");
        self.upsert_route(
            &id,
            &format!("{provider} (environment)"),
            "proxy",
            "env",
            Some(proxy_url),
        )?;
        self.set_egress_assignment(provider, &id, "env")?;
        Ok(id)
    }

    /// Drops env-owned rows for providers whose variable is no longer set at start, so the
    /// provider falls back to its setting or direct. A route still named by an account
    /// override is kept; only its env assignment goes.
    pub fn remove_stale_env_egress(&self, keep: &[String]) -> Result<usize> {
        let keep: Vec<String> = keep.to_vec();
        self.write(move |conn| {
            let mut removed = 0usize;
            let assignments: Vec<(String, String)> = {
                let mut stmt = conn.prepare(
                    "SELECT provider, route_id FROM egress_assignments WHERE source = 'env'",
                )?;
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (provider, route_id) in assignments {
                if keep.contains(&provider) {
                    continue;
                }
                removed += conn.execute(
                    "DELETE FROM egress_assignments
                     WHERE provider = ?1 AND route_id = ?2 AND source = 'env'",
                    params![provider, route_id],
                )?;
            }
            let routes: Vec<String> = {
                let mut stmt = conn.prepare("SELECT id FROM egress_routes WHERE source = 'env'")?;
                stmt.query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for id in routes {
                let provider = id.strip_prefix("env:").unwrap_or("").to_string();
                if keep.contains(&provider) {
                    continue;
                }
                let referenced: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM egress_assignments WHERE route_id = ?1
                         UNION ALL SELECT 1 FROM accounts WHERE egress_route = ?1
                         UNION ALL SELECT 1 FROM egress_tunnels WHERE route_id = ?1
                         LIMIT 1",
                        [&id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if referenced.is_none() {
                    removed += conn.execute(
                        "DELETE FROM egress_routes WHERE id = ?1 AND source = 'env'",
                        [&id],
                    )?;
                }
            }
            Ok(removed)
        })
    }

    pub fn update_egress_route(
        &self,
        id: &str,
        name: Option<&str>,
        proxy_url: Option<Option<String>>,
    ) -> Result<()> {
        let id = id.to_string();
        let name = name.map(str::to_string);
        let proxy = proxy_url;
        let sealer = Arc::clone(&self.inner.sealer);
        self.write(move |conn| {
            let source: String = conn
                .query_row(
                    "SELECT source FROM egress_routes WHERE id = ?1",
                    [&id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            if source == "env" || source == "builtin" {
                return Err(StoreError::Conflict(
                    "an environment or built-in route is read-only".into(),
                ));
            }
            let sealed = match &proxy {
                Some(Some(url)) => Some(sealer.seal(&format!("egress:{id}"), url.as_bytes())?),
                Some(None) => None,
                None => None,
            };
            let changed = conn.execute(
                "UPDATE egress_routes SET
                    name = COALESCE(?1, name),
                    proxy_sealed = CASE WHEN ?2 THEN ?3 ELSE proxy_sealed END
                 WHERE id = ?4",
                params![name, proxy.is_some(), sealed, id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            Ok(())
        })
    }

    /// Deletes a route unless the direct route or anything still uses it.
    pub fn delete_egress_route(&self, id: &str) -> Result<()> {
        if id == "direct" {
            return Err(StoreError::Conflict(
                "the direct route cannot be deleted".into(),
            ));
        }
        let id = id.to_string();
        self.write(move |conn| {
            let source: String = conn
                .query_row(
                    "SELECT source FROM egress_routes WHERE id = ?1",
                    [&id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            if source == "env" || source == "builtin" {
                return Err(StoreError::Conflict(
                    "an environment or built-in route is read-only".into(),
                ));
            }
            if let Some(provider) = conn
                .query_row(
                    "SELECT provider FROM egress_assignments WHERE route_id = ?1 LIMIT 1",
                    [&id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                return Err(StoreError::Conflict(format!(
                    "route is assigned to provider `{provider}`"
                )));
            }
            if conn
                .query_row(
                    "SELECT 1 FROM accounts WHERE egress_route = ?1 LIMIT 1",
                    [&id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .is_some()
            {
                return Err(StoreError::Conflict(
                    "route is used by an account override".into(),
                ));
            }
            if conn
                .query_row(
                    "SELECT 1 FROM egress_tunnels WHERE route_id = ?1 LIMIT 1",
                    [&id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .is_some()
            {
                return Err(StoreError::Conflict("route is used by a tunnel".into()));
            }
            conn.execute("DELETE FROM egress_routes WHERE id = ?1", [&id])?;
            Ok(())
        })
    }

    /// `used_by` for one route: the provider it is assigned to, with the number of that
    /// provider's accounts that inherit it, plus every account override pointing at it.
    pub fn egress_route_usage(&self, route_id: &str) -> Result<Vec<EgressUsageRow>> {
        let route_id = route_id.to_string();
        self.inner.readers.with(|conn| {
            let mut usage: Vec<EgressUsageRow> = Vec::new();
            let mut add = |provider: String, accounts: i64| match usage
                .iter_mut()
                .find(|row| row.provider == provider)
            {
                Some(row) => row.accounts += accounts,
                None => usage.push(EgressUsageRow { provider, accounts }),
            };
            let mut stmt = conn.prepare(
                "SELECT a.provider,
                        (SELECT COUNT(*) FROM accounts c
                          WHERE c.provider = a.provider AND c.egress_route IS NULL)
                 FROM egress_assignments a WHERE a.route_id = ?1",
            )?;
            let rows = stmt.query_map([&route_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (provider, accounts) = row?;
                add(provider, accounts);
            }
            let mut stmt = conn.prepare(
                "SELECT provider, COUNT(*) FROM accounts
                 WHERE egress_route = ?1 GROUP BY provider",
            )?;
            let rows = stmt.query_map([&route_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (provider, accounts) = row?;
                add(provider, accounts);
            }
            Ok(usage)
        })
    }

    // --- assignments ------------------------------------------------------------------

    pub fn egress_assignments(&self) -> Result<Vec<EgressAssignmentRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, route_id, source FROM egress_assignments ORDER BY provider",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(EgressAssignmentRow {
                    provider: row.get(0)?,
                    route_id: row.get(1)?,
                    source: row.get(2)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn set_egress_assignment(
        &self,
        provider: &str,
        route_id: &str,
        source: &str,
    ) -> Result<()> {
        let provider = provider.to_string();
        let route_id = route_id.to_string();
        let source = source.to_string();
        self.write(move |conn| {
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM egress_routes WHERE id = ?1",
                    [&route_id],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(StoreError::NotFound(route_id));
            }
            conn.execute(
                "INSERT INTO egress_assignments (provider, route_id, source) VALUES (?1, ?2, ?3)
                 ON CONFLICT(provider) DO UPDATE SET route_id = excluded.route_id,
                    source = excluded.source",
                params![provider, route_id, source],
            )?;
            Ok(())
        })
    }

    /// The effective proxy of a provider's route, for paths that verify a credential before
    /// an account exists. `None` when no assignment: the provider keeps its own fallback.
    pub fn provider_egress(&self, provider: &str) -> Result<Option<String>> {
        let Some(assignment) = self
            .egress_assignments()?
            .into_iter()
            .find(|row| row.provider == provider)
        else {
            return Ok(None);
        };
        let route = self.egress_route(&assignment.route_id)?;
        Ok(Some(route_proxy(&route)))
    }

    /// Removes one provider's assignment when it came from the given source.
    pub fn remove_egress_assignment(&self, provider: &str, source: &str) -> Result<()> {
        let provider = provider.to_string();
        let source = source.to_string();
        self.write(move |conn| {
            conn.execute(
                "DELETE FROM egress_assignments WHERE provider = ?1 AND source = ?2",
                params![provider, source],
            )?;
            Ok(())
        })
    }

    /// Idempotent migration: legacy `egress` settings and per-account `proxy_url` values
    /// become routes and assignments on the first start. Rows are never renamed or dropped,
    /// and `accounts.proxy_url` stays readable by an older binary. A marker records the run,
    /// so a route the user edited or cleared later is not resurrected on the next start.
    pub fn migrate_legacy_egress(&self) -> Result<usize> {
        if matches!(
            self.setting(MIGRATED_KEY)?,
            Some(serde_json::Value::Bool(true))
        ) {
            return Ok(0);
        }
        let mut migrated = 0;
        if let Ok(Some(serde_json::Value::Object(stored))) = self.setting("egress") {
            for provider in stored.keys() {
                let Ok(Some(secret)) = self.secret_setting(&format!("egress.{provider}")) else {
                    continue;
                };
                let Some(url) = secret
                    .expose_str()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                else {
                    continue;
                };
                let id =
                    self.upsert_setting_egress(provider, &format!("{provider} (Settings)"), url)?;
                self.ensure_egress_assignment(provider, &id, "setting")?;
                migrated += 1;
            }
        }
        for row in self.list_accounts()? {
            if row.egress_route.is_some() {
                continue;
            }
            let Some(url) = row
                .proxy_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
            else {
                continue;
            };
            let id = format!("account-url:{}", short_hash(url));
            if let Err(StoreError::NotFound(_)) = self.egress_route(&id) {
                self.upsert_route(&id, &proxy_label(url), "proxy", "account", Some(url))?;
            }
            self.set_account_egress_route(&row.id.0, Some(&id))?;
            migrated += 1;
        }
        self.set_setting(MIGRATED_KEY, &serde_json::Value::Bool(true))?;
        Ok(migrated)
    }

    fn ensure_egress_assignment(&self, provider: &str, route_id: &str, source: &str) -> Result<()> {
        let provider = provider.to_string();
        let route_id = route_id.to_string();
        let source = source.to_string();
        self.write(move |conn| {
            conn.execute(
                "INSERT OR IGNORE INTO egress_assignments (provider, route_id, source)
                 VALUES (?1, ?2, ?3)",
                params![provider, route_id, source],
            )?;
            Ok(())
        })
    }

    /// Sets or clears one account's per-account route override.
    pub fn set_account_egress_route(&self, account_id: &str, route_id: Option<&str>) -> Result<()> {
        let account_id = account_id.to_string();
        let route_id = route_id.map(str::to_string);
        self.write(move |conn| {
            if let Some(route_id) = &route_id {
                let exists: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM egress_routes WHERE id = ?1",
                        [route_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if exists.is_none() {
                    return Err(StoreError::NotFound(route_id.clone()));
                }
            }
            let changed = conn.execute(
                "UPDATE accounts SET egress_route = ?1, updated_at = ?2 WHERE id = ?3",
                params![route_id, db::now_ms(), account_id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(account_id));
            }
            Ok(())
        })
    }

    // --- tunnels ----------------------------------------------------------------------

    pub fn egress_tunnels(&self) -> Result<Vec<EgressTunnelRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, mode, enabled, ssh_host, remote_port, local_port, route_id
                 FROM egress_tunnels ORDER BY created_at, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(EgressTunnelRow {
                    id: row.get(0)?,
                    mode: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    ssh_host: row.get(3)?,
                    remote_port: row.get::<_, Option<i64>>(4)?.map(|port| port as u16),
                    local_port: row.get::<_, Option<i64>>(5)?.map(|port| port as u16),
                    route_id: row.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn upsert_egress_tunnel(&self, tunnel: &EgressTunnelRow) -> Result<()> {
        let tunnel = tunnel.clone();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO egress_tunnels
                    (id, mode, enabled, ssh_host, remote_port, local_port, route_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET mode = excluded.mode, enabled = excluded.enabled,
                    ssh_host = excluded.ssh_host, remote_port = excluded.remote_port,
                    local_port = excluded.local_port, route_id = excluded.route_id",
                params![
                    tunnel.id,
                    tunnel.mode,
                    tunnel.enabled,
                    tunnel.ssh_host,
                    tunnel.remote_port,
                    tunnel.local_port,
                    tunnel.route_id,
                    db::now_ms(),
                ],
            )?;
            Ok(())
        })
    }

    /// Creates or refreshes the route a `use` tunnel exposes, and points the tunnel at it.
    pub fn sync_tunnel_route(&self, tunnel_id: &str, local_port: u16) -> Result<String> {
        let id = format!("tunnel:{tunnel_id}");
        self.upsert_route(
            &id,
            &format!("Tunnel {tunnel_id}"),
            "tunnel",
            "setting",
            Some(&format!("socks5h://127.0.0.1:{local_port}")),
        )?;
        let tunnel_id = tunnel_id.to_string();
        let route_id = id.clone();
        self.write(move |conn| {
            conn.execute(
                "UPDATE egress_tunnels SET route_id = ?1 WHERE id = ?2",
                params![route_id, tunnel_id],
            )?;
            Ok(())
        })?;
        Ok(id)
    }

    // --- resolution -------------------------------------------------------------------

    /// Rewrites each account's in-memory `proxy_url` to the effective proxy for routing:
    /// account override, then the account's own proxy, then the provider assignment. A `direct`
    /// route becomes the `direct` sentinel so a provider never falls back to its own egress.
    pub(crate) fn resolve_account_egress(
        &self,
        rows: &mut [crate::RawAccount],
        routes: &[EgressRouteRow],
        assignments: &[EgressAssignmentRow],
    ) {
        let routes: HashMap<&str, &EgressRouteRow> = routes
            .iter()
            .map(|route| (route.id.as_str(), route))
            .collect();
        let assigned: HashMap<&str, &str> = assignments
            .iter()
            .map(|row| {
                (
                    row.provider.as_str(),
                    routes
                        .get(row.route_id.as_str())
                        .map_or("", |r| r.id.as_str()),
                )
            })
            .filter(|(_, route)| !route.is_empty())
            .collect();
        for row in rows {
            // Contract precedence: account override, then the account's own legacy proxy,
            // then the provider assignment, then direct.
            if let Some(route_id) = row.egress_route.as_deref() {
                row.proxy_url = Some(routes.get(route_id).map_or_else(
                    || MISSING_ROUTE_PROXY.to_string(),
                    |route| route_proxy(route),
                ));
                continue;
            }
            if row
                .proxy_url
                .as_deref()
                .is_some_and(|proxy| !proxy.trim().is_empty())
            {
                continue;
            }
            let Some(route) = assigned
                .get(row.provider.as_str())
                .and_then(|id| routes.get(id))
            else {
                continue;
            };
            // A route that cannot produce a proxy URL fails closed instead of leaving the
            // account's old value (or None) in place, which would send the request direct.
            row.proxy_url = Some(route_proxy(route));
        }
    }

    fn upsert_route(
        &self,
        id: &str,
        name: &str,
        kind: &str,
        source: &str,
        proxy_url: Option<&str>,
    ) -> Result<()> {
        let id_owned = id.to_string();
        let name = name.to_string();
        let kind = kind.to_string();
        let source = source.to_string();
        let proxy = proxy_url.map(str::to_string);
        let sealed = match proxy {
            Some(url) => Some(
                self.inner
                    .sealer
                    .seal(&format!("egress:{id_owned}"), url.as_bytes())?,
            ),
            None => None,
        };
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO egress_routes (id, name, kind, source, proxy_sealed, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, proxy_sealed = excluded.proxy_sealed",
                params![id_owned, name, kind, source, sealed, db::now_ms()],
            )?;
            Ok(())
        })
    }
}

/// The effective proxy for a route: `direct` for a direct route, its URL otherwise, and a
/// fail-closed value when a non-direct route lost its URL.
fn route_proxy(route: &EgressRouteRow) -> String {
    if route.kind == "direct" {
        return "direct".to_string();
    }
    route
        .proxy_url
        .clone()
        .unwrap_or_else(|| MISSING_ROUTE_PROXY.to_string())
}

fn short_hash(value: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    hasher.finalize()[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A route name that never contains proxy credentials: the host and port only.
fn proxy_label(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("Proxy {host}")
}
