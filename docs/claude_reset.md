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

## Remaining gaps

The [pinned transcript reader](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L1201-L1258) can recover a saved starting balance on a cold resume or fork. This adapter has no transcript input. Its first result in either case cannot supply a reliable price or recover unstreamed compaction tokens from session growth. The tests exercise frames directly. They do not establish subprocess replacement detection, persisted restart behavior or hub-side pricing.
