# Provider requests between managed turns

The [keeper contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/keeper.rs#L60-L86) requires a parked process to handle questions without sending events to the previous turn. Dropping every complete frame could leave a provider waiting for an answer before it would accept the next prompt.

## Behavior

The synthetic worker transfers both pipe ends to [SessionOutput](../src/lifecycle/output.rs). The idle reader distinguishes requests by a method and a string or numeric ID. It preserves that ID and processes one reply at a time. Responses, malformed frames and notifications receive no answer. Tool notifications can still update [background activity](kept_sessions.md).

* [Antigravity](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs#L1847-L1954) follows the path for a process without a wake destination. It [cancels permissions and elicitation](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/acp.rs#L198-L218), including when an allow-once option is available. Unsupported requests receive error code `-32601`.
* [Codex](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L3076-L3114) declines command and file approvals, grants no permissions and gives no user answers. The experiment cancels all idle elicitation. Unsupported requests receive the same fixed error as ACP.
* [Claude Code](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L711-L736) becomes ineligible for reuse when the parked reader sees an assistant, stream, user or result frame. Pi keeps its existing idle behavior.

The idle reader takes stdin out of the shared slot before writing and returns it only after the newline has been written. A five-second timeout, a failed write or takeover during a write leaves the process ineligible. Reuse checks liveness again after reclaim so a new prompt cannot follow a partial reply. Pending reads retain their buffered bytes across reclaim.

## Evidence and limits

The trusted GitHub-hosted workflow runs [parked_protocol](../tests/parked_protocol.rs) with the rest of the suite. The focused command is `cargo test --locked --test parked_protocol`. At handoff all five tests await hosted results.

| Test | Coverage |
| --- | --- |
| `managed_acp_gets_cancellation_before_the_next_prompt` | Loopback hub, two attempts on one lane, synthetic ACP child requiring the exact refusal before the second prompt, warm timing |
| `acp_cancels_without_an_attempt_and_resumes_in_order` | Numeric and string IDs, permission and form cancellation, unsupported requests, ignored nonrequests, exclusive prompt write |
| `codex_declines_without_pin_or_crossing_request_ids` | Declined approvals, empty grants and answers, elicitation cancellation, request masquerading as a tool notification |
| `interrupted_and_timed_out_partial_replies_cannot_be_reused` | One-byte pipe, takeover while blocked, paused-clock expiry |
| `claude_unsolicited_turn_frames_retire_the_session` | Four unsolicited Claude frame types after a status message |

The synthetic keeper has no ACP wake destination, held-permission replay or late text delivery. It does not implement Codex plan renewal, automatic form acceptance, distinct legacy approval and dynamic tool responses, or goal pausing. The five-second bound is shared across synthetic RPC providers. Neither tests nor implementation establish that every unread frame already in the operating system pipe wins a race with takeover. These tests use synthetic pipes and a temporary loopback runner only.

One contributor inspected the pinned reference before 15:15:42 UTC on 2026-12-28. Source and initial tests were written by 15:18:14 UTC. Exact start, model usage and cost are unknown. No local compilation, tests, formatting or lint ran for this slice. The main design change was to transfer the writer with the buffered reader after identifying the possibility of a prompt following an interrupted reply.

## Hosted result at 88d0a14

The cases above passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Ubuntu and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) on 2026-12-28. Platform-specific checks apply only on their configured hosts.
