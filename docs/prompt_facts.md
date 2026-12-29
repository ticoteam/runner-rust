# Prompt facts for a single turn

This extends the [earlier prompt comparison](prompt_parity.md) and [checkout guidance](checkout_instructions.md) against the pinned [prompt tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/prompt.rs) and [session guidance](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs). The wording and implementation are independent. CLI names and flags describe the public interface.

## Decisions and evidence

The following synthetic tests await coordinated GitHub-hosted verification. Six live in `tests/prompt_facts.rs`. The last is a unit test in `src/services/prompts/facts.rs`.

| Pinned behavior | Independent case and expected observation |
| --- | --- |
| Human requests, attribution and direct replies | `current_sender_and_message_identify_work_even_when_rules_are_held` changes the sender and message ID. A reusable instruction names the filing flags. Their values come from the current speaker and message. A bot, system notice or missing sender gets no filing or written-length rule, even with a human principal. |
| Goals cards, page owners, Assistant and legacy Ask | `page_references_preserve_attribution_and_quote_only_pointer_fields` checks a human Goals request, bot follow-up, renamed Assistant, an escaped label, item IDs, irrelevant payload exclusion, a malformed label and the older path fallback. Only the Assistant with a marked owner message receives private authority guidance. |
| Updates, finance, voice and the current card | `current_updates_and_spoken_instructions_survive_a_short_prompt` changes the supplied update, view, voice mode, sync warning and run without changing reusable guidance. The restore text holds earlier guidance and the unchanged brief. Editing the brief refreshes it. Serialized state contains neither test entry. |
| Fresh, resumed, check, bot and side-session checkpoints | `checkpoints_follow_the_active_task_and_session` checks the worktree setup command, requester, objective, hidden fields, task lookup, replacement checkpoint with a date, an independent review and a null checkpoint. Managed turns use the lane selected by continuity. Standalone renders infer an ordinary task lane when no explicit lane decision was supplied. |
| Stateless, shared and ordinary session facts | `stateless_checkout_keeps_branch_and_sync_facts_without_persistence_advice` checks branch and upstream without the local path, a current sync failure, run trailer and memory handling, and read-only review. |
| Scratch-only page publication and final header | `page_creation_uses_the_supplied_request_in_scratch_only` checks normal rights, script-free HTML, references, publication target, ownerless personal brief and conflicting owner. It excludes checkout guidance, unrelated work, learning commands and conversation lookup. |
| Editable facts stay outside the runner's guidance | `editable_material_is_excluded_from_guidance` checks the separation of strategy, preferences, company data and finance text from reusable instructions. Both sections contribute to the existing digest for resumption. |

## Boundaries

- These cases exercise the renderer. They neither execute suggested commands nor prove publication, provider retention, permissions, checkout lifecycle or delivery to the right human. The host receives one text prompt. Separate developer-authority transport and exact golden text remain unverified.
- For ordinary bots the reference also returns the original page fields in the current references. This implementation returns only the selected pointer's string fields, preserving existing exclusions for document bodies, nested content and superseded routes. The Assistant gets one pointer. The synthetic `config.assistant_bot` setting is local to rendering. Reading installation settings and matching all provider history paths are outside this work.
- The hub supplies authorized updates, strategy, finance and preferences. Ordinary personal preferences require an identified human owner match. A personal page request with a human sender and no supplied owner or principal can use the accompanying brief. An explicit mismatch suppresses it. Do not infer authorization from these formatting checks.
- For a page, ordinary task, routine, replay, checkout and pipeline material is skipped even if supplied alongside the page task. Mixed malformed assignments may differ from the reference. A page still takes its request, reference metadata, attachments, supplied brief and final card. Prompt text cannot enforce filesystem isolation.
- Branch guidance consumes synthetic `_session` metadata. It does not expose the path, promise a successful commit or instruct a push. Automatic session metadata discovery, cloud-specific advice, the complete bot-maintenance and onboarding rule sets, and exact cross-provider recovery remain open.

## Work record

One delegated contributor started at approximately 16:34 UTC on 2026-12-28. Source comparison identified the page metadata and standing-data differences at 16:35. The initial rendering changes were in place at 16:37 and the synthetic cases by 16:39. Handoff was around 16:40 UTC. No nested agents or local builds, formatters, tests or lint runs. The coordinator tracks hosted compile and test results, retries and run links. Model time, waits, cache reads and writes, uncached input and output, and cost are unknown.
