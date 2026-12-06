# Server behaviour (`ob-server` surface and `onebridge serve` assembly)

`ob-server` serves `/v1`, `/p/<provider>/v1` and the admin API through `ob_router::Router`; `onebridge serve` builds the provider crates, the store-backed sinks and the sync jobs (`Assembly` → `Surface::assemble`). `ob-server` never imports a provider crate (PRD §5.4).

| Behaviour | Origin | Test |
|---|---|---|
| Headers/200 only after `Router::chat` returns; pre-commit errors are JSON with `ChatError::http_status()`; `model_not_found` maps to 404; `Retry-After` carried through | brief, `docs/behavior/router.md` | `strict_unknown_model_is_404_and_scope_denial_is_400`, `failover_before_commit_then_post_commit_error` |
| SSE chunks: role chunk first; reasoning as `reasoning_content`; tool-call deltas by index; finish chunk; usage chunk with `choices: []` **after** finish only when `stream_options.include_usage`; `data: [DONE]` | PRD §6 | `stream_and_non_stream_answers` |
| Post-commit upstream error → SSE `{"error":…}` then `[DONE]`, no account switch; non-stream answers the same failure as an envelope | PRD §5.8 step 8 | `failover_before_commit_then_post_commit_error` |
| Non-stream uses the same provider stream and aggregates message content/reasoning/tool_calls; `model` in the answer is always the client's id, `Start.served_model` is only logged | brief | `stream_and_non_stream_answers` |
| Client disconnect drops `Routed.stream` (permit released) and writes status 499 `client_disconnected` | PRD §5.5 | covered structurally in `ChatSse::drop`; not separately asserted |
| `/v1`, `/p/*`, `/mcp` answer 404 when any Cloudflare tunnel header is present; API key only in `Authorization`; `?key=` rejected | PRD §5.8/§8 | `strict_unknown_model_is_404_and_scope_denial_is_400`, M0 tests |
| Scopes: `pool` → Any, one `group:` → Group, one `account:` → Account; several non-pool scopes are denied fail-closed with `scope_denied` (router filter is single) | PRD §8, router API | `strict_unknown_model_is_404_and_scope_denial_is_400` |
| `conversation_key` = `user` field, otherwise first user message hash, then the router's 30 min affinity applies | router contract | exercised through selection; no dedicated assert |
| Model aliases from `aliases`: provider-scoped (`gemini-auto`, `deepcode…`-style) applied after resolve; a bare `/v1` alias expands only when one provider owns it; prefix aliases feed `RouterConfig.prefixes` | PRD §6.1, migration seed | `provider_route_keeps_bare_ids_and_models_are_canonical` (prefix path); alias rows loaded at assemble |
| Every request writes one `requests` row through the non-blocking writer: requested model, served model, provider, account, status, TTFT, duration, four token counts, failovers = attempts − 1 | PRD §5.8 step 10 | `stream_and_non_stream_answers`, `failover_before_commit_then_post_commit_error` |
| Router `account.status` events are persisted to `accounts` (`status`/`status_reason`) and republished as both the M0 `event` envelope and the contract-named `account.status`; a derived `provider.health` is emitted too | admin contract | `auth_failure_persists_the_account_status`, unit `account_status_events_publish_the_contract_payload` |
| Admin provider object: health = down (disabled/all inactive), idle (no accounts), limited (any cooling/exhausted/degraded), else healthy; endpoint `/p/<id>/v1`; removable only for instances | admin contract | `admin_provider_crud_serves_an_instance_without_restart` |
| Enabled/gates/strategy/mode are read from `settings` (`provider.<id>.enabled|strategy|gates|mode|settings|display`) and rebuild the router; openai-compat rows carry `disabled`, `rpm`, `concurrency`, `mode` | PRD §5.6.2/§5.9, admin contract | provider PATCH test |
| Catalog sync: first sighting `new`, next sync `active`, two missing syncs `gone` (kept); a provider whose accounts all fail is skipped so a transient outage cannot mark the catalog gone; sync emits `catalog.changed`; static instances sync their list immediately on add | PRD §5.6.2 | `admin_provider_crud…`, `account_probe…`, `stream…` |
| Quota sync every 60 s and at start (per-account, 15 s cap); probe refreshes quota + catalog on demand | PRD §5.10 | probe test |
| Login: provider `Loginer` owns the secrets; the server polls every 2 s in a task, verifies the credential once, upserts deduped by identity, rebuilds the router, then publishes `login.state`; Popup flows are rejected until M2 | PRD §5.6.3 | `admin_login_flow_happy_path_and_failure` |
| Account creation for `commandcode`/instances verifies `models()` once before saving; failure → 400 `credential_rejected` | admin contract | secret test + instance test |
| Admin responses carry only public `meta` keys (`handle`, `email`, `tier`, `credits`, `in_flight`, `token_expires_ms`, `auto_ad`, `plan`) and `secret_hint` (last 4) | PRD §8 | `admin_never_returns_secrets` |
| FreePi `/session/reset` from the dashboard uses the account `proxy_url`, else `ONEBRIDGE_EGRESS_FREEPI`; non-FreePi → 400 `unsupported` | PRD §5.6.1 | `freepi_session_reset_is_accepted` (fake hook) |

## Known limits

- Provider settings that configure a provider crate (for example FreePi `auto_ad`) are read when the provider is built; changing them from the dashboard needs a restart. Gates, strategy (`rotate`, `lru`, `priority`, `fill-first`, `sticky`), mode and enabled are live.
- An API key with several non-`pool` scopes is denied (`scope_denied`), because the router filter is single-valued.
- `cooldown_until_ms` is not in account JSON yet: router cooldowns live in memory.
- Model `status` is `ok`/`down` only.
- Client disconnect (499 `client_disconnected`) is covered by the stream's drop path, not by its own test.
- The dashboard FreePi session reset goes through a server-side hook in `onebridge` and does not share the provider's 5 s reset coalescing.
