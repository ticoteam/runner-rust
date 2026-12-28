# Synthetic gateway relay

Assignment 149 covers the budgets, retry hints and timing of the pinned [gateway relay](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gateway_relay.rs). It extends the [lease lifetime work](relay_lifecycle.md). Only the loopback test hub can receive a call. All identities and messages are fixtures.

Status: written, not compiled or run. Hosted verification is pending for every case below.

## Behavior

A lease with `"gateway": true` now opens a second loopback listener. `TICOAI_GATEWAY_URL` ends in `/gateway` and has its own token. The listener accepts `POST /gateway/chat/completions` and forwards the original bytes to `/api/v2/chat/completions` on the hub. It does not parse the JSON.

| Property | Value, as in the pin |
| --- | --- |
| Calls per turn | 64. Further calls get 503 at once |
| Request head | 64 KiB, received within 30 s |
| Request body | 32 MiB with a Content-Length, at most 30 s of silence and 120 s in total |
| Shared body room | 256 MiB across gateway and tool relays in the process, with a 5 s wait before 503 |
| Room release | When upstream headers arrive, before the answer streams |
| Unread answer | Closed after a write has been blocked for 10 minutes |
| Quiet upstream | No read deadline. The run deadline and lease drop end the call |
| Dispatch | Once per call. Redirects become 502 |
| Retry hint | `Retry-After` in whole seconds on a 429, up to 7 days. The latest answer replaces it |
| Run limit | 24 hours less 90 seconds from relay start |

Answers stream with their status and headers. The relay holds no whole answer in memory, and it sets no total size limit, as in the pin.

## Tests

Pinned names are in `runner-rs/src/gateway_relay.rs`, module `tests`. New names are in [gateway_parity.rs](../tests/gateway_parity.rs).

| Pinned test | New test | Match |
| --- | --- | --- |
| `gateway_retry_after_reaches_the_turn_without_inventing_an_hour` | `retry_after_tracks_the_latest_answer_without_a_second_dispatch` | Same cases, plus zero, the 7 day boundary, a date and clearing |
| `primary_and_fallback_share_one_deadline_inside_the_rotation_grace` | `limits_and_deadlines_do_not_reset_for_a_fallback` | Also tested by `changing_providers_never_extends_an_attempt` with a paused attempt clock |
| `a_turn_reaches_the_gateway_with_the_key_it_never_holds` | `request_bytes_pass_unchanged_and_connection_headers_stay_local` | Partial. The server's bot identity is not sent |
| `a_turn_gets_past_an_edge_that_refuses_any_agent_but_ticos` | `request_bytes_pass_unchanged_and_connection_headers_stay_local` | Checks the agent the hub receives |
| `another_token_or_path_gets_nothing_sent` | `refused_requests_never_reach_the_hub` | Also covers 400, 411, 413 and 431 |
| `a_redirect_is_neither_followed_nor_handed_on` | `redirects_and_upstream_failures_are_not_followed_or_repeated` | Also covers a 503 |
| `a_head_split_across_reads_is_found_and_a_stalled_one_times_out` | `slow_heads_may_finish_and_stalled_ones_expire` | Head cases. The stalled reader is two rows below |
| `a_body_past_the_shared_budget_is_refused` | `gateway_and_tool_bodies_share_room_until_upstream_answers` | Exercised over sockets by two turns and a tool call |
| `a_caller_that_reads_an_answer_in_bursts_gets_it_whole` | `unread_answers_allow_bursts_but_do_not_wait_forever` | Also covers the 10 minute expiry |

Three tests have no direct pinned counterpart. `bodies_have_separate_idle_and_total_deadlines` covers the two body clocks. `one_turn_serves_sixty_four_calls_without_blocking_another` covers the call limit. `quiet_models_survive_and_streams_arrive_incrementally` waits 180 virtual seconds before the headers and again between events.

The tests use real loopback sockets and jump the Tokio clock. Short real pauses let socket data reach the relay before a jump. The shared budget test waits a real 5 seconds. Tests that could share the process budget run one at a time.

## Decisions

- The gateway has a separate listener because its limits conflict with the 1 MB and 10 s limits of the other fixture routes. `/chat/completions` on `SYNTHETIC_RELAY_URL` keeps its earlier limits because existing tests depend on them. It can be removed when those tests move.
- Tool bodies and that older route now reserve shared room. A tool can receive a new 503 when the process is full. Model exit does not take part, since the pin gives it another budget.
- The gateway starts before a screen display is reserved, so a failed start cannot strand one.

## Differences and limitations

- Hyper frames answers as chunks. The pin ends an answer by closing the socket, which hides a truncated upstream body. Here the caller sees an incomplete response.
- The unread answer clock restarts when the socket accepts any byte. The pin times each whole piece. A caller that disconnects also releases its call sooner here.
- Hyper produces the 400 for a malformed length and the 431, without the JSON error body. It also limits a request to 100 headers.
- The turn now applies both the deadline and the latest reset before dropping the lease. A managed provider emitting a real 429 remains untested. The output reader masks both lease keys within one frame. Split or transformed echoes remain unproved. Stderr keeps only fixed labels.
- Credential fetch, bot identity, HTTPS upstreams, socket owner checks, pause and resume for a kept Pi, private configuration directories and refusal without isolation are outside this change. The pinned tests for those features are not claimed here.

## Work record

One delegated contributor began on 2026-12-28 by 17:43 UTC. No local build, test, lint or formatter ran. The coordinator tracks hosted results. Token use, model time and cost are unknown.
