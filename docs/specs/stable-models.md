# Stable models for clients, and bulk remove

Owner request 2026-12-10: clients such as omp's `onebridge` provider (model discovery through `/v1/models`) should see only stable models, with a switch for it on the dashboard; removing models should work on a selection.

1. **Stable rule** (per model): the model is listed by the health sweep, its last health check passed (`healthy`), and it is not removed or gone.
   - When it served at least 5 requests in the last 24 h, its success rate must also be at least 90% and its TTFT p50 at most 10 s. With fewer requests, the health check decides alone (a minimum request volume, as in Envoy's success-rate outlier detection).
   - A listed model with no verdict yet (`unknown`) sits on a lane without health checks (Antigravity), so its traffic decides alone.
   - The server recomputes the rule after each health sweep, catalog sync, remove or restore, and every minute with the auto stats job. A model leaves the list as soon as it fails the rule and comes back as soon as it passes again.
2. **Switch "Models clients see"** on the Models page: `Stable only` (default) or `All working` (today's rule: listed by the health sweep). It is stored per host in `settings` and takes effect at once, without a restart. It changes only `/v1/models` and `/p/<provider>/v1/models`. A client that names a model explicitly is still routed as today, so 9router's fixed model ids keep working.
3. **Models page**:
   - a `Stable` badge on the models clients see;
   - a `Stable` option in the state filter;
   - `stable: bool` in each model's admin JSON.
4. **Bulk select**:
   - a checkbox on every row, plus a header checkbox that selects every row in the current filter;
   - a bar shows `N selected` with Remove and Clear, and in the Removed filter, Restore;
   - Remove opens a confirm dialog that names the count;
   - on a phone the checkboxes stay on the rows.
5. **API**:
   - `PUT /api/admin/settings/model-listing {"mode":"stable"|"all"}`;
   - `POST /api/admin/models/remove {"models":[{"provider","model_id"}]}` → `{removed}`;
   - `POST /api/admin/models/restore`, same body → `{restored}`.

   Each call takes at most 500 entries and runs in one transaction. Unknown or already-removed entries are skipped.
6. **Tests**:
   - an unstable model leaves `/v1/models` in `stable` mode and is back in `all` mode;
   - the 5-request minimum and the 90% and 10 s limits;
   - bulk remove and restore counts, including skipped entries;
   - web: the selection bar, the confirm dialog and Restore.
7. **Out of scope**: a per-key listing, refusing to route unstable models, and changes to `auto/*` scoring.
