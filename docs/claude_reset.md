# Claude session cost and turn usage

Assignment 98 ran from approximately 15:23 to 15:27 UTC on 2026-12-28. One delegated agent inspected the pinned source and authored this change without further delegation. Model time, token breakdown and cost are unknown. No local builds or checks ran. All seven [synthetic adapter tests](../tests/claude_reset.rs) await standard GitHub-hosted CI at handoff.

## Decisions

The [pinned Claude host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3233-L3274) receives per-result usage alongside cumulative session spend. Previously each turn forwarded the latest cumulative amount. The [adapter](../src/providers.rs) now keeps one reading across turns of a connected child. The [Claude implementation](../src/providers/claude.rs) stores only the price and four counters per model. A fresh session starts at zero. A positive balance that cannot be reconciled leaves the turn price unknown. The next result can use that balance as its starting point. An absent price clears the starting point.

The [counter checks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L1162-L1199) allow a rounding discrepancy of up to 1e-9 USD. Model growth must cover reported usage when models are present. A zero-usage result uses reliable model growth first and any requests since the previous result second. An [unfinished request](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3877-L3901) keeps its tokens and leaves the price unknown. Unclassified writes suppress the one-hour breakdown.

| Test in `cargo test --test claude_reset` | Evidence requested |
| --- | --- |
| `warm_reset_prices_only_the_next_reliable_interval` | Warm differences, reset, rounding, missing reading and recovery |
| `cold_resume_and_fork_have_no_assumed_starting_balance` | Unknown initial spend, reuse, child exit and reconnection |
| `model_rollbacks_cannot_be_hidden_by_other_growth` | Missing model, shrinking counter and insufficient growth |
| `compact_recovers_zero_usage_from_model_growth_across_a_warm_turn` | Compaction across two models with reads and writes |
| `multiple_results_accumulate_after_a_warm_start` | Two results billed together after prior session spend |
| `empty_result_settles_only_new_requests_and_a_reset_taints_the_turn` | A child stream supplies missing counts without duplicating earlier work. A later result preserves the unknown price. |
| `interrupted_request_invalidates_only_the_unknown_cache_split` | Exit after a priced result, with and without further writes |

## Cold resumes and forks

Assignment 100 continued with the same delegated agent from approximately 15:29 to 15:31 UTC on 2026-12-28. Five additional tests await hosted CI. No local checks ran. Separate usage and cost are unknown.

The [pinned transcript reader](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L1201-L1258) starts a resumed session from its saved balance and a fork from its parent's. The synthetic adapter accepts a disposable JSONL string for each session through the existing integration settings. For example, this fixture gives a resumed child a starting balance of 1.5 USD.

```json
{
  "thread_id": "demo",
  "synthetic_integrations": {
    "claude_transcripts": {
      "demo": "{\"type\":\"cost-state\",\"totalCostUSD\":1.5}\n"
    }
  }
}
```

Each cold launch consumes the matching snapshot once. Warm turns retain the child's own readings. Another cold launch requires a new snapshot to avoid using a stale starting balance. The reverse scan considers whole rows up to 256 KiB within the final 8 MiB. A complete snapshot with no checkpoint starts at zero. A missing snapshot, a truncated search without a checkpoint or an invalid latest checkpoint leaves the price unknown. The first usable result then establishes a baseline.

| Test | Evidence requested |
| --- | --- |
| `saved_checkpoint_recovers_a_cold_compaction_then_expires` | Model counts, single row without newline, recovered price and spent snapshot |
| `fork_uses_the_parent_once_then_resumes_its_own_session` | Parent and child balances, warm reuse, exit and child resume |
| `newest_checkpoint_wins_across_large_rows_and_unrelated_mentions` | Repeated checkpoints, oversized messages, CRLF and a mention in user text |
| `corrupt_or_inconsistent_checkpoint_never_falls_back_to_old_spend` | Malformed, negative, declining or model-inconsistent balances |
| `absent_checkpoint_means_zero_only_for_a_complete_transcript` | Short history, over-limit search and reachable checkpoint in long history |

## Remaining gaps

The tests exercise frames and disposable in-memory snapshots directly. No machine paths, file lookup, live transcript import or credential handling are supported. This approach scans a bounded slice of a supplied string. It does not exercise disk errors, file changes during reading or chunk allocation. Subprocess replacement detection, persisted restart behavior and hub-side pricing remain unproved.

The first seven meter cases passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52326401982) and [both ARM workers](https://github.com/ticoteam/runner-rust/actions/runs/52326402013) at 563bd28. The five cold transcript cases were introduced afterward.

The iteration passed [x64 verification at c1fbcea](https://github.com/ticoteam/runner-rust/actions/runs/52327517825). The Rust cases also passed the [ARM suites](https://github.com/ticoteam/runner-rust/actions/runs/52327517747). Offline report controls run only in x64 verification.
