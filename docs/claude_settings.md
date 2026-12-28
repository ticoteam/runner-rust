# Claude command settings

Assignment 112 ran from approximately 16:00 to 16:04 UTC on 2026-12-28 with one delegated agent and no further delegation. Model time, token counts by category and cost are unknown. No builds or tests ran locally. The four [synthetic tests](../tests/claude_settings.rs) await standard GitHub-hosted verification at handoff.

## Command behavior

The [adapter](../src/providers/claude.rs) emits one [settings argument](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L2091-L2102). It always requests thinking summaries. The separate display flag still depends on CLI capability. The adapter escapes each string as JSON and preserves field order and spacing. The [style parser](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/mod.rs#L365-L372) trims names and omits blank, missing, non-string and case-insensitive default values. Other style names pass through.

The [command preparation step](../src/providers.rs) applies the [environment rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L4660-L4687) even when there are no MCP servers. A nonblank synthetic memory directory sets `autoMemoryDirectory` and clears any existing `CLAUDE_CODE_DISABLE_AUTO_MEMORY`. A stateless turn forces that variable to `1`. A blank path counts as absent because the synthetic config supplies raw values directly.

Only a positive [token count](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/mod.rs#L276-L285) sets `CLAUDE_CODE_AUTO_COMPACT_WINDOW`. Integer strings allow surrounding whitespace, numeric fractions truncate and true counts as one. Invalid or nonpositive input leaves any existing window intact. The child receives no compaction flag or model-specific default.

## Evidence and limits

The tests inspect the prepared command with a cleared environment and an empty synthetic lease. The first three compare every argument, including the complete serialized settings. The first two compare the full environment as well.

| Test in `cargo test --test claude_settings` | Pinned behavior covered |
| --- | --- |
| `stateless_turn_disables_memory_and_omits_default_style` | New session, inherited memory override, default style cases from `output_style_and_verbosity_read_from_the_config_and_default_is_none` |
| `resumed_turn_combines_style_memory_and_summaries_with_environment_window` | `auto_memory_is_on_in_the_repository_and_claude_compacts_at_the_turns_compact_at`, combined settings, escaped style name and a 1M model |
| `memory_and_style_are_independent_on_fork` | Together with the first two cases, all four combinations from `the_output_style_goes_in_the_one_settings_flag_beside_auto_memory_and_default_adds_none` |
| `compact_at_only_overrides_the_environment_for_positive_counts` | `claude_gets_the_compact_at_it_is_given_and_none_when_it_is_given_none`, plus inherited values, precision and invalid inputs |

The tests stop before spawning a child. The child-side observation from `a_turn_starts_claude_with_its_compact_at`, durable checkout selection, physical memory writes, model-exit files, Codex verbosity and live CLI behavior remain outside this evidence. The tests read no host environment or user files.
