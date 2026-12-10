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
| OpenCode 401/403 that is not a region refusal → `Kind::BadRequest`, code `paid_model_auth_required` (v0.1.23; it was `Kind::Auth`, which marked the lane's only shared account expired until the next rebuild) | live bbserver 2026-12-10 | `error::tests::an_opencode_401_or_403_is_a_paid_model_not_an_expired_account` |
| An Anthropic-style body `{"type":"error","error":{"type":…}}` reports the nested type as its code, never the generic `error` (v0.1.23) | live bbserver: code `error` 8 times in 3 days | `error::tests::the_nested_error_type_wins_over_a_generic_top_level_error` |
| Kilo paid id asked keyless (401/403) → `Kind::BadRequest`, code `paid_model_auth_required` | `src/kilo.js` classify comment; channel is keyless by design | `a_paid_model_asked_keyless_is_a_bad_request` |
| A loaded listing decides locally, without an upstream call: an id it names as not free → 400 `paid_model_auth_required`; an id absent from it → 404 `model_not_found`. With no Kilo listing loaded (failed fetch after a restart) namespaced ids fail open to Kilo | `src/catalog.js` `isFreeLane`, `isKiloFreeRow` | `tests/kilo.rs::catalog_known_paid_models_are_400_and_unknown_ids_are_404_without_an_upstream_call`, `::a_free_kilo_row_without_a_free_suffix_routes_after_a_failed_catalog_fetch` |
| Catalog cache survives an upstream failure | PRD §5.6.1 ("cache bertahan saat upstream gagal") | `the_last_good_catalog_survives_an_upstream_failure` |
| Probe default off; a failed probe (400/404/422 or named region) hides the model from `models()` only while probing is enabled, until it passes again; 5xx/throttle do not hide | `src/probe.js:STATE/stateOf/ROUTING_REFUSAL_STATUS`, PRD §5.6.1/§5.10 | `tests/probe.rs` (4 cases) |
| Separate connect/header/idle timeouts; error bodies read bounded (64 KiB), JSON error in a 200 body mapped too | PRD §5.5/§5.9; `ob_core::http` | contract + stream unit tests |
| Model ids: `opencode/<free id>` and bare Kilo ids (`kilo-auto/free`) | PRD §6.1 | `model_ids_pick_the_right_pool`, `tests/kilo.rs` |

## What the router and server do

- Get the single account from `Provider::shared_account()`; there is no login and no secret. `quota()` always returns empty.
- Model id split: `opencode/<id>` goes to OpenCode with `<id>` on the wire; every other id (e.g. `kilo-auto/free`) goes to Kilo unchanged.
- Cooldowns: this crate only reports `Retry-After` (clamped to 30 min) or leaves it `None`; the cooldown ladder, sticky routing, and combo chains (this piece is explicitly out of scope) are the router's.
- Probe: call `set_probe_enabled(settings)`; job runner calls `probe_all()` on its own schedule (never at startup automatically) and persists `probe_reports()`. The server loads the stored `probe_reports` back into the hidden set at start, before the first catalog sync (2026-12-07).
- Catalog: `models()` fetches both listings each call and keeps the last good list per source in memory; the 6-hour `catalog_sync` job can simply call it. No scheduling here.

## Live check (2026-12-07)

- Kilo: keyless `kilo-auto/free` chat answered 200 on `https://api.kilo.ai/api/gateway/chat/completions` (the PRD URL) and on the old `https://ai-gateway.kilo.ai/api/v1`, from bbserver.
- OpenCode: `big-pickle` answered `429 FreeUsageLimitError` ("Free models work in OpenCode") from both the Mac and bbserver, with the old `bash`/`read` tool rule and through the running OFM v2.9.0 (which sends the official v2 tool set). The free pool is closed to non-official clients for now; this crate keeps the PRD rule. OFM's notes from 2026-10-16 to 2026-11-22 describe a newer gate (`read` + `shell` with byte-identical official definitions, official prompt, `mcp_<hash>` tool names); port it only once a client that sends it gets answers again.
- OpenCode's `/inference/v1/models` has no free marker, so the free id set is built in (PRD §6.1 ids plus the bridge's current list); entries marked `isFree: true` are accepted too.

## Review fixes (2026-12-07)

- The conversation→session map holds at most 512 conversations (`opencode::tests::the_session_map_stays_bounded`).
- The buffer used before the response shape is known is capped at `MAX_JSON_BODY`; past it the stream fails as a protocol error (`stream::tests::unbounded_leading_whitespace_is_a_protocol_error`).
- An invalid account `proxy_url` is `Kind::Upstream` + `bad_proxy`, so the router fails over (`tests/egress.rs`).

## Parity pass (2026-12-08, v0.1.8)

- Bare OpenCode ids route to OpenCode: OFM's always-free list plus any id with a `free` token (`(?:^|[-_])free(?:$|[-_.])`, e.g. `iceman-free`, `big-pickle`), with an optional `(level)` effort suffix (OFM `src/catalog.js:24,291-295`, `src/upstream.js:200`). 9router's `ofm` node sends these ids with its prefix stripped. Test `bare_opencode_free_ids_and_effort_suffixes_route_to_opencode`.
- OpenCode and Kilo rows carry OFM's capability baseline (vision, reasoning, context window, max output); the Kilo listing uses `ETag`/`304`.
- Memory: listings are parsed into only the 16 top-level fields the catalog reads. The full `Value` tree plus a clone of the model array (about 0.8 MB of JSON) left ~13 MB of freed-but-kept heap: an idle instance went from 10 MB to 23 MB footprint on macOS with the free lane on, now 14 MB. Test `listing_entries_keep_only_the_fields_the_catalog_reads`.
- Not ported: OFM's EAC lane (`moonshotai/kimi-k3.1-pro` and the other sealed models). OFM opens its co-paid credentials from a sealed vault with a key and pepper it ships as desktop-only; running that on a server works around OFM's protection, so it waits for the owner's decision. EAC ids are therefore not served by `free`.

## Servable catalog and OpenCode pacing (2026-12-08, v0.1.9)

The dashboard showed 21.4% success: almost every failure came from one "Test all" burst on 2026-12-07 that asked paid models, retired ids and many OpenCode models at once.

- The catalog lists only models this lane can serve without the EAC lane: Kilo rows with `isFree: true`, OpenCode rows not marked `isFree: false` and without an `org/model` EAC id. Test `tests/opencode.rs::paid_opencode_models_are_not_listed_and_fail_fast_without_upstream_call`.
- Every listed id routes to its exact upstream id: the exact Kilo cache is checked first, then the `opencode/` prefix and cache, then Kilo's `:free`/`/free` suffix rule; an accidental `free/` or `ofm/` prefix on `/p/free/v1` is stripped. OpenCode's `/models` is fetched with `Authorization: Bearer public` and its user agent (it answers 403 without them). Tests `::every_listed_model_and_bare_alias_routes_to_its_exact_upstream_wire_id`, `::a_listed_opencode_id_with_a_free_suffix_routes_to_opencode_not_kilo`.
- OpenCode dispatches are paced like OFM's `ModelGate`: one in flight, at least 500 ms apart (`OpencodePacer`); Kilo is not gated. Test `::opencode_burst_is_paced_by_concurrency_and_min_interval_without_blocking_kilo`.
- A generic OpenCode 429 (not `FreeUsageLimitError`) is `Kind::RateLimit`, code `rate_limited`, carrying only the upstream `Retry-After` (seconds, ms or HTTP date, clamped to 30 min; absent → none), so the router's per-account+model ladder owns the backoff; it never cools the account. Tests `::a_429_returns_only_the_upstream_retry_after_and_keeps_no_provider_local_cooldown`, `error::tests::generic_429_is_rate_limit_not_quota_or_auth`, `error::tests::retry_after_parses_zero_and_http_date`.
- Clients (the 9router `ofm` node) that still ask old EAC ids now get a fast local 400 or 404 instead of an upstream round trip.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- A frame carrying `choices[0].message` instead of `delta` (a gateway that ignores `stream: true`; Kilo forwards such upstreams) is an answer, not an empty stream: the stream and the whole-JSON paths read `delta ?? message`, and a field that is JSON null or not an object counts as absent (OFM `wires.mjs:74`). Tests `tests/kilo.rs::a_kilo_frame_with_message_instead_of_delta_is_not_an_empty_stream`, `::a_null_or_scalar_delta_falls_back_to_message`, `::a_json_completion_with_a_null_message_falls_back_to_delta`.
- Usage that arrives before the content is held and emitted just before `Done`, so the content still answers; when usage arrives more than once the last frame wins. Tests `tests/kilo.rs::content_after_an_early_usage_frame_still_answers`, `::the_last_usage_frame_wins`.
- With the router change in `docs/behavior/router.md` (round 5), one empty upstream answer no longer cools the model's only account, so the next request is not a 429 `account_cooling`. This was the live `stealth/tinsel-alpha` failure.

## Mac egress through bbserver (2026-12-09)

- From the Mac's home IP, Kilo held most chat responses 22–43 s before the first header. The same requests from bbserver got their headers in about 0.05 s (curl, HTTP/2). Owner choice: the Mac's free lane leaves through bbserver.
- LaunchAgent `engineer.badry.free-egress-tunnel` (not in git) runs `~/apps/onebridge/free-egress-tunnel.sh`:
  - the tunnel is `ssh -N -D 127.0.0.1:20183 bbserver`, with `ServerAliveInterval 10`, `ServerAliveCountMax 3` and `ExitOnForwardFailure=yes`;
  - launchd keeps it running (`KeepAlive`, `ThrottleInterval` 5 s);
  - log: `~/.onebridge/logs/free-egress-tunnel.log`.
- The Mac's egress setting for `free` is `socks5h://127.0.0.1:20183` (`PUT /api/admin/settings/egress`, applied when OneBridge starts).
- The client is built with `Proxy::all` (`ob-core/src/http.rs`). When the tunnel is down, free-lane requests fail; they never go out directly from the home IP.
- Checked 2026-12-09:
  - the exit IP through the tunnel is bbserver's;
  - three dashboard tests of `kilo-auto/free` answered with a TTFT of 0.65–0.93 s;
  - after the tunnel process was killed, launchd restarted it, and the next test answered in 1.06 s.
- 2026-12-10 (v0.1.21): the LaunchAgent, its script and its log are retired (moved to the Trash). OneBridge on the Mac supervises the forward as tunnel `use-20183`; `free` is assigned to its route `tunnel:use-20183`.
  - The legacy setting route `setting:free` (`socks5h://127.0.0.1:20183`) stays, unused, so a rollback to v0.1.20 still exits through bbserver.
  - Checked: the exit IP through `tunnel:use-20183` is bbserver's; after the ssh child was killed, the tunnel went `error`, `connecting`, `connected` in 3 s with a new process.
- 2026-12-10 (v0.1.22, ADR 0008): the Mac instance is disabled, and `use-20183` with it. Mac clients now reach the free lane on bbserver itself, which already leaves from bbserver's IP.
- Open (2026-12-10): router ids (`openrouter/free`, `kilo-auto/free`) through the tunnel still sometimes wait 5–50 s for headers, while Kilo's `/models` answers in 0.6–0.8 s through the same tunnel.
  - Two of three simultaneous pairs of `openrouter/free` calls: 47 s and 50 s through the tunnel, against 0.05 s straight from bbserver.
  - A later set through the tunnel took 1.4–6 s.
  - Cause not found.
- OpenCode (2026-12-09): every anonymous free model still answers `429 FreeUsageLimitError` from both hosts, so its 12 models stay unchecked and unlisted. Reopening it needs an OpenCode Go subscription (an owner decision). OneBridge does not try to get past OpenCode's client check.
