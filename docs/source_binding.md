# Live thread identities and job bindings

The development runner compares three moments in the [pinned primary path](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L760-L800) and [fallback path](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L1533-L1560). The hub receives an initial thread at start, can reserve another provider before its prompt, and can learn the confirmed identity while work is underway. See also [continuity](continuity.md).

For a primary with a saved thread, the runner snapshots its identifier before trying maintenance or opening the next session. With `attempt_thread` enabled, a replacement on Codex, Claude or Pi keeps that identifier in the start request. A confirmed change generates one primary update. Without the feature the start request names the prepared thread.

A fallback requires both `attempt_thread` and `source_continue` to send live updates. Its pending update precedes the prompt even if the claim has no job ID. A resumed session or a completed Antigravity session open also requires a successful confirmation request before the prompt. A provider which confirms during execution can still finish its reply when the confirmation route is temporarily unavailable. The runner retries that request once at the end of the hop.

## Evidence

[Managed tests](../tests/source_binding.rs) use temporary stores, separate development processes, synthetic providers and a loopback hub. Each test is pending coordinated verification on standard public GitHub-hosted Actions.

| Test | Observable checks |
| --- | --- |
| `replacement_reports_the_previous_primary_until_pi_confirms` | Pi refuses compaction. Compare start and confirmation with the session resumed in a third process, with the route enabled and disabled. |
| `jobless_fallback_needs_both_features_and_a_reservation_before_input` | Codex reaches quota. Check the pending and confirmed Claude identities, epoch, model, effort and request keys. Count outbound prompts in a sanitized fixture trace after acceptance, refusal and either missing feature. |
| `refusing_the_known_acp_session_stops_work_before_the_prompt` | Reject Antigravity confirmation after accepting the reservation. Expect one of each request, a reservation failure and no completed reply. The fixture does not capture ACP frames. |
| `jobless_busy_source_is_announced_but_cannot_request_resumption` | Check the primary Claude update followed by Codex reservation and confirmation. Exhaust capacity after a tool action. Check that completion omits the source and continuation request. |

## Limits

The [pinned source scope](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/source_resume.rs#L15-L28) interpolates a missing job ID as empty text. This rewrite requires a job ID and a persistent scope for a durable source continuation. A live receipt alone cannot authorize a later resume. Task side sessions retain their existing separate reuse rules. Each hop's durable proposal still waits for completion settlement. Recovery between confirmation and proposal, a feature change during the turn, a second failed retry, every provider's replacement path and concurrent continuations on a task remain unproved. No live account or installed runner was used.

Assignment 103 involved one additional agent on 2026-12-28, approximately 15:36–15:40 UTC, overlapping the lead. The lead integrated the plan and start call sites. No nested agents, local builds, tests or workflows. Hosted results and any retries belong in the coordinated run log. Model time, waits, token categories and cost are unknown.
