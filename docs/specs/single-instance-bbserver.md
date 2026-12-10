# One OneBridge instance, on bbserver, with a public `/v1`

Approved by the owner in chat on 2026-12-10:
- "bbserver saja": one OneBridge, one dashboard, one request log.
- "Buka /v1 ke internet", chosen over an SSH forward.
- "Pindah sekalian" for the omp roles that still point at the stopped 9router.

## Goal

omp on the Mac uses the bbserver instance over `https://onebridge.badry.engineer`, and the Mac runs no OneBridge. Done when all of these hold:
- an omp request shows in the Logs page of `onebridge.badry.engineer`;
- `/mcp` and the admin API are as closed as before;
- antigravity on bbserver still leaves through the home IP.

## Plan

1. **Code (v0.1.22): `ONEBRIDGE_PUBLIC_API`.** An environment-only flag, off by default; the settings table and the settings route may not set it.
   - When it is on, `/v1/*` and `/p/{provider}/v1/*` answer requests that came through the Cloudflare tunnel, with the same API-key auth as on loopback.
   - `/mcp` stays loopback-only.
   - A wrong key from a tunnel client counts against that client's `CF-Connecting-IP` (trusted only when the socket peer is loopback, which is `cloudflared`). After 5 failures in 60 s that IP gets `429` with `Retry-After`. Other IPs, and therefore omp, are not affected.
2. **Deploy.** Run `deploy.sh bbserver` only, and add `ONEBRIDGE_PUBLIC_API=true` to bbserver's `onebridge.env` (back up the file first).
3. **Accounts.**
   - The Mac's Command Code and FreePi accounts are imported on bbserver from their source files (`POST /api/admin/accounts/import`, verified from bbserver's egress).
   - The Mac's FreeCode account is expired, and bbserver already has an active one, so it is not moved.
4. **omp.** Back up `~/.omp/agent/models.yml` and `config.yml` first.
   - A new pool key `omp-mac` is created on bbserver.
   - The `freepi` provider moves to `https://onebridge.badry.engineer/p/freepi/v1` and the `onebridge` provider to `https://onebridge.badry.engineer/v1`, both with that key.
   - Roles on `9router/gsb|ag|agcpy|fpi/...` move to the matching `onebridge/<provider>/<model>`; roles with no OneBridge model (`hms`, `xpl`) are reported, not guessed.
5. **Mac cut-over.**
   1. Disable and unload `dev.onebridge`. This also ends its tunnels `use-20183` and `share-20181`.
   2. A LaunchAgent keeps `ssh -N -R 127.0.0.1:20181 bbserver` up, so antigravity keeps the home IP.
   3. The Mac's `~/.onebridge`, binary, plist and Keychain item stay until 2026-12-24.
   - Rollback: re-enable `dev.onebridge`, unload the new LaunchAgent, and restore the omp files.

## Rollout (2026-12-10)

| Step | Result |
|---|---|
| v0.1.22 | PR #35, CI green, tag `v0.1.22`, `deploy.sh bbserver` (DB snapshot `backups/onebridge-20261210-122611.db`). `ONEBRIDGE_PUBLIC_API=true` added (backup `onebridge.env.bak-20261210-public-api`). Through the tunnel: `/readyz` 200, `/v1/models` and `/p/freepi/v1/models` 401 without or with a wrong key, `/mcp` 404. |
| Key | Pool key `omp-mac` (`key_iQh5WH3fUsqff0rW`) on bbserver. The bbserver key `omp` (pool, mcp, mcp_admin) was already there and is left as it was. |
| omp | Backups `~/.omp/agent/{models,config}.yml.bak-20261210-123042-onebridge`. `freepi` and `onebridge` point at bbserver with `omp-mac`. Moved: `9router/gsb/gemini-4-carbon` (5 roles) and `gemini-4-neon` (1) → `onebridge/gemini/…`; `9router/ag|agcpy/gemini-4-hydrogen-high` (7) → `onebridge/antigravity/…`; `9router/fpi/deepseek-v4.1-flash` (1) → `freepi/deepseek-v4.1-flash`. Left on 9router, no OneBridge model chosen: `9router/hms/deepseek-v4.1-flash-free` (15 roles) and `9router/xpl/gpt-6.2-astra` (2). |
| Mac | `dev.onebridge` booted out and disabled; no tunnel process left. `engineer.badry.agy-egress-tunnel` loaded; bbserver's `env:antigravity` route tests `ok` with the home exit IP. |
| Accounts | The Mac's FreePi account (identity differs from bbserver's three) imported as `mac` after the Mac instance stopped: `201`, active. The Command Code source file `~/.commandcode/auth.json` no longer exists, so that account was not moved; its sealed copy stays in the Mac database. No omp role uses Command Code. |
| Checks | omp `-p --model=freepi/glm-5.3-flash` answered `ok`; its 5 requests show in bbserver's log under `omp-mac`, all 200. Streamed `gemini/gemini-4-carbon` 200 (TTFT 3.1 s) and `antigravity/gemini-4-hydrogen-high` 200 (TTFT 5.8 s) with the omp key. |

Found during the rollout, not caused by it:
- Only one Gemini account on bbserver is active. `stockml` expired at 12:28 (cookie rotation rejected), before the first omp request at 12:32; `habibburahman2004` expired at 07:50. `geminibadry` and `stockml` carry the same secret hint, so they may share one cookie jar (not checked).
- `gemini/gemini-4-neon` was `unhealthy (timeout)`. One omp prompt sends several requests at once; with one Gemini account most got `account_busy` and the rest `upstream_first_byte_timeout` (30 s).

## Accepted costs

- `/v1` is reachable from the internet with an API key; keys are 256-bit random, revocable, and scoped.
- Cloudflare ends a request whose response headers take longer than its proxy read timeout (100–125 s). OneBridge sends headers with the first delta, so streams are fine; a non-streamed answer slower than that gets `524`.
- Login with Google (Gemini, Antigravity) has no Chrome on bbserver: Gemini uses the cookie paste, and Antigravity needs a temporary Mac instance when it must sign in again.
- FreeCode sign-in from bbserver's IP is blocked upstream, so a future re-login needs an egress route through `127.0.0.1:20181`.

## Docs

- New ADR 0008 (single instance and public `/v1`). It supersedes PRD §5.9.1 "Klien di Mac (omp) memakai instance Mac" and the "no public API hostname" rule in PRD §8.
- Updates to `docs/behavior/server.md`, `README`, deploy notes, bbserver `~/apps/LAYOUT`, and memory.
