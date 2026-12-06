# MCP surface (`/mcp`)

Module: `crates/ob-server/src/mcp.rs` (tests in `mcp/tests.rs`). Transport: rmcp 3.12 Streamable HTTP, stateless, JSON responses.

No old bridge or 9router-go spoke MCP, so every rule comes from PRD §6.2 and is pinned by a test.

| Behaviour | Source | Test |
|---|---|---|
| One Streamable HTTP endpoint, stateless (SEP-2567), JSON responses, loopback Host allowlist | PRD §6.2, §13.12 | `initialize_handshake_then_tool_list`, `read_key_sees_read_tools_only` |
| Bearer key only; `?key=` refused | PRD §8, parity with `/v1` | `missing_key_is_unauthorized_and_query_keys_are_refused` |
| Tunnel headers make `/mcp` a 404 | PRD §8, §13.8 | `tunnel_requests_are_not_a_route` |
| `mcp` scope lists read/open-world tools; `mcp:admin` adds `account_action`, `catalog_sync`, `combo_upsert` (and `agy_use`); other keys 403 | PRD §6.2 | `read_key_sees_read_tools_only`, `admin_key_sees_mutating_tools`, `key_without_mcp_scope_is_forbidden` |
| 60 calls/min per key → HTTP 429 + `Retry-After`; `test_model` 10/min per key → tool error | PRD §6.2 | `calls_are_rate_limited_per_key`, `rate_limiter_window_survives_the_tool_path`, `only_one_call_window_exhausts_at_sixty` |
| Every mutating tool writes `mcp.<tool>` with key id and redacted arguments | PRD §6.2 | `account_action_pauses_and_writes_an_audit_event`, `catalog_sync_is_audited`, `audit_arguments_never_carry_secrets` |
| `status`: every configured provider with health and ready/total (same objects as the dashboard), account-state counts, 24 h warn/error events, peers | PRD §6.2 | `status_reports_accounts_and_providers`, `http.rs::mcp_status_lists_a_provider_that_has_only_a_shared_account` |
| `quota`: per-account buckets, reset, `below_reserve` at `quota.reserve_percent` (default 10 %) | PRD §6.2 | `quota_reports_buckets_and_reserve` |
| `models`: catalog filters + TTFT p50 (nearest rank) and 24 h success rate from request logs | PRD §6.2, §5.6.2 | `models_search_with_ttft_and_success_rate` |
| `logs`/`usage`: metadata only, no prompt text; `30m/24h/7d/30d` shorthand | PRD §6.2, §5.11 | `logs_and_usage_read_metadata_only`, `since_shorthand_parses_and_rejects_nonsense` |
| `test_model` forwards to `Surface::test_model`, returns TTFT/tok-s/account/excerpt | PRD §6.2 | rate-limit test above (error path); success path is `Surface`-owned |
| `account_action`: pause/resume via the admin contract's `status: paused/active`; probe and refresh_quota via `probe_account`; set_priority via `patch_account`; no delete | PRD §6.2 | `account_action_pauses_and_writes_an_audit_event` |
| `combo_upsert` refuses catalog-unknown steps unless `force`, then applies `Router::set_combos` | PRD §6.2 | `combo_upsert_refuses_unknown_steps_unless_forced` |
| Output is at most 100 text lines plus `structuredContent`; media/agy tools only when installed | PRD §6.2 | `result_text_is_capped_at_one_hundred_lines`, `media_and_agy_tools_exist_only_when_installed`, `media_web_search_runs_through_the_handler` |

## Hooks

`onebridge serve` installs them in `crates/onebridge/src/mcp_hooks.rs`: Gemini `web_search`/`generate_image`/`generate_video` (results link to `/v1/media/<id>`), `agy_status`/`agy_use` on macOS only (they run `onebridge agy …`, 90 s timeout), and the peer list from the `peers` table.

`ob_server::mcp::install_hooks(Hooks { media, agy, peers, combos })` must run once before the first request. Each field is optional:

- `media`: Gemini media tools (`MediaProvider`); not listed when absent.
- `agy`: `agy_status` / `agy_use` (`AgyAdmin`, Mac only); not listed when absent.
- `peers`: feeds the `status` tool's `peers` array (`PeerStatus`).
- `combos`: optional override for `combo_upsert` storage. By default `TableComboStore` uses the `combos` table of the server's store (the same rows as `/api/admin/combos`) and then calls `Router::set_combos`.

## `bench_run` and the `peer` argument (M6)

`bench_run` (admin only, readOnly=false, openWorld=true, not idempotent):
- Args `model?` (public id or bare upstream id), `provider?`, `wait?` (default false).
- Routes through the same `bench::queue` as `POST /api/admin/bench/run`: same catalog selection, same `due_only=false`, same one-run-per-provider `provider_lock`; never touches `bench.nightly_*` budget.
- Audits `mcp.bench_run` after a successful queue (key id + redacted args).
- Structured `{queued, finished, runs:[bench row]}`; text `bench queued: N run(s)` or `bench finished: N run(s)` plus `provider/model: score/100 ttft Nms`.
- `wait: true` awaits the run handle with a 120 s cap; on timeout the spawn keeps running, `finished: false`, text says `still running after 120s`. Unknown model → tool error `unknown model` (from `select_models`).
- Tests: `bench_run_queues_through_the_admin_path_and_reports_scores`, `bench_run_without_wait_returns_the_queue_count`, `bench_run_refuses_an_unknown_model`; `read_key_sees_read_tools_only` / `admin_key_sees_mutating_tools` pin visibility.

`peer` argument on `status`, `quota`, `models`, `logs`, `usage`:
- Calls the peer's admin API through `peers::call`; same credentials/subject as the dashboard proxy. No `/mcp` call. Success marks the peer `healthy` with `last_seen_at = now`; 5xx/transport failures mark it `down` (same as the proxy, `last_seen` preserved by the store's `COALESCE`).
- Unknown id → tool error exactly `unknown peer` (no breaker entry, no request).
- Down or breaker open → `peer `<id>` is unreachable[ (circuit open)]; last seen <age>`, with `never` when the peer has no timestamp. No-key/URL-refused/Internal name the peer too.
- Every answer carries `peer: {id, name, endpoint, status, last_seen_ms}` and its first text line is `via <endpoint> on peer <id>`, so the source route is explicit.
- Endpoint mapping (chosen for the same data; a peer exposes no MCP):
  - `status` → `GET /api/admin/overview`: `providers` reshaped to `{provider: id, display, health, accounts_ready, accounts_total}`, `errors_24h` counted from `attention.kind`, `today` kept; `peers: []` (the peer's own peer list is not fetched).
  - `quota` → `GET /api/admin/accounts?provider=`: label/account filtered locally, `quota[]` mapped to the local buckets, `below_reserve` recomputed with this instance's `quota.reserve_percent` (same 10 % default; a peer with a different setting would differ).
  - `models` → `GET /api/admin/models?provider=`: query/capability/state filtered locally; `state` from `new`/`gone`; TTFT p50 and 24 h success are absent from the admin catalog, so `ttft_p50_ms`/`success_rate_24h` are `null` and `requests_24h` is 0.
  - `logs` → `GET /api/admin/requests?since_ms=&limit=100&provider=&model=&key_id=&status=`: the admin shape has no numeric status, so `status` stays the peer's `ok`/`error` string (local numeric status is not reconstructible); `tokens` flattens to `tokens_in`/`tokens_out`; no prompt text.
  - `usage` 24h → `GET /api/admin/requests?since_ms=&limit=500` (admin `usage` starts at 7 days), aggregated locally by `(provider, model, key)`; `truncated: true` when 500 rows came back.
  - `usage` 7d/30d → `GET /api/admin/usage?days=7|30`: totals kept; `by_model` groups have no per-key or in/out split, so `key_id`/`tokens_in`/`tokens_out` are `null` (+ `tokens` total). A `key` filter there is refused with a message pointing at `period: "24h"`.
- Tests: `peer_argument_forwards_read_tools_to_the_peer_admin_api`, `peer_usage_week_uses_the_peer_usage_endpoint`, `peer_argument_with_an_unknown_id_is_a_tool_error`, `peer_down_names_the_peer_and_last_seen_time`.

## Not in this slice

- `peer` is accepted by `status`, `quota`, `models`, `logs` and `usage` only; `test_model`, `web_search` and `agy_status` always run locally.
