# Resident voice calls in the synthetic runner

This slice covers the call loop in the [pinned execution code](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute). The observable contract comes from voice, stream and turn handling and the pinned Codex fixture. The implementation uses this repository's provider adapters, synthetic account registry, loopback transport and ordered delivery journal. All prompts and replies are synthetic text. No microphone, audio output, real account, remote model or third-party executable participates.

## Scope and evidence

| Behavior | Check | Outcome |
| --- | --- | --- |
| Only keeper claims with a live meeting call ID enter the loop. The run header precedes the final warm-up instruction. Codex gets a brevity instruction once. A matching notes stamp suppresses redundant context. | `only_keeper_primes_and_header_precedes_the_last_instruction` | [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294) |
| Targeted wake notification, unrelated call isolation and cleanup when the registration drops | `voice_notice_is_scoped_and_unregisters_on_drop` | [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294) |
| Real runner subprocess and line-oriented Codex and Claude child processes, one attempt start, private primer, busy and ready reads with unique keys, repeated question suppression, ordered deltas, reply timing, cancellation followed by a replacement, closure during speech and acknowledged final sequence | `resident_codex_and_claude_replace_questions_and_close_mid_reply` | [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294) |
| A missing grant or unsupported host prevents starting. A stale lease on the input endpoint prevents completion. | `voice_requires_a_subscription_and_lease_loss_fences_completion` | [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294) |
| Subsequent voice deltas bypass adaptive delay. Ordinary follow-up text keeps its deadline. | `later_voice_deltas_do_not_wait_for_the_adaptive_window` | [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294) |

For reproduction on a trusted GitHub-hosted worker, run `cargo test --locked --test voice_turns`, `cargo test --locked --lib turn::voice` and `cargo test --locked --lib later_voice_deltas`. Existing integration and delivery notice tests cover relay registration, reset wakeups, transcript overlap and closed calls. Their results remain separate from the subprocess tests.

## Design choices and limits

- A busy read can revoke a pending question. Only a ready read admits a replacement. The child must settle the interruption before the next question can be written. A call-level close or supervisor stop ends the process. The attempt completion carries no repeated transcript.
- Polling and provider output share one asynchronous loop. Holding the loop inside the input POST would delay speech whenever the hub is slow. The call listens for matching stream notices. The fallback interval is 400 ms. After a successful offer and stream readiness, it waits up to three seconds between reads while the last activity is less than 25 seconds old. Disconnect or refusal wakes registered calls.
- There is one disposable resident child per call. Regular chat session reuse could cross a call boundary. Recovery of an established call after a child exit, a fresh restart primer, Codex thread restoration after runner loss and Claude context-driven restarts are open. Unexpected provider exits or failed cancellation during replacement currently fail the call. A loss of the attempt lease still retires the local attempt.
- Synthetic grants carry a runtime, enabled registration and revision. They provide no evidence about production billing, held logins or dynamically negotiated host capabilities. Provider token observations use the common meter. Exact per-question usage parity, slow input timing and live audio behavior remain unmeasured.
- The loop remembers accepted question identifiers for this call. That prevents a delayed duplicate from replaying an older question. Persistence and pruning of this set across very long calls have no test evidence.

## Work record

One delegated Rust agent worked on this slice. The parent handled the turn entry point, fake child responses, bounded hub response access and hosted verification. The initial UTC observation at 2026-12-28 12:57 was during implementation. The exact start is unknown. The first driver, subprocess fixture and deadline test were written by 13:00 UTC. No local compilation, formatting or tests ran for this slice. First compiler result, working-turn time and any diagnostic retries belong to the hosted run record. Per-agent token counts, cache splits, actual costs and cumulative compute time are unknown.
