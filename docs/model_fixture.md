# Managed Model Exit fixture

Assignment 117 exercises the receiving side of Model Exit using one synthetic hub. The runner uses the configured loopback address for both WebSockets, redemption and fake provider calls. The request's Host and path are protocol labels inside test data. The fixture never resolves them or connects to a provider.

## Selection and exchange

Use a temporary synthetic configuration with `integrations.model_exit_fixture` set to the Boolean `true`. The supervisor offers `model_exit_v1`, `model_exit_claude_v1` and `model_exit_codex_v1`. Selection requires a successful heartbeat with `model_exit: true`, the general capability and an accepted provider capability. Removal stops the listener. The test uses capacity events to request heartbeats while the supervisor is running.

All paths below are relative to the same test hub's `/api/v2/` prefix.

1. The control WebSocket at `runners/me/browser-exit/ws` carries the synthetic runner identity and `x-tico-exit-kind: model`. The hub sends a text open message with kind `model`, a tunnel ID and a distinct 64-digit hexadecimal fixture ticket.
2. The data WebSocket at `runners/me/browser-exit/tunnels/{id}/exit` carries the ticket in its query and omits the Authorization header. The runner posts the ID and ticket to `runners/me/browser-exit/tunnels/redeem`. The fake receipt contains exactly a selected provider name and `synthetic: true`.
3. After a positive text acknowledgment, the hub sends a framed HTTP POST with a JSON body. An empty binary message ends the request. The runner checks the host, path and declared length before posting the path, filtered headers and parsed JSON to `synthetic/model/claude` or `synthetic/model/codex`.
4. The fake provider supplies a JSON envelope with status, headers and text. The runner returns a filtered HTTP response in binary messages and closes the data socket. The successful examples use a single chunk and a final zero chunk. Each data socket serves one request.

## Evidence and limits

The [managed supervisor test](../tests/model_fixture.rs) is named `managed_model_fixture_requires_selection_and_stops_on_removal`. The following mappings describe its assertions. Hosted results are pending at handoff.

| Pinned behavior | Managed test evidence | Remaining work |
| --- | --- | --- |
| [Model selection and open messages](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/browser_exit.rs#L789-L930), including `an_open_names_a_tunnel_and_a_one_use_ticket` | Select while disabled, offer without selection, select both providers and finally deselect. Observe control and ticket-only WebSocket headers, exact redemption payloads and control socket closure. | Separate tickets and one redemption per example do not establish replay prevention. Reconnect, revocation during transfer, partial offer rejection and saturation need separate checks. |
| [Provider paths and filtering](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_exit/tests.rs#L310-L414) and [Codex compaction](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_exit/tests.rs#L612) | Claude messages with the exact beta query and Codex compaction. Each fixture call retains only the expected request headers, path and parsed body. | The managed test samples two targets. It omits count-token interactions, inference tracking and completion classification. |
| [Response filtering and request framing](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_exit/tests.rs#L486-L571) | Preserve the request ID, drop an unrelated header, check the chunked body and observe closure. A short body terminated early returns `model_exit_bad_request` before any provider call. | The provider reply is buffered. Incremental provider streaming, cancellation, truncated responses, timeouts and pressure on the aggregate body budget remain unproved here. |
| [Redemption boundary](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_exit.rs#L614-L663) | A receipt missing the synthetic marker yields `model_exit_unavailable` and closes before any provider call. | The marker is specific to this experiment. No real credentials, account selection, local provider proxy, turn-side routing, TLS or external requests are involved. |

This is partial protocol evidence. The independent [listener](../src/integrations/model_exit.rs) and [framing code](../src/integrations/model_exit/wire.rs) use a fixed development transport. The fixture does not establish live Model Exit compatibility.

## Work record

One delegated contributor handled this managed test and document, with no further delegation. Work began around 16:13 UTC on 2026-12-28. Test handoff was at 16:16:39 UTC and documentation followed at 16:17 UTC. The coordinator owns the implementation and hosted verification. Local builds and tests were skipped. First compile, first successful exchange, retries, hosted duration, model time, token categories and cost are unknown at handoff.
