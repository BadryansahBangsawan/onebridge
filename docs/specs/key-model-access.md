# Per-key model access and a Gemini default effort

Owner request 2026-12-10: limit which models an API key may call, copied from 9router's key model access (`9router-go/internal/handlers/chat/access.go`, `internal/providers/modelpattern.go`, `web/src/components/keys/ApiKeyPolicyModal.svelte`); and a place to set Gemini's default thinking effort.

1. **Store**: migration `0013` adds `api_keys.allowed_models` (JSON array, default `[]`). An empty list allows every model, as today. The key row is already read on every request, so the check costs no extra query.
2. **Entries** (9router's language):
   - an exact model id, compared case-insensitively;
   - `*` as a wildcard that may span `/` (`gemini/*`, `*hydrogen*`);
   - `!x` or `-x` to deny. A list holding only deny entries allows everything except them.
3. **What is matched**:
   - the model as the client typed it, without an `@think=` suffix;
   - the resolved `provider/model`. On `/p/<provider>` a bare id counts as `<provider>/<id>`.
   - A combo or `auto/*` name is matched by that name. Allowing a combo allows the models it routes to.
4. **Enforcement**:
   - `/v1/chat/completions`, `/v1/responses`, `/p/<provider>/v1/chat/completions`, and image and video generation answer `403 model_not_allowed` ("This API key is not allowed to use model X") before routing. The refusal is logged as a failed request.
   - `/v1/models` and `/p/<provider>/v1/models` list only allowed models.
   - A stored list that cannot be read denies every model. A broken list never opens a key.
5. **API**:
   - `POST /api/admin/keys` takes `allowed_models`.
   - New `PATCH /api/admin/keys/{id} {"allowed_models": [...]}`.
   - The key list returns the field, and rotate keeps it.
   - Validation: at most 200 entries, each 1–200 characters. Entries are trimmed and case-insensitive duplicates are dropped; anything else is a 400.
6. **Dashboard, Keys page**:
   - a "Model access" section in the create dialog and in a new "Edit access" dialog on each key;
   - a searchable picker over the published models, combos and auto profiles;
   - chips with ×, and the empty state "Every model is allowed";
   - "Add a pattern" with the `*` and `!` hint.
   - Each key row shows "All models" or "N models".
7. **Gemini default effort**:
   - setting `provider.gemini.settings.default_effort`: `low`, `medium` or `high`;
   - the default is `medium`, today's behaviour;
   - it applies live through `apply_settings`, and only when the client sends no effort and no `@think=`;
   - a select in Gemini's provider settings dialog.
8. **Tests**:
   - store round trip and migration;
   - 403 on each entry point, wildcard and deny-only lists, the `/p/` path, a combo, fail-closed;
   - filtered model lists;
   - web: picker, chips, pattern, edit;
   - Gemini: the default applies only without a client effort.
9. **Out of scope**: 9router's plans, budgets and rate limits per key, a deny-all key (revoke the key instead), and limits on MCP tools (an MCP key is an admin-side scope).
