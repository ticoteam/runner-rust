# Provider replay and outbound frame evidence

The comparison uses the [pinned replay rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/tests/fixtures/REPLAY.md)
and [public fixtures](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/tests/fixtures).
[Process replay](../tests/providers_replay.rs) runs an isolated Python fake
in a temporary directory. The fake saves each JSON line it actually received
on stdin and echoes fresh identifiers in subsequent replies. After the
process exits, Rust checks those lines in order, including field presence,
array order and frame count. JSON object key order and whitespace have no
significance. Replay failures identify a field or boundary without printing
the payload. The fake only reads fixture records as data.

## Recorded exchanges

| Provider | Named tests | What is checked |
| --- | --- | --- |
| Claude Code | `claude_answer`, `claude_steer`, `claude_background`, `claude_stop`, `claude_fallback`, `claude_compaction`, `claude_subagent`, `claude_auth` | Eight sessions including a two-process compaction. Check prompt, next-priority steer and control request objects. Bind each message UUID or interrupt request ID to a unique canonical UUID v4. |
| Codex | `codex_auth`, `codex_limit` | Two sessions with initialization, thread startup and turn requests. Only thread/start and thread/resume allow varying cwd and config. Require a string and object respectively. Compare turn/start cwd literally as specified by REPLAY.md. |

For these ten sessions the harness compares the ordered output of every turn,
action positions and the trailing event list. Claude events omit generated
thread and turn identifiers. Codex identifiers absent from the transcript
use the runner marker. The [pinned driver](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/replay.rs)
also filters internal confirmations, failure captures, stderr tails and
process-exit metadata during replay. The process script supplies spawn,
stdin closure and signal boundaries. Output may already be in flight at
an action boundary. This checks the order of writes and the order of
events separately. It does not measure scheduling latency.

## Event fixtures with synthetic outbound expectations

`legacy_event_snapshots` now runs all 14 older streams through the process
fake. Each synthetic request must be ready at the specified step. A queued
write cannot cross the next input boundary. The test compares every field
of the synthetic writes, including Codex thread settings. Event snapshots
retain confirmations and process failures. As in the [earlier checks](providers.md),
expected events include cold Claude status and shell recovery labels.

| Provider | Input streams | Synthetic boundaries |
| --- | --- | --- |
| Antigravity | turn, question, junk, quota | Initialize, authenticate, open session, send prompt, answer permission IDs 99 and 97 once and cancel 96. Replay junk stderr and verify the one-hour reset separately. |
| Pi | turn, error | Bind a fresh prompt ID, echo it in a successful RPC acknowledgement, play the file and send agent_settled. |
| Claude Code | turn, tools, background, limit, session-limit | Send the full user message with a fresh UUID before playing stdout. |
| Codex | turn, tools, quota | Initialize, acknowledge startup, open a synthetic thread and prompt it with matching thread and turn IDs. |

`recorded_corpus_has_no_unlisted_sessions` guards the pinned counts alongside
the named file checks. `codex_turn_cwd_is_not_a_thread_setting` and
`permission_reply_cannot_add_fields` are negative controls for excess
normalization. `pi_tool_then_limit_preserves_both_tool_boundaries` checks
the additional Pi stream against the error events plus two ordered tool
events. `failed_tools_keep_success_and_failure_order` checks matching IDs
and statuses on three tool pairs per Claude and Codex failure stream.
Those three supplementary streams have no dedicated expected output files.
The failure tests do not establish complete diagnostic capture or redaction.

## Additional adapter checks

[Ordered synthetic exchanges](../tests/ordered_frames.rs) compare every effect
for two sequences absent from the recordings. Codex continues after a
refused skill-root update, unarchives and resumes, reviews, interrupts once,
ignores duplicate completion and compacts on the same connection. Claude
ignores an old echo and stale result on a warm turn, accepts the current
echo, steers and waits for the matching interrupt response. See also the
[ACP and Pi checks](frames.md).

[Pi context accounting](../src/providers/pi.rs) now follows the
[pinned Pi host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs).
`context_uses_last_request_with_cache_and_survives_unpriced_messages`
checks input, cache reads, cache writes and output from the most recent
priced message. `manual_compaction_keeps_the_new_estimate_without_steering`
checks a returned estimate, an already-compacted reply and an abort.
The private adapter tests do not prove persistence across runner restarts.

## Limits and verification

Neither Antigravity nor Pi has a bidirectional recording at this revision.
Synthetic expectations cannot establish recorded outbound parity for them.
The fake exercises the adapter and pipes on Unix. It leaves automatic process
selection, live provider behavior, platform-specific signals outside Unix,
timeout races and the full driver lifecycle unproved. No feature removal is
proposed.

One delegated agent was working on this pass by 2026-12-28 13:36:24 UTC.
The exact start time is unknown. Code was handed to the coordinator at
13:41 UTC. No nested agents, local tests, builds, formatting or lint.
Build, tests and formatting passed in the trusted [x64 run](https://github.com/ticoteam/runner-rust/actions/runs/52307295505) at ace4af9. Clippy required an iterator change in the failed tools check. That workflow mounts the pinned fixture directory
in `TICO_FIXTURES` and runs `cargo test --locked --all-targets --no-fail-fast`.
A missing fixture directory outside CI skips the fixture-dependent checks
and provides no evidence. Agent usage, model time, waits and cost are unknown.
