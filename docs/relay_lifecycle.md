# Loopback relay lifetime

This extends the [optional integration checkpoint](integrations.md). Its earlier observation that an open response can finish after lease drop is superseded here. The synthetic lease now owns accepted sockets as well as the listener.

## Behavior and evidence

The pinned [gateway](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gateway_relay.rs) and [model exit](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_exit.rs) tie active calls to relay shutdown. The [tool relay](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/tool_relay.rs) also exercises isolation when other turns hold event streams open. This experiment uses one loopback listener per turn for all three paths. A temporary synthetic hub emits a first event, then waits for the test to release a second event. The tests observe both the downstream HTTP result and the hub's pending sender.

| Case in `tests/relay_lifecycle.rs` | Observable result required | Status |
| --- | --- | --- |
| `lease_drop_cuts_open_streams_without_disturbing_a_neighbor` | Gateway, tool, Claude and Codex compact streams fail mid-body on lease drop. An independent Codex turn receives its final event. | Passed at [ace4af9](https://github.com/ticoteam/runner-rust/actions/runs/52307295505) |
| `lease_drop_cancels_a_pending_grant_before_dispatch` | Dropping a Claude lease while a grant is pending closes the hub request and suppresses model dispatch. | Passed at [ace4af9](https://github.com/ticoteam/runner-rust/actions/runs/52307295505) |
| `stream_slots_are_per_turn_and_return_on_completion_or_disconnect` | Eight open streams occupy one turn. The ninth gets 429 without reaching the hub. A second turn dispatches. Completion and client disconnect both allow reuse. | Passed at [ace4af9](https://github.com/ticoteam/runner-rust/actions/runs/52307295505) |
| `stalled_headers_and_request_and_response_bodies_time_out` | A partial header loses its connection. A client that withholds a body after 100 Continue receives 408. A stalled hub stream fails after virtual time advances. | Passed at [ace4af9](https://github.com/ticoteam/runner-rust/actions/runs/52307295505) |

Axum still routes the requests. Hyper drives one HTTP/1 call per socket with keep-alive disabled. This lets a Tokio task hold a permit from acceptance through the final write. The lease aborts the task that owns the connection task set. Tokio schedules cancellation asynchronously. Data already handed to a socket can still arrive. A redirect or upstream error before streaming still follows the existing relay policy.

Each turn can serve eight calls, with up to sixteen accepted sockets including overload responses. Additional connections wait in the OS backlog. A socket waiting for headers occupies capacity. Authentication and query checks precede reading JSON. The synthetic limit remains 1,000,000 bytes. Header and body reads each have ten seconds. The hub client retains its ten-second read timeout and the stream request has a thirty-second total timeout. A sixty-five-second outer deadline also bounds blocked writes. The timeout test uses real loopback I/O with controlled Tokio clock jumps. It measures no wall-clock performance.

## Remaining gaps

The synthetic limits differ from reference body budgets, concurrency, overload status and idle or stall durations. This does not model a shared tool listener, pause and resume, rotation, WebSocket tunnels, HTTP/2 flow control or real providers. No test here exhausts the kernel backlog, blocks a full socket send buffer, measures teardown latency or races already-buffered bytes against shutdown. Heartbeat revocation still controls future model grants. These tests cover cancellation by lease drop.

## Work record

One delegated contributor began at 13:35 UTC on 2026-12-28. Source, tests and notes reached review at 13:40 UTC. The earlier permit covered only the request handler, so returning a streaming body freed capacity before the call ended. Explicitly owning each HTTP connection fixes that mismatch and permits teardown while a response is waiting for the next chunk. The coordinator manages dependency declarations and hosted verification. No local build, test, lint or formatter ran. First compile, run links, retry results and final outcome are tracked centrally. Model time, cache usage, token counts and cost are unknown.
