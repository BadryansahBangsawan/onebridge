# Group and merge custom providers

Owner request 2026-12-10, approved the same day. Today one upstream with 4 keys becomes 4 cards (`fp1`…`fp4`), because before v0.1.25 a custom provider needed its key on the instance. Since v0.1.25 a custom provider can hold one key per account. The goal is one provider with 4 accounts: one card, failover and rotation between keys, and one model prefix.

1. **List.** `GET /api/admin/providers` entries of kind `openai-compat` gain `base_url`. It is `null` for other kinds.
2. **Group.** On the Providers page, custom providers that share a `base_url` (trailing `/` ignored) are shown together under one header. The header shows the host and the count, plus a **Merge** button. A provider alone at its URL shows as today.
3. **Merge.** `POST /api/admin/providers/merge` takes `{"id":"fp","display":"freepi","sources":["fp1","fp2","fp3","fp4"],"dry_run":true}`. With `dry_run` it only previews; without it, it runs everything below in one store transaction.
   - **Sources:** 2 or more existing providers, all `openai-compat`, with the same `base_url` and auth kind. `id` is a new provider id or one of the sources; any other existing id or alias is a 409.
   - **Target:**
     - takes the base URL, auth, headers, model source, egress, gates and strategy of the first source;
     - has no instance key;
     - gets one account per source holding that source's instance key, labelled with the source's display name, with priorities in source order;
     - takes over every account the sources already had.
   - **Old names keep working:** every source that disappears gets a prefix alias (`fp1` → `fp`), so `fp1/<model>` still routes.
   - **References are rewritten** from `<source>/` to `<id>/`: API keys' `allowed_models`, combos, and auto-profile targets.
   - **History is kept:** request and usage rows stay as they are.
   - **After commit:** the router is rebuilt, then the target's models are synced and swept, as when a provider is added. Emits `provider.merged`.
4. **Answer.** Both a preview and a real merge return:

   ```json
   {"id":"fp","display":"freepi","base_url":"https://inference.freepi.ai/v1",
    "accounts":[{"label":"pengujilabs1@gmail.com","from":"fp1"}],
    "aliases":[{"from":"fp1","to":"fp"}],"rewritten":{"keys":2,"combos":1,"auto_profiles":0}}
   ```

   Errors use the normal envelope: `400 invalid_request` with a message, or `409`.
5. **Dialog.** The Merge dialog asks for:
   - the id, by default the common prefix of the source ids without trailing digits (`fp`);
   - the display name;
   - which sources to merge (all ticked).

   It shows the dry-run preview live and states that old model names keep working through aliases. The confirm button is labelled "Merge N providers".

Not included: un-merging, and merging providers of different kinds or URLs.

## Related fix: `auto/*` only when something can serve it

`/v1/models` lists `auto/<profile>` only when at least one of that profile's candidate models is itself listed. A fresh install with no usable provider lists no `auto/*` entries.
