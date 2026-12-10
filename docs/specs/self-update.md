# Self-update from the dashboard

Owner request 2026-12-10, approved the same day: a new OneBridge release should appear in the dashboard and be installable from there, like 9router's updater (`9router-go internal/updater`: a 6-hour check, "update available", a one-click download, a SHA256 check, a binary swap and a restart).

1. **Check.**
   - A background job runs every 6 h and reads `GET https://api.github.com/repos/BadryansahBangsawan/onebridge/releases/latest`: public, no token, 10 s timeout, User-Agent `onebridge/<version>`. It compares the release with the running version by semver and only counts a newer one.
   - The result is cached in memory. A failed check keeps the last good result and records the error.
   - `GET /api/admin/update?refresh=1` forces a check, at most once per 60 s.
2. **Show.** When a newer release exists, Settings → System shows "OneBridge vX available" with a link to the release notes, and the sidebar's Settings item shows a dot.
3. **Install.** `POST /api/admin/update` (admin only, one at a time) does the same steps as `deploy/deploy.sh`:
   1. Download `onebridge-<target>.tar.gz` and `SHA256SUMS` from that release (size cap, timeouts), verify the checksum, extract, and check that `onebridge.new --version` prints the expected version.
   2. Snapshot the database with the existing backup code into `~/.onebridge/backups`.
   3. Copy the running binary to `onebridge.prev` and rename `onebridge.new` over it (same folder, so the swap is atomic).
   4. Write the marker, then shut down gracefully and exit with code 75, so the service manager restarts it (systemd `Restart=on-failure`, launchd `KeepAlive.SuccessfulExit=false`).
4. **Rollback.**
   - The marker is `~/.onebridge/update.json` (`from`, `to`, `attempts`).
   - At start, a binary whose version equals `to` increments `attempts`. On the 3rd start that never reached ready, it copies `onebridge.prev` back and exits 75, so the old version comes back.
   - Whichever version reaches ready deletes the marker and emits `update.applied` (or `update.rolled_back`).
   - The database snapshot is never restored automatically; `docs` explain the manual restore.
5. **When install is supported.** All of these must hold:
   - it runs under systemd (`INVOCATION_ID` is set) or under launchd on macOS (the parent pid is 1);
   - the target is published (`x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`);
   - the binary's folder is writable;
   - `ONEBRIDGE_SELF_UPDATE` is not `false` (env, CLI or `config.env`).

   Otherwise the dashboard shows the reason and the `deploy/deploy.sh` command.
6. **One-time change on bbserver.** The unit has `ProtectSystem=strict` with only `~/.onebridge` writable, so `deploy/onebridge.service` gains `ReadWritePaths=/home/admin/apps/onebridge`. It takes effect after the owner's next deploy and a `daemon-reload`. Until then, the dashboard shows the command.
7. **Not included.** Installing without a click; Windows and other targets; downgrades.

## API contract

`GET /api/admin/update` returns:

```json
{"current":"0.1.27","latest":"0.1.28","has_update":true,
 "release_url":"https://github.com/BadryansahBangsawan/onebridge/releases/tag/v0.1.28",
 "published_at":"2026-12-12T02:00:00Z","checked_at_ms":1765500000000,"check_error":null,
 "install":{"supported":false,"reason":"the binary folder is not writable",
            "command":"deploy/deploy.sh bbserver v0.1.28"},
 "state":"idle","state_error":null}
```

- `latest`, `release_url`, `published_at` and `checked_at_ms` are `null` until the first good check.
- `state` is one of `idle`, `downloading`, `restarting` or `failed`. `state_error` is set when the state is `failed`.

`POST /api/admin/update` takes `{"version":"0.1.28"}` and answers:

- `202` `{"state":"downloading","to":"0.1.28"}`; the work continues in the background.
- `409`, with one of these codes:
  - `update_not_available`: the version is not the latest newer release;
  - `update_in_progress`;
  - `self_update_unsupported`: the message is the reason.

Events: `update.available` (`to`), `update.applied` (`from`, `to`), `update.failed` (`to`, `error`), `update.rolled_back` (`from`, `to`).

## Tests

- Version comparison, and a failed check that keeps the cached result.
- A checksum mismatch aborts and leaves the binary unchanged.
- A swap writes `.prev` and the marker.
- Rollback after 3 starts that never reached ready.
- Install is unsupported outside a service manager, and with the switch off.
- A second POST while one runs gets 409.
