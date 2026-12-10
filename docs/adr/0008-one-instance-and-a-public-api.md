# ADR-0008: One OneBridge instance on bbserver, with `/v1` served through the tunnel

## Status
Accepted

## Date
2026-12-10

Rolled out the same day with v0.1.22; see the rollout table in `docs/specs/single-instance-bbserver.md`.

## Context
OneBridge ran as two instances: one on the Mac for local clients (PRD §5.9.1: "Klien di Mac (omp) memakai instance Mac") and one on bbserver for 9router. Each instance has its own database, accounts, keys and request log, and so its own dashboard. The owner opened the public dashboard (`onebridge.badry.engineer`, which is bbserver) and could not find the requests omp had just made, because omp used the Mac instance. 9router, the only client of the bbserver instance, had been stopped since 2026-12-08, and its key was revoked on 2026-12-10.

The owner asked for one instance, chose bbserver, and chose to reach it over the internet instead of an SSH forward. PRD §8 had made `/v1`, `/p/*` and `/mcp` loopback-only: a request that came through the Cloudflare tunnel was answered 404.

## Decision
- One instance, on bbserver. The Mac instance stops, and omp on the Mac uses `https://onebridge.badry.engineer/v1` and `/p/<provider>/v1` with its own API key.
- `ONEBRIDGE_PUBLIC_API` opens `/v1/*` and `/p/{provider}/v1/*` to tunnel requests, with the same API-key auth as loopback.
  - It is off by default, and only the environment, the CLI or `config.env` can turn it on; a settings row cannot.
  - `/mcp` stays loopback-only even with the flag on, because its tools include admin actions.
- A wrong key from a tunnel client counts against that client's `Cf-Connecting-IP`. The header is trusted only when the socket peer is loopback, which is `cloudflared` on this host. After 5 failures in 60 s that address gets `429` with `Retry-After`; other addresses, and loopback, are not affected.
- `GET /api/admin/capabilities` reports `https://<tunnel host>/v1` as `api_base` to a dashboard reached through the tunnel while the flag is on, so "Copy endpoint" hands out an address that works off the host.

## Alternatives Considered

### Keep two instances, joined by the dashboard host switch (PRD §7 peers)
- Pros: no change to the API's exposure; omp keeps a loopback hop.
- Cons: two databases, two key sets and two request logs remain; the owner asked for one.
- Rejected by the owner.

### One instance on the Mac
- Pros: Login with Google and FreeCode sign-in work there; omp stays on loopback.
- Cons: the public dashboard goes away, and everything stops while the Mac sleeps.
- Rejected by the owner.

### One instance on bbserver, reached through an SSH forward from the Mac
- Pros: `/v1` stays off the internet, and no code changes.
- Cons: every client depends on an SSH process on the Mac, and only the Mac can use the API.
- Rejected by the owner in favour of a keyed public endpoint.

### Cloudflare Access service token in front of `/v1`
- Pros: Cloudflare would refuse unauthenticated traffic at the edge.
- Cons: every client must send two extra headers. The owner had already chosen key-only access for the dashboard.
- Not adopted; it can be added later without a code change, because the tunnel check stays in place.

## Consequences
- The PRD rule "no public API hostname" (§8) and the §5.9.1 rule that Mac clients use the Mac instance no longer hold once the flag is on.
- Keys are now an internet-facing credential. They are random, revocable and scoped, and they are never accepted in the query string.
- Cloudflare ends a request whose response headers take longer than its proxy read timeout (100–125 s). Streams are fine because OneBridge sends headers with the first delta; a non-streamed answer slower than that gets `524`.
- bbserver has no browser. Re-login for Gemini uses the cookie paste, and Antigravity needs a temporary Mac instance. FreeCode sign-in from bbserver's IP is blocked upstream, so it needs an egress route through the Mac.
- Antigravity on bbserver still leaves through the home IP. Once the Mac instance stops, its supervised `share-20181` tunnel goes with it, so a LaunchAgent on the Mac keeps `ssh -R 127.0.0.1:20181 bbserver` up. Update 2026-12-10: the owner chose direct egress from bbserver for Antigravity (`ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT`, `docs/behavior/antigravity.md`); after that rollout the tunnel is needed only for a FreeCode re-login. Update 2026-12-10 (v0.1.23): FreeCode was removed, so the tunnel and its LaunchAgent are retired once Antigravity runs direct.
