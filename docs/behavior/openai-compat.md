# openai-compat provider behaviour

`crates/providers/openai-compat` serves OpenAI-compatible upstreams registered at runtime (PRD §5.6.2). Each row names its source and the test that pins it.


| Quirk implemented | Source | Test that pins it |
|---|---|---|
| Base URL is a prefix: bare host -> `/v1/chat/completions`; `/v1`, `/api/v1`, `/v1beta` keep the version and append only `/chat/completions`; a full route is used as-is | 9router-go `internal/handlers/chat/connections_node.go:177` (`ChatCompletionsURL`) | `src/url.rs` tests; `contract.rs::base_url_with_a_version_path_keeps_its_shape` |
| Catalog URL is the sibling of the chat URL (`…/models`), never a second `/v1` | 9router-go `internal/handlers/chat/live_catalog_anthropic_qoder.go:106` (`CompatibleNodeModelsURL`) | `src/url.rs` tests; `contract.rs::models_are_fetched_from_the_sibling_catalog_route` |
| Upstream `model` in the first chunk becomes `ChatEvent::Start.served_model` (FreePi-style rewrite); request model otherwise | PRD §5.5 `Start`; OpenAI chunk shape | `src/stream.rs::served_model_comes_from_the_first_chunk`; `streaming.rs::a_recorded_stream_maps_to_ordered_events` |
| `delta.reasoning_content` (or `reasoning`) -> `Reasoning`; `content` -> `Delta`; `tool_calls` fragments (index/id/name/arguments concatenated by the client) -> `ToolCall` | OpenAI protocol, same shape the old FreePi bridge forwards (`freepi-bridge/src/bridge.rs:1011`) | `streaming.rs::a_recorded_stream_maps_to_ordered_events` |
| Usage from `prompt_tokens`/`completion_tokens` + `prompt_tokens_details.cached_tokens` + `completion_tokens_details.reasoning_tokens`; falls back to `input_tokens`/`output_tokens` | OpenAI/DeepSeek usage shape | same test; `src/stream.rs::usage_is_emitted_before_done...` |
| `Done` is delayed to `[DONE]`/EOF so a trailing usage chunk precedes it; usage is held and emitted just before `Done`, so content that follows an early usage chunk is kept and still precedes `Usage`; when usage comes more than once the last frame wins | ob_core contract (no content after Usage); OFM `wires.mjs` | `src/stream.rs::content_after_an_early_usage_frame_is_kept_and_usage_moves_before_done`; `streaming.rs::the_last_usage_frame_wins` |
| `stream: true` forced and `stream_options.include_usage: true` added; a 400 whose body names `stream_options` is retried once without it | OpenAI-compatible servers that reject unknown args; needs usage for logs | `contract.rs::stream_options_rejected_once_is_retried_without_it`; `streaming.rs::request_extra_fields_pass_through_but_stream_is_forced` |
| A 200 `application/json` answer (upstream ignored `stream`) is still served as a stream | OpenAI-compatible servers with partial streaming | `streaming.rs::a_whole_json_completion_is_still_a_stream` |
| Status -> Kind: 401/403 `Auth`, 402 `Quota`, 429 `RateLimit` (+`Retry-After` seconds), 5xx `Upstream`, 400/404/405/413/415/422 `BadRequest`; a quota-naming body overrides 429/403/402 to `Quota`; upstream `code`/`type` kept | PRD §5.5 table; old bridge preserved upstream status/`Retry-After` (`freepi-bridge/src/bridge.rs:488-518`) | `contract.rs::upstream_statuses_map_to_kinds`; `src/error.rs` tests |
| `Retry-After` read as integer seconds only; an HTTP-date is ignored (router ladder applies) | deliberate simplification | `src/error.rs::retry_after_only_reads_seconds` |
| Dropping the event stream closes the upstream request | PRD §5.5 | `contract.rs::dropping_the_stream_closes_the_upstream_request` |
| Auth: `Bearer`, custom header (`x-api-key: <key>`), none; extra headers applied first so auth wins; instance secret wins, account secret is the fallback. Since v0.1.25 the instance key is optional, so several accounts with their own keys can share one instance (the server drops a blank key) | PRD §5.6.2 auth kinds | `contract.rs::header_auth_and_no_auth_send_only_configured_headers`, `bearer_falls_back_to_the_account_secret` |
| Static catalog mode never touches the network; `Fetch` parses `data[]`/`models[]` with `context_length`/`contextLength`/`context_window` | PRD §5.6.2 model sources | `contract.rs::static_catalog_never_touches_the_network`, `models_are_fetched_...` |
| Invalid registration (id charset, non-http(s) URL, bad header name/value, header auth without header, invalid egress) fails at `Registry::upsert` and never replaces a working instance | PRD §5.6.2; brief "creates/replaces/removes at runtime" | `contract.rs::invalid_registrations_are_rejected_before_they_are_stored`; registry unit test |
| `quota()` has no portable endpoint for a generic upstream: returns an empty `Quota` (unknown, not guessed) | PRD §5.6.2 | code path only (no test, trivially constant) |


Limits: `Mode::Strict` is enforced by the router, not the provider; `Retry-After` is read as seconds only; `quota()` is unknown (empty) for generic upstreams. Each upstream SSE chunk is parsed once into an event and forwarded immediately, never buffered.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- A frame whose `delta` (or, in a whole JSON answer, `message`) is JSON null or not an object counts as absent, so the other field is read (OFM `choice.delta ?? choice.message`). Tests `streaming.rs::a_null_or_scalar_delta_falls_back_to_message`, `::a_json_completion_with_a_null_message_falls_back_to_delta`.
- Usage: held until `Done`; the last usage frame wins (above).
- Overhead: the crate adds no upstream round trip; live numbers are in the README benchmark section.

## One instance per upstream (v0.1.26)

Instances created before v0.1.25 needed their key on the instance, so one upstream with four keys became four instances (`fp1`…`fp4`). `POST /api/admin/providers/merge` (`docs/behavior/server.md`, "Merge custom providers") folds instances with the same `base_url` and auth kind into one instance. Each old instance key becomes an account key, so the router fails over and rotates between them. `<old id>/<model>` keeps routing through a prefix alias. The dashboard groups such instances under their host, with a Merge button.
