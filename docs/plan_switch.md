# Claude session continuity between synthetic plans

The pinned [capability definition](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L18-L20)
allows a hub to move a Claude conversation between plans without ordering
a fresh session. The [subscription binding](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_subscriptions.rs#L304-L335)
keeps the computer login separate. The [Claude process inputs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L1646-L1706)
still identify the plan and sign-in revision.

## Binding and ownership

The managed turn admits the selected synthetic account before opening a
session. For Claude and its `claude-code` alias, the planner replaces only
the matching Claude grant and selected plan ID in the data it hashes for
thread lookup. The account lease, usage attribution and launch settings
still name the selected plan. Source, profile, runtime, model, effort,
harness, fixture case, other grants, conversation scope, worktree and side
session rules continue to participate in lookup.

One SQLite reservation covers the shared thread. A separate row records
the digest of the full account-specific slot. A change of plan or revision
rotates the key used by the worker pool and temporary home. Returning to
the first plan also rotates the key because its earlier worker could have
missed turns. Activation with no revision in the claim always starts cold.
The existing settlement transaction still requires an accepted completion
before publishing a new thread, cursor or prompt state. A refused turn
may leave a cold worker key and an interruption warning.

The [reference adoption rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L496-L540)
inform migration within the synthetic database. With no shared slot and
no active fence, an ordinary primary turn can move its own previous slot
and prompt digests together. A release leaves that history available.
The runner never scans other accounts for a match. A Clear removes the
room's bindings and dependent rows before lookup.

## Evidence

Assignment 76 started around 14:35–14:36 UTC on 2026-12-28. The first
recorded clock reading was 14:37:24 UTC. By 14:41 UTC one delegated agent
had prepared the planner and the following checks in `tests/plan_switch.rs`.
The coordinator wired the offer and the synthetic `plan-resume` case.
That case honors Claude's launch ID so a cold child can confirm the
requested session. The default fake child generates an independent ID.

| Test | Observable behavior |
| --- | --- |
| `managed_claude_resumes_across_plans_but_never_on_the_operator_login` | Six managed binary launches share temporary state. The hub sees the offer, plan A, a refused stale B grant, resumed B, a separate operator session, resumed A and a Clear. |
| `only_the_thread_moves_between_admitted_plans` | Same-plan key stability, A to B to A rotation, new revision, exclusive ownership, prompt state, fresh session and rejected settlement |
| `unversioned_activation_always_starts_a_cold_claude_code_worker` | The alias retains the thread and rotates the worker key for an unknown revision. |
| `exact_resume_checks_every_other_boundary` | Exact continuation fails on changed settings, scope, extra grants or fence. Omitting the counter after a fence cannot recover the old thread. |
| `other_providers_remain_plan_specific` | Codex, Antigravity and Pi reject a continuation across plans. |
| `adopt_only_the_selected_plans_old_slot_and_its_prompt` | An unrelated plan leaves an older slot alone. A release preserves it and an ordinary turn migrates its thread and prompt state. |

The targeted hosted command is `cargo test --locked --test plan_switch`
on a trusted public revision. Verification is pending at handoff. No
local builds or tests ran. Separate agent usage, costs and compile times
are unknown.

The synthetic host checks session identity only. Live sign-ins, real
transcript files, plan home links and cross-organization API acceptance
remain unproved. The worker pool expires older keys on its normal schedule.
Only an exact earlier synthetic account digest is recoverable during
migration. Foreign subscription databases and earlier side sessions have
no adoption path here. The scope stays limited to Claude subscriptions.
