# Synthetic turn usage

The pinned [meter](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/meter.rs), [turn completion](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs) and [RunUsage contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/backend/models.py) define the wire behavior. The independent [meter](../src/meter.rs) computes a usage object for a synthetic completion. It assigns a billing class without pricing requests, accessing accounts or making charges.

## Counting and delivery

The turn owns one meter across provider changes. The active segment accepts normalized token events for that provider, including follow-ups. Only the nested `usage` increment contributes to spending. The outer input and output samples describe current context and may repeat. The meter relies on each adapter to turn cumulative observations into increments. Replaying the same nonzero increment twice would double its contribution.

Starting another provider closes the previous segment. A segment with neither input nor output consumes no slot. After two providers spend tokens the caller must stop fallback. A turn with no spend omits usage. Each reported segment keeps its runtime, harness, reasoning effort, profile and billing class. The last nonempty observed model fills a blank or default model. A configured model takes precedence.

Cache reads get first claim on gross input. Cache writes take up to the balance, with the one-hour portion capped at total writes. One positive write without a split makes the split unknown for that provider. Without `usage_cache_writes`, writes stay in input. Reporting the one-hour field also requires `usage_cache_write_1h`. The first 2,000 request rows per segment retain their order. The completion includes them only with `usage_requests`, and a supplied main-request indicator only with `usage_request_main`. All four switches default to false.

The top level sums served input, cached and output tokens across segments. The last used segment supplies all remaining fields, including cache writes. Only segments have request lists. For a complete write total, sum the write fields on the segments. This asymmetry follows the reference completion.

## Evidence

The [reference tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs) map to [seven synthetic regressions](../tests/meter.rs). All seven [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52301600294). Run `cargo test --locked --test meter` on a trusted revision in the standard GitHub-hosted Ubuntu 24.04 workflow. The project ledger tracks CI outcomes.

| Reference behavior | Independent test |
|---|---|
| Uncached input and zero writes with repeated Codex context samples | `repeated_codex_progress_counts_only_new_usage` |
| Separate cache writes, per-request counts and main markers across all 16 combinations of support | `server_selects_compatible_fields_independently` |
| Empty hops, the two-part bound, model precedence and summary fields | `fallback_retains_each_used_provider_and_summarizes_the_last` |
| Known and incomplete one-hour write totals | `hourly_split_requires_every_positive_write_to_report_it` |
| Numeric coercion, input partition, Unicode truncation and backend bounds | `malformed_counts_are_bounded_and_empty_hops_vanish` |
| Ordered request prefix across events and continuing totals beyond the cap | `request_limit_preserves_order_and_keeps_counting_later_increments` |
| Sign-in classification and key precedence | `sign_in_requires_a_matching_marker_and_key_sources_override_it` |

## Scope and work record

The synthetic lease exposes a source label. Subscription sources count as subscriptions and key sources as API. An explicit login models a plan for Codex or Claude. Fixtures may supply `synthetic_sign_in` to classify login, profile or synthetic sources using the pinned built-in markers. Unspecified profile and synthetic status default to API. The report excludes sign-in text and subscription identifiers. This leaves custom manifest markers, live discovery and grants with a separate billing override unverified. The fixture also maps empty profile names to null. Oversized counts and labels are clipped to backend bounds, a deliberate difference for malformed events. Aggregate counts use saturating arithmetic.

The tests exercise the normalized payload boundary and one Codex adapter path. They do not establish delivery after restart, real provider accuracy, side work or voice session coverage. The surrounding turn loop and feature negotiation belong to the coordinated integration pass.

One delegated contributor began this portion on 2026-12-28 at 12:55:52 UTC, finished the source and test edits at 13:00 UTC and completed documentation at 13:01 UTC. No nested delegation, local build, formatting, tests or lint ran. The main integration issue was that resetting a provider report could discard spent segments. Keeping the meter across resets preserves the primary's contribution when a fallback succeeds. One combined source lookup named a nonexistent module and succeeded after narrowing the paths. First compile, first working turn, CI wait, model time, cumulative agent hours, cache reads and writes, uncached input, output and cost are unknown for this portion.
