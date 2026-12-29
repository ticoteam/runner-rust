# Prompts across runner turns

The [pinned source](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src) defines the comparison. The Rust rewrite composes its own wording. The tests target observable ordering, visibility and recovery. Matching the four golden prompts byte for byte remains open.

## Scope and evidence

The checks in this table are in `tests/prompt_parity.rs`. These six passed on [x64 at 1e999dd](https://github.com/ticoteam/runner-rust/actions/runs/52299345409). The additional binary test in `tests/runner.rs` requires Pi to receive the full note on the first turn, a shorter second prompt, a restore steer on automatic compaction and the full note again on the third prompt. The fake child checks the actual messages. Run them as part of the trusted standard GitHub-hosted verification workflow. The coordinator records results and links in the run log. No local build, formatter, lint, suite or targeted test was attempted.

| Reference | Behavior and test |
| --- | --- |
| `prompt.rs`, `sessions.rs`, `execute/turn.rs` | `accepted_context_shortens_only_unchanged_sections` simulates a Pi session with known context. The next turn keeps the current run and card, leaves unchanged task content and instructions in the session and sends changed lists. A later change to the task and rules resurfaces both. A task-model lane sees the checkpoint. Cleared lists retire once. The test also searches the synthetic database for sample text that should stay out of the stored digests. |
| `continuity.rs`, `hosts/mod.rs` | `uncertain_usage_or_compaction_keeps_full_prompts` covers no usage, high usage, the projected full prompt crossing 60% of the default compaction limit, explicit compaction and runtimes without compaction reports. |
| `prompt.rs`, `execute/turn.rs` | `restoring_after_compaction_updates_receipts_and_forces_a_full_next_turn` simulates a Claude provider accepting the omitted text. It exercises the receipt transition from held to given, followed by a fully expanded turn. |
| `goals.rs`, `execute.rs` | `only_an_accepted_goal_revision_can_be_held` loses a lease, retries an active matching task goal, repeats and revises it, and checks verbatim command and control bodies. A control carries no note receipt. |
| `prompt.rs`, `fallback.rs` | `warm_history_carries_only_eligible_messages_since_the_cursor` checks the prior cursor, current and later exclusion, automation versus an own reply, audience filtering, batch speakers, answers, attachments, deferred work and ordering of the run header. |
| `prompt.rs`, `instructions.rs` | `task_sources_and_personal_data_are_scoped` checks page metadata, limits on task references, exclusion of source bodies and proxy values, finance lines and personal preferences. Existing service tests cover the synthetic standing section replacement. |

The turn path uses the same renderer as `services::PromptState`. A binding owns a digest record. Its change travels with the staged provider result and commits on acceptance through the same transaction as the cursor. Clearing a binding removes its digest record. The database stores hashes and a token count for this feature. The in-flight restoration text stays in memory. The standalone `services::task_goal` helper retains its earlier write-on-issue behavior for callers outside the turn path.

A resumed Pi or Claude session can shorten the next prompt when the preceding context is known and the projected total stays below 60% of the configured limit. A resumed fallback session may hold unchanged lists while receiving the other content again. The primary gets full context after the fallback. A replacement, interruption, manual compaction or missing usage prevents ordinary shortening. A fresh replay and an incremental history page use separate rendering paths under the same history heading. Recovery notices and any goal reminder precede the current run header.

## Style, scope and standing facts

Added on 2026-12-28 between about 17:27 and 17:32 UTC against the pinned `runner-rs/src/prompt.rs`. The tests below are written but have not been compiled or run. They await the coordinated GitHub-hosted run.

| Test in `tests/prompt_parity.rs` | Pinned test | Observation |
| --- | --- | --- |
| `reply_style_is_standing_and_length_follows_each_message` | `written_replies_are_concise_by_default_and_complete_when_needed` | Plain-language guidance reaches chats and assigned tasks, including a bot handoff on a task. The length rule applies only to a person's written message. A spoken turn holds the same standing text and gets its own length rule. |
| `only_the_owners_marked_words_give_the_named_assistant_private_scope` | `only_the_assistant_assists_a_person_and_its_rulebook_routes_the_work` | Private authority needs the configured Assistant, a personal room, the owner as sender and the Assistant mark. A wake, guest, unmarked message or shared room gets none. Custom company, product and Assistant names apply. Blank or malformed names use the defaults. |
| `personal_rooms_carry_posts_made_outside_the_session` | `a_resumed_thread_sees_what_was_posted_in_its_name_outside_its_turns`, `the_servers_word_on_which_own_messages_this_session_wrote_decides` | Automations, morning messages and relays since the cursor appear in the personal Assistant room. The session's own replies do not, unless the server marks them otherwise or the session was replaced. |
| `the_history_heading_names_a_lookup_only_when_messages_may_be_missing` | `prompts_match_the_golden_snapshots` (partial) | A fresh session, a replacement or a side session gets the conversation lookup. An ordinary incremental page does not. An unsafe ID becomes a placeholder. |
| `learned_strategy_and_finance_facts_keep_their_audience` | `a_chat_turn_carries_what_its_bot_learned_and_the_company_layer_only_in_the_owners_chat`, `a_turn_carries_the_finance_lines_it_is_handed_as_standing_lines` | An empty preference list still explains how to teach. Company guidance needs the company layer. Strategy reaches every bot. Editing a finance line sends the standing part again. |
| `update_and_playbook_facts_belong_to_one_turn` | `only_a_turn_from_the_updates_chat_carries_the_updates_it_was_handed`, `this_turns_own_lines_are_never_taken_for_standing_ones` | Update entries, their link and ranking rules and a stale-playbook notice leave the standing digest and restore text unchanged. The playbook notice needs a routine. |
| `delivery_and_approval_guidance_fits_the_room_and_role` | `every_turn_is_told_to_act_on_reversible_steps`, `prompts_match_the_golden_snapshots` (partial) | Checks attachment, approval, question and design-task commands, the bot-maintenance rules and the narrower page request. |
| `onboarding_interviews_before_work_and_replaces_reply_rules` | `prompts_match_the_golden_snapshots` (partial) | Both parked states get the interview order and none of the filing or reply rules. A completed bot or a routine gets no interview. |
| `cloud_machine_guidance_is_standing_and_local` | `cloud_machine_turns_get_standing_environment_guidance_once_per_session` | Covers an ordinary computer, a systemd machine, a held second turn, a move to a sandbox and a page request. It also checks that a claim cannot supply its own host facts. |

Two unit tests in `src/services/prompts/host.rs` cover detection with temporary marker files. `a_marker_applies_to_its_owner_and_login` pairs with `the_marker_base_writes_names_this_runners_user` in the pinned `cloud_machine.rs`. `writable_linked_missing_or_malformed_markers_are_ignored` pairs with `a_marker_others_could_write_or_that_is_not_one_counts_for_nothing`.

### Decisions

- Machine facts are observed once per process. `PromptState::checkout_instructions` runs for every managed turn after placement and replaces any `_host` field from the claim. The renderer only reads that field, so tests need neither a cloud machine nor a build flag. Detection uses a fixture-cloud-machine.json file under the disposable state directory with the same owner, safe modes and a synthetic runner login. A fixture-systemd directory simulates the service manager. The development command never probes a real installation or user directory for these facts.
- Names come from `_names`, an object holding `company_name`, `app_name` and `assistant_bot` from the hub configuration. The earlier per-turn `config.assistant_bot` remains a fallback.
- Suppressing incremental history in the personal Assistant room hid automation posts the person could refer to. The pinned runner includes them, so that rule was removed. Audience filtering still applies.
- Standing digests include the new wording. The first turn after upgrading a development session sends the standing part and assigned task in full once.

### Limits

- The existing configuration poll supplies installation names for managed claims. The same Assistant identity now controls initial history filtering. The named Assistant fixture checks the rendered text inside a synthetic child.

- The pinned image instruction names a helper script under `HUB_DIR`. This runner does not set that variable, so the text asks for a download by attachment ID without naming a command.
- The renderer sends one text. It does not hand standing guidance to a provider separately with developer authority, as the pinned `standing_lines_leave_editable_data_in_the_turn_text` expects. The facts module keeps guidance and editable data apart, but the split is not exposed.
- Personal preferences require a matching human owner, which is stricter than the pinned renderer. A page request omits instructions for teaching preferences.
- No test uses the real marker path, a real cloud login, systemd or `sudo`. Tests check that guidance is present. They do not establish that a model follows it. SQLite integer conversion does not arise because these tests read no rows.

One delegated agent did this work without nested agents or local builds, tests, formatting or lint. Token usage, model time and cost are unknown.

## Remaining differences

- These tests drive plans directly with disposable synthetic inputs. The coordinator owns provider event detection, restore delivery and feature negotiation for `run_notes`. A receipt reports what the renderer supplied. It cannot establish what a provider retained. Simultaneous compaction and handoff, token reporting errors, restore rejection and provider-side replacement during startup still need end-to-end checks.
- The independent wording differs from upstream, including deferred headers. Bot Desk parsing of those blocks is unverified. The renderer accepts supplied rules, proxy descriptors and stale-playbook notes. Later work added [checkout instructions](checkout_instructions.md) and the standing facts below. Publication and live tool access remain untested.
- Pinned task goals use native provider requests where available. This turn path sends a textual reminder for an active matching revision after confirming the last accepted revision. The [native goal path](native_goals.md) adds provider starts and latest-revision lookup for controls. Judging, continuation caps and cross-provider goal management remain unverified. The waiting clause and regular task objective can both name the same objective.
- The incremental room page now includes the personal Assistant room, as described below. Full replay to a fallback still omits that room. Page data is limited to a pointer for every bot. The server remains responsible for authorizing the other supplied data, including updates and finance lines. The metadata budget applies to page and meeting lists. The legacy synthetic source list has only a count limit. Raw provider messages, external clients and public network behavior remain outside this evidence.

## Implementation experience

One delegated agent worked from approximately 12:48 to 12:55 UTC on 2026-12-28, overlapping the coordinator. No nested agents, local compute jobs, external accounts or deployments. Start-to-handoff elapsed time was about seven minutes. First compile, hosted results and any retries belong to the coordinated log. Model time, waiting time, cache reads and writes, uncached input, output and cost are unknown.

The initial source review found a fresh renderer created per call and a separate task goal append after the run card. A process-local cache would lose the receipt on restart. Staging digests with the existing binding removed that split and avoided a second source of truth for acceptance. The lack of reliable context in the old turn report initially ruled out shortening. The renderer now exposes an explicit provider signal and restoration API. The tests model those signals independently of the turn driver.
