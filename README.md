# OneBridge

One Rust binary and one embedded dashboard that replace the separate AI bridges (FreePi, Gemini web, Command Code, the free lane and `agyp`) behind a single OpenAI-compatible API, plus a direct Antigravity provider and an MCP server.

Status: M1–M6 built, including every PRD §5–§8 item (login on one host with the account saved on a peer, the dashboard host switch, model overrides, key rotation, import from the dashboard, per-attempt system prompts, the remaining Telegram triggers, R2 upload): providers FreePi, Command Code, Gemini (web), the free lane, Antigravity and OpenAI-compatible instances; the router (failover, cooldowns, sticky, combos, aliases, `auto/*`); `/v1` chat, Responses and media; the MCP server; Telegram alerts; the bench job; peers; the full dashboard; import from the old bridges; release and deploy scripts. Deployed v0.1.28 on bbserver (systemd, loopback `:20140`; the dashboard is public at `https://onebridge.badry.engineer/ui` through the existing tunnel, protected by the admin key only (no Cloudflare Access, owner choice); `ONEBRIDGE_PUBLIC_API=true`, so `/v1` and `/p/*` answer through the tunnel with an API key, and `/mcp` answers 404 there). Since 2026-12-10 bbserver is the only instance (ADR 0008): omp on the Mac calls `https://onebridge.badry.engineer` with the key `omp-mac`, and the Mac LaunchAgent `dev.onebridge` is disabled; its data, binary, plist and Keychain item stay until 2026-12-24 for a rollback (`docs/specs/single-instance-bbserver.md`). M5 cut-over on bbserver (2026-12-07): 9router's `fpi` node points at `/p/freepi/v1` and `ofm` at `/p/free/v1` with a OneBridge key (`~/apps/onebridge/9router-key`); freepi-bridge, freepi-bridge-2 and ofm are stopped, their folders kept until 2026-12-21. Gemini cut-over on bbserver (2026-12-08): gemini-stealth-bridge is stopped and disabled, its four accounts run in OneBridge, and 9router's `gsb` node points at `/p/gemini/v1` (see `docs/behavior/gemini.md`, "bbserver cut-over"). On the Mac (2026-12-08) the old bridges' accounts are imported (freecode, FreePi, Command Code, seven agy profiles) and omp's `freepi` provider points at OneBridge `/p/freepi/v1`. The 7-day watch ends 2026-12-14. v0.1.8 (2026-12-08) brought every provider to parity with its old bridge, checked row by row against the old source (see the "Parity pass" section of each `docs/behavior/<provider>.md`); OFM's EAC lane is the one part left out on purpose (`docs/behavior/freelane.md`). v0.1.9 (2026-12-08) fixes what the owner hit on the live dashboard: FreeCode accounts are no longer expired by an ordinary upstream error, Command Code shows its catalog before the first API key, the free lane lists only models it can serve and paces OpenCode, and provider health counts only accounts that can serve. v0.1.10 (2026-12-08, round 5) keeps each conversation on the FreePi account that started it (FreePi refuses a conversation that moves to another account), lets the other providers prefer the account that served the conversation, fails over on that refusal without counting it against the account, and fixes the router's timing split and several provider stream edge cases; live numbers are in "Live latency (round 5)" below. v0.1.11 (2026-12-08) is dashboard v3 (`docs/specs/dashboard-v3.md`): a Routing page for combos, auto profiles, aliases and the global failover policy, combo step-over classes, a per-attempt request timeline in Logs, the Models inspector, usage by key and provider, and motion throughout (`docs/behavior/web-dashboard.md`). v0.1.12 (2026-12-08) fixes the phone layout with live data: Overview, Routing and Accounts no longer scroll sideways at 390 px. v0.1.13 (2026-12-08) fixes what the migration hit: the dashboard import reads the old bridges from the user's home, provider health turns `down` when every ready account keeps failing, a Gemini account that lacks the requested model hands the request to the next account, and the adaptive first-byte timeout waits for 20 samples. v0.1.14 (2026-12-08, round 6) lists only models that passed a 2-hourly health sweep (the dashboard still shows every model with its health), answers 429 with Retry-After instead of a Gemini 404 when the accounts that have the model are cooling, records per-stage provider timings, and lowers the Antigravity ban risk (a bare 429 is never resent, the first ban signal pauses the whole lane until the owner turns it back on, idle accounts are not polled, no health probes on that lane; `docs/behavior/antigravity.md`, "Ban-risk assessment"). v0.1.15 (2026-12-08) fixes the first live sweep: a model-scoped 429 skips only that model instead of ending the provider's checks, and models that never passed are hidden (migration 0010). v0.1.16 (2026-12-09, round 7) adds Login with Google for Antigravity on a host without a display (sign in from any browser, then paste the address it ends on) and fixes fourteen dashboard defects found in a full UI pass (`docs/behavior/web-dashboard.md`, "Dashboard defect pass (round 7, 2026-12-09)"). v0.1.17 (2026-12-09, round 8) makes Antigravity usable from clients: catalog ids go upstream unaliased, disabled catalog entries are skipped, never-checked Antigravity models are listed while an account can serve them, and a thinking model that stops at its token cap before any text counts as an answer instead of an empty stream; it also counts the Overview KPIs over a rolling 24 hours, expires a FreeCode account whose device was signed out, stops a bench run without a score when the lane cannot answer, and gives the common error codes short labels in Logs. v0.1.18 (2026-12-09) cuts an attempt at the measured first-byte budget (2 × p95 TTFT) from its start, so an upstream that holds its headers fails over after about 15 s instead of 30 s, and lists a provider's models only while one of its accounts can serve them (`docs/behavior/router.md`, "Round 8"). v0.1.19 (2026-12-09) adds Remove model to the dashboard (`docs/specs/remove-model.md`): a removed model leaves `/v1/models` and routing, no catalog sync brings it back, every gone model can be removed in one step, and a Removed filter restores them. v0.1.20 (2026-12-10) lists only stable models to clients by default (last health check passed, and with at least 5 requests in 24 h a 90% success rate and a TTFT p50 of at most 10 s; `docs/specs/stable-models.md`), with a Clients see switch back to every working model, and lets the Models page remove or restore many models at once. v0.1.21 (2026-12-10, `docs/specs/v0.1.21-batch.md`) adds Login with Command Code, named egress routes assigned per provider or account with SSH tunnels supervised by OneBridge (ADR 0007), provider avatars, an API keys page with the latency split, Settings in five tabs, faster first text on Gemini tool turns, and fixes Configure for providers without an RPM limit. v0.1.22 (2026-12-10, `docs/specs/single-instance-bbserver.md`, ADR 0008) adds `ONEBRIDGE_PUBLIC_API`, which serves `/v1` and `/p/<provider>/v1` through the tunnel with an API key, so one instance on bbserver can serve the Mac's clients. v0.1.23 (2026-12-10) removes the FreeCode provider (`docs/behavior/freecode.md`), keeps Gemini's live cookie jar through verify, rebuilds and saves and renews its tokens ahead of expiry, remembers per-account model misses, keeps runtime state across a router rebuild, and lets Antigravity on bbserver leave directly. v0.1.24 (2026-12-10, `docs/specs/key-model-access.md`) limits which models an API key may call (9router's allowlist: exact ids, `*`, `!x`; others get 403 `model_not_allowed` and are left out of the model lists) and adds a Gemini Default effort setting. 0.1.25 refreshes a provider's catalog when a client lists models and the catalog is over 5 minutes old, the way 9router's live catalog does (Gemini and Antigravity stay on the 2-hour sync), and lets a custom provider leave its key empty so each account brings its own. 0.1.26 runs Antigravity with no setup, like FreePi: it is in the default provider list, goes `direct` unless an egress is set, and release binaries carry its OAuth client secret. It also installs a new release from the dashboard (Settings → System: download, checksum, database snapshot, binary swap, restart through systemd or launchd, rollback after 3 starts that never reach ready; `docs/specs/self-update.md`), merges custom providers that share one upstream into one provider with a key per account (`docs/specs/provider-merge.md`), lists `auto/*` only when a listed model can serve it, and fixes the Usage page answering 500 once a key had a request refused with `model_not_allowed`. 0.1.27 removes a merged or deleted custom provider's catalog rows, so the Models page no longer keeps a tab for each merged source (migration 0014 cleans up the rows earlier merges and deletes left behind). 0.1.28 makes the Command Code sign-in finish (its page posts the key to this host's loopback address, so it is offered only on a host with a browser), says plainly that the Command Code Go plan works only inside Command Code and stops calling such an account, refuses alias loops, records failovers of failed requests, and completes the dashboard: unsaved edits always ask first, new combos and profiles never overwrite, bulk actions touch only what the filter shows, and every dialog fits a phone (`docs/behavior/web-dashboard.md`, "Completeness pass (v0.1.28)"). The Mac's free lane leaves through bbserver over an SSH SOCKS tunnel, because Kilo holds chat answers to the home IP for 20–40 s (owner choice 2026-12-09; `docs/behavior/freelane.md`). Antigravity runs on the Mac, and since 2026-12-09 also on bbserver for two accounts, whose traffic leaves through the home IP over a tunnel from the Mac (owner choice; `docs/behavior/antigravity.md`). Per-area behaviour, with the test that pins each rule: [`docs/behavior/`](docs/behavior/).

- Product requirements: [`docs/specs/onebridge-prd.md`](docs/specs/onebridge-prd.md)
- Architecture decisions: [`docs/adr/`](docs/adr/)
- Dashboard design (Pairdraw/Figma file): [`design/onebridge-dashboard.fig`](design/onebridge-dashboard.fig)

## Layout

| Path | What |
|---|---|
| `crates/ob-core` | Provider trait, phase-aware HTTP client, SSE reader, error model, `testkit` (fake upstream + contract suite) |
| `crates/ob-store` | SQLite store: migrations, single writer, AES-256-GCM sealing, API keys |
| `crates/ob-router` | Model resolution, account selection and gates, failover to the commit point, cooldowns, sticky, combos, aliases, `auto/*` scoring, quota forecast |
| `crates/ob-server` | axum server: `/v1`, `/p/<provider>/v1`, `/mcp`, admin API, auth and rate limit, event bus, media store, peer proxy, embedded dashboard at `/ui` |
| `crates/ob-agy` | The agy profile manager (`onebridge agy`, macOS) and the account lease Antigravity uses |
| `crates/providers/*` | `freepi`, `commandcode`, `gemini`, `freelane` (id `free`), `antigravity`, `openai-compat` |
| `crates/onebridge` | The binary: config, `serve`, `doctor`, key/account commands, `import`, `agy`, scheduled jobs, Telegram worker, MCP hooks |
| `web/` | Dashboard (Vite, React, TanStack Router/Query, Tailwind v4, Biome, Vitest; bun) |
| `deploy/` | systemd unit (bbserver), launchd plist (Mac), `deploy.sh` |

## Quick start

Needs the Rust toolchain from `rust-toolchain.toml`, bun, and `cmake` plus a C toolchain (the Gemini provider builds BoringSSL through `wreq`; GitHub's `ubuntu-latest` image already has both).

```sh
make build                       # web build + release binary with the dashboard embedded
./target/release/onebridge doctor
./target/release/onebridge serve # http://127.0.0.1:20140/ui
```

Configuration comes from flags, then the environment, then `$ONEBRIDGE_HOME/config.env` (default `~/.onebridge`), then the `settings` table. Keys:

| Key | What |
|---|---|
| `ONEBRIDGE_HOST`, `ONEBRIDGE_PORT` | Bind address (default `127.0.0.1:20140`) |
| `ONEBRIDGE_HOME` | Data folder (database, media, logs, backups) |
| `ONEBRIDGE_ADMIN_KEY` | Admin key for non-loopback dashboard access |
| `ONEBRIDGE_MASTER_KEY_FILE` | 32-byte master key file (0600); on macOS the key otherwise lives in the Keychain |
| `ONEBRIDGE_PROVIDERS` | Comma-separated built-in providers to start. Default `gemini,freepi,free,commandcode,antigravity` (Antigravity is in the default list since v0.1.26); list without `antigravity` to keep that lane off |
| `ONEBRIDGE_EGRESS_<PROVIDER>` | Proxy URL per provider (for example `ONEBRIDGE_EGRESS_ANTIGRAVITY`, `ONEBRIDGE_EGRESS_FREE`); Antigravity goes `direct` when none is set (since v0.1.26), unless `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=false` forbids that off the Mac. Since v0.1.21 it becomes a read-only route assigned to that provider; unset it and the provider falls back to the route chosen in Settings → Network. Routes, per-account overrides and supervised SSH tunnels are managed in the dashboard (`docs/behavior/server.md`, ADR 0007) |
| `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT` | Default `true` since v0.1.26 (was `false`): Antigravity may use `direct` egress off the Mac, from the host's own IP. `false` forbids it, and the lane then needs `ONEBRIDGE_EGRESS_ANTIGRAVITY`. CLI, environment or `config.env` only; a settings row cannot set it |
| `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_ID`, `_SECRET` | Antigravity OAuth client (public client values, kept out of the code). Release binaries since v0.1.26 carry the secret from the CI secret `ANTIGRAVITY_OAUTH_CLIENT_SECRET` (build variable `ONEBRIDGE_BUILD_ANTIGRAVITY_CLIENT_SECRET`), so they need neither; a value here still wins. A local `cargo build` has no built-in secret |
| `ONEBRIDGE_SELF_UPDATE` | Default `true` (since v0.1.26): the dashboard may install a newer release (Settings → System). `false` turns the install off; the check and the "available" notice stay. CLI, environment or `config.env` only; a settings row cannot set it |
| `ONEBRIDGE_HOST_NAME` | Short host label shown in the dashboard and the host selectors (default: the OS hostname) |
| `ONEBRIDGE_BROWSER_LOGIN` | Default `true` on macOS, `false` elsewhere: Gemini/Antigravity Login with Google and Login with Command Code open a browser on this host. Where that is not allowed (a remote/tunnel dashboard, or the setting is off), only Antigravity hands back the sign-in link and takes the pasted address the browser lands on (`flow: "redirect"`, `docs/behavior/antigravity.md`); Command Code offers its API key only, because its sign-in posts the key to this host's loopback address (since v0.1.28, `docs/behavior/commandcode.md`); Gemini gets `409 browser_login_unavailable` and takes a pasted credential |
| `ONEBRIDGE_PUBLIC_API` | Default `false`. `true` lets `/v1` and `/p/<provider>/v1` answer requests that come through the Cloudflare tunnel, with an API key; a wrong key locks out only its own client address for a minute after 5 tries; `/mcp` stays loopback-only. Environment, CLI or `config.env` only (ADR 0008) |
| `ONEBRIDGE_TZ` | Time zone for the scheduler |
| `ONEBRIDGE_CF_ACCESS_TEAM`, `ONEBRIDGE_CF_ACCESS_AUD` | Validate Cloudflare Access JWTs on tunnel traffic |
| `ONEBRIDGE_R2_ACCOUNT_ID`, `_BUCKET`, `_ACCESS_KEY_ID`, `_SECRET_ACCESS_KEY` | Off-site backups to R2 |

`onebridge --help` lists the commands: `serve`, `doctor`, `key export`, `keys list|create|revoke`, `accounts list`, `import --from <source> [--dry-run]`, `agy …` (macOS).

API surface (PRD §6): `/v1/chat/completions`, `/v1/responses`, `/v1/models`, `/v1/images/generations`, `/v1/videos/generations`, `/v1/media/<id>`, `/p/<provider>/v1/*` (drop-in base URL for the old bridges), `/mcp` (Streamable HTTP), `/api/admin/*`. `/mcp` answers only on loopback. `/v1` and `/p` answer through the tunnel only when `ONEBRIDGE_PUBLIC_API` is on (ADR 0008), else they are 404 there too.

Requests from the same machine (loopback, no proxy headers) need no admin key. Everyone else signs in with the admin key (the public dashboard uses no Cloudflare Access).

## Commands

| Command | What |
|---|---|
| `make check` | Everything CI runs: web build, `cargo fmt --check`, clippy `-D warnings`, `cargo test --workspace --features ob-core/testkit`, web typecheck, lint and tests |
| `make build` | Release binary with the dashboard embedded |
| `onebridge login <provider> [--peer <id\|name>]` | Starts a sign-in on the running local instance; with `--peer` the account is saved on that peer only |
| `onebridge import [--from …] [--dry-run] [--activate]` | Reads the old bridges' state into the database; gsb accounts land paused unless `--activate` (see `docs/behavior/import.md`) |
| `make web` | Dashboard build only (into `crates/ob-server/webui/dist`) |
| `cd web && ONEBRIDGE_URL=http://127.0.0.1:20140 bunx vite` | Dashboard dev server against a running instance |
| `cargo bench -p ob-server --features ob-core/testkit` | Baseline latency benchmarks (`stack`, `upstream`, `sse`) |
| `python3 scripts/latency.py --base <url>/v1 --model <id> --key-env <VAR> [--stream] [--n 20] [--admin http://127.0.0.1:20140]` | Live TTFT and total latency for one model (at most 20 requests, at most 2 in parallel); with `--admin` on loopback it splits OneBridge's time into before and inside the provider call from the request timeline |
| `make release` | Tags `v<workspace version>` (clean tree, new tag only) and pushes it; `.github/workflows/release.yml` builds `x86_64-unknown-linux-gnu` (in a `debian:bookworm` container, so it links against bbserver's glibc 2.36) and `aarch64-apple-darwin` on native runners and attaches the archives with `SHA256SUMS` |
| `make deploy-bbserver [TAG=vX]` / `make deploy-mac [TAG=vX]` | `deploy/deploy.sh`: download + checksum on the Mac, DB snapshot (`sqlite3 VACUUM INTO`), keep `onebridge.prev`, atomic `mv -f`, restart, poll `/readyz` for 30 s (180 s on the Mac: each new release binary must be allowed to read the master key from the Keychain once, "Always Allow"), automatic rollback with the last 50 log lines on failure |

Service files: `deploy/onebridge.service` (bbserver, `~/apps/onebridge/`, env file `onebridge.env` and `master.key` 0600 in the app folder via `LoadCredential`, loopback `:20140`) and `deploy/dev.onebridge.plist` (Mac LaunchAgent `dev.onebridge`, master key in the Keychain, logs in `~/.onebridge/logs`; disabled since 2026-12-10, kept for a rollback). Since v0.1.23 Antigravity on bbserver leaves directly (`ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT`), so the home-IP tunnel LaunchAgent `engineer.badry.agy-egress-tunnel` and its plist are retired. First-install steps are in the comments at the top of `deploy/deploy.sh`. Since v0.1.26 the dashboard can install a release itself (`docs/behavior/server.md`, "Dashboard self-update"). On bbserver that needs the v0.1.26 unit (`ReadWritePaths=/home/admin/apps/onebridge`, start limit 10 in 60 s): copy `deploy/onebridge.service` to `/etc/systemd/system/` once, then `sudo systemctl daemon-reload` and restart. Until then, the dashboard shows the `deploy.sh` command instead. Every install keeps `onebridge.prev` next to the binary.

CI (`.github/workflows/ci.yml`) runs `make check` on every pull request and on pushes to `main`.

## Baseline benchmark (M0)

Apple M4, load average about 3, 2,000 iterations per case. Target from PRD §10: overhead under 5 ms p95.

| Case | Overhead p50 | Overhead p95 |
|---|---|---|
| Server stack, `GET /health` (full middleware vs bare axum) | 0.005 ms | 0.019 ms |
| Server stack, `GET /api/admin/capabilities` | 0.008 ms | 0.006 ms |
| Upstream path, time to first event (client + timeouts + SSE vs raw reqwest) | 0.001 ms | 0.002 ms |
| Upstream path, full 200-event stream | 0.070 ms | 0.076 ms |

The SSE parser reads about 1.8 million events/s (226 MiB/s) on a 1 MiB stream in random chunks.

## Live latency (round 5, 2026-12-08)

Measured on loopback with `scripts/latency.py`, tiny prompts, streaming, the owner's own accounts.

- **a, upstream**: the provider call up to its first committed event, from OneBridge's request timeline (`upstream_ms`). There is no separate direct client; this is the upstream's share of b.
- **b, OneBridge**: time to first token at the client through `/p/<provider>/v1`.
- **c, 9router**: the same model through 9router (`127.0.0.1:20130`). Its `fpi` node points at OneBridge, so c is b plus the 9router hop.
- **Overhead**: b − a per request. Target (PRD §10): at most 5 ms p95.

| Host | Provider, model | Version | n | a p50/p95 ms | b p50/p95 ms | c p50/p95 ms | Overhead p50/p95 ms |
|---|---|---|---|---|---|---|---|
| bbserver | FreePi `deepseek-v4.1-flash` | v0.1.9 | 5 (b, c: 10) | 2490/3390 | 2724/3881 | 2880/3615 | 2/4 |
| bbserver | FreePi `deepseek-v4.1-flash` | v0.1.10 | 20 | 2832/4140 | 2835/4149 | – | 3/5 (max 9.4) |
| bbserver | FreePi `deepseek-v4.1-flash`, b and c interleaved | v0.1.10 | 10 + 10 | – | 3474/4295 | 3577/4605 | – |
| bbserver | FreePi `glm-5.3-flash` | v0.1.9 → v0.1.10 | 5 | 3782/4822 → 2974/3365 | 3782/4823 → 2975/3365 | – | 2/3 → 1/3 |
| bbserver | FreePi `qwen3.7-flash` | v0.1.9 → v0.1.10 | 5 | 4437/4604 → 3254/4044 | 4438/4605 → 3255/4045 | – | 2/3 → 1/3 |
| bbserver | free lane `kilo-auto/free` | v0.1.9 → v0.1.10 | 5 | 636/863 → 851/1037 | 638/866 → 854/1038 | – | 2/3 → 1/3 |
| bbserver | free lane `nvidia/nemotron-3.5-lightning:free` | v0.1.9 → v0.1.10 | 5 | 546/858 → 508/1430 | 547/859 → 511/1432 | – | 2/3 → 1/3 |
| Mac | free lane `kilo-auto/free` | v0.1.9 → v0.1.10 | 5 | 960/1242 → 987/2105 | 962/1244 → 988/2106 | – | 2/14 → 1/3 |
| Mac | free lane `nvidia/nemotron-3.5-lightning:free` | v0.1.9 → v0.1.10 | 5 | 592/645 → 654/703 | 593/646 → 655/704 | – | 1/3 → 1/2 |

Overhead was already inside the target at v0.1.9 and stays there; time to first token moves with the upstream (column a), not with OneBridge. The 9router hop adds about 100 ms p50 on top of OneBridge. After the deploy, three FreePi conversations of three turns each through 9router's `fpi` node all answered (9 of 9), with no "conversation belongs to another Freepi account" refusal.

Cells that did not answer after the deploy, and why:

| Cell | Result | Cause |
|---|---|---|
| free lane `stealth/tinsel-alpha` (bbserver) | 502 `upstream_empty_stream`, 3 of 3 | The upstream sends an empty stream. Since v0.1.10 this fails over without cooling the account. |
| free lane `opencode/*` (bbserver) | 429 "Free usage limit reached" | OpenCode's free quota for the account. |
| Command Code | 502 `no_active_account` | No account yet: paste an API key, or log in with Command Code on a host that can open a browser. The Go plan works only inside Command Code (`plan_not_supported`); OneBridge needs GOAT or above. |
| Gemini | Not served | Off on bbserver while gemini-stealth-bridge uses the cookies; no account on the Mac. |
| Antigravity (Mac) | Not served | No account imported on the Mac. |

## Live latency (round 6, 2026-12-08)

Same method as round 5 (`scripts/latency.py`, "Reply with OK.", streaming, n = 20 per cell, bbserver loopback, columns as above). Before = v0.1.13 (12:46–12:56 UTC), after = v0.1.14 (14:04–14:26 UTC). Stage marks on each `request.commit` (`docs/behavior/gemini.md`) show where the time goes.

| Cell | OK before → after | b p50/p95 ms | a p50/p95 ms | Overhead p50/p95 ms | Failures after |
|---|---|---|---|---|---|
| Gemini `gemini-4-carbon`, b | 7/20 → 20/20 | 19193/43504 → 11020/23071 | 13670/28020 → 9618/21933 | 2/30863 → 2/2 | none (before: 13× 404 `model_not_found` while the accounts with carbon were cooling) |
| Gemini `gemini-4-carbon`, c via 9router `gsb` | 0/20 → not run | – | – | – | 9router stopped by the owner during the run (before: 404, then 9router's breaker 503) |
| Gemini `gemini-4-hydrogen`, b | 19/20 → 13/20 | 13839/36346 → 7759/25916 | 12791/24449 → 7757/25914 | 2/30567 → 2/3 | 7× 502 `upstream_error_reply`, all at the end of the run |
| Gemini `gemini-4-hydrogen`, b, `reasoning_effort: low` | – → 0/20 | – | – | – | 20× 502 `upstream_error_reply` (same streak) |

- Failure rate for carbon went from 65% to 0%. The p95 overhead of about 30 s before came from 30 s first-byte timeouts that failed over to another account. After the fix the overhead is 2–3 ms.
- OneBridge's own share per request after the fix:
  - `prepared_ms` is 0 ms warm and up to 1.2 s cold;
  - headers arrive at 0.4–3.2 s;
  - the gates add 0 ms.
  - The rest is Google's time from headers to the first frame (3–18 s). The one first-byte timeout seen after the fix had no frame at all, so it was a real upstream stall.
- After about 60 Gemini requests in 14 minutes, Google answered every model on every account with a stock apology ("I encountered an error doing what you asked"), and it was still doing so at 14:27 for carbon too. That is the hydrogen failures and the whole `low` cell, so the thinking-default A/B is inconclusive. Treat 3 accounts at about 4 requests a minute as the ceiling for measuring Gemini web.

Private repository. All rights reserved.
