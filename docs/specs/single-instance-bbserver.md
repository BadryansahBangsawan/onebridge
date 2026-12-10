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

## Accepted costs

- `/v1` is reachable from the internet with an API key; keys are 256-bit random, revocable, and scoped.
- Cloudflare ends a request whose response headers take longer than its proxy read timeout (100–125 s). OneBridge sends headers with the first delta, so streams are fine; a non-streamed answer slower than that gets `524`.
- Login with Google (Gemini, Antigravity) has no Chrome on bbserver: Gemini uses the cookie paste, and Antigravity needs a temporary Mac instance when it must sign in again.
- FreeCode sign-in from bbserver's IP is blocked upstream, so a future re-login needs an egress route through `127.0.0.1:20181`.

## Docs

- New ADR 0008 (single instance and public `/v1`). It supersedes PRD §5.9.1 "Klien di Mac (omp) memakai instance Mac" and the "no public API hostname" rule in PRD §8.
- Updates to `docs/behavior/server.md`, `README`, deploy notes, bbserver `~/apps/LAYOUT`, and memory.
