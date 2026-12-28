# Instruction refresh and shortened prompts

A resumed session can omit its standing guidance only when the runner has read the bot's instruction file and found it unchanged. This compares that rule with the [pinned runner](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src) and extends the notes on [checkout instructions](checkout_instructions.md).

## Test pairs

All new tests are in `tests/instruction_refresh.rs`. All pinned tests are in `runner-rs/src/execute/tests.rs`.

| New test | Pinned test |
| --- | --- |
| `failed_instruction_reads_send_full_guidance_until_a_read_succeeds` | `failed_agent_hashes_disable_shortening_until_rules_are_readable_again` |
| `a_managed_session_gets_full_guidance_while_its_instructions_are_missing` | `failed_agent_hashes_disable_shortening_until_rules_are_readable_again` |
| `linked_instructions_send_full_guidance_before_and_after_the_target_changes` | `symlinked_agent_rules_get_full_standing_prompts_after_target_changes` |
| `a_managed_session_gets_full_guidance_while_its_instructions_are_a_link` | `symlinked_agent_rules_get_full_standing_prompts_after_target_changes` |

Two more tests have no pinned test of the same behavior. `an_external_link_is_neither_read_nor_treated_as_unchanged` covers a link that leaves the disposable root. `personal_turns_shorten_only_from_the_copy_their_provider_reads` covers personal and relationship turns.

## Behavior

- The checkout reader already refused links and treated a failed read as unknown. This work adds the pinned sequences as tests and leaves that path as it was.
- A failed read forgets the earlier digest. When the same bytes return, the next turn is full and the one after it is short.
- Links are never followed, inside or outside the root. A session whose instruction file is a link gets full guidance on every turn, before and after the target changes. The pinned runner does the same.
- An unusable AGENTS.md does not fall back to AGENT.md. The pinned runner falls back if AGENTS.md is a directory or a dangling link. Here the result is unknown, which costs a longer prompt.
- Personal turns were a gap. They shortened without looking at any file, so an edit could be missed. They now shorten only from a digest of the disposable copy that the provider reads. Relationship turns have no instruction file and stay full, as in the pinned runner.

## Managed coverage

The two managed tests start the real runner binary for each turn, with a local hub, a synthetic linked checkout and the existing `claude-missing-session` provider fixture. That fixture fails the turn if the standing line does not match the expected form. Repository rules and pipeline notes change on each full turn, so the instruction file alone decides the standing part. No new fixture case is needed. Short turns before and after the failures act as controls.

A linked task checkout is used because placement of a base or session checkout migrates AGENT.md and commits AGENTS.md before the turn. The managed tests therefore do not cover that migration together with a missing or linked file.

## Integration and limits

- Personal turns stay full until the caller passes the disposable copy to `PromptState::checkout_instructions`. It currently passes the shared checkout, which can differ from the copy. The change needs an accessor in `src/isolation.rs` and one argument in `src/turn.rs`. Both belong to the coordinator.
- A turn with no checkout still shortens without an instruction digest. The pinned runner sends full guidance there. Existing managed tests rely on the current behavior, so this difference remains open. It also applies to persistent bot workspaces, where a bot could create its own AGENTS.md.
- The file is read once per turn, before the first provider starts. An edit during the turn or between fallback providers is seen on the next turn.
- The tests do not cover permission errors, because a privileged worker can read such files. Reads that fail partway are also untested. Discovery is Unix only.

## Work record

One contributor started around 19:13 UTC on 2026-12-28 and had the source and tests in place around 19:16 UTC. No nested agents, external accounts or deployments. Nothing was compiled, formatted, linted or run locally. All six tests await the coordinated standard GitHub-hosted run. Model time, tokens and cost are unknown.
