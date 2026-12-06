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
| `status`: providers, account-state counts, 24 h warn/error events, peers | PRD §6.2 | `status_reports_accounts_and_providers` |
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

## Not in this slice

- The `peer` argument and forwarding on read tools (PRD §6.2, §7).
- `bench_run`.
