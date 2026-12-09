# Remove a model from the dashboard

Owner request 2026-12-09: "tambahkan pilihan untuk remove model". The Mac lists 111 Command Code models the upstream no longer offers (`gone`), and omp still picked one of them (`inkling-2-small:free`).

1. **Models page, model inspector:** a `Remove` button. A confirmation dialog names the action and the model ("Remove `commandcode/thinkingmachines/inkling-2-small`?") and says what happens. Escape and Cancel close it; the button is disabled while the request runs.
2. **Bulk for gone models:** when the current filter shows `gone` models, a `Remove all gone (n)` button with the same confirmation.
3. **API:** `DELETE /api/admin/models/{provider}/{model_id}` → 204; `POST /api/admin/models/remove-gone {provider?}` → `{removed: n}`. Unknown model → 404.
4. **What remove does:** the row gets state `removed` (a tombstone), its override and account selection are dropped, and it leaves the router catalog: `/v1/models` never lists it, a request for it answers 404 `model_not_found`, combo steps naming it are skipped like `gone` ones.
5. **Sync keeps it removed:** if the upstream still offers the model, a catalog sync does not bring it back. A removed model the upstream no longer offers stays removed.
6. **Restore:** a `Removed (n)` filter on the Models page lists removed models with a `Restore` action (`POST /api/admin/models/{provider}/{model_id}/restore`). Restored models come back as `new` (hidden until they pass a health check) when the upstream still offers them, otherwise as `gone`.
7. **Out of scope:** removing a provider's whole catalog, and editing omp's config.

Tests: store (tombstone survives sync, restore), server (DELETE/remove-gone/restore, `/v1/models` and routing exclude removed), web (dialog, bulk, filter, restore; empty and error states).
