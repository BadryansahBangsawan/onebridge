# Free lane provider behaviour (`ob-freelane`, provider id `free`)

Copied from OFM (`dsh-our-free-model`) into `crates/providers/freelane`: the OpenCode anonymous pool and the Kilo free pool. Each row names the old source and the test that pins it.

| Quirk | Source | Test |
|---|---|---|
| OpenCode chat endpoint `/inference/v1/chat/completions` | `docs/free-lane-wire.md:9`, `vendor/channel-pack/src/opencode-product.ts:60-61`, PRD §5.6.1 | `tests/opencode.rs::the_request_carries_the_anonymous_session_fingerprint_and_tools`, contract |
| `authorization: Bearer public` | `opencode-product.ts:68`, `docs/free-lane-wire.md:12` | same |
| Session headers: `x-opencode-session-id` equals `x-opencode-session`, plus `x-session-affinity`/`x-session-id`, value `ses_` + 12 hex | `docs/free-lane-wire.md:11,28,92-119`, `vendor/channel-pack/src/opencode.ts:106-119,160-166` | same; `a_conversation_keeps_one_session_across_requests` |
| UA without `deepseek-harness` (rewritten to `dsh`) | `docs/free-lane-wire.md:13` | same |
| `bash` and `read` must both be declared and each schema needs ≥1 property | `docs/free-lane-wire.md:14,26-27,36` | same (caller's empty `bash` schema is completed, tools are injected) |
| 403 region → `Kind::RateLimit`, code `region_unavailable` | old `classifyOpencodeError` (business.mjs), FreePi precedent PRD §5.6.1 | `a_region_403_maps_to_rate_limit`, error unit test |
| 429 quota → `Kind::Quota`; `Retry-After` clamped to 30 min; no header → no retry hint (no fixed 6 h window) | `src/http.js:197,475`, PRD §5.6.1 | `a_quota_429_clamps_retry_after_and_never_invents_one`, error unit tests |
| Kilo chat endpoint `/api/gateway/chat/completions`, no key, listing filtered by `isFree: true` (includes `kilo-auto/free`) | `src/kilo.js:13,34,73,114`; PRD §5.6.1 (PRD endpoint supersedes the old base URL) | `tests/kilo.rs` |
| Kilo paid id asked keyless (401/403) → `Kind::BadRequest`, code `paid_model_auth_required` | `src/kilo.js` classify comment; channel is keyless by design | `a_paid_model_asked_keyless_is_a_bad_request` |
| Catalog cache survives an upstream failure | PRD §5.6.1 ("cache bertahan saat upstream gagal") | `the_last_good_catalog_survives_an_upstream_failure` |
| Probe default off; a failed probe (400/404/422 or named region) hides the model from `models()` only while probing is enabled, until it passes again; 5xx/throttle do not hide | `src/probe.js:STATE/stateOf/ROUTING_REFUSAL_STATUS`, PRD §5.6.1/§5.10 | `tests/probe.rs` (4 cases) |
| Separate connect/header/idle timeouts; error bodies read bounded (64 KiB), JSON error in a 200 body mapped too | PRD §5.5/§5.9; `ob_core::http` | contract + stream unit tests |
| Model ids: `opencode/<free id>` and bare Kilo ids (`kilo-auto/free`) | PRD §6.1 | `model_ids_pick_the_right_pool`, `tests/kilo.rs` |

## What the router and server do

- Get the single account from `Provider::shared_account()`; there is no login and no secret. `quota()` always returns empty.
- Model id split: `opencode/<id>` goes to OpenCode with `<id>` on the wire; every other id (e.g. `kilo-auto/free`) goes to Kilo unchanged.
- Cooldowns: this crate only reports `Retry-After` (clamped to 30 min) or leaves it `None`; the cooldown ladder, sticky routing, and combo chains (this piece is explicitly out of scope) are the router's.
- Probe: call `set_probe_enabled(settings)`; job runner calls `probe_all()` on its own schedule (never at startup automatically) and persists `probe_reports()`. Hidden state is in memory only; on restart a hidden model is visible until the next probe round unless the server rehydrates it.
- Catalog: `models()` fetches both listings each call and keeps the last good list per source in memory; the 6-hour `catalog_sync` job can simply call it. No scheduling here.

## Live check (2026-12-07)

- Kilo: keyless `kilo-auto/free` chat answered 200 on `https://api.kilo.ai/api/gateway/chat/completions` (the PRD URL) and on the old `https://ai-gateway.kilo.ai/api/v1`, from bbserver.
- OpenCode: `big-pickle` answered `429 FreeUsageLimitError` ("Free models work in OpenCode") from both the Mac and bbserver, with the old `bash`/`read` tool rule and through the running OFM v2.9.0 (which sends the official v2 tool set). The free pool is closed to non-official clients for now; this crate keeps the PRD rule. OFM's notes from 2026-10-16 to 2026-11-22 describe a newer gate (`read` + `shell` with byte-identical official definitions, official prompt, `mcp_<hash>` tool names); port it only once a client that sends it gets answers again.
- OpenCode's `/inference/v1/models` has no free marker, so the free id set is built in (PRD §6.1 ids plus the bridge's current list); entries marked `isFree: true` are accepted too.

## Review fixes (2026-12-07)

- The conversation→session map holds at most 512 conversations (`opencode::tests::the_session_map_stays_bounded`).
- The buffer used before the response shape is known is capped at `MAX_JSON_BODY`; past it the stream fails as a protocol error (`stream::tests::unbounded_leading_whitespace_is_a_protocol_error`).
- An invalid account `proxy_url` is `Kind::Upstream` + `bad_proxy`, so the router fails over (`tests/egress.rs`).
