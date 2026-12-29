# Redaction of synthetic fixture material

Assignment 129 covers the [pinned Rust redactor](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/redact.rs) and [shared encoding cases](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support/tests/fixtures/redact_encoded_cases.json). All examples use fresh synthetic labels. The implementation reads only values supplied by the caller. It never loads account data, browser state or process environment variables.

## Decisions

- [Redactor](../src/redaction.rs) collects ordinary values of at least eight characters with at least three distinct characters, excluding common terms. It also considers the suffix after a colon for single-line values. Explicit typed values can be four characters. A separate list keeps the most recent 32 distinct digit strings of length six or greater. Only a full run of ASCII digits can match one of those strings.
- [Encoding and matching](../src/redaction/patterns.rs) generates URL, form, Base64, JSON and UTF-16 spellings. The first use after an addition compiles complete literal forms into a leftmost-longest matcher. A construction error selects direct literal comparison. Text and JSON retain a borrowed result on a miss. JSON object keys and non-string values retain their original representation. Only the byte path searches raw UTF-16 before interpreting any text.
- The library returns `••••`. [Watcher samples](../src/services/watchers.rs), the [fixed watcher child](../src/services/watchers/process.rs) and [ACP diagnostics and questions](../src/providers/acp/diagnostics.rs) retain their existing `[redacted]` label. Watchers honor every nonempty explicitly selected marker, including short labels. A bounded lookahead of up to six bytes per marker byte catches complete forms beginning before the 256 KiB input cutoff. Later content stays outside the report. ACP selects named fields from synthetic metadata and applies its additional pattern checks before shortening text. Its existing minimum of eight characters remains in force for those fields.
- Fixture callers mask the whole output if selected marker bytes exceed 64 KiB or unique values exceed 256. ACP also rejects more than 64 selected entries. These are local resource limits. They can suppress additional harmless text.
- File decisions coalesce reads into a buffer capped at 50,000,001 bytes and omit inputs over 50,000,000 bytes. With a marker present, a NUL in the first 8,000 bytes, a UTF-16 byte order mark or a raw UTF-16 match anywhere causes omission. A second inspection rejects residual matches, including a Latin-1 spelling that text replacement cannot clear. A number alone does not trigger rewriting. This API never modifies a checkout.

## Test inventory

Every implemented case below awaits hosted verification. The first column preserves the exact pinned case name. Unless a different test is given, the rewrite test has the same name in [redaction_cases](../tests/redaction_cases.rs) or the indicated module.

| Pinned case | Evidence and remaining differences |
| --- | --- |
| `listing_a_turns_secrets_builds_no_masker` | ACP module selects three fields from fixture metadata before matching. The selection function has no matcher. No process-start timing measurement. |
| `a_matcher_falls_back_to_a_noncontiguous_nfa_when_the_contiguous_one_cannot_be_built` | Patterns module test `literal_fallback_resolves_prefixes_and_adjacent_matches` exercises the direct fallback. No injected builder failure or second automaton type. |
| `a_token_inside_tico_github_tokens_is_listed` | ACP module checks a grouped synthetic entry in literal and URL form, with incomplete entries ignored. |
| `a_masker_over_long_secrets_is_a_contiguous_nfa_not_a_dfa` | Patterns module checks both text and wide indexes. |
| `many_secrets_noted_at_once_are_all_hidden_after_one_build` | Redaction module checks lazy initialization, long labels and cache retention on duplicate additions. |
| `a_maskers_tables_stay_small_however_long_its_secrets_are` | Open. Whole-pattern indexes grow with input size. The pinned 200,000-byte table bound remains unproved. |
| `secrets_that_begin_alike_are_each_masked_whole_and_a_near_miss_is_left` | Adjacent long labels and a partial label. |
| `whole_secrets_are_found_exactly_as_one_automaton_over_every_byte_finds_them` | Both insertion orders and 625 combinations of complete, overlapping and partial labels checked against a direct search. |
| `both_github_token_formats_are_masked_in_gits_words` | ACP module uses deliberately invalid dotted labels for the prefix patterns. Git failure formatting and the full set of generic diagnostic patterns remain open. |
| `browser_values_include_codes_without_changing_their_text_matching` | Typed labels and numbers can be listed together while larger digit runs remain intact. No browser connection. |
| `a_secret_is_masked_in_every_form_and_short_or_common_values_are_not` | URL escaping, both Base64 alphabets and padding choices, surrogate pairs, colon suffix, Unicode length and common or repetitive negative controls. |
| `a_50_mb_file_is_scanned_and_rewritten_across_chunk_boundaries` | A chained reader splits the label near the end of a 50 MB input. A second reader exceeds the limit. The rewrite buffers the bounded file, with no streaming memory claim or disk replacement. |
| `a_renamed_non_ascii_file_is_parsed_and_scrubbed_in_place` | Open. `file_boundaries_keep_unrelated_bytes_and_omit_residual_forms` covers non-UTF-8 preservation only. Git rename parsing, race protection and atomic replacement are outside this module. |
| `a_rebase_onto_the_base_is_not_a_committed_secret_and_the_bots_own_commit_still_is` | Open. No Git history, push, branch or rebase operations. |
| `a_utf16_file_whose_first_nul_is_late_is_left_out_in_both_byte_orders` | Late NUL omission for both byte orders. Checkout path reporting remains open. |
| `a_non_ascii_secret_in_utf16_bytes_is_masked_before_decoding` | Both byte orders between non-UTF-8 neighbors. |
| `each_shared_encoded_case_is_masked_or_left_out_and_logs_show_the_mark` | Fresh equivalents for A1–A3 JSON, B1–B2 wide text, C1–C2 following line, D1 binary, E1 changed header value, N1 clean, L1 escaped log and L2 wide log. |
| `the_python_redactor_agrees` | Open. No Python differential run or original fixture execution. |
| `a_secret_inside_a_nested_string_is_masked_and_a_value_without_one_comes_back_as_it_was` | Nested values, preserved keys, numbers and booleans, immutable original and borrowed clean paths. |
| `a_typed_code_is_masked_as_a_whole_number_only` | Whole numeric runs, invalid entries, deduplication and eviction, bytes and JSON. Cross-turn log aggregation remains open. |
| `a_short_login_value_is_masked_and_other_short_secrets_are_not` | Typed versus ordinary values and a later addition. No global registry, timed carryover or running-turn propagation. |

Additional integration checks are `watcher_masks_before_the_byte_limit_and_event_extraction` with a loopback hub and `acp_masks_an_encoded_marker_before_trimming_the_question` with a synthetic ACP exchange. The unit test `fixture_prefix_uses_lookahead_only_for_matching` walks each cutoff inside a URL form. The file boundary test walks every split of one mixed line. Independent provider records are not joined. Mixed partial escaping, arbitrary fragments across events, browser screenshots, general assistant output and whole-runner coverage remain open.

## Measurement status

2026-12-28 UTC. First recorded checkpoint 16:49:19, implementation and test inventory checkpoint 16:55:48, initial handoff 16:57:00. Exact assignment start, first compile, verified completion, cost, token/cache totals and active model time are unknown. One assigned agent, no additional agents. No local build, test, lint, formatting or benchmark. The coordinator owns hosted verification on a trusted revision using GitHub-hosted Ubuntu 24.04 x64. The all-target suite includes the module tests and `cargo test --locked --test redaction_cases` selects the integration target. No passing outcome is claimed here.
