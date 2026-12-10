# `onebridge import` behaviour

`onebridge import [--from gsb|freepi|commandcode|agy|all] [--dry-run] [--path <dir>]` reads the old bridges' state (PRD §9 step 1) and writes accounts with sealed secrets. Old files are only read; re-running updates the same rows.

| Quirk implemented | Source | Test |
|---|---|---|
| gsb account document is the secret verbatim (`cookies` + cached `at`/`bl`/`fSid`), so rotation loses nothing | `gemini-stealth-bridge/internal/cookies/jar.go:38` | `gsb_accounts_and_web_credentials_become_gemini_rows` |
| `web-credentials.json` is imported as account `default`; account files are named by file stem | `gemini-stealth-bridge/internal/server/accounts.go:86-136` | same |
| gsb dedupes by lowercased email, newer `rotatedAt`/`capturedAt` wins, named file beats the web file on a tie | `internal/server/accounts.go:322-357` | same (older duplicate skipped) |
| gsb `disabled` and `quarantined`/`quarantineReason` survive the move | `internal/cookies/jar.go:60-62` | `gsb_keeps_disabled_and_quarantined_state` |
| `WEB_CRED_FILE` override is honoured | `internal/config/config.go:232` | fixture uses default path; override covered by `path_overrides_the_single_source_root` for the root |
| (removed in v0.1.23) freecode `credentials.json` stays the stored secret; `installation.json` becomes `meta.installation` (provider reads meta) | `freecode-bridge/auth.go:32`, `identity.go:54-90` | `freecode_credentials_and_installation_are_imported` (also parses the secret with `ob_freecode::FreecodeCredential`) |
| (removed in v0.1.23) `FREECODE_BRIDGE_HOME` relocates the state dir | `freecode-bridge/config.go:78` | `--path` test covers relocation; env path same helper |
| FreePi reads `FREEPI_TOKEN`, `FREEPI_CREDENTIALS` / `~/.free-pi/agent/credentials.json`, and old `config.env` files; per-config accounts, dedupe per `user_id` from the JWT | `freepi-bridge/src/bridge.rs:824-845`, `src/config.rs:1-90` | `freepi_configs_dedupe_on_user_id` |
| `config.env` parsing strips quotes and `#` comments like the old loader | `freepi-bridge/src/config.rs` | `env_files_keep_quotes_and_drop_comments` |
| Command Code key found under `api_key`, `apiKey`, `COMMANDCODE_API_KEY`, `COMMAND_CODE_API_KEY`; must start with `user_` | `CommandCode-Bridge/auth.go:108`, `management.go:211-225` | `commandcode_imports_auth_and_cpa_files_once` |
| CPA auth files `commandcode-bridge-*.json` imported when present (same key in both files stays one row) | `CommandCode-Bridge/README.md:69` | same |
| Command Code plan/priority preset and per-account model list preserved in the canonical secret | `CommandCode-Bridge/auth.go:30-48,120-160` | same (`plan=pro` → priority 5, parsed by `ob_commandcode::Credential`) |
| agy profiles come from `profiles.json` only; refresh token stays in the keyring and the row is secret-less with `meta.linked_to_agy=true` + fingerprint | `agy-profiler/src/vault.ts:3-60` | `agy_profiles_become_secretless_linked_accounts` |
| A dry run classifies against the current DB but writes nothing; with no DB it creates none | PRD §9 step 1 | `dry_run_writes_nothing`, `dry_run_without_a_store_still_reports`, `dry_run_creates_no_database_and_writes_nothing` |
| Old files are only read | PRD §9 step 1 | `old_files_are_never_changed` |
| No secret reaches the summary | PRD §8 | `secrets_never_reach_the_report`, CLI test asserts the cookie marker is absent |
| Re-import updates the same row (identity or provider+name); FreePi collapses two configs with one `user_id` | PRD §9 step 1 | `re_import_updates_without_duplicating`, `freepi_configs_dedupe_on_user_id` |

## Limits

- gsb's live Chrome cookie database (`BRIDGE_COOKIE_DB`) is not read; that source reports a skip and points at Login with Google.
- agy rows use provider id `agy`, carry no secret (the refresh token stays in the keyring) and set `meta.linked_to_agy` plus the fingerprint; agy's `models.json` is not copied.
- The CPA auth folder for Command Code is `CPA_AUTH_DIR` (default `~/.cli-proxy-api`), unverified against a real CPA install.
- `--dry-run` on an existing home opens SQLite read-only in effect (no account row changes); without a home it creates nothing.

## Live check (2026-12-07, Mac, dry run)

Against the real Mac state: freecode, FreePi and Command Code each one account, seven agy profiles; gsb skipped (no gsb state on the Mac; it lives on bbserver), the old `~/.freepi-bridge/config.env` skipped (no `FREEPI_TOKEN`). No secret printed, nothing written.

## Dashboard import and the gsb pause (2026-12-07)

- `GET /api/admin/import/sources` lists this host's sources (`gsb`, `freepi`, `commandcode`, `agy`; `freecode` removed in v0.1.23) with the path read (primary file, or the state folder for gsb/agy), whether it was found and how many accounts it holds. `POST /api/admin/import {sources?, activate?}` runs the same planners as the CLI and answers `{imported: [{provider, name, updated}], skipped: [{source, reason}]}`. Files are only read; re-running updates.
- New accounts from gsb land `paused` with reason `imported from gsb: resume after gemini-stealth-bridge is stopped`, because gsb and OneBridge must never rotate the same cookie jar at once. `--activate` (CLI) or `activate: true` imports them active; use it only after `gemini-stealth-bridge` is stopped. A re-import keeps a status the owner already set; gsb `disabled`/`quarantined` still win. Tests `import::tests::gsb_accounts_are_paused_until_the_bridge_is_stopped`, `other_sources_still_import_active`. Up to v0.1.6 the pause stopped chats only: the Gemini rotate job still rotated paused jars, which logged three gsb accounts out during the cut-over. Since v0.1.7 a paused account leaves the provider's rotation at the next rebuild (`docs/behavior/gemini.md`, "Paused accounts and stock apologies").

## Importing into a running instance (2026-12-07)

`onebridge import` writes straight to the database; a running `onebridge serve` loads its account pool at start, so it serves CLI-imported accounts only after a restart (`sudo systemctl restart onebridge` on bbserver). Seen on bbserver: Gemini accounts imported with the CLI answered `no_active_account` until the restart. Whether the dashboard route `POST /api/admin/import` needs the same restart is not checked yet. After the restart, a provider whose catalog was empty needs a model sync (`POST /api/admin/models/sync`) before chats resolve.

## Command Code credential format (2026-12-08, v0.1.9)

- The credential `type` is trimmed and lower-cased like `auth.go:normalizeCredential`, so any spelling of `commandcode-bridge` is accepted.
- A legacy `priority` (1-10) with no `plan` and no `priority_override` is kept as the override, like `auth.go:134-142`.
- Tests `import::tests::commandcode_import_keeps_the_old_bridge_credential_format`, `::commandcode_import_keeps_legacy_priority_without_plan_or_override`.

## Dashboard import reads the user's home (2026-12-08, v0.1.13)

- `GET /api/admin/import/sources` and `POST /api/admin/import` read the old bridges' state from the user's home (`$HOME`), the folder `onebridge import` reads, never from `ONEBRIDGE_HOME` (OneBridge's own folder). Before v0.1.13 the dashboard looked under `~/.onebridge/` and found nothing on either host. `HttpImporter::for_user` takes the environment and shares `user_home` with the CLI, so the two cannot drift. Test `import::http_tests::dashboard_sources_read_the_user_home_not_the_onebridge_home`.
- Live run on the Mac (2026-12-08, CLI with `--activate`): 10 added (freecode, FreePi, Command Code, seven agy profiles); gsb (no state on the Mac) and the old `~/.freepi-bridge/config.env` (no `FREEPI_TOKEN`) skipped. Command Code's `auth.json` holds no model selection, so that account starts with an empty allowlist; models are enabled in the dashboard.
