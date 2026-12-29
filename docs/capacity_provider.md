# Codex capacity retries

Assignment 66, provider work. The public reference is Tico revision
`c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, under `runner-rs/src`.
The comparison covers `drive.rs` lines 622–643 and 890–940, the Codex
host's turn start and error handling, the capacity rules in `hosts/mod.rs`
and the continuation cases starting at `execute/tests.rs` line 4898.

On 2026-12-28 at 14:12 UTC the adapter and driver responsibilities were
agreed. The driver controls attempt count, delay, lease, stop, fallback and
settlement. The adapter ties a failure to a live thread and an identified
turn. It rechecks those identities after the delay and uses the ordinary
turn writer with empty input. An unresolved start blocks another retry,
including after an RPC rejection or process exit. A required resume needs
the original thread ID before any prompt or maintenance request can leave.

At 14:16 UTC the following synthetic tests were written in
`tests/capacity_provider.rs`. All await the coordinated GitHub-hosted run.

| Test | Observable contract |
| --- | --- |
| `each_retry_keeps_the_thread_and_options_but_drops_all_input` | Five new turn requests, unchanged options and thread, empty input, stale failure and duplicate rejection |
| `busy_status_and_short_delays_yield_to_plan_limits_and_resets` | Structured overload, 503, short retry on 429, plan limit, quota, credit and reset evidence |
| `a_notice_control_interrupt_or_dead_host_cannot_trigger_a_retry` | Provider retry notice, review, interruption and disconnect guards |
| `ambiguous_retry_starts_stay_fenced` | RPC rejection, missing or reused turn ID and process exit |
| `a_required_thread_cannot_be_opened_by_a_notice_or_replaced` | Missing binding, unsolicited notice, refusal and missing or changed thread ID |

These tests use in-memory protocol frames. Driver scheduling, account holds,
continuation settlement and session invalidation need separate integration
evidence. Unattributed terminal events cannot authorize an in-process retry.
The classification changes are scoped to Codex. Other providers, real
services and external helper behavior are outside this evidence.
