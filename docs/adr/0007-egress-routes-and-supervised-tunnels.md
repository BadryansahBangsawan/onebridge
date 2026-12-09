# ADR-0007: Named egress routes and SSH tunnels supervised by OneBridge

## Status
Accepted

## Date
2026-12-10

## Context
The exit IP matters per provider and per host. On bbserver Antigravity starts only with an egress set (it borrows the Mac's home IP), FreeCode answers "couldn't verify this device" from a cloud IP, and on the Mac the free lane is much faster through bbserver's IP (`docs/behavior/freelane.md`, "Mac egress through bbserver"). Until v0.1.20 the exit was a proxy URL per provider (`ONEBRIDGE_EGRESS_<PROVIDER>` or the Settings form, applied after a restart) or per account (`proxy_url`). The SSH tunnels between the two hosts ran as separate LaunchAgents outside OneBridge, so a dropped tunnel was invisible on the dashboard. Each provider also kept its own client pool, which did not notice when the tunnel behind a proxy reconnected.

## Decision
- Egress is a set of named routes (`direct`, proxy URLs, tunnel exits) stored in the database with sealed URLs. Each provider is assigned one route, and an account may override it. The precedence is: the account's route override, then the account's own proxy, then the provider's assignment, then direct. A route that cannot give a URL fails closed instead of going direct.
- OneBridge supervises the SSH tunnels itself (`ssh -N` child processes with backoff, health and a connection epoch) instead of LaunchAgents. A `share` tunnel lends this host's IP to a peer (`-R`); a `use` tunnel exposes a peer's IP as a local SOCKS route (`-D`).
- Pooled provider clients are keyed by `(connection epoch, proxy)`, so a reconnect gives fresh connections without a restart.
- The schema change only adds tables and one nullable column. The old settings and `accounts.proxy_url` are migrated once and left in place, so an older binary still runs on the same database.

## Alternatives Considered

### Keep per-provider proxy URLs and the LaunchAgent tunnels
- Pros: nothing new to build.
- Cons: changes need a restart, the tunnel state is not visible or testable from OneBridge, and two systems must be kept in step on each host.
- Rejected.

### A tunnel library inside the binary (for example `russh`)
- Pros: no child process.
- Cons: re-implements host keys, agent auth and the `~/.ssh/config` aliases the owner already uses; more code with security risk.
- Rejected: the system `ssh` with `BatchMode` reuses the existing keys and aliases.

### A separate egress daemon or WireGuard
- Pros: OS-level routing.
- Cons: another service to deploy and watch on every host; a whole-host VPN would also change the egress of unrelated services on bbserver.
- Rejected.

## Consequences
- The dashboard's Settings → Network tab shows routes with health and exit IP, which route each provider uses, and the tunnels; changes apply to the next request.
- A `share` tunnel clears a stale `sshd` listener on its remote port before connecting, so it takes over a port another forward holds. The LaunchAgent tunnels must be retired before a supervised tunnel uses the same port.
- Tunnels are not started automatically after an upgrade; the owner enables each one.
- Rollout (2026-12-10, v0.1.21): on the Mac, `share-20181` and `use-20183` replaced the two LaunchAgents, which were booted out before each tunnel was enabled.
- Credentials are verified through the route the account will use, so a login from a host does not leak that host's IP to an upstream that expects another.
