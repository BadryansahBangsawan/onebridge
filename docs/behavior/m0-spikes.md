# M0 live spikes (2026-12-07)

The owner chose to answer the three M0 spikes (PRD §10) from the setup already running on bbserver and the Mac (9router-go, gemini-stealth-bridge 0.4.5, freepi-bridge 0.2.3), read-only, instead of new spare accounts. Secrets were never read out; only metadata, logs and counts.

| Spike | Verdict | Consequence for OneBridge |
|---|---|---|
| (a) Gemini cookie from a Mac browser used on bbserver, rotated > 35 min | Proven | M2 design stands |
| (b) Antigravity direct vs `agy -p` | Partial (no live connection left) | M4 repeats the live measurement with a spare agyp account over Mac egress |
| (c) FreePi `connect/start` + poll from the bbserver IP | Proven for `connect/start` | M1 login design stands |

## (a) Gemini
- gsb holds 4 active accounts whose cookies were exported from a browser on 2026-11-21 and imported with `gsb --import-cookie`. From bbserver they rotated 4,145 times (about 1,035 per account, every ~20 min) from 2026-11-21 15:08 UTC to 2026-12-07 with zero HTTP 401, 403 or `1016` (checked by the lead with `journalctl -u gemini-stealth-bridge`).
- The 7 older accounts, imported from the daily Brave profile on 2026-10-18, all died at once on 2026-11-21 with `401 rotation rejected: session cannot be renewed`. Importing from a daily browser profile shares the session with that browser; the isolated login with DBSC off (PRD §5.6.3) is required.
- Working jars hold 17 cookies, not 23: `AEC`, `LSID`, `__Host-1PLSID`, `__Host-3PLSID`, `__Host-GAPS`, `ACCOUNT_CHOOSER` are absent. OneBridge must accept any subset that includes the core cookies and keep what is present.
- Keep gsb's 60 s minimum between rotations per account and verify a new jar from the serving host's egress before saving it.
- Caveat: only 10 gsb chat requests went through 9router in that period, so heavy inference from the bbserver IP is lightly exercised.

## (b) Antigravity
- 9router-go has both paths in code: `antigravity` (direct Cloud Code, `daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse`) and `agy-acp` (spawns `agy`). All their connections were deleted on 2026-12-05/06, so nothing could be timed live.
- Historical data (2026-12-03..05): direct path true TTFT p50 3.2 s, p95 8.1 s (n=145). The agy-acp path's logged TTFT is wrong (it is stamped on a synthetic first chunk before `agy` runs); end-to-end latency cold (pool idle > 5 min) p50 11.3 s, warm p50 9.5 s.
- Seen from the bbserver datacenter IP: `403 PERMISSION_DENIED VALIDATION_REQUIRED` ("Verify your account to continue") and HTTP/2 header timeouts. 9router-go's ban check treats any `cloudcode-pa` `PERMISSION_DENIED` as a ToS ban; OneBridge must quarantine only on an explicit `TOS_VIOLATION`, and treat `VALIDATION_REQUIRED` as `expired` (needs the owner to verify the account).
- 9router-go chat requests send no `X-Client-Name`/`X-Client-Version` and a `User-Agent` that claims windows/amd64 while `lcaMetadata` says linux/amd64. OneBridge keeps the identity consistent across chat, quota and onboarding.

## (c) FreePi
- `POST https://api.freepi.ai/auth/connect/start` from the bbserver IP returned 200 with `session_id`, `poll_secret`, `token`, `confirm_code`, `connect_url` (token in the `#t=` fragment), `expires_in` 1800 and `interval` 2. The login was not completed.
- Both bbserver FreePi accounts were logged in with `free-pi-cli --device-login` (one on the Mac, copied over) and hold 90-day JWTs that expire 2027-02-13.
- freepi-bridge reports an ad impression every 10 minutes even while idle. OneBridge keeps ad reports reactive (`403 ads_required`, `409 model_at_capacity`), as PRD §5.6.1 says.

## Live setup facts the migration must cover
- 9router-go also routes `bansos-router` (127.0.0.1:17070) and external OpenAI-compatible nodes; they stay in 9router unless the owner moves them.
- `freepi-bridge-2` (8790) runs but is not registered in 9router-go; only `fpi` (8787) is.
- No freecode node is registered in 9router-go; the Mac's freecode bridge (:8788) was down on 2026-12-07 while its reverse tunnel to bbserver :8791 was up.
